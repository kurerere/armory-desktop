use super::{
    native::{self, BootstrapProfile, InstallReceipt, Work},
    tools::{self, Operation, Tool, ToolNeed},
    transaction::Failure,
    InstallPhase, Timing,
};
use crate::{
    approval::Approval,
    commands::{
        catalog,
        device::{telnet::Control, Connection},
        device_config::{Endpoint, Transport},
        download::payload::LocalSource,
        metadata::{valid_spec_component, Spec},
        ConfiguredRepo, DeviceTarget, InstallOptions,
    },
};
use serde_json::Value;
use std::sync::Arc;

pub(super) struct Request<'a> {
    pub endpoint: &'a Endpoint,
    pub device: &'a DeviceTarget,
    pub target: &'a str,
    pub repo: Option<&'a ConfiguredRepo>,
    pub repo_alias: Option<&'a str>,
    pub options: &'a InstallOptions,
    pub local: Option<Arc<LocalSource>>,
    pub configured_arch: Option<&'a str>,
    pub operation: Operation,
    pub approval: &'a Approval,
}

pub(super) enum Outcome {
    Continue {
        arch: Option<String>,
        endpoint: Endpoint,
    },
    Stop(InstallReceipt),
}

fn targets_tool(candidate: &str, target: &Spec<'_>) -> Result<bool, String> {
    let spec = Spec::parse(candidate)?;
    Ok((spec.namespace, spec.name) == (target.namespace, target.name))
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Ready,
    Install { spec: String, selected: bool },
}

fn action(
    operation: Operation,
    target: &Spec<'_>,
    candidate: &str,
    command: &str,
    need: ToolNeed,
) -> Result<Action, String> {
    let selected = targets_tool(candidate, target)?;
    match need {
        ToolNeed::TooOld { .. } if selected => Ok(Action::Ready),
        ToolNeed::TooOld { detected, minimum } => Err(format!(
            "SylixOS {command} {detected} 低于 {minimum}；请先升级 {candidate}"
        )),
        ToolNeed::Unavailable if selected && operation == Operation::Uninstall => Ok(Action::Ready),
        ToolNeed::Unavailable => Ok(Action::Install {
            spec: if selected {
                tools::format_spec(target, target.version.ok_or("所选工具必须指定精确版本")?)
            } else {
                candidate.to_owned()
            },
            selected,
        }),
    }
}

type Probe = Result<(), ToolNeed>;

async fn probe(endpoint: &Endpoint, tool: Tool, enforce_minimum: bool) -> Result<Probe, String> {
    let endpoint = endpoint.clone();
    tokio::task::spawn_blocking(move || {
        let Ok(mut control) = Control::connect(&endpoint) else {
            return Ok(Err(ToolNeed::Unavailable));
        };
        tools::probe(tool, enforce_minimum, |command| {
            control.read_tool_probe(command)
        })
    })
    .await
    .map_err(|_| "SylixOS 工具检查任务中断")?
}

async fn detect(endpoint: Endpoint) -> Result<(Endpoint, bool), String> {
    match endpoint.transport {
        Transport::Ssh => Ok((endpoint, false)),
        Transport::Ftp => Ok((endpoint, true)),
        Transport::Detect => tokio::task::spawn_blocking(move || {
            let connection = Connection::open(&endpoint)?;
            let transport = connection.transport(&endpoint);
            Ok((
                Endpoint {
                    transport,
                    ..endpoint
                },
                matches!(transport, Transport::Ftp),
            ))
        })
        .await
        .map_err(|_| "检测 SylixOS 传输任务中断")?,
    }
}

async fn online_version(repo: &ConfiguredRepo, raw: &str) -> Result<String, String> {
    let spec = Spec::parse(raw)?;
    let version = spec.version.ok_or("未指定组件版本")?;
    if semver::Version::parse(version).is_ok() {
        return Ok(raw.to_owned());
    }
    let route = format!(
        "packages/@{}/{}/versions/t/{version}",
        spec.namespace, spec.name
    );
    let response: Value = catalog::fetch(catalog::get(repo, &route, &[]).await?).await?;
    let exact = response["version"]
        .as_str()
        .filter(|v| semver::Version::parse(v).is_ok())
        .ok_or("镜像未返回工具的精确版本")?;
    Ok(tools::format_spec(&spec, exact))
}

async fn online_arches(repo: &ConfiguredRepo, raw: &str) -> Result<Vec<String>, String> {
    let spec = Spec::parse(raw)?;
    let version = spec.version.ok_or("未指定组件版本")?;
    let route = format!(
        "packages/@{}/{}/v/{version}/platforms",
        spec.namespace, spec.name
    );
    let platforms: std::collections::BTreeMap<String, Vec<String>> =
        catalog::fetch(catalog::get(repo, &route, &[]).await?).await?;
    Ok(platforms
        .into_iter()
        .find(|(p, _)| p.eq_ignore_ascii_case("SylixOS"))
        .map_or_else(Vec::new, |(_, list)| list))
}

fn validated_arches(raw: &str, mut candidates: Vec<String>) -> Result<Vec<String>, String> {
    let mut seen = std::collections::HashSet::new();
    candidates
        .retain(|arch| arch.len() <= 64 && valid_spec_component(arch) && seen.insert(arch.clone()));
    if candidates.is_empty() {
        return Err(format!("{raw} 未发布 SylixOS 架构"));
    }
    Ok(candidates)
}

