use super::{
    device::Snapshot,
    metadata::{armory_arch, Capability, ReleaseCoordinates, Spec},
    ConfiguredRepo,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) mod dependency_range;
mod resolver;

fn name(ns: &str, n: &str) -> String {
    if ns == "global" {
        n.into()
    } else {
        format!("@{ns}/{n}")
    }
}

pub(super) struct Plan {
    pub already_installed: bool,
    pub dependencies: Vec<String>,
    pub decision_order: Vec<String>,
    pub resolved: BTreeMap<String, BTreeSet<String>>,
    pub online_releases: BTreeMap<String, ReleaseCoordinates>,
}

fn check_installable(pv: &Value) -> Result<(), String> {
    if Capability::deserialize(pv)
        .map_err(|_| "安装能力字段无效")?
        .installable
        != Some(true)
    {
        return Err("所选版本未明确允许安装".into());
    }
    Ok(())
}

pub(super) fn choose_online_release(
    pv: &Value,
    device: &Snapshot,
) -> Result<ReleaseCoordinates, String> {
    check_installable(pv)?;
    let release = pv["releases"]
        .as_array()
        .and_then(|releases| releases.first())
        .ok_or("镜像未返回适用的发布")?;
    let selected = ReleaseCoordinates::from_release(release)?;
    check_minimum(release, device)?;
    Ok(selected)
}

pub(super) fn choose_release<'a>(pv: &'a Value, device: &Snapshot) -> Result<&'a Value, String> {
    check_installable(pv)?;
    let available = pv["releases"].as_array().ok_or("缺少发布平台清单")?;
    let arch = armory_arch(&device.arch);
    for (platform, arch) in [
        (device.platform.as_str(), arch.as_str()),
        (&device.platform, "noarch"),
        ("Generic", "noarch"),
    ] {
        let mut matching = available.iter().filter(|v| {
            v["platform"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case(platform))
                && v["architecture"]
                    .as_str()
                    .is_some_and(|a| a.eq_ignore_ascii_case(arch))
        });
        if let Some(found) = matching.next() {
            if matching.next().is_some() {
                return Err("所选设备匹配多个同名发布，无法确定目标".into());
            }
            check_minimum(found, device)?;
            return Ok(found);
        }
    }
    Err(format!(
        "该版本不支持 {} / {}",
        device.platform, device.arch
    ))
}

