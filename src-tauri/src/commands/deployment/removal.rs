use super::{
    hooks::{Hook, Runner},
    lease::Lease,
    native::{interrupted_write, message},
    store::Files,
    transaction::{Failure, Node, Store},
    upgrade::direct_dependents,
    UninstallPhase,
};
use crate::{
    approval::Approval,
    commands::{
        device_config::{Endpoint, Transport},
        metadata::Spec,
        ConfiguredRepo, ConfiguredRepositories, DeviceTarget, InstalledPackage,
    },
};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

const MISSING_SCRIPT: &str = "缺少可用的卸载脚本。请重新安装此版本后再卸载。";
const NOT_INSTALLED: &str = "设备不再包含所选版本";

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum RemovalReceipt {
    Uninstalled,
    Dependents { packages: BTreeSet<String> },
    DependencyCheckFailed { reason: String },
}

#[derive(Clone, Copy, Default)]
pub(crate) struct RemovalOptions {
    pub force: bool,
    pub ignore_scripts: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RemovalOutcome {
    pub completed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<RemovalStop>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum RemovalStop {
    NotInstalled {
        package: String,
    },
    MissingScript {
        package: String,
    },
    Dependents {
        package: String,
        packages: BTreeSet<String>,
    },
    DependencyCheckFailed {
        package: String,
        reason: String,
    },
    Rejected {
        package: String,
        reason: String,
    },
    Unconfirmed {
        package: String,
        reason: String,
    },
}

impl RemovalStop {
    fn failure(package: &str, failure: Failure) -> Self {
        let package = package.into();
        match failure {
            Failure::Rejected(reason) => Self::Rejected { package, reason },
            Failure::Unconfirmed(reason) => Self::Unconfirmed { package, reason },
        }
    }

    fn package(&self) -> &str {
        match self {
            Self::NotInstalled { package }
            | Self::MissingScript { package }
            | Self::Dependents { package, .. }
            | Self::DependencyCheckFailed { package, .. }
            | Self::Rejected { package, .. }
            | Self::Unconfirmed { package, .. } => package,
        }
    }
}

impl RemovalOutcome {
    fn single_receipt(self) -> Result<RemovalReceipt, Failure> {
        match self.stopped {
            None => Ok(RemovalReceipt::Uninstalled),
            Some(RemovalStop::Dependents { packages, .. }) => {
                Ok(RemovalReceipt::Dependents { packages })
            }
            Some(RemovalStop::DependencyCheckFailed { reason, .. }) => {
                Ok(RemovalReceipt::DependencyCheckFailed { reason })
            }
            Some(RemovalStop::NotInstalled { .. }) => Err(Failure::Rejected(NOT_INSTALLED.into())),
            Some(RemovalStop::MissingScript { .. }) => {
                Err(Failure::Rejected(MISSING_SCRIPT.into()))
            }
            Some(RemovalStop::Rejected { reason, .. }) => Err(Failure::Rejected(reason)),
            Some(RemovalStop::Unconfirmed { reason, .. }) => Err(Failure::Unconfirmed(reason)),
        }
    }
}

fn target(raw: &str) -> Result<Spec<'_>, String> {
    let spec = Spec::parse(raw.trim())?;
    if let Some(version) = spec.version {
        semver::Version::parse(version).map_err(|_| "请选择精确安装版本")?;
    }
    Ok(spec)
}

fn exact_target(raw: &str) -> Result<Spec<'_>, String> {
    let spec = target(raw)?;
    spec.version.ok_or("请选择精确安装版本")?;
    Ok(spec)
}

fn remove_targets(
    spec: &Spec<'_>,
    raw: &str,
    inventory: &[InstalledPackage],
    mut remove: impl FnMut(&InstalledPackage, &str) -> Result<(), RemovalStop>,
) -> RemovalOutcome {
    let mut outcome = RemovalOutcome::default();
    let mut seen = HashSet::new();
    for package in inventory.iter().filter(|package| {
        package.namespace == spec.namespace
            && package.name == spec.name
            && spec
                .version
                .is_none_or(|version| version == package.version)
            && seen.insert(package.version.as_str())
    }) {
        let exact = package.spec();
        match remove(package, &exact) {
            Ok(()) => outcome.completed.push(exact),
            Err(stop) => {
                outcome.stopped = Some(stop);
                return outcome;
            }
        }
    }
    if outcome.completed.is_empty() {
        outcome.stopped = Some(RemovalStop::NotInstalled {
            package: raw.into(),
        });
    }
    outcome
}

