use crate::{
    approval::Approval,
    commands::{
        catalog, device::Snapshot, metadata::Spec, preflight, ConfiguredRepo, InstalledPackage,
    },
};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) async fn direct_dependents(
    repo: &ConfiguredRepo,
    current: &InstalledPackage,
) -> Result<Value, String> {
    catalog::fetch_optional(
        catalog::get(
            repo,
            "dependents",
            &[
                ("namespace", &current.namespace),
                ("name", &current.name),
                ("version", &current.version),
            ],
        )
        .await?,
    )
    .await
    .map(|data| data.unwrap_or(Value::Null))
}

fn other_version<'a>(
    installed: &'a [InstalledPackage],
    target: &str,
) -> Result<Option<(&'a InstalledPackage, std::cmp::Ordering)>, String> {
    let spec = Spec::parse(target)?;
    let version = semver::Version::parse(spec.version.ok_or("安装需要精确版本")?)
        .map_err(|_| "安装版本无效")?;
    let mut others = installed.iter().filter(|p| {
        p.namespace == spec.namespace
            && p.name == spec.name
            && Some(p.version.as_str()) != spec.version
    });
    let Some(current) = others.next() else {
        return Ok(None);
    };
    if others.next().is_some() {
        return Err(format!(
            "设备上存在多个 {} 的旧版本，无法选择升级目标",
            spec.name
        ));
    }
    let old = semver::Version::parse(&current.version).map_err(|_| "设备版本无效")?;
    Ok(Some((current, old.cmp_precedence(&version))))
}

pub(super) struct Choices<'a> {
    pub repo: &'a ConfiguredRepo,
    pub device: &'a str,
    pub snapshot: &'a Snapshot,
    pub approval: &'a Approval,
    pub force: bool,
    pub confirm_dependencies: bool,
    pub warnings: &'a mut Vec<String>,
}