fn check_minimum(release: &Value, device: &Snapshot) -> Result<(), String> {
    let Some(min) = release["minSupportedVersion"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let expression = min
        .split_once(char::is_whitespace)
        .filter(|(label, _)| label.eq_ignore_ascii_case(&device.platform))
        .map_or(min, |(_, range)| range.trim());
    if !expression
        .as_bytes()
        .first()
        .is_some_and(|c| c.is_ascii_digit() || b"vVxX*<>=~^".contains(c))
    {
        return Err("无法解释制品的系统版本要求".into());
    }
    let minimum;
    let expression = if dependency_range::version(expression).is_some() {
        minimum = format!(">={expression}");
        &minimum
    } else {
        expression
    };
    let range =
        dependency_range::Range::parse(expression, false).ok_or("无法解释制品的系统版本要求")?;
    let system = dependency_range::version(&device.release).ok_or("无法核对设备系统版本")?;
    if !range.satisfies(&system) {
        return Err(format!("设备系统版本不满足要求：{min}"));
    }
    Ok(())
}

pub(super) async fn plan(
    repo: &ConfiguredRepo,
    raw: &str,
    device: &Snapshot,
) -> Result<Plan, String> {
    plan_with_root(repo, raw, device, None).await
}

pub(super) async fn plan_with_root(
    repo: &ConfiguredRepo,
    raw: &str,
    device: &Snapshot,
    root_release: Option<Value>,
) -> Result<Plan, String> {
    let spec = Spec::parse(raw)?;
    spec.version.ok_or("预检需要精确版本")?;
    let release = match root_release {
        Some(pkg) => pkg,
        None => spec.release_for_device(repo, device).await?,
    };
    resolver::build(repo, &spec, device, &release).await
}

pub(super) async fn check_dependency_release(
    repo: &ConfiguredRepo,
    raw: &str,
    device: &Snapshot,
) -> Result<ReleaseCoordinates, String> {
    let spec = Spec::parse(raw)?;
    let release = spec.release_for_device(repo, device).await?;
    choose_online_release(spec.exact(&release)?, device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "requires an explicitly selected configured device, mirror and two exact releases"]
    async fn live_read_only_pair() {
        let device = std::env::var("ARMORY_QA_DEVICE").unwrap();
        let alias = std::env::var("ARMORY_QA_MIRROR").unwrap();
        let spec = std::env::var("ARMORY_QA_COMPATIBLE").unwrap();
        let other = std::env::var("ARMORY_QA_INCOMPATIBLE").unwrap();
        let mirrors = crate::commands::ConfiguredRepositories::load()
            .await
            .unwrap();
        let repo = mirrors.select(Some(&alias)).unwrap();
        let snapshot = crate::commands::device::snapshot(&device).await.unwrap();
        println!(
            "System: {} / {}, release={:?}",
            snapshot.platform, snapshot.arch, snapshot.release
        );
        let plan_ok = plan(repo, &spec, &snapshot).await.unwrap();
        let fail = plan(repo, &other, &snapshot)
            .await
            .err()
            .expect("accepted incompatible release");
        assert!(fail.contains("不支持"), "{fail}");
        println!(
            "Readonly {} / {}; installed={}, dependencies={}, other={fail}",
            snapshot.platform,
            snapshot.arch,
            plan_ok.already_installed,
            plan_ok.dependencies.len()
        );
    }

    #[test]
    fn system_version_comparators_must_all_hold_within_each_npm_alternative() {
        let mut device = Snapshot {
            platform: "Linux".into(),
            arch: "x86-64".into(),
            release: "3.5.0".into(),
            installed: vec![],
        };
        let mut version =
            json!({"installable":true,"releases":[{"platform":"Linux", "architecture":"x86-64"}]});
        for (constraint, accepted) in [
            (">=3 <2", false),
            (">=3 <2 || 3.4 - 3.6", true),
            (">=3 garbage", false),
            (">=3 <4", true),
            ("v3.4.0", true),
            ("v3.6.0", false),
        ] {
            version["releases"][0]["minSupportedVersion"] = json!(constraint);
            let result = choose_release(&version, &device);
            let status = match &result {
                Ok(_) => "compatible",
                Err(reason) if reason.starts_with("设备系统版本不满足") => "incompatible",
                Err(_) => "unverifiable",
            };
            assert_eq!(result.is_ok(), accepted, "{constraint}");
            println!(
                "ARMORY_SYSTEM_VERSION {}",
                json!({"constraint": constraint, "status": status})
            );
        }
        version["releases"][0]["minSupportedVersion"] = json!(">=3");
        device.release.clear();
        assert!(choose_release(&version, &device).is_err());
    }

    #[test]
    fn exact_release_checks_platform_and_compatibility() {
        let device = Snapshot {
            platform: "SylixOS".into(),
            arch: "ARM64_GENERIC".into(),
            release: "3.9.0".into(),
            installed: vec![],
        };
        let mut release = json!({"installable":true,"releases":[
            {"platform":"Generic","architecture":"noarch","minSupportedVersion":">=3.7 <4"},
            {"platform":"SylixOS","architecture":"arm64-generic","minSupportedVersion":"SylixOS 3.5.2"},
        ]});
        assert_eq!(
            choose_release(&release, &device).unwrap()["platform"],
            "SylixOS"
        );
        release["releases"][1]["minSupportedVersion"] = json!(">=4");
        assert!(choose_release(&release, &device)
            .unwrap_err()
            .contains("系统版本"));
        release["releases"] = json!([{"platform":"Linux","architecture":"arm64-generic"}]);
        assert!(choose_release(&release, &device)
            .unwrap_err()
            .contains("不支持"));
    }
}
