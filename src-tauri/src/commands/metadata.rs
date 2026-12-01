use super::{catalog, device::Snapshot, ConfiguredRepo};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Spec<'a> {
    pub namespace: &'a str,
    pub name: &'a str,
    pub version: Option<&'a str>,
}

pub(super) fn valid_spec_component(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 256
        && !matches!(part, "." | "..")
        && !part.starts_with('-')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

pub(super) fn armory_arch(raw: &str) -> String {
    raw.to_ascii_lowercase().replacen('_', "-", 1)
}

pub(super) struct ReleaseCoordinates {
    platform: String,
    arch: String,
}

impl ReleaseCoordinates {
    pub(super) fn from_release(release: &Value) -> Result<Self, String> {
        let field = |name| {
            release[name]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| "镜像返回的发布缺少平台或架构".to_owned())
        };
        Ok(Self {
            platform: field("platform")?,
            arch: field("architecture")?,
        })
    }

    pub(super) fn matches(&self, release: &Value) -> bool {
        release_matches(release, &self.platform, &self.arch)
    }
}

fn release_matches(release: &Value, platform: &str, arch: &str) -> bool {
    release["platform"]
        .as_str()
        .is_some_and(|p| p.eq_ignore_ascii_case(platform))
        && release["architecture"]
            .as_str()
            .is_some_and(|a| a.eq_ignore_ascii_case(arch))
}

fn advertised_release(
    platform: &str,
    arch: &str,
    platforms: &BTreeMap<String, Vec<String>>,
) -> Result<Option<(String, String)>, String> {
    for (platform, arch) in [
        (platform, arch),
        (platform, "noarch"),
        ("Generic", "noarch"),
    ] {
        let mut found = platforms
            .iter()
            .filter(|(p, _)| p.eq_ignore_ascii_case(platform));
        if let Some((actual_platform, arches)) = found.next() {
            if found.next().is_some() {
                return Err("镜像发布清单含歧义的平台名称".into());
            }
            if let Some(actual_arch) = arches.iter().find(|a| a.eq_ignore_ascii_case(arch)) {
                return Ok(Some((actual_platform.clone(), actual_arch.clone())));
            }
        }
    }
    Ok(None)
}

impl<'a> Spec<'a> {
    pub(super) fn parse(raw: &'a str) -> Result<Self, String> {
        let (namespace, rest) = match raw.strip_prefix('@') {
            Some(scoped) => scoped.split_once('/').ok_or("无效的制品命名空间")?,
            None => ("global", raw),
        };
        let (name, version) = rest
            .split_once('@')
            .map_or((rest, None), |(n, v)| (n, Some(v)));
        for part in [Some(namespace), Some(name), version].into_iter().flatten() {
            if !valid_spec_component(part) {
                return Err("无效的制品标识".into());
            }
        }
        Ok(Self {
            namespace,
            name,
            version,
        })
    }

    fn query(&self) -> Vec<(&str, &str)> {
        let mut query = vec![("namespace", self.namespace), ("name", self.name)];
        if let Some(v) = self.version {
            query.push(("version", v));
        }
        query
    }

    fn check_package(&self, pkg: &Value) -> Result<(), String> {
        if pkg["name"] != self.name || pkg["namespace"] != self.namespace {
            return Err("镜像返回的制品与所选制品不一致".into());
        }
        Ok(())
    }

