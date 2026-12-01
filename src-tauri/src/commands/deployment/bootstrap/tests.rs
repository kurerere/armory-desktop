use super::*;
use crate::approval::{ApprovalEvent, PendingApprovals};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
};
use tauri::ipc::Channel;

#[test]
fn self_install_uses_selected_version_and_self_uninstall_does_not_reinstall() {
    let target = Spec::parse("@qa/flock@1.2.0").unwrap();
    let candidate = "@qa/flock@latest";
    assert_eq!(
        action(
            Operation::Install,
            &target,
            candidate,
            "flock",
            ToolNeed::Unavailable
        ),
        Ok(Action::Install {
            spec: "@qa/flock@1.2.0".into(),
            selected: true
        })
    );
    assert_eq!(
        action(
            Operation::Uninstall,
            &target,
            candidate,
            "flock",
            ToolNeed::Unavailable
        ),
        Ok(Action::Ready)
    );
    assert_eq!(
        action(
            Operation::Uninstall,
            &Spec::parse("@qa/app").unwrap(),
            candidate,
            "flock",
            ToolNeed::Unavailable
        ),
        Ok(Action::Install {
            spec: candidate.into(),
            selected: false
        })
    );
}

#[test]
fn installed_but_old_tar_is_not_upgraded_behind_the_users_back() {
    let old = || ToolNeed::TooOld {
        detected: "3.7.6".into(),
        minimum: "3.7.7".into(),
    };
    let candidate = "@qa/archive@latest";
    assert!(action(
        Operation::Install,
        &Spec::parse("@qa/app@1.0.0").unwrap(),
        candidate,
        "tar",
        old()
    )
    .unwrap_err()
    .contains("3.7.6"));
    assert!(matches!(
        action(
            Operation::Install,
            &Spec::parse("@qa/archive@3.8.0").unwrap(),
            candidate,
            "tar",
            old()
        ),
        Ok(Action::Ready)
    ));
}

#[test]
fn architecture_options_preserve_mirror_order_and_exclude_invalid_values() {
    assert_eq!(
        validated_arches(
            "test",
            vec![
                "x86_64".into(),
                "arm64-generic".into(),
                "x86_64".into(),
                "../invalid".into()
            ]
        ),
        Ok(vec!["x86_64".into(), "arm64-generic".into()])
    );
    assert!(validated_arches("test", vec![]).is_err());
}

#[tokio::test]
async fn decline_after_missing_flock_does_not_open_ftp_or_fetch_install_metadata() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let telnet = listener.local_addr().unwrap().port();
    let (url, mirror) = catalog::tests::mirror(vec![catalog::tests::ok(
        serde_json::json!({"flockPackageName": "@qa/flock", "ecmpBaseURL":"https://login.invalid/fixture"}),
    )]);
    let server = thread::spawn(move || {
        let calls = mirror.join().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].starts_with("GET /v1/config HTTP/"));
        let (mut wire, _) = listener.accept().unwrap();
        wire.set_read_timeout(Some(std::time::Duration::from_secs(4)))
            .unwrap();
        let mut lines = BufReader::new(wire.try_clone().unwrap()).lines();
        let prompt = "[qa@fixture:/root]# ";
        for (message, want) in [
            ("login:".to_owned(), "qa"),
            ("Password:".to_owned(), "fixture"),
            (prompt.to_owned(), "flock -v"),
            (format!("flock -v\r\nnot found\r\n{prompt}"), "echo $?"),
            (format!("echo $?\r\n127\r\n{prompt}"), "flock --version"),
            (
                format!("flock --version\r\nnot found\r\n{prompt}"),
                "echo $?",
            ),
        ] {
            wire.write_all(message.as_bytes()).unwrap();
            assert_eq!(lines.next().unwrap().unwrap(), want);
        }
        write!(wire, "echo $?\r\n127\r\n{prompt}").unwrap();
        assert!(lines.next().is_none());
    });
    let repo = ConfiguredRepo {
        alias: None,
        url,
        token: None,
        original_token: None,
    };
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        telnet,
        user: "qa".into(),
        password: "fixture".into(),
        ftp: 0,
        ssh: 0,
        transport: Transport::Ftp,
    };
    let pending = Arc::new(PendingApprovals::default());
    let approval = Approval::new(
        pending.clone(),
        Channel::<ApprovalEvent>::new(move |event| {
            let raw: Value = event.deserialize().unwrap();
            if raw["kind"] != "closed" {
                assert_eq!(raw["kind"], "bootstrapTool");
                assert_eq!(raw["package"], "@qa/flock@latest");
                assert_eq!(raw["command"], "flock");
                pending.answer(raw["id"].as_str().unwrap().parse().unwrap(), false, false);
            }
            Ok(())
        }),
    );
    let device = DeviceTarget {
        alias: "fixture".into(),
        url: String::new(),
    };
    let mut phases = Vec::new();
    assert!(matches!(
        run(
            Request {
                endpoint: &ep,
                device: &device,
                target: "@qa/app@1.0.0",
                repo: Some(&repo),
                repo_alias: None,
                options: &InstallOptions::default(),
                local: None,
                configured_arch: None,
                operation: Operation::Uninstall,
                approval: &approval
            },
            &mut Vec::new(),
            &mut |phase| phases.push(phase)
        )
        .await,
        Ok(Outcome::Stop(InstallReceipt::Cancelled))
    ));
    assert_eq!(phases, [InstallPhase::Authorize]);
    server.join().unwrap();
}