fn intersection(data: &Value, installed: &[InstalledPackage]) -> BTreeSet<String> {
    let reverse: HashSet<_> = data
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some((
                item.get("namespace")?.as_str()?,
                item.get("name")?.as_str()?,
                item.get("version")?.as_str()?,
            ))
        })
        .collect();
    installed
        .iter()
        .filter(|pkg| {
            reverse.contains(&(
                pkg.namespace.as_str(),
                pkg.name.as_str(),
                pkg.version.as_str(),
            ))
        })
        .map(InstalledPackage::spec)
        .collect()
}

fn check_dependents(
    options: RemovalOptions,
    exact: &str,
    installed: &[InstalledPackage],
    query: impl FnOnce() -> Result<Value, String>,
) -> Result<(), RemovalStop> {
    if options.force {
        return Ok(());
    }
    let data = query().map_err(|reason| RemovalStop::DependencyCheckFailed {
        package: exact.into(),
        reason,
    })?;
    let packages = intersection(&data, installed);
    if !packages.is_empty() {
        return Err(RemovalStop::Dependents {
            package: exact.into(),
            packages,
        });
    }
    Ok(())
}

fn optional_hooks<T>(
    options: RemovalOptions,
    mut read: impl FnMut(&'static str) -> Result<Option<T>, Failure>,
) -> Result<[Option<T>; 2], Failure> {
    if options.ignore_scripts {
        return Ok([None, None]);
    }
    Ok([read("prerm.sh")?, read("postrm.sh")?])
}

#[derive(Debug, PartialEq, Eq)]
enum Script<T> {
    Before(T),
    Required,
    After(T),
}

fn scripts<T>(pre: Option<T>, post: Option<T>) -> impl Iterator<Item = Script<T>> {
    pre.into_iter()
        .map(Script::Before)
        .chain(std::iter::once(Script::Required))
        .chain(post.into_iter().map(Script::After))
}

struct Removal<'a> {
    endpoint: &'a Endpoint,
    repo: Option<&'a ConfiguredRepo>,
    options: RemovalOptions,
    phase: &'a dyn Fn(UninstallPhase),
}

