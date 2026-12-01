use super::{api_base, client_builder, ConfiguredRepo};
use reqwest::{Client, Identity};
use serde_json::Value;
use std::path::Path;
use url::Url;

struct Certificate<'a> {
    path: &'a Path,
    passphrase: &'a str,
}

fn configured<'a>(
    doc: &'a Value,
    expected: &ConfiguredRepo,
    base: &Url,
) -> Result<Option<Certificate<'a>>, String> {
    let Some(alias) = expected.alias.as_deref() else {
        return Ok(None);
    };
    let repo = doc["repo"]
        .get(alias)
        .ok_or("镜像别名已变化，请刷新后重试")?;
    let matches = repo["url"]
        .as_str()
        .and_then(|url| api_base(url).ok())
        .as_ref()
        == Some(base);
    if !matches {
        return Err("镜像别名的地址已变化，请刷新后重试".into());
    }
    if repo["token"].as_str() != expected.token.as_deref()
        || repo["originalToken"].as_str() != expected.original_token.as_deref()
    {
        return Err("镜像源账号已变化，请刷新后重试".into());
    }
    let Some(certs) = doc.get("certs") else {
        return Ok(None);
    };
    let certs = certs.as_array().ok_or("镜像客户端证书列表格式无效")?;
    let Some(entry) = certs
        .iter()
        .find(|entry| entry["repo"].as_str() == Some(alias))
    else {
        return Ok(None);
    };
    let path = entry["cert"].as_str().ok_or("镜像客户端证书路径无效")?;
    if path.is_empty() {
        return Ok(None);
    }
    let passphrase = match entry.get("passphrase") {
        None => "",
        Some(value) => value
            .as_str()
            .filter(|value| !value.contains(char::from(0)))
            .ok_or("镜像客户端证书口令格式无效")?,
    };
    Ok(Some(Certificate {
        path: Path::new(path),
        passphrase,
    }))
}

pub(super) async fn client(repo: &ConfiguredRepo, base: &Url) -> Result<Option<Client>, String> {
    if repo.alias.is_none() {
        return Ok(None);
    }
    client_at(&crate::config::config_path()?, repo, base).await
}

async fn client_at(
    config: &Path,
    repo: &ConfiguredRepo,
    base: &Url,
) -> Result<Option<Client>, String> {
    identity_at(config, repo, base)
        .await?
        .map(|identity| {
            builder(identity)
                .build()
                .map_err(|_| "无法初始化镜像客户端证书连接".into())
        })
        .transpose()
}

async fn identity_at(
    config: &Path,
    repo: &ConfiguredRepo,
    base: &Url,
) -> Result<Option<Identity>, String> {
    let doc = crate::config::read_at(config).await?;
    let Some(cert) = configured(&doc, repo, base)? else {
        return Ok(None);
    };
    let dir = config.parent().ok_or("无法定位 Armory 证书目录")?;
    let path = dir.join(cert.path);
    if tokio::fs::metadata(&path).await.is_err() {
        return Ok(None);
    }
    let der = tokio::fs::read(&path)
        .await
        .map_err(|_| "无法读取镜像客户端证书文件，请检查路径和权限")?;
    Identity::from_pkcs12_der(&der, cert.passphrase)
        .map(Some)
        .map_err(|_| String::from("无法打开镜像客户端证书，请检查 PFX 文件和口令"))
}

