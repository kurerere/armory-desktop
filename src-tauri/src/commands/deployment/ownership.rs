use super::super::{
    download::payload::Payload,
    metadata::{valid_spec_component, Spec},
    InstalledPackage,
};
use super::fingerprint::{self, Fingerprint};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    pub namespace: String,
    pub name: String,
    pub version: String,
    pub scripts: BTreeMap<String, String>,
    pub files: Vec<String>,
    #[serde(
        default,
        rename = "originalVersion",
        skip_serializing_if = "Option::is_none"
    )]
    pub original_version: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fingerprints: BTreeMap<String, Fingerprint>,
    #[serde(
        default,
        rename = "repositoryUrl",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository_url: Option<String>,
    #[serde(
        default,
        rename = "resolvedDependencies",
        skip_serializing_if = "Option::is_none"
    )]
    pub resolved_dependencies: Option<BTreeSet<String>>,
    #[serde(skip)]
    pub mismatched_identity: Option<ManifestIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ManifestIdentity {
    pub namespace: String,
    pub name: String,
    pub version: String,
}

impl ManifestIdentity {
    pub(super) fn spec(&self) -> String {
        spec_text(&self.namespace, &self.name, &self.version)
    }
}

fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "._-+@ =,".contains(c))
}

pub(super) fn managed_file(path: &str) -> Result<(), String> {
    let relative = path
        .strip_prefix('/')
        .ok_or("制品记录的设备文件不是绝对路径")?;
    if relative.is_empty()
        || relative.len() > 4096
        || !relative.split('/').all(valid_component)
        || ["dev", "proc", "sys", "run", "tmp", "var/lib/amr"]
            .iter()
            .any(|d| relative == *d || relative.starts_with(&format!("{d}/")))
    {
        return Err("制品记录含不可管理的设备路径".into());
    }
    Ok(())
}

fn spec_text(namespace: &str, name: &str, version: &str) -> String {
    if namespace == "global" {
        format!("{name}@{version}")
    } else {
        format!("@{namespace}/{name}@{version}")
    }
}

impl Record {
    pub(super) fn spec(&self) -> String {
        spec_text(&self.namespace, &self.name, &self.version)
    }

    pub(super) fn dir(&self) -> String {
        format!(
            "/var/lib/amr/@{}/{}@{}",
            self.namespace, self.name, self.version
        )
    }

    pub(super) fn read(package: &InstalledPackage, bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 8 * 1024 * 1024 {
            return Err("设备安装记录过大".into());
        }
        let mut r: Self = serde_json::from_slice(bytes).map_err(|_| "无法解释设备安装记录")?;
        r.mismatched_identity = if (r.namespace.as_str(), r.name.as_str(), r.version.as_str())
            != (
                package.namespace.as_str(),
                package.name.as_str(),
                package.version.as_str(),
            ) {
            let declared = ManifestIdentity {
                namespace: r.namespace.clone(),
                name: r.name.clone(),
                version: r.version.clone(),
            };
            if ![&declared.namespace, &declared.name, &declared.version]
                .into_iter()
                .all(|part| valid_spec_component(part))
                || semver::Version::parse(&declared.version).is_err()
            {
                return Err("安装记录的制品身份无效".into());
            }
            r.namespace = package.namespace.clone();
            r.name = package.name.clone();
            r.version = package.version.clone();
            Some(declared)
        } else {
            None
        };
        if r.resolved_dependencies.iter().flatten().any(|raw| {
            !Spec::parse(raw).is_ok_and(|s| {
                s.version.is_some_and(|v| {
                    semver::Version::parse(v).is_ok()
                        && spec_text(s.namespace, s.name, v) == *raw
                        && *raw != r.spec()
                })
            })
        }) {
            return Err("安装记录含无效的直接依赖".into());
        }
        let mut unique = BTreeSet::new();
        for path in &r.files {
            managed_file(path)?;
            if !unique.insert(path) {
                return Err("安装记录重复声明了同一文件".into());
            }
        }
        if r.fingerprints.keys().any(|path| !unique.contains(path)) {
            return Err("安装记录含未声明路径的指纹".into());
        }
        let root = r.dir();
        for (key, path) in &r.scripts {
            if !matches!(
                key.as_str(),
                "preinst" | "postinst" | "prerm" | "postrm" | "uninst"
            ) || *path != format!("{root}/{key}.sh")
            {
                return Err("安装记录的脚本不属于该版本".into());
            }
        }
        Ok(r)
    }

