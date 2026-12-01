use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{io::ErrorKind, path::Path};
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::io::AsyncWriteExt;
use url::Url;

mod http_redirect;
pub(crate) use http_redirect::{
    has_http_redirect_grant_at, remember_http_redirect_grant_at, revoke_http_redirect_grant_at,
    HttpRedirectGrant,
};

pub fn home_dir() -> Result<PathBuf, String> {
    if cfg!(windows) {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(profile));
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut combined = PathBuf::from(drive);
            combined.push(path);
            return Ok(combined);
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    Err("Unable to determine user home directory".to_string())
}

pub fn config_file_path(home: &Path) -> PathBuf {
    home.join(".armory").join("config.json")
}

pub(crate) fn config_path() -> Result<PathBuf, String> {
    Ok(config_file_path(&home_dir()?))
}

pub(crate) fn mirror_base(raw: &str) -> Result<Url, String> {
    let base = Url::parse(raw).map_err(|_| "镜像源地址无效")?;
    if !matches!(base.scheme(), "https" | "http")
        || base.host().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err("镜像源必须是无凭据、无查询参数的 HTTP(S) 基址".into());
    }
    Ok(base)
}

pub async fn atomic_write_bytes(target_path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target_path
        .parent()
        .ok_or_else(|| format!("Invalid target path `{}`", target_path.display()))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| format!("Failed to create directory `{}`: {err}", parent.display()))?;

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let temp_path = parent.join(format!(".{file_name}.tmp.{}.{unique}", std::process::id()));

    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temp_path).await.map_err(|err| {
        format!(
            "Failed to create temp file `{}`: {err}",
            temp_path.display()
        )
    })?;
    let write_res = async {
        file.write_all(bytes)
            .await
            .map_err(|err| format!("Failed to write temp file `{}`: {err}", temp_path.display()))?;
        file.flush()
            .await
            .map_err(|err| format!("Failed to flush temp file `{}`: {err}", temp_path.display()))?;
        drop(file);
        tokio::fs::rename(&temp_path, target_path)
            .await
            .map_err(|err| format!("Failed to replace `{}`: {err}", target_path.display()))?;
        Ok::<(), String>(())
    }
    .await;

    if write_res.is_err() {
        let _ = tokio::fs::remove_file(&temp_path).await;
    }
    write_res
}

#[derive(Deserialize)]
pub struct RepoIdentity {
    pub alias: String,
    pub url: String,
}

pub async fn edit_repo_in(
    home: &Path,
    previous: &RepoIdentity,
    next: &RepoIdentity,
) -> Result<(), String> {
    crate::config::change_at(&config_file_path(home), |doc| {
        let repos = doc
            .get_mut("repo")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| "镜像源配置缺少 repo 字段".to_string())?;
        if previous.alias != next.alias && repos.contains_key(&next.alias) {
            return Err(format!("镜像源别名 {} 已存在", next.alias));
        }
        let entry = repos
            .shift_remove(&previous.alias)
            .ok_or_else(|| format!("未找到镜像源：{}", previous.alias))?;
        let stored_url = entry
            .get("url")
            .and_then(Value::as_str)
            .map(|url| url.trim().trim_end_matches('/'));
        if stored_url != Some(previous.url.as_str()) {
            return Err(format!("镜像源 {} 已变化，请刷新后再编辑", previous.alias));
        }
        let next_entry = if previous.url == next.url {
            entry
        } else {
            serde_json::json!({ "url": next.url })
        };
        repos.insert(next.alias.clone(), next_entry);
        if doc.get("repo_use").and_then(Value::as_str) == Some(previous.alias.as_str()) {
            doc["repo_use"] = Value::String(next.alias.clone());
        }
        Ok(())
    })
    .await
}

fn defaults() -> Value {
    json!({
        "repo_use": "default",
        "repo": {"default":{"url":"https://armory.acoinfo.com","token":""}},
        "remote_use": "default", "remote": {"default":""},
        "localRepoCachePath": "~/.armory/repository",
        "disableProgressBar": false, "autoExpandFolder": false, "silentMode": false, "lang":"zh"
    })
}