#[tokio::test]
async fn online_missing_mapping_stops_before_the_first_device_probe() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        telnet: listener.local_addr().unwrap().port(),
        user: "qa".into(),
        password: "fixture".into(),
        ftp: 0,
        ssh: 0,
        transport: Transport::Ftp,
    };
    let (url, mirror) = catalog::tests::mirror(vec![catalog::tests::ok(
        serde_json::json!({"ecmpBaseURL":"https://login.invalid/fixture"}),
    )]);
    let repo = ConfiguredRepo {
        alias: None,
        url,
        token: None,
        original_token: None,
    };
    let device = DeviceTarget {
        alias: "fixture".into(),
        url: String::new(),
    };
    let approval = Approval::new(
        Arc::new(PendingApprovals::default()),
        Channel::new(|_| panic!("unexpected approval")),
    );
    assert!(matches!(run(Request {
        endpoint: &ep, device: &device, target: "@qa/tool@1.0.0", repo: Some(&repo), repo_alias: None,
        options: &InstallOptions::default(), local: None, configured_arch: None, operation: Operation::Install,
        approval: &approval,
    }, &mut Vec::new(), &mut |_| ()).await, Err(Failure::Rejected(reason)) if reason.contains("unamePackageName")));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(mirror.join().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires scripts/fixtures/sylix-bootstrap.py (isolated loopback Telnet/FTP)"]
async fn loopback_bootstrap_installs_missing_flock() {
    let doc = crate::config::load().await.unwrap();
    let ep = crate::commands::device_config::endpoint(&doc, "fixture").unwrap();
    assert_eq!(ep.host, "127.0.0.1");
    assert!(ep.ftp > 1024 && ep.telnet > 1024);
    let selected = crate::commands::device_config::list(&doc)
        .unwrap()
        .pop()
        .unwrap();
    let device = DeviceTarget {
        alias: selected.alias,
        url: selected.url,
    };
    let mirrors = crate::commands::ConfiguredRepositories::load()
        .await
        .unwrap();
    let repo = mirrors.select(None).unwrap();
    assert_eq!(repo.url, "http://127.0.0.1:9");
    let app = std::env::var_os("ARMORY_BOOTSTRAP_QA").unwrap();
    let local = Arc::new(LocalSource::open(std::path::Path::new(&app)).unwrap());
    let pending = Arc::new(PendingApprovals::default());
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let approval = Approval::new(
        pending.clone(),
        Channel::<ApprovalEvent>::new({
            let count = count.clone();
            move |event| {
                let raw: Value = event.deserialize().unwrap();
                let id = raw["id"].as_str().unwrap().parse().unwrap();
                match raw["kind"].as_str() {
                    Some("bootstrapTool") => {
                        assert_eq!(raw["package"], "@sylixos-middleware/flock@latest");
                        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        pending.answer(id, true, false);
                    }
                    Some("bootstrapArchitecture") => {
                        assert_eq!(
                            raw["architectures"],
                            serde_json::json!(["arm32", "arm64-generic"])
                        );
                        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        pending.choose(id, 1);
                    }
                    Some("closed") => (),
                    _ => panic!("unexpected approval"),
                }
                Ok(())
            }
        }),
    );
    let mut notices = Vec::new();
    let source = local.root_spec().to_owned();
    let outcome = run(
        Request {
            endpoint: &ep,
            device: &device,
            target: &source,
            repo: Some(repo),
            repo_alias: None,
            options: &InstallOptions::default(),
            local: Some(local),
            configured_arch: None,
            operation: Operation::Uninstall,
            approval: &approval,
        },
        &mut notices,
        &mut |_| (),
    )
    .await;
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 2);
    if std::env::var("ARMORY_QA_LOSE_REGISTRY_ACK").as_deref() == Ok("1") {
        assert!(matches!(outcome, Err(Failure::Unconfirmed(_))));
        assert!(notices.is_empty());
        return;
    }
    assert!(
        matches!(outcome, Ok(Outcome::Continue { arch: Some(ref arch), .. }) if arch == "arm64-generic")
    );
    assert_eq!(
        notices,
        ["已安装 SylixOS 工具 @sylixos-middleware/flock@1.0.0"]
    );
}
