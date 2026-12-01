use super::{
    apply::{self, ApplyApproval, Install, InstallItem},
    ownership::Record,
    transaction::Failure,
    InstallPhase,
};
use crate::approval::Approval;
use crate::commands::device_config::selected_endpoint;
use crate::commands::{
    device, device_config, download, metadata::Spec, preflight, ConfiguredRepositories,
    InstallOptions, InstalledPackage, PackageTarget,
};
use std::{collections::BTreeSet, sync::Arc};

fn write_on_device(
    endpoint: &device_config::Endpoint,
    expected: &BTreeSet<String>,
    install: Install<'_>,
    approval: &Approval,
    device: &str,
    force: bool,
    bootstrap: bool,
) -> Result<Vec<String>, Failure> {
    let package = install
        .0
        .last()
        .map(|item| item.record.spec())
        .unwrap_or_default();
    apply::execute_on(endpoint, expected, install, bootstrap, |request| {
        tokio::runtime::Handle::current().block_on(async {
            match request {
                ApplyApproval::RegistryMismatch(records) => {
                    approval
                        .confirm_record_mismatch(device.to_owned(), package.clone(), records)
                        .await
                }
                ApplyApproval::Overwrite(_) if force => Ok(()),
                ApplyApproval::Overwrite(paths) => {
                    approval
                        .confirm_overwrite(device.to_owned(), package.clone(), paths)
                        .await
                }
            }
        })
    })
}

pub(super) fn interrupted_write(_: tokio::task::JoinError) -> Failure {
    Failure::Unconfirmed("设备写入任务中断，请检查设备安装记录".into())
}

pub(super) enum InstallReceipt {
    AlreadyInstalled,
    Applied(Vec<String>),
    Cancelled,
}

pub(super) async fn install(
    package: &PackageTarget,
    device: &crate::commands::DeviceTarget,
    options: &InstallOptions,
    local: Option<Arc<download::payload::LocalSource>>,
    warnings: &mut Vec<String>,
    approval: &Approval,
    mut phase: impl FnMut(InstallPhase) + Send,
) -> Result<InstallReceipt, Failure> {
    let doc = crate::config::load().await.map_err(Failure::Rejected)?;
    let mirrors: ConfiguredRepositories = serde_json::from_value(doc.clone())
        .map_err(|_| Failure::Rejected("镜像配置无效".into()))?;
    if local.is_none() {
        mirrors.verify(package).map_err(Failure::Rejected)?;
    }
    let repo = mirrors
        .select(local.is_none().then_some(package.repo_alias.as_str()))
        .map_err(Failure::Rejected)?;
    let endpoint = selected_endpoint(&doc, device).map_err(Failure::Rejected)?;
    let repo_alias = local.is_none().then_some(package.repo_alias.as_str());
    phase(InstallPhase::ReadInventory);
    let (arch, endpoint) = match super::bootstrap::run(
        super::bootstrap::Request {
            endpoint: &endpoint,
            device,
            target: &package.spec,
            repo: Some(repo),
            repo_alias,
            options,
            local: local.clone(),
            configured_arch: doc["remote"][&device.alias]["arch"].as_str(),
            operation: super::tools::Operation::Install,
            approval,
        },
        warnings,
        &mut phase,
    )
    .await?
    {
        super::bootstrap::Outcome::Stop(result) => return Ok(result),
        super::bootstrap::Outcome::Continue { arch, endpoint } => (arch, endpoint),
    };
    let selected = arch.map(|arch| InstallOptions {
        arch: Some(arch),
        ..options.clone()
    });
    let options = selected.as_ref().unwrap_or(options);
    install_core(
        Work {
            device,
            target: &package.spec,
            endpoint,
            options,
            local,
            repo,
            repo_alias,
            bootstrap: None,
        },
        warnings,
        approval,
        phase,
    )
    .await
}

pub(super) struct BootstrapProfile {
    pub arch: String,
    pub release: String,
}

pub(super) struct Work<'a> {
    pub device: &'a crate::commands::DeviceTarget,
    pub target: &'a str,
    pub endpoint: device_config::Endpoint,
    pub options: &'a InstallOptions,
    pub local: Option<Arc<download::payload::LocalSource>>,
    pub repo: &'a crate::commands::ConfiguredRepo,
    pub repo_alias: Option<&'a str>,
    pub bootstrap: Option<BootstrapProfile>,
}

