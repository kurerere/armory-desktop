use crate::commands::{catalog, metadata::Spec, ConfiguredRepo};
use semver::Version;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Install,
    Uninstall,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Uname,
    Flock,
    Tar,
}

impl Tool {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Uname => "uname",
            Self::Flock => "flock",
            Self::Tar => "tar",
        }
    }

    fn probes(self) -> [&'static str; 2] {
        match self {
            Self::Uname => ["uname -v", "uname --version"],
            Self::Flock => ["flock -v", "flock --version"],
            Self::Tar => ["tar -v", "tar --version"],
        }
    }

    fn package(self) -> (&'static str, &'static str) {
        match self {
            Self::Uname => ("unamePackageName", "@sylixos-middleware/uname"),
            Self::Flock => ("flockPackageName", "@sylixos-middleware/flock"),
            Self::Tar => ("tarPackageName", "@sylixos-middleware/libarchive"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ToolNeed {
    Unavailable,
    TooOld { detected: String, minimum: String },
}

pub(super) async fn fetch_config(repo: &ConfiguredRepo) -> Result<Value, String> {
    let config: Value = catalog::mirror_config(repo)
        .await
        .map_err(|reason| format!("无法读取 SylixOS 工具镜像配置：{reason}"))?;
    if !config["ecmpBaseURL"]
        .as_str()
        .is_some_and(|url| !url.trim().is_empty())
    {
        return Err("SylixOS 工具镜像配置缺少有效的 ecmpBaseURL".into());
    }
    Ok(config)
}

pub(super) fn required(operation: Operation) -> &'static [Tool] {
    match operation {
        Operation::Install => &[Tool::Uname, Tool::Flock, Tool::Tar],
        Operation::Uninstall => &[Tool::Flock],
    }
}

pub(super) fn configured_spec(tool: Tool, config: Option<&Value>) -> Result<String, String> {
    let (key, fallback) = tool.package();
    let raw = match config {
        Some(config) => config[key]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("镜像配置未提供 {} 制品（{key}）", tool.name()))?,
        None => fallback,
    };
    let pkg = Spec::parse(raw).map_err(|_| format!("镜像配置 {key} 的制品标识无效"))?;
    Ok(format_spec(&pkg, "latest"))
}

pub(super) fn format_spec(pkg: &Spec<'_>, version: &str) -> String {
    if pkg.namespace == "global" {
        format!("{}@{version}", pkg.name)
    } else {
        format!("@{}/{}@{version}", pkg.namespace, pkg.name)
    }
}

pub(super) fn available(
    tool: Tool,
    mut read: impl FnMut(&'static str) -> Result<(i32, Vec<String>), String>,
) -> bool {
    for command in tool.probes() {
        let Ok((status, output)) = read(command) else {
            continue;
        };
        if status == 0 && output.iter().any(|row| !row.trim().is_empty()) {
            return true;
        }
    }
    false
}

pub(super) fn probe(
    tool: Tool,
    enforce_minimum: bool,
    mut read: impl FnMut(&'static str) -> Result<(i32, Vec<String>), String>,
) -> Result<Result<(), ToolNeed>, String> {
    if !available(tool, &mut read) {
        return Ok(Err(ToolNeed::Unavailable));
    }
    if tool != Tool::Tar || !enforce_minimum {
        return Ok(Ok(()));
    }
    let (status, output) = read("tar --version")?;
    let detected = (status == 0)
        .then(|| tar_version(&output))
        .flatten()
        .ok_or("无法从 tar --version 核验 SylixOS tar 版本")?;
    let minimum = Version::new(3, 7, 7);
    if detected.cmp_precedence(&minimum).is_lt() {
        return Ok(Err(ToolNeed::TooOld {
            detected: detected.to_string(),
            minimum: minimum.to_string(),
        }));
    }
    Ok(Ok(()))
}

fn tar_version(output: &[String]) -> Option<Version> {
    let banner = output.iter().find(|row| !row.trim().is_empty())?;
    let token = banner
        .split_ascii_whitespace()
        .map(|word| word.strip_prefix('v').unwrap_or(word))
        .find(|word| {
            word.as_bytes().first().is_some_and(u8::is_ascii_digit) && word.contains('.')
        })?;
    Version::parse(token).ok()
}

#[cfg(test)]
mod tests;