fn builder(identity: Identity) -> reqwest::ClientBuilder {
    client_builder().tls_backend_native().identity(identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn repo(url: &str) -> ConfiguredRepo {
        ConfiguredRepo {
            alias: None,
            url: url.into(),
            token: None,
            original_token: None,
        }
    }

    fn selected(doc: &Value, alias: &str) -> ConfiguredRepo {
        let mirrors: crate::commands::ConfiguredRepositories =
            serde_json::from_value(doc.clone()).unwrap();
        mirrors.select(Some(alias)).unwrap().clone()
    }

    #[test]
    fn selects_only_the_matching_mirror_and_its_first_certificate() {
        let doc = json!({
            "repo_use":"other",
            "repo":{
                "chosen":{"url":"https://mirror.invalid/artifacts/"},
                "other":{"url":"https://mirror.invalid/another"},
                "public":{"url":"https://mirror.invalid/public"}
            },
            "certs":[
                {"repo":"other","cert":"wrong.pfx","passphrase":"wrong"},
                {"repo":"chosen","cert":"certs/local.pfx","passphrase":"fixture"},
                {"repo":"chosen","cert":"ignored.pfx","passphrase":"ignored"},
                {"repo":"public","cert":"","passphrase":""}
            ]
        });
        let selected = selected(&doc, "chosen");
        let base = api_base(&selected.url).unwrap();
        let cert = configured(&doc, &selected, &base).unwrap().unwrap();
        assert_eq!(cert.path, Path::new("certs/local.pfx"));
        assert_eq!(cert.passphrase, "fixture");
        for url in [
            "https://mirror.invalid/public",
            "https://mirror.invalid",
            "https://mirror.invalid:444/artifacts",
            "https://mirror.invalid/elsewhere",
            "https://mirror.invalid.example/artifacts",
        ] {
            assert!(configured(&doc, &repo(url), &api_base(url).unwrap())
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn same_address_selects_only_the_pinned_alias_and_rejects_address_changes() {
        let url = "https://mirror.invalid/artifacts";
        let base = api_base(url).unwrap();
        let mut doc = json!({
            "repo_use":"one",
            "repo":{ "one":{"url":url}, "two":{"url":url}, "plain":{"url":url} },
            "certs":[{"repo":"one","cert":"one.pfx"}, {"repo":"two","cert":"two.pfx"}]
        });
        let one = selected(&doc, "one");
        let two = selected(&doc, "two");
        assert_eq!(
            configured(&doc, &one, &base).unwrap().unwrap().path,
            Path::new("one.pfx")
        );
        assert_eq!(
            configured(&doc, &two, &base).unwrap().unwrap().path,
            Path::new("two.pfx")
        );
        assert!(configured(&doc, &selected(&doc, "plain"), &base)
            .unwrap()
            .is_none());
        assert!(configured(&doc, &repo(url), &base).unwrap().is_none());
        doc["repo"]["two"]["url"] = json!("https://new-mirror.invalid/artifacts");
        assert!(matches!(configured(&doc, &two, &base), Err(e) if e.contains("地址已变化")));
        doc["repo"].as_object_mut().unwrap().remove("one");
        assert!(matches!(configured(&doc, &one, &base), Err(e) if e.contains("别名已变化")));
    }

    #[test]
    fn refuses_to_combine_a_new_certificate_with_stale_account_credentials() {
        let url = "https://mirror.invalid/artifacts";
        let doc = json!({
            "repo":{"one":{"url":url,"originalToken":"current"}},
            "certs":[{"repo":"one","cert":"one.pfx","passphrase":""}]
        });
        let mut selected = selected(&doc, "one");
        selected.original_token = Some("previous".into());
        let base = api_base(url).unwrap();
        assert!(matches!(configured(&doc, &selected, &base), Err(e) if e.contains("账号已变化")));
        selected.original_token = Some("current".into());
        assert!(configured(&doc, &selected, &base).unwrap().is_some());
    }

    #[tokio::test]
    #[ignore = "requires scripts/fixtures/pfx-mirror.py (ephemeral CA and loopback HTTPS)"]
    async fn loopback_mtls() {
        let root = std::path::PathBuf::from(std::env::var_os("ARMORY_PFX_QA_ROOT").unwrap());
        let origin = std::env::var("ARMORY_PFX_QA_ORIGIN").unwrap();
        let config = root.join(".armory/config.json");
        let doc = crate::config::read_at(&config).await.unwrap();
        let base = api_base(&origin).unwrap();
        assert_eq!(base.host_str(), Some("127.0.0.1"));
        assert_eq!(base.scheme(), "https");
        let ca =
            reqwest::Certificate::from_pem(&std::fs::read(root.join("ca.pem")).unwrap()).unwrap();
        let probe = base.join("config").unwrap();
        for (alias, subject) in [
            ("first", "Armory fixture first"),
            ("second", "Armory fixture second"),
        ] {
            let repo = selected(&doc, alias);
            let identity = identity_at(&config, &repo, &base).await.unwrap().unwrap();
            let client = builder(identity)
                .tls_certs_merge([ca.clone()])
                .build()
                .unwrap();
            for route in ["config", "blob/download"] {
                let response = client.get(base.join(route).unwrap()).send().await.unwrap();
                assert_eq!(response.status(), 200);
                assert_eq!(response.text().await.unwrap(), subject);
            }
        }
        assert!(identity_at(&config, &selected(&doc, "plain"), &base)
            .await
            .unwrap()
            .is_none());
        let anonymous = client_builder()
            .tls_backend_native()
            .no_proxy()
            .tls_certs_merge([ca])
            .build()
            .unwrap();
        assert!(anonymous.get(probe).send().await.is_err());
    }

    #[tokio::test]
    async fn reads_relative_to_armory_and_keeps_certificate_errors_private() {
        let home = tempfile::tempdir().unwrap();
        let config = crate::config::config_file_path(home.path());
        let dir = config.parent().unwrap();
        tokio::fs::create_dir_all(dir).await.unwrap();
        let url = "https://mirror.invalid/artifacts";
        let base = api_base(url).unwrap();
        let mut doc = json!({
            "repo":{"one":{"url":url}},
            "certs":[{"repo":"one","cert":"fixture-private.pfx","passphrase":"fixture"}]
        });
        let selected = selected(&doc, "one");
        tokio::fs::write(&config, doc.to_string()).await.unwrap();
        assert!(client_at(&config, &selected, &base)
            .await
            .unwrap()
            .is_none());
        tokio::fs::write(dir.join("fixture-private.pfx"), b"not a PFX file")
            .await
            .unwrap();
        assert_eq!(
            client_at(&config, &selected, &base).await.unwrap_err(),
            "无法打开镜像客户端证书，请检查 PFX 文件和口令"
        );
        doc["certs"][0]["passphrase"] = json!("fixture\0secret");
        tokio::fs::write(&config, doc.to_string()).await.unwrap();
        assert_eq!(
            client_at(&config, &selected, &base).await.unwrap_err(),
            "镜像客户端证书口令格式无效"
        );
        let other = repo("https://elsewhere.invalid/artifacts");
        let other_base = api_base(&other.url).unwrap();
        assert!(client_at(&config, &other, &other_base)
            .await
            .unwrap()
            .is_none());
    }
}
