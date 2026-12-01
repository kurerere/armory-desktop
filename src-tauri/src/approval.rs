use crate::config::{self, HttpRedirectGrant};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::ipc::Channel;
use tokio::sync::oneshot;
use url::Url;

#[derive(Clone, Copy)]
enum Decision {
    Deny,
    Allow,
    Remember,
    Choose(usize),
}

pub(crate) struct PendingApprovals {
    next: AtomicU64,
    answers: Mutex<HashMap<u64, oneshot::Sender<Decision>>>,
    queue: tokio::sync::Mutex<()>,
}

impl Default for PendingApprovals {
    fn default() -> Self {
        Self {
            next: AtomicU64::default(),
            answers: Mutex::default(),
            queue: tokio::sync::Mutex::new(()),
        }
    }
}

impl PendingApprovals {
    pub(crate) fn answer(&self, id: u64, allow: bool, remember: bool) {
        if let Some(answer) = self.remove(id) {
            let _ = answer.send(match (allow, remember) {
                (false, _) => Decision::Deny,
                (true, false) => Decision::Allow,
                (true, true) => Decision::Remember,
            });
        }
    }

    pub(crate) fn choose(&self, id: u64, index: usize) {
        if let Some(answer) = self.remove(id) {
            let _ = answer.send(Decision::Choose(index));
        }
    }

