use super::*;
use std::{
    io::Write,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};
use tauri::ipc::Channel;
mod apply;
mod archive;
mod bootstrap;
mod file_plan;
mod fingerprint;
mod hooks;
mod lease;
#[cfg(test)]
mod linux_qa;
pub(super) mod native;
mod ownership;
pub(super) mod removal;
mod store;
mod tools;
mod transaction;
mod upgrade;

struct Timing(Option<Instant>);

impl Timing {
    fn start() -> Self {
        Self(
            std::env::var_os("ARMORY_DEPLOY_TIMINGS")
                .is_some_and(|value| value == "1")
                .then(Instant::now),
        )
    }

    fn finish(self, step: &str) {
        if let Some(start) = self.0 {
            let _ = writeln!(
                std::io::stderr().lock(),
                "armory deployment {step}: {:.1} ms",
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    CheckManifest,
    ReadInventory,
    PreCheck,
    ConnectForInstall,
    PrepareLockDirectory,
    OpenLockSession,
    Lock,
    VerifyLockOwner,
    RecheckInventory,
    ReadRecords { completed: usize, total: usize },
    CheckInstallPlan,
    InspectPaths { completed: usize, total: usize },
    Dependencies,
    Download,
    Collect,
    Pack,
    Upload,
    PrepareUpload,
    PackFiles { completed: usize, total: usize },
    UploadFiles { completed: usize, total: usize },
    UploadArchive { completed: u64, total: u64 },
    PrepareHooks,
    BackupFiles { completed: usize, total: usize },
    Authorize,
    PreInstall,
    Unpack,
    PostInstall,
    Finalize,
    Flush,
    Cleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UninstallPhase {
    ReadInventory,
    CheckScript,
    CheckDependents,
    Prepare,
    Remove,
    RemoveRegistration,
    RegistrationEntries { completed: usize, total: usize },
    Flush,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskUpdate {
    batch_id: String,
    task_id: usize,
    seq: u32,
    phase: Option<InstallPhase>,
    repo_url: String,
    #[serde(flatten)]
    result: InstallTaskResult,
}

impl TaskUpdate {
    fn publish(&mut self, channel: &Channel<Self>, status: InstallStatus, message: &str) {
        self.phase = None;
        self.emit(channel, status, message);
    }

    fn advance(&mut self, channel: &Channel<Self>, status: InstallStatus, phase: InstallPhase) {
        if self.phase == Some(phase) && self.result.status == status {
            return;
        }
        self.phase = Some(phase);
        self.emit(channel, status, "");
    }

    fn emit(&mut self, channel: &Channel<Self>, status: InstallStatus, message: &str) {
        self.seq += 1;
        self.result.status = status;
        self.result.message = message.into();
        self.result.already_installed = status == InstallStatus::AlreadyInstalled;
        let _ = channel.send(self.clone());
    }
}

fn targets(
    packages: Vec<PackageTarget>,
    devices: Vec<String>,
) -> Result<(Vec<PackageTarget>, Vec<String>), String> {
    let mut seen = HashSet::new();
    let packages: Vec<_> = packages
        .into_iter()
        .map(PackageTarget::normalized)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect();
    let devices = dedupe_non_empty(devices)
        .into_iter()
        .map(|d| validate_alias(&d, "Remote"))
        .collect::<Result<Vec<_>, _>>()?;
    if packages.is_empty() || devices.is_empty() {
        return Err("请选择制品和目标设备".into());
    }
    Ok((packages, devices))
}

async fn install_targets(
    packages: Vec<PackageTarget>,
    devices: Vec<String>,
    from_local: Option<String>,
) -> Result<
    (
        Vec<PackageTarget>,
        Vec<String>,
        Option<Arc<download::payload::LocalSource>>,
    ),
    String,
> {
    let Some(path) = from_local else {
        let mirrors = ConfiguredRepositories::load().await?;
        let mut resolved = Vec::with_capacity(packages.len());
        for mut package in packages {
            mirrors.verify(&package)?;
            let spec = metadata::Spec::parse(package.spec.trim())?;
            if !spec
                .version
                .is_some_and(|version| semver::Version::parse(version).is_ok())
            {
                let repo = mirrors.select(Some(&package.repo_alias))?;
                let tag = spec.version.unwrap_or("latest");
                let route = format!(
                    "packages/@{}/{}/versions/t/{tag}",
                    spec.namespace, spec.name
                );
                let response: Value =
                    catalog::fetch(catalog::get(repo, &route, &[]).await?).await?;
                let version = response["version"]
                    .as_str()
                    .ok_or("镜像未返回标签的精确版本")?;
                let name = if spec.namespace == "global" {
                    spec.name.into()
                } else {
                    format!("@{}/{}", spec.namespace, spec.name)
                };
                package.spec = format!("{name}@{version}");
            }
            resolved.push(package);
        }
        let (packages, devices) = targets(resolved, devices)?;
        return Ok((packages, devices, None));
    };
    if !packages.is_empty() {
        return Err("本地安装不能同时指定镜像软件包".into());
    }
    let devices = dedupe_non_empty(devices)
        .into_iter()
        .map(|alias| validate_alias(&alias, "Remote"))
        .collect::<Result<Vec<_>, _>>()?;
    if devices.is_empty() {
        return Err("请选择目标设备".into());
    }
    let source = tokio::task::spawn_blocking(move || {
        download::payload::LocalSource::open(std::path::Path::new(&path))
    })
    .await
    .map_err(|_| "读取本地制品任务中断")??;
    let package = PackageTarget {
        spec: source.root_spec().into(),
        repo_alias: "本地".into(),
        repo_url: String::new(),
    };
    Ok((vec![package], devices, Some(Arc::new(source))))
}

async fn native_group(
    device: &DeviceTarget,
    packages: &[PackageTarget],
    tasks: &mut [TaskUpdate],
    options: &InstallOptions,
    local: Option<&Arc<download::payload::LocalSource>>,
    approval: &Approval,
    channel: &Channel<TaskUpdate>,
) {
    let mut uncertain = false;
    for (pkg, task) in packages.iter().zip(tasks) {
        if uncertain {
            task.publish(
                channel,
                InstallStatus::Failed,
                "此设备上一任务的结果待核实，未开始后续安装",
            );
            continue;
        }
        let mut warnings = Vec::new();
        let result = native::install(
            pkg,
            device,
            options,
            local.cloned(),
            &mut warnings,
            approval,
            |phase| task.advance(channel, InstallStatus::Running, phase),
        )
        .await;
        task.result.upgrade_warnings = warnings;
        let (status, message) = match result {
            Ok(native::InstallReceipt::Cancelled) => {
                (InstallStatus::Cancelled, "已取消安装".into())
            }
            Ok(native::InstallReceipt::AlreadyInstalled) => {
                (InstallStatus::AlreadyInstalled, "设备已装同版".into())
            }
            Ok(native::InstallReceipt::Applied(retained_files)) => {
                task.result.retained_files = retained_files;
                (InstallStatus::Succeeded, "已核对设备安装记录".into())
            }
            Err(transaction::Failure::Rejected(reason)) => (InstallStatus::Failed, reason),
            Err(reason @ transaction::Failure::Unconfirmed(_)) => {
                (InstallStatus::Unconfirmed, native::message(reason))
            }
        };
        uncertain = status == InstallStatus::Unconfirmed;
        task.publish(channel, status, &message);
    }
}

#[tauri::command]
pub(crate) async fn install_packages(
    app: tauri::AppHandle,
    request: BatchInstallRequest,
    on_progress: Channel<TaskUpdate>,
    on_approval: Channel<ApprovalEvent>,
) -> Result<Vec<TaskUpdate>, String> {
    static NEXT_BATCH: AtomicU64 = AtomicU64::new(1);
    if request.dry_run || request.simulate {
        return Err("预检和模拟不能作为真实安装执行".into());
    }
    let selected = request.devices;
    let (packages, devices, local) = install_targets(
        request.packages,
        selected.iter().map(|d| d.alias.clone()).collect(),
        request.from_local,
    )
    .await?;
    let batch_id = NEXT_BATCH.fetch_add(1, Ordering::Relaxed).to_string();
    let mut groups = Vec::new();
    for (d, device) in devices.into_iter().enumerate() {
        let tasks = packages
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut task = TaskUpdate {
                    batch_id: batch_id.clone(),
                    task_id: d * packages.len() + i,
                    seq: 0,
                    phase: None,
                    repo_url: p.repo_url.clone(),
                    result: InstallTaskResult {
                        repo_alias: p.repo_alias.clone(),
                        device: device.clone(),
                        package: p.spec.clone(),
                        status: InstallStatus::Queued,
                        message: String::new(),
                        already_installed: false,
                        retained_files: Vec::new(),
                        upgrade_warnings: Vec::new(),
                    },
                };
                task.advance(
                    &on_progress,
                    InstallStatus::Queued,
                    InstallPhase::CheckManifest,
                );
                task
            })
            .collect::<Vec<_>>();
        groups.push((device, tasks));
    }
    let state = app.state::<DesktopState>();
    let approval = Arc::new(Approval::new(Arc::clone(&state.approvals), on_approval));
    let _config = state.config_lock.read().await;
    let configured = device_config::list(&crate::config::load().await?)?;
    if selected.iter().any(|target| {
        !configured
            .iter()
            .any(|d| d.alias == target.alias && d.url == target.url)
    }) {
        return Err("设备地址已变化，请重新选择目标设备".into());
    }
    let selected: std::collections::HashMap<_, _> = selected
        .into_iter()
        .map(|target| (target.alias.clone(), target))
        .collect();
    let mut pending = tokio::task::JoinSet::new();
    for (alias, mut tasks) in groups {
        let device = selected.get(&alias).cloned().ok_or("未找到所选设备")?;
        let channel = on_progress.clone();
        let packages = packages.clone();
        let approval = approval.clone();
        let local = local.clone();
        let options = request.options.clone();
        pending.spawn(async move {
            native_group(
                &device,
                &packages,
                &mut tasks,
                &options,
                local.as_ref(),
                &approval,
                &channel,
            )
            .await;
            tasks
        });
    }
    let mut results = Vec::new();
    while let Some(group) = pending.join_next().await {
        results.extend(group.map_err(|_| "设备任务中断，请核对设备清单")?);
    }
    results.sort_by_key(|r| r.task_id);
    Ok(results)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckReceipt {
    platform: String,
    arch: String,
    already_installed: bool,
    dependencies: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum CheckOutcome {
    Ready {
        #[serde(flatten)]
        receipt: CheckReceipt,
    },
    Failed {
        message: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallCheck {
    repo_alias: String,
    repo_url: String,
    package: String,
    device: String,
    #[serde(flatten)]
    outcome: CheckOutcome,
}

enum CheckSource<'a> {
    Mirror(&'a ConfiguredRepo),
    Local(Arc<download::payload::LocalSource>),
}

impl CheckSource<'_> {
    async fn skip_installed(
        &self,
        target: &str,
        device: &device::Snapshot,
        options: &InstallOptions,
    ) -> Result<bool, String> {
        if options.force
            || options.reinstall_same_version
            || !device.installed.iter().any(|p| p.spec() == target)
        {
            return Ok(false);
        }
        match self {
            Self::Mirror(repo) => {
                preflight::check_release(repo, target, device).await?;
            }
            Self::Local(source) => {
                let source = Arc::clone(source);
                let device = device.clone();
                tokio::task::spawn_blocking(move || source.check_root(&device))
                    .await
                    .map_err(|_| "检查本地制品任务中断")??;
            }
        }
        Ok(true)
    }

    async fn check(
        self,
        target: &str,
        device: &device::Snapshot,
        options: &InstallOptions,
    ) -> Result<CheckReceipt, String> {
        let (already_installed, dependencies) =
            if self.skip_installed(target, device, options).await? {
                (true, Vec::new())
            } else {
                let plan = match self {
                    Self::Mirror(repo) => preflight::plan(repo, target, device).await?,
                    Self::Local(source) => {
                        let device = device.clone();
                        tokio::task::spawn_blocking(move || source.plan(&device))
                            .await
                            .map_err(|_| "检查本地制品任务中断")??
                    }
                };
                (plan.already_installed, plan.decision_order)
            };
        Ok(CheckReceipt {
            platform: device.platform.clone(),
            arch: device.arch.clone(),
            already_installed,
            dependencies,
        })
    }
}

#[tauri::command]
pub(crate) async fn check_install(
    app: tauri::AppHandle,
    packages: Vec<PackageTarget>,
    devices: Vec<String>,
    from_local: Option<String>,
    options: Option<InstallOptions>,
) -> Result<Vec<InstallCheck>, String> {
    let options = options.unwrap_or_default();
    let (packages, devices, local) = install_targets(packages, devices, from_local).await?;
    let mut pending = tokio::task::JoinSet::new();
    for device in devices {
        let app = app.clone();
        let packages = packages.clone();
        let local = local.clone();
        let options = options.clone();
        pending.spawn(async move {
            let state = app.state::<DesktopState>();
            let _config = state.config_lock.read().await;
            let snapshot = async {
                if options.platform.is_some() || options.arch.is_some() {
                    let endpoint = device_config::endpoint(&crate::config::load().await?, &device)?;
                    Ok(native::install_snapshot(
                        endpoint,
                        &options,
                        native::SnapshotIntent::Inspect,
                    )
                    .await?
                    .2)
                } else {
                    device::snapshot(&device).await
                }
            }
            .await;
            if let Ok(snapshot) = &snapshot {
                let _ =
                    device_config::remember_profile(&device, &snapshot.platform, &snapshot.arch)
                        .await;
            }
            let mut results = Vec::new();
            for p in packages {
                let result = async {
                    let device = snapshot.as_ref().map_err(Clone::clone)?;
                    let mirrors;
                    let source = if let Some(local) = &local {
                        CheckSource::Local(Arc::clone(local))
                    } else {
                        mirrors = ConfiguredRepositories::load().await?;
                        mirrors.verify(&p)?;
                        CheckSource::Mirror(mirrors.select(Some(&p.repo_alias))?)
                    };
                    source.check(&p.spec, device, &options).await
                }
                .await;
                let outcome = match result {
                    Ok(receipt) => CheckOutcome::Ready { receipt },
                    Err(message) => CheckOutcome::Failed { message },
                };
                results.push(InstallCheck {
                    repo_alias: p.repo_alias,
                    repo_url: p.repo_url,
                    package: p.spec,
                    device: device.clone(),
                    outcome,
                });
            }
            results
        });
    }
    let mut results = Vec::new();
    while let Some(group) = pending.join_next().await {
        results.extend(group.map_err(|_| "设备预检被中断")?);
    }
    Ok(results)
}

#[cfg(test)]
mod check_install_tests {
    use super::*;
    use catalog::tests::{mirror, ok};
    use serde_json::json;

    fn device(version: &str) -> device::Snapshot {
        device::Snapshot {
            platform: "Linux".into(),
            arch: "x86-64".into(),
            release: "3.0.0".into(),
            installed: serde_json::from_value(
                json!([{"namespace":"qa","name":"root","version":version}]),
            )
            .unwrap(),
        }
    }

    #[tokio::test]
    async fn mirror_walks_dependencies_only_when_install_will_proceed() {
        let root = "@qa/root@1.0.0";
        for (installed, options, skip) in [
            ("1.0.0", json!({}), true),
            ("1.0.0", json!({"forceUpgrade": true}), true),
            ("1.0.0", json!({"reinstallSameVersion": true}), false),
            ("1.0.0", json!({"force": true}), false),
            ("2.0.0", json!({}), false),
        ] {
            let options: InstallOptions = serde_json::from_value(options).unwrap();
            let mut replies = vec![ok(
                json!({"namespace":"qa","name":"root","versions":[{"version":"1.0.0","installable":true,"releases":[{"platform":"Linux","architecture":"x86-64"}]}]}),
            )];
            if !skip {
                replies.extend([ok(json!([{"namespace":"qa","name":"child","version":"1.1.0","versionRangeExpression":"^1"}])), ok(json!([]))]);
            }
            let (url, requests) = mirror(replies);
            let repo = ConfiguredRepo {
                alias: None,
                url,
                token: None,
                original_token: None,
            };
            let receipt = CheckSource::Mirror(&repo)
                .check(root, &device(installed), &options)
                .await
                .unwrap();
            assert_eq!(receipt.already_installed, installed == "1.0.0");
            if skip {
                assert!(receipt.dependencies.is_empty());
            } else {
                assert_eq!(receipt.dependencies, ["@qa/child@1.1.0"]);
            }
            let calls = requests.join().unwrap();
            assert!(calls[0].starts_with("GET /v1/package/version/release/info?namespace=qa&name=root&version=1.0.0&platform=Linux&arch=x86-64 "));
            assert!(calls[1..]
                .iter()
                .all(|request| request.starts_with("GET /v1/direct-dependencies?")));
        }
    }

    #[tokio::test]
    async fn installed_mirror_root_still_requires_the_exact_compatible_release() {
        for (version, min, error) in [
            ("1.1.0", "1.0.0", "版本与所选版本不一致"),
            ("1.0.0", "4.0.0", "系统版本不满足要求"),
        ] {
            let (url, _) = mirror(vec![ok(
                json!({"namespace":"qa","name":"root","versions":[{"version":version,"installable":true,"releases":[{"platform":"Linux","architecture":"x86-64","minSupportedVersion":min}]}]}),
            )]);
            let repo = ConfiguredRepo {
                alias: None,
                url,
                token: None,
                original_token: None,
            };
            let result = CheckSource::Mirror(&repo)
                .check(
                    "@qa/root@1.0.0",
                    &device("1.0.0"),
                    &InstallOptions::default(),
                )
                .await;
            assert!(result.err().unwrap().contains(error));
        }
    }

    #[tokio::test]
    async fn installed_local_root_skips_missing_dependency_but_not_missing_root_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("chosen");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("armory.json"), json!({"name":"@qa/root","version":"1.0.0","installable":true,"dependencies":[{"name":"@qa/missing","version":"1.0.0"}],"platforms":[{"name":"Generic","arch":"noarch","files":["tool"]}]}).to_string()).unwrap();
        std::fs::write(root.join("tool"), b"fixture").unwrap();
        let local = Arc::new(download::payload::LocalSource::open(&root).unwrap());
        let snapshot = device("1.0.0");
        let defaults = InstallOptions::default();
        let force = InstallOptions {
            force: true,
            ..Default::default()
        };
        let check = |options| {
            CheckSource::Local(local.clone()).check(local.root_spec(), &snapshot, options)
        };
        let receipt = check(&defaults).await.unwrap();
        assert!(receipt.already_installed && receipt.dependencies.is_empty());
        assert!(check(&force)
            .await
            .err()
            .unwrap()
            .contains("找不到满足依赖范围"));
        std::fs::remove_file(root.join("tool")).unwrap();
        assert!(check(&defaults).await.is_err());
    }
}