pub(crate) async fn read_at(path: &Path) -> Result<Value, String> {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(defaults()),
        Err(_) => return Err("无法读取 Armory 配置".into()),
    };
    let mut doc: Map<String, Value> =
        serde_json::from_slice(&bytes).map_err(|_| "Armory 配置格式无效，未覆盖原文件")?;
    for (key, value) in defaults().as_object().into_iter().flatten() {
        doc.entry(key).or_insert_with(|| value.clone());
    }
    let active = doc["repo_use"].as_str().map(str::to_owned);
    let legacy_token = doc
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let repos = doc
        .get_mut("repo")
        .and_then(Value::as_object_mut)
        .ok_or("镜像配置格式无效")?;
    let mut migrated = false;
    for (alias, entry) in repos.iter_mut() {
        if let Some(url) = entry.as_str() {
            let token = if active.as_ref() == Some(alias) {
                &legacy_token
            } else {
                ""
            };
            *entry = json!({"url":url, "token":token});
            migrated = true;
        }
    }
    if migrated {
        doc.remove("access_token");
        doc.remove("username");
    }
    for key in ["disableProgressBar", "autoExpandFolder", "silentMode"] {
        if let Some(flag @ ("true" | "false")) = doc[key].as_str() {
            doc.insert(key.into(), Value::Bool(flag == "true"));
        }
    }
    Ok(Value::Object(doc))
}

pub(crate) async fn load() -> Result<Value, String> {
    read_at(&config_path()?).await
}

pub(crate) async fn change_at<T>(
    path: &Path,
    edit: impl FnOnce(&mut Value) -> Result<T, String>,
) -> Result<T, String> {
    static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _write = WRITES.lock().await;
    let mut doc = read_at(path).await?;
    let result = edit(&mut doc)?;
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|_| "无法编码 Armory 配置")?;
    bytes.push(b'\n');
    atomic_write_bytes(path, &bytes).await?;
    Ok(result)
}

pub(crate) async fn change<T>(
    edit: impl FnOnce(&mut Value) -> Result<T, String>,
) -> Result<T, String> {
    change_at(&config_path()?, edit).await
}