    fn remove(&self, id: u64) -> Option<oneshot::Sender<Decision>> {
        self.answers.lock().expect("approval answers").remove(&id)
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum ApprovalEvent {
    Redirect {
        id: String,
        mirror: String,
        destination: String,
        package: String,
        device: Option<String>,
    },
    Upgrade {
        id: String,
        device: String,
        current: String,
        target: String,
        #[serde(rename = "isMain")]
        is_main: bool,
        dependents: Vec<String>,
    },
    BootstrapTool {
        id: String,
        device: String,
        command: String,
        package: String,
    },
    BootstrapArchitecture {
        id: String,
        device: String,
        package: String,
        architectures: Vec<String>,
    },
    InstallDependencies {
        id: String,
        device: String,
        packages: Vec<String>,
    },
    KeepNewerDependency {
        id: String,
        device: String,
        current: String,
        target: String,
    },
    UpgradePlan {
        id: String,
        device: String,
        actions: Vec<String>,
    },
    Overwrite {
        id: String,
        device: String,
        package: String,
        paths: Vec<String>,
    },
    RecordMismatch {
        id: String,
        device: String,
        package: String,
        records: Vec<RecordMismatchNotice>,
    },
    Closed {
        id: String,
    },
}

#[derive(Clone, Serialize)]
pub(crate) struct RecordMismatchNotice {
    pub(crate) directory: String,
    pub(crate) declared: String,
    pub(crate) paths: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct Approval {
    pending: Arc<PendingApprovals>,
    events: Channel<ApprovalEvent>,
    config_path: Result<PathBuf, String>,
}

impl Approval {
    pub(crate) fn new(pending: Arc<PendingApprovals>, events: Channel<ApprovalEvent>) -> Self {
        Self {
            pending,
            events,
            config_path: config::config_path(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_config(
        pending: Arc<PendingApprovals>,
        events: Channel<ApprovalEvent>,
        path: &std::path::Path,
    ) -> Self {
        Self {
            pending,
            events,
            config_path: Ok(path.to_owned()),
        }
    }

    pub(crate) fn for_package<'a>(
        &'a self,
        package: &'a str,
        device: Option<&'a str>,
    ) -> Request<'a> {
        Request {
            approval: self,
            package,
            device,
        }
    }

    pub(crate) async fn confirm_overwrite(
        &self,
        device: String,
        package: String,
        paths: Vec<String>,
    ) -> Result<(), String> {
        self.request("覆盖设备文件", None, |id| ApprovalEvent::Overwrite {
            id,
            device,
            package,
            paths,
        })
        .await
    }

    pub(crate) async fn confirm_record_mismatch(
        &self,
        device: String,
        package: String,
        records: Vec<RecordMismatchNotice>,
    ) -> Result<(), String> {
        self.request("含不一致安装记录的安装", None, |id| {
            ApprovalEvent::RecordMismatch {
                id,
                device,
                package,
                records,
            }
        })
        .await
    }

    async fn request(
        &self,
        action: &str,
        grant: Option<&HttpRedirectGrant>,
        event: impl FnOnce(String) -> ApprovalEvent,
    ) -> Result<(), String> {
        let _turn = self.pending.queue.lock().await;
        if let (Some(grant), Ok(path)) = (grant, &self.config_path) {
            if config::has_http_redirect_grant_at(path, grant).await == Ok(true) {
                return Ok(());
            }
        }
        let decision = self.ask_locked(action, event).await?;
        match (decision, grant) {
            (Decision::Remember, Some(grant)) => {
                let path = self.config_path.as_ref().map_err(Clone::clone)?;
                config::remember_http_redirect_grant_at(path, grant).await
            }
            (Decision::Allow | Decision::Remember, _) => Ok(()),
            (Decision::Deny, _) => Err(format!("已取消{action}")),
            (Decision::Choose(_), _) => Err("该确认不接受选项".into()),
        }
    }

    pub(crate) async fn confirm_upgrade(
        &self,
        device: &str,
        current: &str,
        target: &str,
        is_main: bool,
        dependents: Vec<String>,
    ) -> Result<bool, String> {
        let _turn = self.pending.queue.lock().await;
        self.ask_locked("升级", |id| ApprovalEvent::Upgrade {
            id,
            device: device.into(),
            current: current.into(),
            target: target.into(),
            is_main,
            dependents,
        })
        .await
        .map(|d| !matches!(d, Decision::Deny))
    }

    pub(crate) async fn confirm_tool(
        &self,
        device: &str,
        command: &str,
        package: &str,
    ) -> Result<bool, String> {
        let _turn = self.pending.queue.lock().await;
        self.ask_locked("工具引导", |id| ApprovalEvent::BootstrapTool {
            id,
            device: device.into(),
            command: command.into(),
            package: package.into(),
        })
        .await
        .map(|choice| !matches!(choice, Decision::Deny))
    }

    pub(crate) async fn choose_tool_architecture(
        &self,
        device: &str,
        package: &str,
        architectures: Vec<String>,
    ) -> Result<Option<String>, String> {
        let _turn = self.pending.queue.lock().await;
        let choice = self
            .ask("设备架构", |id| ApprovalEvent::BootstrapArchitecture {
                id,
                device: device.into(),
                package: package.into(),
                architectures: architectures.clone(),
            })
            .await?;
        match choice {
            Decision::Choose(index) => architectures
                .get(index)
                .cloned()
                .map(Some)
                .ok_or_else(|| "所选架构不在发布清单中".into()),
            Decision::Deny => Ok(None),
            _ => Err("未选择设备架构".into()),
        }
    }

    pub(crate) async fn confirm_dependencies(
        &self,
        device: &str,
        packages: Vec<String>,
    ) -> Result<bool, String> {
        let _turn = self.pending.queue.lock().await;
        self.ask_locked("安装依赖", |id| ApprovalEvent::InstallDependencies {
            id,
            device: device.into(),
            packages,
        })
        .await
        .map(|choice| !matches!(choice, Decision::Deny))
    }

    pub(crate) async fn confirm_keep_newer(
        &self,
        device: &str,
        current: String,
        target: String,
    ) -> Result<bool, String> {
        let _turn = self.pending.queue.lock().await;
        self.ask_locked("保留较新依赖", |id| {
            ApprovalEvent::KeepNewerDependency {
                id,
                device: device.into(),
                current,
                target,
            }
        })
        .await
        .map(|choice| !matches!(choice, Decision::Deny))
    }

    pub(crate) async fn confirm_upgrade_plan(
        &self,
        device: &str,
        actions: Vec<String>,
    ) -> Result<bool, String> {
        let _turn = self.pending.queue.lock().await;
        self.ask_locked("安装计划", |id| ApprovalEvent::UpgradePlan {
            id,
            device: device.into(),
            actions,
        })
        .await
        .map(|d| !matches!(d, Decision::Deny))
    }

    async fn ask_locked(
        &self,
        action: &str,
        event: impl FnOnce(String) -> ApprovalEvent,
    ) -> Result<Decision, String> {
        match self.ask(action, event).await? {
            Decision::Choose(_) => Err("该确认不接受选项".into()),
            choice => Ok(choice),
        }
    }

    async fn ask(
        &self,
        action: &str,
        event: impl FnOnce(String) -> ApprovalEvent,
    ) -> Result<Decision, String> {
        let id = self.pending.next.fetch_add(1, Ordering::Relaxed);
        let (answer, decision) = oneshot::channel();
        self.pending
            .answers
            .lock()
            .expect("approval answers")
            .insert(id, answer);
        let _prompt = Prompt { approval: self, id };
        self.events
            .send(event(id.to_string()))
            .map_err(|_| format!("无法显示{}确认", action.trim_start()))?;
        let answer = tokio::time::timeout(Duration::from_secs(90), decision).await;
        match answer {
            Ok(Ok(choice)) => Ok(choice),
            Ok(Err(_)) => Err(format!("{action}确认通道已关闭")),
            Err(_) => Err(format!("{}确认已超时，请重新操作", action.trim_start())),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Request<'a> {
    approval: &'a Approval,
    package: &'a str,
    device: Option<&'a str>,
}

impl Request<'_> {
    pub(crate) async fn confirm(self, mirror: &str, destination: &Url) -> Result<(), String> {
        let grant = HttpRedirectGrant::for_redirect(mirror, destination)?;
        self.approval
            .request(" HTTP 取件", Some(&grant), |id| ApprovalEvent::Redirect {
                id,
                mirror: grant.mirror().into(),
                destination: grant.destination().into(),
                package: self.package.into(),
                device: self.device.map(str::to_owned),
            })
            .await
    }
}

struct Prompt<'a> {
    approval: &'a Approval,
    id: u64,
}

impl Drop for Prompt<'_> {
    fn drop(&mut self) {
        self.approval.pending.remove(self.id);
        let _ = self.approval.events.send(ApprovalEvent::Closed {
            id: self.id.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    async fn wait_for_events(shown: &Arc<Mutex<Vec<String>>>, count: usize) {
        for _ in 0..100 {
            if shown.lock().expect("shown events").len() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("approval event was not shown");
    }

    #[tokio::test]
    async fn approvals_are_shown_one_at_a_time() {
        let pending = Arc::new(PendingApprovals::default());
        let shown = Arc::new(Mutex::new(Vec::new()));
        let events = {
            let shown = Arc::clone(&shown);
            Channel::<ApprovalEvent>::new(move |body| {
                let event: Value = body.deserialize().unwrap();
                if event["kind"] != "closed" {
                    shown
                        .lock()
                        .expect("shown events")
                        .push(event["id"].as_str().unwrap().to_owned());
                }
                Ok(())
            })
        };
        let home = tempfile::tempdir().unwrap();
        let config = config::config_file_path(home.path());
        let approval = Approval::with_config(Arc::clone(&pending), events, &config);
        let first = tokio::spawn({
            let approval = approval.clone();
            async move {
                approval
                    .confirm_overwrite("one".into(), "@qa/tool@1.0.0".into(), vec![])
                    .await
            }
        });
        wait_for_events(&shown, 1).await;
        let second = tokio::spawn({
            let approval = approval.clone();
            async move {
                approval
                    .confirm_overwrite("two".into(), "@qa/tool@1.0.0".into(), vec![])
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(shown.lock().expect("shown events").len(), 1);
        let first_id = shown.lock().expect("shown events")[0].parse().unwrap();
        pending.answer(first_id, true, true);
        first.await.unwrap().unwrap();
        wait_for_events(&shown, 2).await;
        let second_id = shown.lock().expect("shown events")[1].parse().unwrap();
        pending.answer(second_id, true, false);
        second.await.unwrap().unwrap();
        assert!(!config.exists());
    }

    #[tokio::test]
    async fn overwrite_always_requires_a_fresh_decision_for_the_listed_paths() {
        let pending = Arc::new(PendingApprovals::default());
        let events = {
            let pending = Arc::clone(&pending);
            Channel::<ApprovalEvent>::new(move |body| {
                let event: Value = body.deserialize().unwrap();
                if event["kind"] != "closed" {
                    let id: u64 = event["id"].as_str().unwrap().parse().unwrap();
                    assert_eq!(
                        event,
                        json!({
                            "kind": "overwrite", "id": id.to_string(), "device": "board",
                            "package": "@qa/target@1.0.0", "paths": ["/lib/shared.so"]
                        })
                    );
                    pending.answer(id, id == 0, true);
                }
                Ok(())
            })
        };
        let home = tempfile::tempdir().unwrap();
        let path = config::config_file_path(home.path());
        let approval = Approval::with_config(pending, events, &path);
        let ask = || {
            approval.confirm_overwrite(
                "board".into(),
                "@qa/target@1.0.0".into(),
                vec!["/lib/shared.so".into()],
            )
        };
        ask().await.unwrap();
        assert_eq!(ask().await.unwrap_err(), "已取消覆盖设备文件");
        assert!(!path.exists());
    }

    #[test]
    fn record_mismatch_event_matches_the_ipc_contract() {
        let event = ApprovalEvent::RecordMismatch {
            id: "7".into(),
            device: "board".into(),
            package: "@qa/target@1.0.0".into(),
            records: vec![RecordMismatchNotice {
                directory: "@qa/a@1.0.0".into(),
                declared: "@qa/copied@9.9.9".into(),
                paths: vec!["/bin/tool".into()],
            }],
        };
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            json!({
                "kind":"recordMismatch",
                "id":"7",
                "device":"board",
                "package":"@qa/target@1.0.0",
                "records":[{"directory":"@qa/a@1.0.0","declared":"@qa/copied@9.9.9","paths":["/bin/tool"]}]
            })
        );
    }
}
