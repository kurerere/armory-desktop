use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf};

pub(super) fn relative(raw: &str) -> Result<PathBuf, String> {
    if raw.starts_with(['/', '\\']) || raw.len() > 4096 {
        return Err("制品路径必须位于下载目录内".into());
    }
    let mut out = PathBuf::new();
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        if part == ".."
            || part.ends_with(['.', ' '])
            || part.len() > 255
            || part
                .chars()
                .any(|c| c.is_control() || "<>:\"|?*".contains(c))
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|n| {
                    matches!(
                        n,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            })
        {
            return Err("制品路径包含不安全或不兼容的文件名".into());
        }
        out.push(part);
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Tar,
    Zip,
}

pub(super) struct Blob {
    pub path: PathBuf,
    pub kind: Kind,
    pub name: Option<String>,
    pub digest: String,
    pub ticket: String,
}

pub(super) struct Layout {
    pub manifest: Value,
    pub checksums: Value,
    pub blobs: Vec<Blob>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    platform: String,
    architecture: String,
    base_dir: Option<String>,
    min_supported_version: Option<String>,
    blobs_info: Vec<Artifact>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    path: String,
    name: String,
    #[serde(default)]
    is_folder: bool,
    sha256: String,
    signed_code: String,
}

impl Layout {
    pub(super) fn from_package(pkg: &Value, pv: &Value) -> Result<Self, String> {
        let namespace = pkg["namespace"].as_str().ok_or("制品命名空间缺失")?;
        let name = pkg["name"].as_str().ok_or("制品名称缺失")?;
        let mut manifest = json!({"name":if namespace == "global" {name.to_owned()} else {format!("@{namespace}/{name}")},
            "version":pv["originalVersion"].as_str().filter(|s| !s.is_empty()).or(pv["version"].as_str()).ok_or("制品版本缺失")?});
        for (source, fields) in [
            (pkg, &["author", "description", "labels", "repository"][..]),
            (pv, &["license", "ignore", "installable"][..]),
        ] {
            for &key in fields {
                if !source[key].is_null() {
                    manifest[key] = source[key].clone();
                }
            }
        }
        if let Some(deps) = pv["dependencies"].as_array() {
            let mut encoded = Vec::with_capacity(deps.len());
            for dep in deps {
                let n = dep["name"].as_str().ok_or("依赖名称缺失")?;
                let ns = dep["namespace"].as_str().ok_or("依赖命名空间缺失")?;
                encoded.push(
                    json!({"name":if ns=="global" { n.to_owned() } else {format!("@{ns}/{n}")},
                    "version":dep["version"].as_str().ok_or("依赖版本缺失")?}),
                );
            }
            manifest["dependencies"] = encoded.into();
        }
        let releases =
            Vec::<Release>::deserialize(&pv["releases"]).map_err(|_| "发布文件清单无效")?;
        if releases.is_empty() {
            return Err("所选版本没有发布文件清单".into());
        }
        let mut platforms = Vec::new();
        let mut checksums = Vec::new();
        let mut blobs: Vec<Blob> = Vec::new();
        let mut names = HashMap::<String, usize>::new();
        let mut add = |b: Blob, label: Option<&str>| -> Result<(), String> {
            if (b.kind == Kind::File && b.path.as_os_str().is_empty())
                || b.ticket.is_empty()
                || b.digest.len() != 64
                || !b.digest.bytes().all(|c| c.is_ascii_hexdigit())
            {
                return Err("发布文件缺少路径、有效校验和或取件票据".into());
            }
            let key = b.path.to_string_lossy().to_lowercase();
            if matches!(key.as_str(), "armory.json" | "checksum.json") {
                return Err("制品文件与校验清单重名".into());
            }
            if let Some(&i) = names.get(&key) {
                let old = &blobs[i];
                if old.digest != b.digest || old.kind != b.kind || old.path != b.path {
                    return Err("发布文件的落盘路径冲突".into());
                }
                return Ok(());
            }
            if blobs.len() >= 100_000 {
                return Err("制品文件数量超过限制".into());
            }
            if let Some(n) = label {
                checksums.push(json!({"name":n,"checksum":format!("sha256:{}",b.digest)}));
            }
            names.insert(key, blobs.len());
            blobs.push(b);
            Ok(())
        };
        for release in releases {
            let base = relative(release.base_dir.as_deref().unwrap_or(""))?;
            let mut p = json!({"name":release.platform,"arch":release.architecture,
                "minSupportedVersion":release.min_supported_version.unwrap_or_default(),
                "files":release.blobs_info.iter().map(|b| &b.path).collect::<Vec<_>>()});
            if let Some(dir) = release.base_dir {
                p["baseDir"] = dir.into();
            }
            platforms.push(p);
            for b in release.blobs_info {
                let kind = if !b.is_folder {
                    Kind::File
                } else if b.name.ends_with(".tar") {
                    Kind::Tar
                } else if b.name.ends_with(".zip") {
                    Kind::Zip
                } else {
                    return Err("不支持的制品目录归档格式".into());
                };
                let path = base.join(relative(&b.path)?);
                add(
                    Blob {
                        path,
                        kind,
                        name: Some(b.name),
                        digest: b.sha256.to_ascii_lowercase(),
                        ticket: b.signed_code,
                    },
                    Some(&b.path),
                )?;
            }
        }
        manifest["platforms"] = platforms.into();
        let mut extra =
            |name: &str, hash: &Value, ticket: &Value, checksum: bool| -> Result<(), String> {
                add(
                    Blob {
                        path: relative(name)?,
                        kind: Kind::File,
                        name: Some(name.to_owned()),
                        digest: hash
                            .as_str()
                            .ok_or("附属文件缺少校验和")?
                            .to_ascii_lowercase(),
                        ticket: ticket.as_str().ok_or("附属文件缺少取件票据")?.into(),
                    },
                    checksum.then_some(name),
                )
            };
        if pv["readme"].as_str().is_some_and(|s| !s.is_empty()) {
            if let Some(ext) = pv["readmeType"].as_str() {
                if !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return Err("README 类型无效".into());
                }
                extra(
                    &format!("README.{ext}"),
                    &pv["readme"],
                    &pv["readmeSignedCode"],
                    true,
                )?;
            }
        }
        for item in pv["readmeAssets"].as_array().into_iter().flatten() {
            extra(
                item["local"].as_str().ok_or("README 附件路径缺失")?,
                &item["sha256"],
                &item["signedCode"],
                false,
            )?;
        }
        if pv["licenseFile"].as_str().is_some_and(|s| !s.is_empty()) {
            extra(
                "LICENSE",
                &pv["licenseFile"],
                &pv["licenseFileSignedCode"],
                true,
            )?;
        }
        Ok(Self {
            manifest,
            checksums: json!({"files":checksums}),
            blobs,
        })
    }
}