    pub(super) fn exact<'v>(&self, pkg: &'v Value) -> Result<&'v Value, String> {
        self.check_package(pkg)?;
        let wanted = self.version.ok_or("请选择精确版本")?;
        let versions = pkg["versions"].as_array().ok_or("镜像未返回版本清单")?;
        match versions.as_slice() {
            [v] if v["version"] == wanted => Ok(v),
            _ => Err("镜像返回的版本与所选版本不一致".into()),
        }
    }

    pub(super) async fn release(
        &self,
        repo: &ConfiguredRepo,
        download: bool,
    ) -> Result<Value, String> {
        let route = if download {
            "package"
        } else {
            "package/version/release/info"
        };
        let pkg: Value = catalog::fetch(catalog::get(repo, route, &self.query()).await?).await?;
        self.exact(&pkg)?;
        Ok(pkg)
    }

    pub(super) async fn latest_installable(
        namespace: &str,
        name: &str,
        repo: &ConfiguredRepo,
    ) -> Result<Option<String>, String> {
        use catalog::ReleaseLookup;
        if !valid_spec_component(namespace) || !valid_spec_component(name) {
            return Err("无效的制品标识".into());
        }
        let spec = Spec {
            namespace,
            name,
            version: Some("latest"),
        };
        let mut query = spec.query();
        let route = "package/version/release/info";
        let request = catalog::get(repo, route, &query).await?;
        let mut lookup = catalog::lookup_release(request).await?;
        if matches!(lookup, ReleaseLookup::MissingArchitecture) {
            query.push(("arch", "noarch"));
            lookup = catalog::lookup_release(catalog::get(repo, route, &query).await?).await?;
        }
        let pkg = match lookup {
            ReleaseLookup::MissingPackage => return Ok(None),
            ReleaseLookup::MissingArchitecture => return Err("latest 版本没有可用发布".into()),
            ReleaseLookup::Published(pkg) => pkg,
        };
        spec.check_package(&pkg)?;
        let versions = pkg["versions"].as_array().ok_or("镜像未返回版本清单")?;
        let [v] = versions.as_slice() else {
            return Err("镜像未返回唯一的 latest 版本".into());
        };
        let flag = &v["installable"];
        match flag.as_bool().or_else(|| match flag.as_u64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        }) {
            Some(true) => {}
            Some(false) => return Err("latest 版本不可安装".into()),
            None => return Err("镜像未返回 latest 版本的安装能力".into()),
        }
        let published = v["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|release| ReleaseCoordinates::from_release(release).is_ok());
        if !published {
            return Err("latest 版本没有可用发布".into());
        }
        v["version"]
            .as_str()
            .filter(|version| {
                valid_spec_component(version) && semver::Version::parse(version).is_ok()
            })
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| "镜像未返回 latest 的精确版本".into())
    }

    pub(super) async fn download_release(
        &self,
        repo: &ConfiguredRepo,
        selected: &ReleaseCoordinates,
    ) -> Result<Value, String> {
        let mut query = self.query();
        query.extend([
            ("platform", selected.platform.as_str()),
            ("arch", selected.arch.as_str()),
        ]);
        let pkg: Value = catalog::fetch(catalog::get(repo, "package", &query).await?).await?;
        self.exact(&pkg)?;
        Ok(pkg)
    }

    pub(super) async fn release_for_device(
        &self,
        repo: &ConfiguredRepo,
        device: &Snapshot,
    ) -> Result<Value, String> {
        let version = self.version.ok_or("发布查询需要精确版本")?;
        let arch = armory_arch(&device.arch);
        let mut selected = (device.platform.clone(), arch.clone());
        let mut queried = BTreeSet::new();
        loop {
            if !queried.insert((
                selected.0.to_ascii_lowercase(),
                selected.1.to_ascii_lowercase(),
            )) {
                return Err("镜像发布清单与发布查询结果不一致".into());
            }
            let mut params = self.query();
            params.extend([
                ("platform", selected.0.as_str()),
                ("arch", selected.1.as_str()),
            ]);
            let request = catalog::get(repo, "package/version/release/info", &params).await?;
            if let Some(mut pkg) = catalog::release_info(request).await? {
                self.exact(&pkg)?;
                if queried.len() > 1 {
                    let releases = pkg["versions"][0]["releases"]
                        .as_array_mut()
                        .ok_or("缺少发布平台清单")?;
                    releases.retain(|release| release_matches(release, &selected.0, &selected.1));
                    if releases.is_empty() {
                        return Err("镜像未返回选中的回退发布".into());
                    }
                }
                return Ok(pkg);
            }
            let route = format!(
                "packages/@{}/{}/v/{version}/platforms",
                self.namespace, self.name
            );
            let advertised: BTreeMap<String, Vec<String>> =
                catalog::fetch(catalog::get(repo, &route, &[]).await?).await?;
            selected = advertised_release(&device.platform, &arch, &advertised)?
                .ok_or_else(|| format!("该版本不支持 {} / {}", device.platform, device.arch))?;
        }
    }

    pub(super) async fn info(&self, repo: &ConfiguredRepo) -> Result<Value, String> {
        let data: Value =
            catalog::fetch(catalog::get(repo, "package/info", &self.query()).await?).await?;
        let pkg = &data["pkg"];
        self.check_package(pkg)?;
        let v = if let Some(wanted) = self.version {
            if data["pv"]["version"] != wanted {
                return Err("镜像返回的版本与所选版本不一致".into());
            }
            &data["pv"]
        } else {
            &pkg["versions"][0]
        };
        let tags: Vec<_> = v["packageTags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["tag"].as_str())
            .collect();
        Ok(
            json!({"package":{"namespace":self.namespace,"name":self.name,"version":v["version"].as_str(),
            "description":pkg["description"].as_str(),"tags":tags}}),
        )
    }
}

