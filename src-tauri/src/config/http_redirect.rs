use super::{change_at, mirror_base, public_settings, read_at};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use url::Url;

pub(super) const KEY: &str = "httpRedirectGrants";
const MAX_GRANTS: usize = 128;
const MAX_ADDRESS_BYTES: usize = 2048;
const INVALID: &str = "HTTP 取件授权配置无效";

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct HttpRedirectGrant {
    mirror: String,
    destination: String,
}

impl HttpRedirectGrant {
    pub(crate) fn for_redirect(mirror: &str, destination: &Url) -> Result<Self, String> {
        let mut mirror = mirror_base(mirror)?;
        if mirror.scheme() != "http"
            || destination.scheme() != "http"
            || destination.host().is_none()
            || destination.password().is_some()
            || !destination.username().is_empty()
            || destination.fragment().is_some()
            || mirror.host() == destination.host()
        {
            return Err("此跳转不适用 HTTP 取件授权".into());
        }
        let mirror = if mirror.path() == "/" {
            mirror.origin().ascii_serialization()
        } else {
            if !mirror.path().ends_with('/') {
                mirror.path_segments_mut().map_err(|_| INVALID)?.push("");
            }
            mirror.to_string()
        };
        Ok(Self {
            mirror,
            destination: destination.origin().ascii_serialization(),
        })
    }

    pub(crate) fn mirror(&self) -> &str {
        &self.mirror
    }

    pub(crate) fn destination(&self) -> &str {
        &self.destination
    }

    fn validate(&self) -> Result<(), String> {
        if self.mirror.len() <= MAX_ADDRESS_BYTES
            && self.destination.len() <= MAX_ADDRESS_BYTES
            && Url::parse(&self.destination)
                .ok()
                .and_then(|destination| Self::for_redirect(&self.mirror, &destination).ok())
                .as_ref()
                == Some(self)
        {
            return Ok(());
        }
        Err(INVALID.into())
    }
}

pub(super) fn grants(doc: &Value) -> Result<Vec<HttpRedirectGrant>, String> {
    let Some(value) = doc.get(KEY) else {
        return Ok(Vec::new());
    };
    let grants = value
        .as_array()
        .filter(|list| list.len() <= MAX_GRANTS)
        .ok_or(INVALID)?;
    grants
        .iter()
        .map(|item| {
            let grant = HttpRedirectGrant::deserialize(item).map_err(|_| INVALID)?;
            grant.validate()?;
            Ok(grant)
        })
        .collect()
}

pub(crate) async fn has_http_redirect_grant_at(
    path: &Path,
    grant: &HttpRedirectGrant,
) -> Result<bool, String> {
    Ok(grants(&read_at(path).await?)?.contains(grant))
}

pub(crate) async fn remember_http_redirect_grant_at(
    path: &Path,
    grant: &HttpRedirectGrant,
) -> Result<(), String> {
    grant.validate()?;
    change_at(path, |doc| {
        let saved = grants(doc)?;
        if !saved.contains(grant) {
            if saved.len() == MAX_GRANTS {
                return Err("已达到 HTTP 取件授权数量上限".into());
            }
            if doc.get(KEY).is_none() {
                doc[KEY] = json!([]);
            }
            doc[KEY].as_array_mut().ok_or(INVALID)?.push(json!(grant));
        }
        Ok(())
    })
    .await
}