fn verify_upgrade_from(
    from: &str,
    target: &str,
    installed: &[InstalledPackage],
) -> Result<(), String> {
    let old = Spec::parse(from)?;
    let next = Spec::parse(target)?;
    let exact =
        |v: Option<&str>| semver::Version::parse(v.unwrap_or("")).map_err(|_| "升级需要精确版本");
    if (old.namespace, old.name) != (next.namespace, next.name)
        || !exact(old.version)?
            .cmp_precedence(&exact(next.version)?)
            .is_lt()
    {
        return Err("升级目标必须是同一软件包的较新版本".into());
    }
    let mut matches = installed
        .iter()
        .filter(|p| p.namespace == old.namespace && p.name == old.name);
    if matches.next().map(|p| p.version.as_str()) != old.version || matches.next().is_some() {
        return Err("已安装版本与所选版本不一致或存在多个版本，请刷新设备清单".into());
    }
    Ok(())
}

pub(super) async fn install_core(
    Work {
        device,
        target,
        endpoint,
        options,
        local,
        repo,
        repo_alias,
        bootstrap,
    }: Work<'_>,
    warnings: &mut Vec<String>,
    approval: &Approval,
    mut phase: impl FnMut(InstallPhase),
) -> Result<InstallReceipt, Failure> {
    let res = if let Some(profile) = bootstrap.as_ref() {
        let endpoint = install_endpoint(endpoint, options).map_err(Failure::Rejected)?;
        let arch = profile.arch.clone();
        let release = profile.release.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = device::Connection::open(&endpoint)?;
            let transport = conn.transport(&endpoint);
            if !matches!(transport, device_config::Transport::Ftp { .. }) {
                return Err("工具引导必须使用已确认的 SylixOS 设备".into());
            }
            let snapshot = device::Snapshot {
                platform: "SylixOS".into(),
                arch,
                release,
                installed: conn.inventory()?,
            };
            Ok((endpoint, transport, snapshot))
        })
        .await
        .map_err(|_| Failure::Rejected("读取工具引导设备清单任务中断".into()))?
    } else {
        install_snapshot(endpoint, options, SnapshotIntent::Install).await
    };
    let (mut endpoint, transport, snapshot) = res.map_err(Failure::Rejected)?;
    if let Some(from) = options.upgrade_from.as_deref() {
        verify_upgrade_from(from, target, &snapshot.installed).map_err(Failure::Rejected)?;
    }
    let _ =
        device_config::remember_profile(&device.alias, &snapshot.platform, &snapshot.arch).await;
    phase(InstallPhase::Dependencies);
    if !(options.force || options.reinstall_same_version)
        && snapshot.installed.iter().any(|p| p.spec() == target)
    {
        if let Some(local) = local.clone() {
            let snapshot = snapshot.clone();
            tokio::task::spawn_blocking(move || local.check_root(&snapshot))
                .await
                .map_err(|_| Failure::Rejected("检查本地制品任务中断".into()))?
                .map_err(Failure::Rejected)?;
        } else {
            let spec = Spec::parse(target).map_err(Failure::Rejected)?;
            let release = spec
                .release_for_device(repo, &snapshot)
                .await
                .map_err(Failure::Rejected)?;
            preflight::choose_online_release(
                spec.exact(&release).map_err(Failure::Rejected)?,
                &snapshot,
            )
            .map_err(Failure::Rejected)?;
        }
        return Ok(InstallReceipt::AlreadyInstalled);
    }
    let local_plan = if let Some(local) = local.clone() {
        let snapshot = snapshot.clone();
        Some(
            tokio::task::spawn_blocking(move || local.plan(&snapshot))
                .await
                .map_err(|_| Failure::Rejected("检查本地制品任务中断".into()))?
                .map_err(Failure::Rejected)?,
        )
    } else {
        None
    };
    let expected: BTreeSet<_> = snapshot
        .installed
        .iter()
        .map(InstalledPackage::spec)
        .collect();
    let mut choices = super::upgrade::Choices {
        repo,
        device: &device.alias,
        snapshot: &snapshot,
        approval,
        force: options.force || options.force_upgrade,
        confirm_dependencies: !options.force,
        warnings,
    };
    let awaiting = || phase(InstallPhase::Authorize);
    let plan = if let Some(plan) = local_plan {
        choices.plan_local(target, plan, awaiting).await
    } else {
        choices.plan(target, awaiting).await
    };
    let Some(mut plan) = plan.map_err(Failure::Rejected)? else {
        return Ok(InstallReceipt::Cancelled);
    };
    let ids = plan
        .dependencies
        .into_iter()
        .chain(std::iter::once(target.to_owned()))
        .collect::<Vec<_>>();
    let mut items = Vec::with_capacity(ids.len());
    for raw in ids {
        let resolved = plan
            .resolved
            .remove(&raw)
            .ok_or_else(|| Failure::Rejected("安装计划缺少精确依赖记录".into()))?;
        phase(InstallPhase::Download);
        let request = approval.for_package(&raw, Some(&device.alias));
        let payload_options = download::payload::InstallPayloadOptions {
            skip_unpack: options.skip_unpack,
            ignore_scripts: options.ignore_scripts,
        };
        let (payload, original_version) = if let Some(local) = local.clone() {
            let snapshot = snapshot.clone();
            let raw = raw.clone();
            tokio::task::spawn_blocking(move || local.prepare(&raw, &snapshot, payload_options))
                .await
                .map_err(|_| Failure::Rejected("读取本地制品任务中断".into()))?
        } else {
            let selected = plan
                .online_releases
                .remove(&raw)
                .ok_or_else(|| Failure::Rejected("安装计划缺少发布平台和架构".into()))?;
            download::payload::prepare_for_install(
                repo,
                &raw,
                &selected,
                Some(request),
                payload_options,
            )
            .await
        }
        .map_err(Failure::Rejected)?;
        phase(InstallPhase::Collect);
        let source = local
            .is_none()
            .then(|| repo.url.trim_end_matches('/').to_owned());
        let item = tokio::task::spawn_blocking(move || {
            let mut record = Record::from_install_payload(&raw, &payload, original_version)
                .map_err(Failure::Rejected)?;
            record.repository_url = source;
            record.resolved_dependencies = Some(resolved);
            Ok::<_, Failure>(InstallItem { record, payload })
        })
        .await
        .map_err(|_| Failure::Rejected("核对安装文件任务中断，未写入设备".into()))??;
        items.push(item);
    }
    let latest = crate::config::load().await.map_err(Failure::Rejected)?;
    let same_endpoint = selected_endpoint(&latest, device)
        .and_then(|e| install_endpoint(e, options))
        .is_ok_and(|e| e == endpoint);
    let latest_mirrors: ConfiguredRepositories =
        serde_json::from_value(latest).map_err(|_| Failure::Rejected("镜像配置已变化".into()))?;
    if !same_endpoint || latest_mirrors.select(repo_alias).ok() != Some(repo) {
        return Err(Failure::Rejected(
            "下载期间设备或镜像配置已变化，未写入设备".into(),
        ));
    }
    endpoint.transport = transport;
    let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let approval = approval.clone();
    let alias = device.alias.clone();
    let force = options.force;
    let bootstrap = bootstrap.is_some();
    let job = tokio::task::spawn_blocking(move || {
        write_on_device(
            &endpoint,
            &expected,
            Install(items, &|p| {
                let _ = events.send(p);
            }),
            &approval,
            &alias,
            force,
            bootstrap,
        )
    });
    while let Some(p) = rx.recv().await {
        phase(p);
    }
    job.await
        .map_err(interrupted_write)?
        .map(InstallReceipt::Applied)
}