    #[cfg(test)]
    pub(super) fn from_payload(raw: &str, p: &Payload) -> Result<Self, String> {
        Self::from_install_payload(raw, p, None)
    }

    pub(super) fn from_install_payload(
        raw: &str,
        p: &Payload,
        original_version: Option<String>,
    ) -> Result<Self, String> {
        let spec = Spec::parse(raw)?;
        let version = spec.version.ok_or("安装需要精确版本")?;
        let mut r = Self {
            namespace: spec.namespace.to_owned(),
            name: spec.name.to_owned(),
            version: version.into(),
            original_version: original_version.filter(|v| !v.is_empty() && v != version),
            files: vec![],
            fingerprints: fingerprint::from_payload(p)?,
            scripts: BTreeMap::new(),
            repository_url: None,
            resolved_dependencies: None,
            mismatched_identity: None,
        };
        for path in &p.files {
            let abs = format!("/{path}");
            managed_file(&abs)?;
            r.files.push(abs);
        }
        let root = r.dir();
        for script in &p.scripts {
            let kind = script.strip_suffix(".sh").ok_or("未知的安装脚本类型")?;
            r.scripts
                .insert(kind.to_owned(), format!("{root}/{script}"));
        }
        r.scripts
            .insert("uninst".into(), format!("{root}/uninst.sh"));
        Ok(r)
    }