async fn profile(
    endpoint: &Endpoint,
    requested_arch: Option<&str>,
    local: Option<&LocalSource>,
    repo: &ConfiguredRepo,
    raw: &str,
    request: &Request<'_>,
    phase: &mut (impl FnMut(InstallPhase) + Send),
) -> Result<Option<BootstrapProfile>, String> {
    let arch = if let Some(arch) = requested_arch
        .map(str::trim)
        .filter(|arch| !arch.is_empty())
    {
        if arch.len() > 64 || !valid_spec_component(arch) {
            return Err("指定的 SylixOS 架构无效".into());
        }
        arch.to_owned()
    } else {
        let candidates = match local {
            Some(source) => source.bootstrap_arches(),
            None => online_arches(repo, raw).await?,
        };
        let candidates = validated_arches(raw, candidates)?;
        phase(InstallPhase::Authorize);
        let Some(arch) = request
            .approval
            .choose_tool_architecture(&request.device.alias, raw, candidates)
            .await?
        else {
            return Ok(None);
        };
        arch
    };
    let found = if probe(endpoint, Tool::Uname, false).await?.is_ok() {
        let endpoint = endpoint.clone();
        Some(
            tokio::task::spawn_blocking(move || Connection::open(&endpoint)?.profile(&endpoint))
                .await
                .map_err(|_| "读取 SylixOS 系统信息任务中断")??,
        )
    } else {
        None
    };
    Ok(Some(BootstrapProfile {
        arch,
        release: found.map_or_else(String::new, |(_, _, release)| release),
    }))
}

fn interrupted(_: tokio::task::JoinError) -> Failure {
    Failure::Rejected("读取本地工具制品任务中断，未安装该工具".into())
}

pub(super) async fn run(
    request: Request<'_>,
    warnings: &mut Vec<String>,
    phase: &mut (impl FnMut(InstallPhase) + Send),
) -> Result<Outcome, Failure> {
    let endpoint = native::install_endpoint(request.endpoint.clone(), request.options)
        .map_err(Failure::Rejected)?;
    let (endpoint, ftp) = detect(endpoint).await.map_err(Failure::Rejected)?;
    if !ftp {
        return Ok(Outcome::Continue {
            arch: None,
            endpoint,
        });
    }
    let target = Spec::parse(request.target.trim()).map_err(Failure::Rejected)?;
    let config = if let (None, Some(repo)) = (&request.local, request.repo) {
        let timing = Timing::start();
        let config = tools::fetch_config(repo).await;
        timing.finish("fetch tool mirror config");
        Some(config.map_err(Failure::Rejected)?)
    } else {
        None
    };
    let mut applied_target = None;
    let mut arch = request
        .options
        .arch
        .as_deref()
        .or(request.configured_arch)
        .map(str::to_owned);
    for &tool in tools::required(request.operation) {
        let candidate = tools::configured_spec(tool, config.as_ref()).map_err(Failure::Rejected)?;
        let selected = targets_tool(&candidate, &target).map_err(Failure::Rejected)?;
        let timing = Timing::start();
        let result = probe(&endpoint, tool, !selected).await;
        timing.finish(tool.name());
        let Err(need) = result.map_err(Failure::Rejected)? else {
            continue;
        };
        let Action::Install { spec, selected } =
            action(request.operation, &target, &candidate, tool.name(), need)
                .map_err(Failure::Rejected)?
        else {
            continue;
        };
        if !selected {
            phase(InstallPhase::Authorize);
            let allowed = request
                .approval
                .confirm_tool(&request.device.alias, tool.name(), &spec)
                .await
                .map_err(Failure::Rejected)?;
            if !allowed {
                return Ok(Outcome::Stop(InstallReceipt::Cancelled));
            }
        }
        let repo = request.repo.ok_or_else(|| {
            Failure::Rejected(format!(
                "{tool_name} 不可用且没有配置工具镜像",
                tool_name = tool.name()
            ))
        })?;
        let local = if let Some(source) = request.local.clone() {
            let spec = spec.clone();
            tokio::task::spawn_blocking(move || source.bootstrap_source(&spec))
                .await
                .map_err(interrupted)?
                .map_err(Failure::Rejected)?
                .map(Arc::new)
        } else {
            None
        };
        let Some(profile) = profile(
            &endpoint,
            arch.as_deref(),
            local.as_deref(),
            repo,
            &spec,
            &request,
            phase,
        )
        .await
        .map_err(Failure::Rejected)?
        else {
            return Ok(Outcome::Stop(InstallReceipt::Cancelled));
        };
        arch = Some(profile.arch.clone());
        let exact = match &local {
            Some(source) => source.root_spec().to_owned(),
            None => online_version(repo, &spec)
                .await
                .map_err(Failure::Rejected)?,
        };
        let mut options = request.options.clone();
        if !selected {
            options.upgrade_from = None;
        }
        options.reinstall_same_version = true;
        let result = native::install_core(
            Work {
                device: request.device,
                target: &exact,
                endpoint: endpoint.clone(),
                options: &options,
                local,
                repo,
                repo_alias: request.repo_alias,
                bootstrap: Some(profile),
            },
            warnings,
            request.approval,
            &mut *phase,
        )
        .await?;
        let InstallReceipt::Applied(retained) = result else {
            return Ok(Outcome::Stop(result));
        };
        if selected {
            applied_target = Some(InstallReceipt::Applied(retained));
        } else {
            warnings.push(format!("已安装 SylixOS 工具 {exact}"));
        }
    }
    Ok(match applied_target {
        Some(result) => Outcome::Stop(result),
        None => Outcome::Continue { arch, endpoint },
    })
}

#[cfg(test)]
mod tests;