#[derive(Deserialize)]
pub(super) struct Capability {
    #[serde(default, deserialize_with = "catalog::installability")]
    pub installable: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn latest_installable_checks_the_tag_and_retries_only_a_missing_architecture() {
        use crate::commands::catalog::tests::{mirror, ok};
        let missing = r#"{"status":10021}"#;
        let release = json!({
            "namespace":"qa", "name":"kit",
            "versions":[{"version":"2.0.0-rc.1", "installable":1, "releases":[{"platform":"Generic","architecture":"noarch"}]}]
        });
        let (url, requests) = mirror(vec![
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{missing}",
                missing.len()
            ),
            ok(release),
        ]);
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        assert_eq!(
            Spec::latest_installable("qa", "kit", &repo).await.unwrap(),
            Some("2.0.0-rc.1".into())
        );
        let requests = requests.join().unwrap();
        let route = "GET /v1/package/version/release/info?namespace=qa&name=kit&version=latest";
        assert!(requests[0].starts_with(&format!("{route} HTTP/")));
        assert!(requests[1].starts_with(&format!("{route}&arch=noarch HTTP/")));
    }

    #[tokio::test]
    async fn latest_absence_requires_an_explicit_missing_package_response() {
        use crate::commands::catalog::tests::mirror;
        let bodies = [
            r#"{"status":-1,"msg":"Package not Exist: @qa/kit"}"#,
            r#"{"status":-1,"msg":"denied"}"#,
            r#"{"status":10021}"#,
            r#"{"status":10021}"#,
        ];
        let (url, requests) = mirror(
            bodies
                .iter()
                .map(|body| {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                })
                .collect(),
        );
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        assert_eq!(
            Spec::latest_installable("qa", "kit", &repo).await.unwrap(),
            None
        );
        assert!(Spec::latest_installable("qa", "kit", &repo).await.is_err());
        assert!(Spec::latest_installable("qa", "kit", &repo).await.is_err());
        assert_eq!(requests.join().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn latest_installable_rejects_mismatched_ambiguous_or_unusable_releases() {
        use crate::commands::catalog::tests::{mirror, ok};
        let version = json!({"version":"1.0.0","installable":true,"releases":[{"platform":"Generic","architecture":"noarch"}]});
        let mut invalid = Vec::new();
        for (namespace, name, versions) in [
            ("other", "kit", json!([version])),
            ("qa", "kitten", json!([version])),
            ("qa", "kit", json!([])),
            ("qa", "kit", json!([version, version])),
        ] {
            invalid.push(json!({"namespace":namespace,"name":name,"versions":versions}));
        }
        for (field, value) in [
            ("installable", Value::Null),
            ("installable", json!(false)),
            ("installable", json!("false")),
            ("releases", json!([])),
            ("releases", json!([{}])),
            ("version", json!("1")),
        ] {
            let mut v = version.clone();
            v[field] = value;
            invalid.push(json!({"namespace":"qa","name":"kit","versions":[v]}));
        }
        let count = invalid.len();
        let (url, requests) = mirror(invalid.into_iter().map(ok).collect());
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        for _ in 0..count {
            assert!(Spec::latest_installable("qa", "kit", &repo).await.is_err());
        }
        assert_eq!(requests.join().unwrap().len(), count);
    }

    #[tokio::test]
    async fn package_detail_uses_requested_version_and_rejects_another_release() {
        use crate::commands::catalog::tests::{mirror, ok};
        let pkg = json!({"namespace":"qa","name":"kit","description":"Native kit","versions":[]});
        let (url, requests) = mirror(vec![
            ok(json!({"pkg":pkg,"pv":{"version":"1.2.0","packageTags":[{"tag":"stable"}]}})),
            ok(json!({"pkg":pkg,"pv":null})),
            ok(json!({"pkg":pkg,"pv":{"version":"1.2.1"}})),
            ok(json!({"pkg":pkg,"pv":null})),
        ]);
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        let exact = Spec::parse("@qa/kit@1.2.0").unwrap();
        let info = exact.info(&repo).await.unwrap();
        assert_eq!(info["package"]["tags"], json!(["stable"]));
        assert_eq!(info["package"]["description"], "Native kit");
        assert!(exact.info(&repo).await.is_err());
        assert!(exact.info(&repo).await.is_err());
        assert!(
            Spec::parse("@qa/kit").unwrap().info(&repo).await.unwrap()["package"]["version"]
                .is_null()
        );
        let req = requests.join().unwrap();
        assert!(req[0].starts_with("GET /v1/package/info?namespace=qa&name=kit&version=1.2.0 "));
    }

    fn release_fixture_device() -> Snapshot {
        Snapshot {
            platform: "SylixOS".into(),
            arch: "ARM64_GENERIC_V8".into(),
            release: "3.6.5".into(),
            installed: vec![],
        }
    }

    #[tokio::test]
    async fn release_fallback_request_is_scoped_and_clips_the_returned_release() {
        use crate::commands::catalog::tests::{mirror, ok};
        let miss = r#"{"status":10021}"#;
        let missing = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{miss}",
            miss.len()
        );
        let (url, requests) = mirror(vec![
            missing,
            ok(json!({"sylixos":["noarch"], "Generic":["noarch"]})),
            ok(
                json!({"namespace":"qa","name":"tool","versions":[{"version":"1.0.0", "installable":true,
                "releases":[{"platform":"SylixOS","architecture":"arm64-generic_v8"}, {"platform":"SylixOS","architecture":"noarch"}]}]}),
            ),
        ]);
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        let spec = Spec::parse("@qa/tool@1.0.0").unwrap();
        let pkg = spec
            .release_for_device(&repo, &release_fixture_device())
            .await
            .unwrap();
        assert_eq!(
            spec.exact(&pkg).unwrap()["releases"],
            json!([{"platform":"SylixOS","architecture":"noarch"}])
        );
        let requests = requests.join().unwrap();
        assert!(requests[0].starts_with("GET /v1/package/version/release/info?namespace=qa&name=tool&version=1.0.0&platform=SylixOS&arch=arm64-generic_v8 "));
        assert!(requests[1].starts_with("GET /v1/packages/@qa/tool/v/1.0.0/platforms "));
        assert!(requests[2].starts_with("GET /v1/package/version/release/info?namespace=qa&name=tool&version=1.0.0&platform=sylixos&arch=noarch "));
    }

    #[tokio::test]
    async fn http_error_or_mismatched_identity_does_not_trigger_release_fallback() {
        use crate::commands::catalog::tests::{mirror, ok};
        let wrong = ok(json!({"namespace":"wrong","name":"tool","versions":[{"version":"1.0.0"}]}));
        let not_http_success = "HTTP/1.1 403 Forbidden\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"status\":10021}".into();
        for (response, expected) in [(wrong, "与所选制品不一致"), (not_http_success, "HTTP 403")]
        {
            let (url, requests) = mirror(vec![response]);
            let repo = ConfiguredRepo {
                alias: None,
                url,
                token: None,
                original_token: None,
            };
            let error = Spec::parse("@qa/tool@1.0.0")
                .unwrap()
                .release_for_device(&repo, &release_fixture_device())
                .await
                .unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert_eq!(requests.join().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    #[ignore = "requires an external loopback mirror fixture"]
    async fn live_release_selection_fixture() {
        let url = std::env::var("ARMORY_QA_RELEASE_MIRROR").unwrap();
        let base = api_base_for_fixture(&url);
        assert_eq!(base.host_str(), Some("127.0.0.1"));
        assert_eq!(base.scheme(), "http");
        let repo = ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        };
        for (name, platform, arch) in [
            ("exact", "SylixOS", "ARM64_GENERIC_V8"),
            ("platform-noarch", "SylixOS", "ARM64_GENERIC_V8"),
            ("generic-noarch", "SylixOS", "ARM64_GENERIC_V8"),
            ("alias-arm64", "SylixOS", "ARM64_GENERIC"),
            ("alias-priority", "SylixOS", "ARM64_GENERIC"),
            ("alias-aarch64", "SylixOS", "AARCH64"),
            ("duplicate-arm64", "SylixOS", "ARM64"),
            ("platform-alias", "sylixos", "ARM64_GENERIC"),
        ] {
            let device = Snapshot {
                platform: platform.into(),
                arch: arch.into(),
                ..release_fixture_device()
            };
            let raw = format!("@qa/{name}@1.0.0");
            let spec = Spec::parse(&raw).unwrap();
            let pkg = spec.release_for_device(&repo, &device).await.unwrap();
            let selected = crate::commands::preflight::choose_online_release(
                spec.exact(&pkg).unwrap(),
                &device,
            )
            .unwrap();
            let downloaded = spec.download_release(&repo, &selected).await.unwrap();
            let release = &spec.exact(&downloaded).unwrap()["releases"][0];
            assert!(selected.matches(release));
            println!(
                "ARMORY_RELEASE_RESULT {}",
                json!([
                    name,
                    release["platform"],
                    release["architecture"],
                    release["minSupportedVersion"]
                ])
            );
        }
    }

    fn api_base_for_fixture(url: &str) -> url::Url {
        let parsed = catalog::api_base(url).unwrap();
        assert!(parsed.port().is_some_and(|port| port > 1024));
        parsed
    }

    #[test]
    fn installability_matches_javascript_boolean_semantics() {
        for (value, expected) in [
            (json!({"installable": true}), Some(true)),
            (json!({"installable": false}), Some(false)),
            (json!({"installable": "false"}), Some(true)),
            (json!({"installable": "yes"}), Some(true)),
            (json!({"installable": ""}), Some(false)),
            (json!({"installable": null}), Some(false)),
            (json!({"installable": 0}), Some(false)),
            (json!({"installable": 2}), Some(true)),
            (json!({"installable": []}), Some(true)),
            (json!({}), None),
        ] {
            let cap: Capability = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(cap.installable, expected, "{value}");
        }
    }

    #[test]
    fn exact_release_never_accepts_another_packages_or_another_versions_installability() {
        let spec = Spec::parse("@tools/board@1.2.0").unwrap();
        for (ns, name, versions, ok) in [
            ("tools", "board", vec!["1.2.0"], true),
            ("other", "board", vec!["1.2.0"], false),
            ("tools", "other", vec!["1.2.0"], false),
            ("tools", "board", vec!["1.2.1"], false),
            ("tools", "board", vec!["1.2.0", "1.2.1"], false),
            ("tools", "board", vec![], false),
        ] {
            let versions: Vec<_> = versions
                .iter()
                .map(|v| json!({"version":v,"installable":true}))
                .collect();
            let pkg = json!({"namespace":ns,"name":name,"versions":versions});
            assert_eq!(spec.exact(&pkg).is_ok(), ok);
        }
    }
}