    pub(super) fn registry_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        #[derive(Serialize)]
        struct Document<'a> {
            namespace: &'a str,
            name: &'a str,
            version: &'a str,
            scripts: &'a BTreeMap<String, String>,
            files: &'a [String],
            #[serde(rename = "originalVersion", skip_serializing_if = "Option::is_none")]
            original_version: Option<&'a str>,
        }
        let document = Document {
            namespace: &self.namespace,
            name: &self.name,
            version: &self.version,
            scripts: &self.scripts,
            files: &self.files,
            original_version: self.original_version.as_deref(),
        };
        let mut bytes = Vec::new();
        let format = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        document.serialize(&mut serde_json::Serializer::with_formatter(
            &mut bytes, format,
        ))?;
        Ok(bytes)
    }

    pub(super) fn uninstall_script(&self) -> String {
        self.files
            .iter()
            .map(|file| format!("rm -f \"{file}\""))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use serde_json::json;

    #[test]
    fn registry_bytes_write_only_the_registry_document() {
        let record: Record = serde_json::from_value(json!({
            "namespace": "qa", "name": "tool", "version": "1.0.0",
            "scripts": {"uninst": "/var/lib/amr/@qa/tool@1.0.0/uninst.sh", "preinst": "/var/lib/amr/@qa/tool@1.0.0/preinst.sh"},
            "files": ["/lib/工具", "/bin/tool"], "originalVersion": "v1.0.0",
            "fingerprints": {"/lib/工具": {"type": "file", "sha256": "ab".repeat(32), "size": 3, "mode": 420}},
            "repositoryUrl": "https://mirror.invalid/artifacts", "resolvedDependencies": ["@qa/runtime@1.0.0"]
        })).unwrap();
        let expected = r#"{
    "namespace": "qa",
    "name": "tool",
    "version": "1.0.0",
    "scripts": {
        "preinst": "/var/lib/amr/@qa/tool@1.0.0/preinst.sh",
        "uninst": "/var/lib/amr/@qa/tool@1.0.0/uninst.sh"
    },
    "files": [
        "/lib/工具",
        "/bin/tool"
    ],
    "originalVersion": "v1.0.0"
}"#;
        assert_eq!(record.registry_bytes().unwrap(), expected.as_bytes());
        let read: Record = serde_json::from_slice(&record.registry_bytes().unwrap()).unwrap();
        assert_eq!(read.files, record.files);
        assert_eq!(read.scripts, record.scripts);
        assert_eq!(read.original_version, record.original_version);
        assert!(read.fingerprints.is_empty());
        assert_eq!(
            record.uninstall_script(),
            "rm -f \"/lib/工具\"\nrm -f \"/bin/tool\""
        );
    }

    #[test]
    fn retained_archive_is_owned_and_original_version_is_display_metadata() {
        let archive = tempfile::NamedTempFile::new().unwrap();
        let mut tar = tar::Builder::new(GzEncoder::new(
            archive.reopen().unwrap(),
            Compression::fast(),
        ));
        let body = b"opaque";
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(body.len() as u64);
        tar.append_data(&mut header, "kit.tgz", body.as_slice())
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        let payload = Payload {
            archive,
            files: vec!["kit.tgz".into()],
            scripts: vec![],
            registry: vec![],
            directories: vec![],
        };
        for original in [None, Some(""), Some("1.0.0"), Some("v1.0")] {
            let record = Record::from_install_payload(
                "@qa/kit@1.0.0",
                &payload,
                original.map(str::to_owned),
            )
            .unwrap();
            assert_eq!(record.dir(), "/var/lib/amr/@qa/kit@1.0.0");
            assert_eq!(record.files, ["/kit.tgz"]);
            assert!(record.fingerprints.contains_key("/kit.tgz"));
            assert_eq!(record.uninstall_script().trim_end(), "rm -f \"/kit.tgz\"");
            assert_eq!(record.scripts.len(), 1);
            assert_eq!(
                record.scripts["uninst"],
                "/var/lib/amr/@qa/kit@1.0.0/uninst.sh"
            );
            let json = serde_json::to_value(record).unwrap();
            assert_eq!(
                json.get("originalVersion").and_then(|v| v.as_str()),
                original.filter(|v| *v == "v1.0")
            );
        }
        assert!(managed_file("/NOTICE").is_ok());
        assert!(managed_file("/tmp/x").is_err());
        assert!(managed_file("relative").is_err());
    }

    #[test]
    fn registry_files_and_scripts_must_be_managed_paths() {
        let package = InstalledPackage {
            namespace: "qa".into(),
            name: "a".into(),
            version: "1.0.0".into(),
            description: None,
        };
        let mut doc =
            json!({"namespace":"qa","name":"a","version":"1.0.0","files":["/bin/a"],"scripts":{}});
        let parse = |v: &serde_json::Value| Record::read(&package, &serde_json::to_vec(v).unwrap());
        parse(&doc).unwrap();
        doc["files"] = json!(["/var/lib/amr/@other/b@1.0.0/amr.json"]);
        assert!(parse(&doc).is_err());
        doc["files"] = json!([]);
        doc["scripts"] = json!({"postrm":"/bin/other.sh"});
        assert!(parse(&doc).is_err());
    }

    #[test]
    fn mismatched_identity_is_normalized_to_the_registry_directory() {
        let package = InstalledPackage {
            namespace: "qa".into(),
            name: "a".into(),
            version: "1.0.0".into(),
            description: None,
        };
        let mut doc = json!({
            "namespace":"qa",
            "name":"copied",
            "version":"9.9.9",
            "files":["/lib/a"],
            "scripts":{"uninst":"/var/lib/amr/@qa/a@1.0.0/uninst.sh"},
            "originalVersion":"1.0.0+20250106"
        });
        let read = Record::read(&package, &serde_json::to_vec(&doc).unwrap()).unwrap();
        assert_eq!(read.spec(), "@qa/a@1.0.0");
        assert_eq!(read.original_version.as_deref(), Some("1.0.0+20250106"));
        assert_eq!(read.files, ["/lib/a"]);
        assert_eq!(
            read.mismatched_identity
                .as_ref()
                .map(ManifestIdentity::spec),
            Some("@qa/copied@9.9.9".into())
        );
        let mut other = read.clone();
        other.mismatched_identity = Some(ManifestIdentity {
            namespace: "qa".into(),
            name: "other".into(),
            version: "9.9.9".into(),
        });
        assert_ne!(read, other);
        doc["scripts"] = json!({"uninst":"/var/lib/amr/@qa/copied@9.9.9/uninst.sh"});
        assert_eq!(
            Record::read(&package, &serde_json::to_vec(&doc).unwrap()).unwrap_err(),
            "安装记录的脚本不属于该版本"
        );
        doc["scripts"] = json!({"uninst":"/var/lib/amr/@qa/a@1.0.0/uninst.sh"});
        for (key, value) in [
            ("name", json!("a".repeat(300))),
            ("name", json!("bad/name")),
            ("version", json!("not-a-version")),
        ] {
            let original = doc[key].clone();
            doc[key] = value;
            assert_eq!(
                Record::read(&package, &serde_json::to_vec(&doc).unwrap()).unwrap_err(),
                "安装记录的制品身份无效"
            );
            doc[key] = original;
        }
    }
}
