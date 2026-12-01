use super::{DeviceTarget, RemoteDevice};
use base64::{engine::general_purpose::STANDARD, Engine};
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use url::Url;

fn stored_url(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .or_else(|| value.get("url")?.as_str())
        .ok_or_else(|| "设备配置缺少地址".into())
}

fn parse_stored(raw: &str) -> Result<Url, String> {
    // Older writers did not escape a slash in the Base64 userinfo.
    let raw = raw.strip_prefix("remote://").ok_or("设备地址格式无效")?;
    let text = if let Some((userinfo, host)) = raw.rsplit_once('@') {
        format!("remote://{}@{host}", userinfo.replace('/', "%2F"))
    } else {
        format!("remote://{raw}")
    };
    let parsed = Url::parse(&text).map_err(|_| "设备地址格式无效")?;
    if parsed.host().is_none() {
        return Err("设备地址缺少主机".into());
    }
    Ok(parsed)
}

#[derive(PartialEq, Eq, Clone)]
pub(super) struct Endpoint {
    pub host: String,
    pub user: String,
    pub password: String,
    pub ftp: u16,
    pub ssh: u16,
    pub telnet: u16,
    pub transport: Transport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transport {
    Detect,
    Ssh,
    Ftp,
}

pub(super) fn endpoint(doc: &Value, alias: &str) -> Result<Endpoint, String> {
    let entry = doc["remote"].get(alias).ok_or("未找到设备")?;
    let url = parse_stored(stored_url(entry)?)?;
    let port = |key: &str, default: u16| {
        let mut matches = url.query_pairs().filter(|(k, _)| k == key);
        let n = match matches.next() {
            Some((_, v)) => v.parse::<u16>().map_err(|_| "设备端口无效")?,
            None => url.port().unwrap_or(default),
        };
        if n == 0 || matches.next().is_some() {
            Err("设备端口无效")
        } else {
            Ok(n)
        }
    };
    let user = percent_decode_str(url.username())
        .decode_utf8()
        .map_err(|_| "设备用户名无效")?
        .into_owned();
    let encoded = percent_decode_str(url.password().ok_or("设备未配置密码")?).collect::<Vec<_>>();
    let password = String::from_utf8(STANDARD.decode(encoded).map_err(|_| "设备密码编码无效")?)
        .map_err(|_| "设备密码编码无效")?;
    if user.is_empty()
        || password.is_empty()
        || user.chars().chain(password.chars()).any(char::is_control)
    {
        return Err("设备登录信息无效".into());
    }
    Ok(Endpoint {
        host: url
            .host()
            .ok_or("设备缺少主机")?
            .to_string()
            .trim_matches(['[', ']'])
            .to_owned(),
        user,
        password,
        ftp: port("ftpPort", 21)?,
        ssh: port("sshPort", 22)?,
        telnet: port("telnetPort", 23)?,
        transport: match entry["platform"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "" => Transport::Detect,
            "linux" | "gnu/linux" => Transport::Ssh,
            "sylixos" => Transport::Ftp,
            _ => return Err("不支持此设备平台的远程制品管理".into()),
        },
    })
}

pub(super) fn list(doc: &Value) -> Result<Vec<RemoteDevice>, String> {
    let mut result = Vec::new();
    for (alias, item) in doc["remote"].as_object().ok_or("设备配置格式无效")? {
        let raw = stored_url(item)?;
        if raw.is_empty() {
            continue;
        }
        let mut url = parse_stored(raw)?;
        if url.password().is_some() {
            url.set_password(Some("***"))
                .map_err(|()| "无法隐藏设备密码")?;
        }
        result.push(RemoteDevice {
            alias: alias.clone(),
            url: url.into(),
            platform: item["platform"].as_str().map(str::to_owned),
            arch: item["arch"].as_str().map(str::to_owned),
            active: doc["remote_use"].as_str() == Some(alias),
        });
    }
    Ok(result)
}

pub(super) fn selected_endpoint(doc: &Value, target: &DeviceTarget) -> Result<Endpoint, String> {
    if !list(doc)?
        .iter()
        .any(|d| d.alias == target.alias && d.url == target.url)
    {
        return Err("设备地址已变化，请重新选择目标设备".into());
    }
    endpoint(doc, &target.alias)
}

pub(super) fn set(doc: &mut Value, alias: &str, input: &str, keep: bool) -> Result<(), String> {
    let mut url = Url::parse(input).map_err(|_| "设备地址无效")?;
    if url.scheme() != "remote" || url.host().is_none() {
        return Err("设备地址无效".into());
    }
    let remotes = doc["remote"].as_object_mut().ok_or("设备配置格式无效")?;
    let encoded = if keep {
        let old = remotes.get(alias).ok_or("设备已不存在，请刷新后重试")?;
        parse_stored(stored_url(old)?)?
            .password()
            .map(str::to_owned)
    } else {
        url.password()
            .map(|p| STANDARD.encode(percent_decode_str(p).collect::<Vec<u8>>()))
    };
    url.set_password(encoded.as_deref())
        .map_err(|()| "无法保存设备凭据")?;
    let entry = remotes.entry(alias).or_insert_with(|| json!({}));
    if entry.is_string() {
        *entry = json!({});
    }
    let obj = entry.as_object_mut().ok_or("设备配置格式无效")?;
    if obj.get("url").and_then(Value::as_str) != Some(url.as_str()) {
        obj.remove("platform");
        obj.remove("arch");
    }
    obj.insert("url".into(), json!(url.as_str()));
    Ok(())
}

pub(super) fn clear(doc: &mut Value, alias: &str) -> Result<(), String> {
    let entry = doc["remote"].get_mut(alias).ok_or("未找到设备")?;
    stored_url(entry)?;
    if let Some(obj) = entry.as_object_mut() {
        obj.remove("platform");
        obj.remove("arch");
    }
    Ok(())
}

fn remembered(entry: &Value, key: &str) -> Option<String> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

pub(super) fn remember(
    doc: &mut Value,
    alias: &str,
    platform: &str,
    arch: &str,
) -> Result<(), String> {
    let entry = doc["remote"].get(alias).ok_or("未找到设备")?;
    let url = stored_url(entry)?.to_owned();
    if url.is_empty() {
        return Ok(());
    }
    let known_platform = remembered(entry, "platform");
    let known_arch = remembered(entry, "arch");
    if known_platform.is_some() && known_arch.is_some() {
        return Ok(());
    }
    let platform = known_platform.unwrap_or_else(|| platform.to_owned());
    let arch = known_arch.unwrap_or_else(|| arch.to_owned());
    doc["remote"][alias] = json!({"url": url, "platform": platform, "arch": arch});
    Ok(())
}

pub(super) async fn remember_profile(
    alias: &str,
    platform: &str,
    arch: &str,
) -> Result<(), String> {
    crate::config::change(|doc| remember(doc, alias, platform, arch)).await
}

pub(super) fn remove(doc: &mut Value, alias: &str) -> Result<(), String> {
    if doc["remote_use"] == alias {
        return Err("不能删除当前默认设备".into());
    }
    doc["remote"]
        .as_object_mut()
        .ok_or("设备配置格式无效")?
        .remove(alias)
        .ok_or("未找到设备")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detected_profile_fills_only_a_missing_cache_and_replaces_the_entry() {
        let mut doc = json!({"remote":{"lab":{"url":"remote://u:p@host","future":42}}});
        remember(&mut doc, "lab", "SylixOS", "arm64-generic").unwrap();
        assert_eq!(
            doc["remote"]["lab"],
            json!({"url":"remote://u:p@host","platform":"SylixOS","arch":"arm64-generic"})
        );
        remember(&mut doc, "lab", "Linux", "x86-64").unwrap();
        assert_eq!(doc["remote"]["lab"]["platform"], "SylixOS");
        assert_eq!(doc["remote"]["lab"]["arch"], "arm64-generic");
        let mut partial =
            json!({"remote":{"board":{"url":"remote://u:p@host","platform":"GNU/Linux"}}});
        remember(&mut partial, "board", "Linux", "x86_64").unwrap();
        assert_eq!(
            partial["remote"]["board"],
            json!({"url":"remote://u:p@host","platform":"GNU/Linux","arch":"x86_64"})
        );
        let mut blank =
            json!({"remote":{"board":{"url":"remote://u:p@host","platform":"","arch":""}}});
        remember(&mut blank, "board", "Linux", "x86-64").unwrap();
        assert_eq!(blank["remote"]["board"]["platform"], "Linux");
        assert_eq!(blank["remote"]["board"]["arch"], "x86-64");
        let mut legacy = json!({"remote":{"old":"remote://u:p@host","empty":""}});
        remember(&mut legacy, "old", "SylixOS", "arm64").unwrap();
        assert_eq!(
            legacy["remote"]["old"],
            json!({"url":"remote://u:p@host","platform":"SylixOS","arch":"arm64"})
        );
        remember(&mut legacy, "empty", "SylixOS", "arm64").unwrap();
        assert_eq!(legacy["remote"]["empty"], "");
        assert!(remember(&mut legacy, "absent", "SylixOS", "arm64").is_err());
    }

    #[test]
    fn editing_keeps_encoded_password_once_and_masks_legacy_slashes() {
        let mut doc = json!({"remote":{"old":{"url":"remote://u:Pz8/@localhost","platform":"SylixOS","future":42}}});
        assert_eq!(list(&doc).unwrap()[0].url, "remote://u:***@localhost");
        set(&mut doc, "old", "remote://u@other", true).unwrap();
        assert_eq!(doc["remote"]["old"]["url"], "remote://u:Pz8%2F@other");
        assert_eq!(doc["remote"]["old"]["future"], 42);
        assert!(doc["remote"]["old"].get("platform").is_none());
        set(&mut doc, "new", "remote://u:%40%2F@localhost", false).unwrap();
        let saved = parse_stored(stored_url(&doc["remote"]["new"]).unwrap()).unwrap();
        let base64 = percent_decode_str(saved.password().unwrap()).collect::<Vec<_>>();
        assert_eq!(STANDARD.decode(base64).unwrap(), b"@/");
        assert!(list(&doc).unwrap().iter().all(|d| d.url.contains(":***@")));
    }
}