pub(crate) async fn revoke_http_redirect_grant_at(
    path: &Path,
    grant: &HttpRedirectGrant,
) -> Result<Value, String> {
    grant.validate()?;
    change_at(path, |doc| {
        grants(doc)?;
        if let Some(saved) = doc.get_mut(KEY).and_then(Value::as_array_mut) {
            saved.retain(|item| {
                item["mirror"].as_str() != Some(grant.mirror())
                    || item["destination"].as_str() != Some(grant.destination())
            });
        }
        public_settings(doc)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(mirror: &str, destination: &str) -> HttpRedirectGrant {
        HttpRedirectGrant::for_redirect(mirror, &Url::parse(destination).unwrap()).unwrap()
    }

    #[test]
    fn canonical_pair_preserves_exact_mount_scheme_and_ports() {
        let rule = grant(
            "HTTP://MIRROR.test:80/api/../armory",
            "http://STORE.test:80/get?ticket=private",
        );
        assert_eq!(rule.mirror(), "http://mirror.test/armory/");
        assert_eq!(rule.destination(), "http://store.test");
        assert_eq!(
            rule,
            grant("http://mirror.test/armory/", "http://store.test/next")
        );
        for (mirror, destination) in [
            ("http://mirror.test/armory//", "http://store.test"),
            ("http://mirror.test/Armory", "http://store.test"),
            ("http://mirror.test:81/armory", "http://store.test"),
            ("http://mirror.test/armory", "http://store.test:81"),
            ("http://other.test/armory", "http://store.test"),
            ("http://mirror.test/armory", "http://other.test"),
        ] {
            assert_ne!(rule, grant(mirror, destination));
        }
        for url in [
            "https://mirror.test/armory",
            "http://user@mirror.test",
            "http://mirror.test/?ticket=private",
        ] {
            assert!(
                HttpRedirectGrant::for_redirect(url, &Url::parse(rule.destination()).unwrap())
                    .is_err()
            );
        }
        for url in [
            "https://store.test",
            "http://user@store.test",
            "http://store.test/#frag",
            "http://mirror.test:99",
        ] {
            assert!(
                HttpRedirectGrant::for_redirect(rule.mirror(), &Url::parse(url).unwrap()).is_err()
            );
        }
    }

    #[tokio::test]
    async fn config_changes_serialize_and_revoke_preserves_unrelated_data() {
        let home = tempfile::tempdir().unwrap();
        let path = super::super::config_file_path(home.path());
        let removed = grant("http://mirror.test/one", "http://store.test");
        let added = grant("http://mirror.test/two", "http://store.test");
        let retained =
            json!({"mirror":"http://other.test","destination":"http://store.test","future":true});
        change_at(&path, |doc| {
            doc["future"] = json!({"nested":true});
            doc[KEY] = json!([removed, retained]);
            Ok(())
        })
        .await
        .unwrap();
        let (revoked, added_result, settings) = tokio::join!(
            revoke_http_redirect_grant_at(&path, &removed),
            remember_http_redirect_grant_at(&path, &added),
            change_at(&path, |doc| super::super::update_settings(
                doc,
                &[("silentMode".into(), "true".into())]
            )),
        );
        assert!(!revoked.unwrap().to_string().contains("future"));
        added_result.unwrap();
        settings.unwrap();
        assert!(!has_http_redirect_grant_at(&path, &removed).await.unwrap());
        assert!(has_http_redirect_grant_at(&path, &added).await.unwrap());
        let doc = read_at(&path).await.unwrap();
        assert_eq!(doc["future"]["nested"], true);
        assert_eq!(doc["silentMode"], true);
        assert_eq!(doc[KEY], json!([retained, added]));
        assert_eq!(
            public_settings(&doc).unwrap()["config"][KEY],
            json!([
                {"mirror":"http://other.test","destination":"http://store.test"}, added
            ])
        );
    }

    #[tokio::test]
    async fn malformed_rule_lists_neither_apply_nor_get_replaced() {
        let home = tempfile::tempdir().unwrap();
        let path = super::super::config_file_path(home.path());
        let valid = grant("http://mirror.test", "http://store.test");
        for value in [
            json!(null),
            json!([valid, {"mirror":"http://mirror.test","destination":"http://store.test/?signed=private"}]),
            json!([valid, {"mirror":"http://user:fixture-secret@mirror.test","destination":"http://store.test"}]),
            json!(std::iter::repeat_with(|| json!(valid))
                .take(MAX_GRANTS + 1)
                .collect::<Vec<_>>()),
        ] {
            change_at(&path, |doc| {
                doc[KEY] = value;
                Ok(())
            })
            .await
            .unwrap();
            let before = tokio::fs::read(&path).await.unwrap();
            assert!(has_http_redirect_grant_at(&path, &valid).await.is_err());
            assert!(remember_http_redirect_grant_at(&path, &valid)
                .await
                .is_err());
            assert!(revoke_http_redirect_grant_at(&path, &valid).await.is_err());
            assert!(public_settings(&read_at(&path).await.unwrap()).is_err());
            assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
        }
    }
}