pub(super) fn install_endpoint(
    mut endpoint: device_config::Endpoint,
    options: &InstallOptions,
) -> Result<device_config::Endpoint, String> {
    if let Some(value) = options.platform.as_deref() {
        endpoint.transport = match value.trim().to_ascii_lowercase().as_str() {
            "sylixos" => device_config::Transport::Ftp,
            "linux" | "gnu/linux" => device_config::Transport::Ssh,
            _ => return Err("不支持指定的平台，原生安装支持 Linux 和 SylixOS".into()),
        };
    }
    Ok(endpoint)
}

#[derive(Clone, Copy)]
pub(super) enum SnapshotIntent {
    Inspect,
    Install,
}

pub(super) async fn install_snapshot(
    endpoint: device_config::Endpoint,
    options: &InstallOptions,
    intent: SnapshotIntent,
) -> Result<
    (
        device_config::Endpoint,
        device_config::Transport,
        device::Snapshot,
    ),
    String,
> {
    let endpoint = install_endpoint(endpoint, options)?;
    let arch = options.arch.clone().map(|raw| raw.trim().to_owned());
    if arch.as_ref().is_some_and(|arch| {
        arch.is_empty()
            || arch.len() > 64
            || !arch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
    }) {
        return Err("指定的架构无效".into());
    }
    tokio::task::spawn_blocking(move || {
        let mut conn = device::Connection::open_for_packages(&endpoint)?;
        let mut snapshot = device::Snapshot::from_connection(&mut conn, &endpoint)?;
        if matches!(intent, SnapshotIntent::Install) {
            verify_linux_install_tools(&conn)?;
        }
        if let Some(arch) = arch {
            snapshot.arch = arch;
        }
        let transport = conn.transport(&endpoint);
        Ok((endpoint, transport, snapshot))
    })
    .await
    .map_err(|_| "读取设备状态任务中断")?
}