impl Choices<'_> {
    async fn choose(
        &mut self,
        old: &InstalledPackage,
        next: &str,
        is_main: bool,
    ) -> Result<bool, String> {
        let data = direct_dependents(self.repo, old).await?;
        let reverse = data.as_array().ok_or("镜像返回无效的反向依赖清单")?;
        let dependents: Vec<_> = self
            .snapshot
            .installed
            .iter()
            .filter(|p| {
                reverse.iter().any(|r| {
                    r["namespace"].as_str() == Some(&p.namespace)
                        && r["name"].as_str() == Some(&p.name)
                        && r["version"].as_str() == Some(&p.version)
                })
            })
            .map(InstalledPackage::spec)
            .collect();
        if self.force {
            if !dependents.is_empty() {
                self.warnings.push(format!(
                    "{} 的已装依赖者：{}",
                    old.spec(),
                    dependents.join("、")
                ));
            }
            return Ok(true);
        }
        self.approval
            .confirm_upgrade(self.device, &old.spec(), next, is_main, dependents)
            .await
    }

    pub(super) async fn plan(
        &mut self,
        root: &str,
        mut awaiting: impl FnMut(),
    ) -> Result<Option<preflight::Plan>, String> {
        let main_upgrade = other_version(&self.snapshot.installed, root)?;
        let root_release = if let Some((old, order)) = main_upgrade {
            let spec = Spec::parse(root)?;
            let release = spec.release_for_device(self.repo, self.snapshot).await?;
            preflight::choose_online_release(spec.exact(&release)?, self.snapshot)?;
            if order.is_gt() {
                return Err(format!("设备已装更高版本 {}，不能降级", old.spec()));
            }
            if !self.force {
                awaiting();
            }
            if !self.choose(old, root, true).await? {
                return Ok(None);
            }
            Some(release)
        } else {
            None
        };
        let plan = preflight::plan_with_root(self.repo, root, self.snapshot, root_release).await?;
        self.decide_dependencies(root, plan, main_upgrade.is_some(), true, awaiting)
            .await
    }

    pub(super) async fn plan_local(
        &mut self,
        root: &str,
        plan: preflight::Plan,
        mut awaiting: impl FnMut(),
    ) -> Result<Option<preflight::Plan>, String> {
        let main_upgrade = other_version(&self.snapshot.installed, root)?;
        if let Some((old, order)) = main_upgrade {
            if order.is_gt() {
                return Err(format!("设备已装更高版本 {}，不能降级", old.spec()));
            }
            if !self.force {
                awaiting();
            }
            if !self.choose(old, root, true).await? {
                return Ok(None);
            }
        }
        self.decide_dependencies(root, plan, main_upgrade.is_some(), false, awaiting)
            .await
    }

    async fn decide_dependencies(
        &mut self,
        root: &str,
        mut plan: preflight::Plan,
        main_upgrade: bool,
        online: bool,
        mut awaiting: impl FnMut(),
    ) -> Result<Option<preflight::Plan>, String> {
        if self.confirm_dependencies && !plan.decision_order.is_empty() {
            awaiting();
            if !self
                .approval
                .confirm_dependencies(self.device, plan.decision_order.clone())
                .await?
            {
                return Ok(None);
            }
        }
        let mut upgrades = BTreeMap::new();
        let mut skipped = BTreeMap::new();
        for dep in &plan.decision_order {
            if online {
                let selected =
                    preflight::check_dependency_release(self.repo, dep, self.snapshot).await?;
                plan.online_releases.insert(dep.clone(), selected);
            }
            if let Some((old, order)) = other_version(&self.snapshot.installed, dep)? {
                if order.is_gt() {
                    if self.confirm_dependencies {
                        awaiting();
                        if !self
                            .approval
                            .confirm_keep_newer(self.device, old.spec(), dep.clone())
                            .await?
                        {
                            return Ok(None);
                        }
                    }
                    skipped.insert(dep.clone(), old.spec());
                } else {
                    if !self.force {
                        awaiting();
                    }
                    if !self.choose(old, dep, false).await? {
                        skipped.insert(dep.clone(), old.spec());
                    }
                    upgrades.insert(dep.clone(), old.spec());
                }
            } else if self.snapshot.installed.iter().any(|p| p.spec() == *dep) {
                skipped.insert(dep.clone(), dep.clone());
            }
        }
        if (!upgrades.is_empty() || !skipped.is_empty()) && !self.force {
            let actions = plan
                .dependencies
                .iter()
                .map(String::as_str)
                .chain(std::iter::once(root))
                .map(|raw| {
                    if let Some(old) = skipped.get(raw) {
                        format!("跳过 {raw}，保留 {old}")
                    } else if let Some(old) = upgrades.get(raw) {
                        format!("升级 {old} → {raw}")
                    } else if raw == root && main_upgrade {
                        format!("升级 {raw}")
                    } else if raw == root && plan.already_installed {
                        format!("重装 {raw}")
                    } else {
                        format!("安装 {raw}")
                    }
                })
                .collect();
            if !self
                .approval
                .confirm_upgrade_plan(self.device, actions)
                .await?
            {
                return Ok(None);
            }
        }
        plan.dependencies.retain(|dep| !skipped.contains_key(dep));
        for resolved in plan.resolved.values_mut() {
            for (new, old) in &skipped {
                if resolved.remove(new) {
                    resolved.insert(old.clone());
                }
            }
        }
        Ok(Some(plan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        approval::{ApprovalEvent, PendingApprovals},
        commands::catalog::tests::{mirror, ok},
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tauri::ipc::Channel;

    fn pkg(name: &str, version: &str) -> InstalledPackage {
        InstalledPackage {
            namespace: "qa".into(),
            name: name.into(),
            version: version.into(),
            description: None,
        }
    }

    fn snapshot(installed: Vec<InstalledPackage>) -> Snapshot {
        Snapshot {
            platform: "Linux".into(),
            arch: "x86-64".into(),
            release: "6.0.0".into(),
            installed,
        }
    }

    fn release(name: &str) -> String {
        ok(
            json!({"namespace":"qa","name":name,"versions":[{"version":"2.0.0","installable":true,"releases":[{"platform":"Linux","architecture":"x86-64"}]}]}),
        )
    }

    fn approve(answers: Vec<bool>) -> (Approval, Arc<Mutex<Vec<Value>>>) {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let pending = Arc::new(PendingApprovals::default());
        let channel = Channel::<ApprovalEvent>::new({
            let observed = observed.clone();
            let pending = pending.clone();
            move |body| {
                let event: Value = body.deserialize().unwrap();
                if event["kind"] != "closed" {
                    let id = event["id"].as_str().unwrap().parse().unwrap();
                    let mut log = observed.lock().unwrap();
                    let answer = answers[log.len()];
                    log.push(event);
                    pending.answer(id, answer, false);
                }
                Ok(())
            }
        });
        (Approval::new(pending, channel), observed)
    }

    fn repo(url: String) -> ConfiguredRepo {
        ConfiguredRepo {
            alias: None,
            url,
            token: None,
            original_token: None,
        }
    }

    fn reverse() -> String {
        ok(
            json!([{"namespace":"qa","name":"consumer","version":"2.0.0"}, {"namespace":"qa","name":"consumer","version":"3.0.0"}]),
        )
    }

    #[tokio::test]
    #[ignore = "requires an external loopback mirror fixture"]
    async fn shared_dependency_queue_fixture() {
        let url = std::env::var("ARMORY_QA_DEPENDENCY_MIRROR").unwrap();
        let base = catalog::api_base(&url).unwrap();
        assert_eq!(base.host_str(), Some("127.0.0.1"));
        assert_eq!(base.scheme(), "http");
        let mirror = repo(url);
        let (approval, observed) = approve(vec![]);
        let fixture = Snapshot {
            platform: "SylixOS".into(),
            arch: "arm64-generic".into(),
            release: "3.6.5".into(),
            installed: vec![pkg("exact-installed", "1.0.0"), pkg("keep-newer", "2.0.0")],
        };
        let mut warnings = vec![];
        let mut choices = Choices {
            repo: &mirror,
            device: "fixture",
            snapshot: &fixture,
            approval: &approval,
            force: true,
            confirm_dependencies: false,
            warnings: &mut warnings,
        };
        let root = "@qa/root@1.0.0";
        let plan = choices
            .plan(root, || panic!("unexpected approval"))
            .await
            .unwrap()
            .unwrap();
        let skipped: Vec<_> = plan
            .decision_order
            .iter()
            .filter(|spec| !plan.dependencies.contains(spec))
            .collect();
        let apply_order: Vec<_> = plan
            .dependencies
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(root))
            .collect();
        println!(
            "ARMORY_DEPENDENCY_RESULT {}",
            json!({"case":"normal", "decisions":plan.decision_order,
            "apply":apply_order,"skipped":skipped})
        );
        let error = choices
            .plan("@qa/blocked-root@1.0.0", || panic!("unexpected approval"))
            .await
            .err()
            .expect("non-installable dependency unexpectedly produced a plan");
        assert!(error.contains("未明确允许安装"), "{error}");
        assert!(observed.lock().unwrap().is_empty());
        println!(
            "ARMORY_DEPENDENCY_RESULT {}",
            json!({"case":"blocked", "result":"explicit_failure", "apply":[]})
        );
    }

    #[tokio::test]
    async fn main_decline_only_queries_old_dependents_and_never_plans_dependencies() {
        let (url, requests) = mirror(vec![release("lib"), reverse()]);
        let (approval, log) = approve(vec![false]);
        let mut warnings = vec![];
        let snapshot = snapshot(vec![pkg("lib", "1.0.0"), pkg("consumer", "2.0.0")]);
        let repo = repo(url);
        let mut choice = Choices {
            repo: &repo,
            snapshot: &snapshot,
            device: "board",
            approval: &approval,
            force: false,
            confirm_dependencies: false,
            warnings: &mut warnings,
        };
        assert!(choice.plan("@qa/lib@2.0.0", || {}).await.unwrap().is_none());
        assert_eq!(
            log.lock().unwrap()[0],
            json!({"kind":"upgrade","id":"0","device":"board","current":"@qa/lib@1.0.0","target":"@qa/lib@2.0.0","isMain":true,"dependents":["@qa/consumer@2.0.0"]})
        );
        let requests = requests.join().unwrap();
        assert!(requests[0].starts_with(
            "GET /v1/package/version/release/info?namespace=qa&name=lib&version=2.0.0&platform=Linux&arch=x86-64 "
        ));
        assert!(requests[1].starts_with("GET /v1/dependents?namespace=qa&name=lib&version=1.0.0 "));
    }

    #[tokio::test]
    async fn skipping_dependency_keeps_old_version_and_requires_final_confirmation() {
        for confirm in [false, true] {
            let (url, requests) = mirror(vec![
                release("root"),
                ok(
                    json!([{"namespace":"qa","name":"lib","version":"2.0.0","versionRangeExpression":"^2"}]),
                ),
                ok(json!([])),
                release("lib"),
                ok(json!([])),
            ]);
            let (approval, log) = approve(vec![false, confirm]);
            let mut warnings = vec![];
            let snapshot = snapshot(vec![pkg("lib", "1.0.0")]);
            let repo = repo(url);
            let mut choice = Choices {
                repo: &repo,
                snapshot: &snapshot,
                device: "board",
                approval: &approval,
                force: false,
                confirm_dependencies: false,
                warnings: &mut warnings,
            };
            let plan = choice.plan("@qa/root@2.0.0", || {}).await.unwrap();
            assert_eq!(plan.is_some(), confirm);
            if let Some(plan) = plan {
                assert!(plan.dependencies.is_empty());
                assert_eq!(
                    plan.resolved["@qa/root@2.0.0"],
                    ["@qa/lib@1.0.0".into()].into()
                );
            }
            let log = log.lock().unwrap();
            assert_eq!(log[0]["isMain"], false);
            assert_eq!(log[0]["dependents"], json!([]));
            assert_eq!(log[1]["kind"], "upgradePlan");
            assert_eq!(
                log[1]["actions"],
                json!([
                    "跳过 @qa/lib@2.0.0，保留 @qa/lib@1.0.0",
                    "安装 @qa/root@2.0.0"
                ])
            );
            assert!(requests
                .join()
                .unwrap()
                .last()
                .unwrap()
                .starts_with("GET /v1/dependents?namespace=qa&name=lib&version=1.0.0 "));
        }
    }

    #[tokio::test]
    async fn force_does_not_bypass_query_failure_and_retains_warnings_on_success() {
        for failed in [false, true] {
            let mut replies = vec![
                release("lib"),
                if failed {
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
                } else {
                    reverse()
                },
            ];
            if !failed {
                replies.push(ok(json!([])));
            }
            let (url, requests) = mirror(replies);
            let (approval, log) = approve(vec![]);
            let mut warnings = vec![];
            let snapshot = snapshot(vec![pkg("lib", "1.0.0"), pkg("consumer", "2.0.0")]);
            let repo = repo(url);
            let mut choice = Choices {
                repo: &repo,
                snapshot: &snapshot,
                device: "board",
                approval: &approval,
                force: true,
                confirm_dependencies: false,
                warnings: &mut warnings,
            };
            assert_eq!(
                choice
                    .plan("@qa/lib@2.0.0", || panic!("force must not prompt"))
                    .await
                    .is_err(),
                failed
            );
            assert!(log.lock().unwrap().is_empty());
            assert_eq!(warnings.is_empty(), failed);
            if !failed {
                assert!(warnings[0].contains("@qa/consumer@2.0.0"));
            }
            assert!(requests.join().unwrap()[1]
                .starts_with("GET /v1/dependents?namespace=qa&name=lib&version=1.0.0 "));
        }
    }
}