impl Removal<'_> {
    fn run(&self, spec: &Spec<'_>, raw: &str) -> Result<RemovalOutcome, Failure> {
        let mut lease = Lease::acquire(self.endpoint)?;
        (self.phase)(UninstallPhase::ReadInventory);
        let result = lease
            .connection
            .inventory_in_registry_order()
            .map(|inventory| {
                remove_targets(spec, raw, &inventory, |package, exact| {
                    self.version(&mut lease, package, exact, &inventory)
                })
            });
        let released = lease.release();
        let mut outcome = match result {
            Ok(outcome) => outcome,
            Err(reason) => return Err(released.err().unwrap_or(Failure::Rejected(reason))),
        };
        if let Err(failure) = released {
            let package = outcome
                .stopped
                .as_ref()
                .map(RemovalStop::package)
                .or_else(|| outcome.completed.last().map(String::as_str))
                .unwrap_or(raw);
            outcome.stopped = Some(RemovalStop::failure(package, failure));
        }
        Ok(outcome)
    }

    fn version(
        &self,
        lease: &mut Lease,
        package: &InstalledPackage,
        exact: &str,
        inventory: &[InstalledPackage],
    ) -> Result<(), RemovalStop> {
        let stopped = |failure| RemovalStop::failure(exact, failure);
        (self.phase)(UninstallPhase::CheckScript);
        let dir = format!(
            "/var/lib/amr/@{}/{}@{}",
            package.namespace, package.name, package.version
        );
        let mut files = Files(&mut lease.connection);
        if files.inspect(&dir).map_err(stopped)? != Node::Directory {
            return Err(RemovalStop::Rejected {
                package: exact.into(),
                reason: NOT_INSTALLED.into(),
            });
        }
        let entries = files
            .0
            .entries(&dir)
            .map_err(|reason| stopped(Failure::Rejected(reason)))?;
        let script = |name| entries.iter().find(|e| e.name == name);
        if !script("uninst.sh").is_some_and(|e| e.leaf) {
            return Err(RemovalStop::MissingScript {
                package: exact.into(),
            });
        }
        if !self.options.force {
            (self.phase)(UninstallPhase::CheckDependents);
        }
        check_dependents(self.options, exact, inventory, || {
            let repo = self.repo.ok_or("未配置默认镜像")?;
            tokio::runtime::Handle::current().block_on(direct_dependents(repo, package))
        })?;

        (self.phase)(UninstallPhase::Prepare);
        let [pre, post] = optional_hooks(self.options, |name| match script(name) {
            Some(e) if e.regular => Hook::read(&mut files, &dir, name, exact.into()),
            Some(_) => Err(Failure::Rejected(format!("{name} 不是普通卸载脚本"))),
            None => Ok(None),
        })
        .map_err(stopped)?;
        self.apply(lease, exact, &dir, pre, post).map_err(stopped)
    }

    fn apply(
        &self,
        lease: &mut Lease,
        exact: &str,
        dir: &str,
        pre: Option<Hook>,
        post: Option<Hook>,
    ) -> Result<(), Failure> {
        let mut runner = Runner::open(lease, self.endpoint)?;
        (self.phase)(UninstallPhase::Remove);
        let after_script = |error| match error {
            Failure::Rejected(reason) => {
                Failure::Unconfirmed(format!("{reason}；卸载脚本可能已修改设备"))
            }
            error => error,
        };
        let mut ran_script = false;
        for script in scripts(pre, post) {
            let result = match script {
                Script::Before(hook) => runner.run(lease, &[hook]),
                Script::After(hook) => runner.run(lease, &[hook]),
                Script::Required => runner.uninstall_script(lease, exact.into(), dir),
            };
            ran_script |= if ran_script {
                result.map_err(after_script)?
            } else {
                result?
            };
        }
        (self.phase)(UninstallPhase::RemoveRegistration);
        remove_registration(&mut Files(&mut lease.connection), dir, self.phase)
            .map_err(after_script)?;
        (self.phase)(UninstallPhase::Flush);
        lease.sync()
    }
}

#[cfg(test)]
pub(super) fn execute(
    endpoint: &Endpoint,
    raw: &str,
    repo: Option<&ConfiguredRepo>,
    phase: &dyn Fn(UninstallPhase),
) -> Result<RemovalReceipt, Failure> {
    let spec = exact_target(raw).map_err(Failure::Rejected)?;
    Removal {
        endpoint,
        repo,
        phase,
        options: RemovalOptions {
            force: repo.is_none(),
            ignore_scripts: false,
        },
    }
    .run(&spec, raw)?
    .single_receipt()
}

fn remove_registration(
    files: &mut Files<'_>,
    dir: &str,
    phase: &dyn Fn(UninstallPhase),
) -> Result<(), Failure> {
    match files.inspect(dir)? {
        Node::Missing => return Ok(()),
        Node::Directory => (),
        Node::Leaf => {
            files.remove(dir, false)?;
            return Ok(());
        }
    }
    let mut queue = vec![(dir.to_owned(), true)];
    let mut entries = Vec::new();
    while let Some((path, directory)) = queue.pop() {
        if directory {
            for entry in files.0.entries(&path).map_err(Failure::Rejected)? {
                if matches!(entry.name.as_str(), "." | "..") {
                    continue;
                }
                if entry.name.contains('/') {
                    return Err(Failure::Rejected("所选版本目录含不可清理的条目".into()));
                }
                queue.push((format!("{path}/{}", entry.name), entry.directory));
            }
        }
        entries.push((path, directory));
    }
    let total = entries.len();
    phase(UninstallPhase::RegistrationEntries {
        completed: 0,
        total,
    });
    let interval = total.div_ceil(100);
    for (index, (path, directory)) in entries.into_iter().rev().enumerate() {
        files.remove(&path, directory)?;
        let completed = index + 1;
        if completed == total || completed % interval == 0 {
            phase(UninstallPhase::RegistrationEntries { completed, total });
        }
    }
    Ok(())
}