pub(super) fn verify_linux_install_tools(connection: &device::Connection) -> Result<(), String> {
    if let device::Connection::Linux(ssh, io) = connection {
        if !io.has_tar(ssh)? {
            return Err("Linux 设备缺少安装必需的 tar，未开始安装".into());
        }
    }
    Ok(())
}

pub(super) fn message(reason: Failure) -> String {
    match reason {
        Failure::Rejected(msg) => msg,
        Failure::Unconfirmed(msg) => format!("设备状态待核实：{msg}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upgrade_requires_the_selected_installed_version() {
        let installed = |v: &str| InstalledPackage {
            namespace: "qa".into(),
            name: "tool".into(),
            version: v.into(),
            description: None,
        };
        let check = |to, list: &[InstalledPackage]| verify_upgrade_from("@qa/tool@1.2.0", to, list);
        assert!(check("@qa/tool@1.10.0", &[installed("1.2.0")]).is_ok());
        assert!(check("@qa/tool@1.10.0", &[]).is_err());
        assert!(check("@qa/tool@1.10.0", &[installed("1.3.0")]).is_err());
        assert!(check("@qa/tool@1.10.0", &[installed("1.2.0"), installed("1.3.0")]).is_err());
        assert!(check("@qa/tool@1.1.0", &[installed("1.2.0")]).is_err());
        assert!(check("@qa/tool@1.2.0+build", &[installed("1.2.0")]).is_err());
        assert!(check("@another/tool@1.10.0", &[installed("1.2.0")]).is_err());
    }

    #[test]
    fn uninstall_phase_wire_names() {
        use super::super::UninstallPhase::*;
        assert_eq!(
            serde_json::to_value([
                ReadInventory,
                CheckScript,
                CheckDependents,
                Prepare,
                Remove,
                RemoveRegistration,
                RegistrationEntries {
                    completed: 2,
                    total: 3
                },
                Flush
            ])
            .unwrap(),
            json!(["read_inventory", "check_script", "check_dependents", "prepare", "remove",
                "remove_registration", {"registration_entries": {"completed": 2, "total": 3}}, "flush"])
        );
    }

    #[test]
    fn a_device_alias_is_not_authority_to_connect_to_its_replacement() {
        let doc = json!({"remote":{"board":{"url":"remote://qa:eA==@replacement.test","platform":"Linux"}}});
        let selected = crate::commands::DeviceTarget {
            alias: "board".into(),
            url: "remote://qa:***@old.test".into(),
        };
        assert!(selected_endpoint(&doc, &selected).is_err());
        let current = crate::commands::DeviceTarget {
            url: device_config::list(&doc).unwrap()[0].url.clone(),
            ..selected
        };
        assert_eq!(
            selected_endpoint(&doc, &current).unwrap().host,
            "replacement.test"
        );
    }
}