pub(crate) fn public_settings(doc: &Value) -> Result<Value, String> {
    let obj = doc.as_object().ok_or("设置格式无效")?;
    let mut fields: Map<_, _> = obj
        .iter()
        .filter(|(k, v)| match k.as_str() {
            "repo_use" | "remote_use" | "lang" | "localRepoCachePath" => v.is_string(),
            "disableProgressBar" | "autoExpandFolder" | "silentMode" => v.is_boolean(),
            _ => false,
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    fields.insert(
        http_redirect::KEY.into(),
        json!(http_redirect::grants(doc)?),
    );
    Ok(json!({"config":fields}))
}

pub(crate) fn update_settings(doc: &mut Value, pairs: &[(String, String)]) -> Result<(), String> {
    if pairs.is_empty() {
        return Err("没有要保存的设置".into());
    }
    for (key, value) in pairs {
        doc[key] = match key.as_str() {
            "localRepoCachePath" if !value.chars().any(char::is_control) => json!(value),
            "disableProgressBar" | "autoExpandFolder" | "silentMode" => {
                Value::Bool(value.parse().map_err(|_| "开关设置只接受 true 或 false")?)
            }
            _ => return Err("不支持的设置项".into()),
        };
    }
    Ok(())
}

pub(crate) fn forget_credentials(doc: &mut Value, alias: Option<&str>) -> Result<(), String> {
    let alias = alias
        .or_else(|| doc["repo_use"].as_str())
        .ok_or("未配置默认镜像源")?
        .to_owned();
    let entry = doc["repo"]
        .get_mut(&alias)
        .and_then(Value::as_object_mut)
        .ok_or("未找到镜像源")?;
    entry.remove("token");
    entry.remove("originalToken");
    Ok(())
}

pub(crate) fn set_manual_token(doc: &mut Value, alias: &str, token: &str) -> Result<(), String> {
    forget_credentials(doc, Some(alias))?;
    doc["repo"][alias]["token"] = token.into();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_logout_only_clears_the_selected_mirrors_credentials() {
        let mut doc = json!({"repo_use":"team","repo":{
            "team":{"url":"https://team.invalid","token":"derived","originalToken":"gateway","other":1},
            "other":{"token":"keep"}
        }});
        forget_credentials(&mut doc, None).unwrap();
        forget_credentials(&mut doc, Some("team")).unwrap();
        assert_eq!(
            doc["repo"]["team"],
            json!({"url":"https://team.invalid","other":1})
        );
        assert_eq!(doc["repo"]["other"], json!({"token":"keep"}));
        assert!(forget_credentials(&mut doc, Some("removed")).is_err());
    }

    #[tokio::test]
    async fn settings_are_atomic_preserve_unknown_fields_and_do_not_overwrite_corrupt_files() {
        let home = tempfile::tempdir().unwrap();
        let path = config_file_path(home.path());
        let fresh = read_at(&path).await.unwrap();
        assert_eq!(
            fresh["repo"]["default"]["url"],
            "https://armory.acoinfo.com"
        );
        assert!(!path.exists());
        change_at(&path, |doc| {
            doc["future"] = json!({"nested":true});
            Ok(())
        })
        .await
        .unwrap();
        let before = tokio::fs::read(&path).await.unwrap();
        let patch = [
            ("silentMode".into(), "true".into()),
            ("repo".into(), "oops".into()),
        ];
        assert!(change_at(&path, |v| update_settings(v, &patch))
            .await
            .is_err());
        assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
        change_at(&path, |v| update_settings(v, &patch[..1]))
            .await
            .unwrap();
        let after = read_at(&path).await.unwrap();
        assert_eq!(after["silentMode"], true);
        assert_eq!(after["future"]["nested"], true);
        tokio::fs::write(&path, b"not json").await.unwrap();
        assert!(change_at(&path, |_| Ok(())).await.is_err());
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"not json");
    }

    #[test]
    fn saves_repo_token_preserving_existing_config_and_clearing_original_token() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cfg_path = config_file_path(root);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg_path,
            r#"{
  "repo_use": "internal",
  "repo": {
    "default": { "url": "https://armory.acoinfo.com", "token": "" },
    "internal": { "url": "http://192.0.2.31/api/armory", "token": "old", "originalToken": "gw" }
  },
  "lang": "zh"
}"#,
        )
        .unwrap();

        tauri::async_runtime::block_on(crate::config::change_at(&cfg_path, |doc| {
            crate::config::set_manual_token(doc, "internal", "new-secret-token")
        }))
        .expect("save token");

        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(updated["repo"]["internal"]["token"], "new-secret-token");
        assert!(updated["repo"]["internal"].get("originalToken").is_none());
        assert_eq!(
            updated["repo"]["internal"]["url"],
            "http://192.0.2.31/api/armory"
        );
        assert_eq!(updated["lang"], "zh");
    }

    #[test]
    fn renames_the_configured_source_and_keeps_origin_bound_credentials_only_at_the_same_url() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let config = config_file_path(root);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let fixture = serde_json::json!({
            "repo_use": "default",
            "remote_use": "board",
            "repo": {
                "default": {"url":"https://repo.example.test/", "token":"fixture-token", "originalToken":"fixture-original"},
                "spare": {"url":"https://spare.example.test"}
            }
        });
        std::fs::write(&config, fixture.to_string()).unwrap();
        let previous = RepoIdentity {
            alias: "default".into(),
            url: "https://repo.example.test".into(),
        };
        let renamed = RepoIdentity {
            alias: "Team Mirror".into(),
            url: previous.url.clone(),
        };
        let collision = RepoIdentity {
            alias: "spare".into(),
            url: previous.url.clone(),
        };
        let moved = RepoIdentity {
            alias: renamed.alias.clone(),
            url: "https://replacement.example.test".into(),
        };

        let (refused, after_rename, after_address_change) = tauri::async_runtime::block_on(async {
            let refused = edit_repo_in(root, &previous, &collision).await;
            edit_repo_in(root, &previous, &renamed).await.unwrap();
            let renamed_doc: Value =
                serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
            edit_repo_in(root, &renamed, &moved).await.unwrap();
            let moved_doc: Value =
                serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
            (refused, renamed_doc, moved_doc)
        });

        assert!(refused.is_err());
        assert!(after_rename["repo"].get("default").is_none());
        assert_eq!(
            after_rename["repo"]["Team Mirror"],
            fixture["repo"]["default"]
        );
        assert_eq!(after_rename["repo"]["spare"], fixture["repo"]["spare"]);
        assert_eq!(after_rename["repo_use"], "Team Mirror");
        assert_eq!(after_rename["remote_use"], "board");
        assert_eq!(
            after_address_change["repo"]["Team Mirror"],
            serde_json::json!({"url": moved.url})
        );
    }
}