pub(in crate::commands) async fn uninstall_with_options(
    doc: &Value,
    device: &DeviceTarget,
    spec: String,
    options: RemovalOptions,
    approval: &Approval,
    phase: impl Fn(UninstallPhase) + Send + 'static,
) -> Result<RemovalOutcome, String> {
    let endpoint = crate::commands::device_config::selected_endpoint(doc, device)?;
    let configured = serde_json::from_value::<ConfiguredRepositories>(doc.clone())
        .ok()
        .and_then(|mirrors| mirrors.select(None).ok().cloned());
    target(&spec)?;
    let bootstrap = super::bootstrap::run(
        super::bootstrap::Request {
            endpoint: &endpoint,
            device,
            target: &spec,
            repo: configured.as_ref(),
            repo_alias: None,
            options: &crate::commands::InstallOptions {
                ignore_scripts: options.ignore_scripts,
                ..Default::default()
            },
            local: None,
            configured_arch: doc["remote"][&device.alias]["arch"].as_str(),
            operation: super::tools::Operation::Uninstall,
            approval,
        },
        &mut Vec::new(),
        &mut |_| (),
    )
    .await;
    let endpoint = match bootstrap {
        Ok(super::bootstrap::Outcome::Continue { endpoint, .. }) => endpoint,
        Ok(super::bootstrap::Outcome::Stop(_)) => {
            return Ok(RemovalOutcome {
                completed: Vec::new(),
                stopped: Some(RemovalStop::Rejected {
                    package: spec,
                    reason: "已取消卸载".into(),
                }),
            })
        }
        Err(error) => {
            return Ok(RemovalOutcome {
                completed: Vec::new(),
                stopped: Some(RemovalStop::failure(&spec, error)),
            })
        }
    };
    let cached_arch = doc["remote"][&device.alias]["arch"]
        .as_str()
        .filter(|arch| !arch.trim().is_empty())
        .map(str::to_owned);
    let platform_known = doc["remote"][&device.alias]["platform"]
        .as_str()
        .is_some_and(|platform| !platform.trim().is_empty());
    if !platform_known || cached_arch.is_none() {
        let platform = match endpoint.transport {
            Transport::Ssh => "Linux",
            Transport::Ftp => "SylixOS",
            Transport::Detect => {
                return Err("设备写入前未确认传输协议".into());
            }
        };
        let arch = match cached_arch {
            Some(arch) => arch,
            None => {
                let probe = endpoint.clone();
                tokio::task::spawn_blocking(move || crate::commands::device::detect_arch(&probe))
                    .await
                    .map_err(|error| message(interrupted_write(error)))??
            }
        };
        let _ =
            crate::commands::device_config::remember_profile(&device.alias, platform, &arch).await;
    }
    let repo = if options.force { None } else { configured };
    tokio::task::spawn_blocking(move || {
        let raw = spec.trim();
        let target = target(raw).map_err(Failure::Rejected)?;
        Removal {
            endpoint: &endpoint,
            repo: repo.as_ref(),
            options,
            phase: &phase,
        }
        .run(&target, raw)
    })
    .await
    .map_err(|error| message(interrupted_write(error)))?
    .map_err(message)
}

pub(in crate::commands) async fn uninstall(
    doc: &Value,
    device: &DeviceTarget,
    spec: String,
    force: bool,
    approval: &Approval,
    phase: impl Fn(UninstallPhase) + Send + 'static,
) -> Result<RemovalReceipt, String> {
    exact_target(&spec)?;
    uninstall_with_options(
        doc,
        device,
        spec,
        RemovalOptions {
            force,
            ignore_scripts: false,
        },
        approval,
        phase,
    )
    .await?
    .single_receipt()
    .map_err(message)
}

#[cfg(test)]
mod tests;
