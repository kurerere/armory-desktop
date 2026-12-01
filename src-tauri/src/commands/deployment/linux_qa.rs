use super::{
    apply::{execute, ApplyApproval, Install, InstallItem},
    lease::Lease,
    ownership::Record,
    removal::{execute as uninstall, RemovalReceipt},
    transaction::Failure,
    InstallPhase, UninstallPhase,
};
use crate::commands::{
    device::Connection,
    device_config::{Endpoint, Transport},
    download::payload::Payload,
};
use flate2::{write::GzEncoder, Compression};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    io::{Read, Write},
    path::Path,
};

fn item(version: &str, bytes: &[u8]) -> InstallItem {
    item_at("opt", version, bytes, &[])
}

fn item_at(root: &str, version: &str, bytes: &[u8], hooks: &[(&str, &[u8])]) -> InstallItem {
    named_item_at("tool", root, version, bytes, hooks)
}

fn named_item_at(
    name: &str,
    root: &str,
    version: &str,
    bytes: &[u8],
    hooks: &[(&str, &[u8])],
) -> InstallItem {
    fixture_item(
        &format!("@qa/{name}@{version}"),
        root,
        &[(name, bytes, 0o755)],
        hooks,
    )
}

fn fixture_item(
    spec: &str,
    root: &str,
    files: &[(&str, &[u8], u32)],
    hooks: &[(&str, &[u8])],
) -> InstallItem {
    let archive = tempfile::NamedTempFile::new().unwrap();
    let mut tar = tar::Builder::new(GzEncoder::new(
        archive.reopen().unwrap(),
        Compression::fast(),
    ));
    let parent = format!("{root}/armory-qa");
    for dir in [root, &parent] {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Directory);
        h.set_mode(0o755);
        h.set_size(0);
        tar.append_data(&mut h, dir, std::io::empty()).unwrap();
    }
    let mut paths = Vec::new();
    for &(file, bytes, mode) in files {
        let path = format!("{parent}/{file}");
        let mut h = tar::Header::new_gnu();
        h.set_mode(mode);
        h.set_size(bytes.len() as u64);
        tar.append_data(&mut h, &path, bytes).unwrap();
        paths.push(path);
    }
    for (name, script) in hooks {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o700);
        h.set_size(script.len() as u64);
        tar.append_data(&mut h, format!(".amr/{name}"), *script)
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    let payload = Payload {
        archive,
        files: paths,
        scripts: hooks.iter().map(|(name, _)| (*name).into()).collect(),
        registry: vec![],
        directories: vec![root.into(), parent],
    };
    let record = Record::from_payload(spec, &payload).unwrap();
    InstallItem { payload, record }
}

fn contents(endpoint: &Endpoint, path: &str) -> Vec<u8> {
    let Connection::Linux(_, sftp) = Connection::open(endpoint).unwrap() else {
        panic!("expected SFTP")
    };
    let mut file = sftp.open(Path::new(path)).unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    bytes
}

fn independent_lock_probe(endpoint: &Endpoint) -> i32 {
    let Connection::Linux(ssh, _) = Connection::open(endpoint).unwrap() else {
        panic!("expected SSH")
    };
    let mut command = ssh.channel_session().unwrap();
    command
        .exec("exec 9>>/tmp/.amr/locks/apm.lock || exit 2; flock -n -x 9")
        .unwrap();
    command.wait_eof().unwrap();
    command.wait_close().unwrap();
    command.exit_status().unwrap()
}

fn verify_foreign_lock_excludes_desktop(ep: &Endpoint) {
    let Connection::Linux(ssh, _) = Connection::open(ep).unwrap() else {
        panic!("expected SSH")
    };
    let mut holder = ssh.channel_session().unwrap();
    holder.exec("exec 9>/tmp/.amr/locks/apm.lock && flock -xn 9 || exit 1; echo qa-ready; read -r release").unwrap();
    let mut ready = [0; 9];
    holder.read_exact(&mut ready).unwrap();
    assert_eq!(&ready, b"qa-ready\n");
    assert!(
        matches!(Lease::acquire(ep), Err(Failure::Rejected(reason)) if reason.contains("未取得设备安装锁"))
    );
    holder.write_all(b"release\n").unwrap();
    holder.send_eof().unwrap();
    holder.wait_eof().unwrap();
    holder.wait_close().unwrap();
    assert_eq!(holder.exit_status().unwrap(), 0);
}

#[test]
#[ignore = "requires scripts/fixtures/ssh-device.sh (disposable, pinned loopback OpenSSH)"]
fn isolated_openssh_device() {
    let fixture = |key| std::env::var(key).expect("launch with scripts/fixtures/ssh-device.sh");
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: "qa".into(),
        password: fixture("ARMORY_QA_SSH_PASSWORD"),
        ssh: fixture("ARMORY_QA_SSH_PORT").parse().unwrap(),
        ftp: 0,
        telnet: 0,
        transport: Transport::Ssh,
    };
    let nonce = fixture("ARMORY_QA_SSH_CHALLENGE");
    assert!(ep.ssh > 1024 && nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(Connection::open(&ep)
        .unwrap()
        .entries("/opt")
        .unwrap()
        .iter()
        .any(|e| e.directory && e.name == nonce));
    let held = Lease::acquire(&ep).unwrap();
    assert_eq!(independent_lock_probe(&ep), 1);
    assert!(
        matches!(Lease::acquire(&ep), Err(Failure::Rejected(e)) if e.contains("未取得设备安装锁"))
    );
    held.release().unwrap();
    assert_eq!(independent_lock_probe(&ep), 0);
    let mut expected = BTreeSet::new();
    let no_hooks = |_| panic!("script-free operation requested approval");
    for (version, body) in [
        ("1.0.0", b"first".as_slice()),
        ("2.0.0", b"second".as_slice()),
    ] {
        let package = item(version, body);
        let dir = package.record.dir();
        let phases = RefCell::new(Vec::new());
        execute(
            &ep,
            &expected,
            Install(vec![package], &|p| phases.borrow_mut().push(p)),
            no_hooks,
        )
        .unwrap();
        let mut expected_phases = vec![
            InstallPhase::ConnectForInstall,
            InstallPhase::PrepareLockDirectory,
            InstallPhase::OpenLockSession,
            InstallPhase::Lock,
            InstallPhase::RecheckInventory,
            InstallPhase::ReadRecords {
                completed: 0,
                total: expected.len(),
            },
        ];
        if !expected.is_empty() {
            expected_phases.push(InstallPhase::ReadRecords {
                completed: expected.len(),
                total: expected.len(),
            });
        }
        expected_phases.extend([
            InstallPhase::CheckInstallPlan,
            InstallPhase::InspectPaths {
                completed: 0,
                total: 1,
            },
            InstallPhase::InspectPaths {
                completed: 1,
                total: 1,
            },
            InstallPhase::PrepareUpload,
        ]);
        if std::env::var_os("ARMORY_QA_NO_TAR").is_none() {
            expected_phases.extend([
                InstallPhase::PackFiles {
                    completed: 0,
                    total: 1,
                },
                InstallPhase::PackFiles {
                    completed: 1,
                    total: 1,
                },
            ]);
            let bytes: Vec<_> = phases
                .borrow()
                .iter()
                .filter_map(|phase| match phase {
                    InstallPhase::UploadArchive { completed, total } => Some((*completed, *total)),
                    _ => None,
                })
                .collect();
            assert!(bytes.len() >= 2);
            let size = bytes[0].1;
            assert!(size > 0);
            assert_eq!(bytes[0], (0, size));
            assert_eq!(bytes.last(), Some(&(size, size)));
            assert!(bytes.windows(2).all(|p| p[0].0 < p[1].0 && p[1].1 == size));
            expected_phases.extend(
                bytes
                    .iter()
                    .map(|&(completed, total)| InstallPhase::UploadArchive { completed, total }),
            );
        } else {
            expected_phases.extend([
                InstallPhase::UploadFiles {
                    completed: 0,
                    total: 1,
                },
                InstallPhase::UploadFiles {
                    completed: 1,
                    total: 1,
                },
            ]);
        }
        if !expected.is_empty() {
            expected_phases.extend([
                InstallPhase::BackupFiles {
                    completed: 0,
                    total: 1,
                },
                InstallPhase::BackupFiles {
                    completed: 1,
                    total: 1,
                },
            ]);
        }
        if std::env::var_os("ARMORY_QA_NO_TAR").is_none() {
            expected_phases.push(InstallPhase::Unpack);
        }
        expected_phases.extend([
            InstallPhase::Finalize,
            InstallPhase::Flush,
            InstallPhase::Cleanup,
        ]);
        assert_eq!(*phases.borrow(), expected_phases);
        assert_eq!(contents(&ep, "/opt/armory-qa/tool"), body);
        let record_path = format!("{dir}/amr.json");
        let trusted = contents(&ep, &record_path);
        let receipt: Record = serde_json::from_slice(&trusted).unwrap();
        assert_eq!(receipt.version, version);
        expected = BTreeSet::from([receipt.spec()]);
        if version == "2.0.0" {
            let removals = RefCell::new(Vec::new());
            let report = |p| removals.borrow_mut().push(p);
            assert!(matches!(
                uninstall(&ep, "@qa/tool@1.0.0", None, &report),
                Err(Failure::Rejected(_))
            ));
            assert_eq!(*removals.borrow(), [UninstallPhase::ReadInventory]);
            removals.borrow_mut().clear();
            assert_eq!(contents(&ep, "/opt/armory-qa/tool"), body);
            assert_eq!(
                uninstall(&ep, &receipt.spec(), None, &report).unwrap(),
                RemovalReceipt::Uninstalled
            );
            use UninstallPhase::*;
            let reported = removals.borrow();
            let stages: Vec<_> = reported
                .iter()
                .copied()
                .filter(|stage| !matches!(stage, RegistrationEntries { .. }))
                .collect();
            assert_eq!(
                stages,
                [
                    ReadInventory,
                    CheckScript,
                    Prepare,
                    Remove,
                    RemoveRegistration,
                    Flush
                ]
            );
            let entries: Vec<_> = reported
                .iter()
                .filter_map(|stage| match stage {
                    RegistrationEntries { completed, total } => Some((*completed, *total)),
                    _ => None,
                })
                .collect();
            let total = entries[0].1;
            assert!(total >= 3);
            assert_eq!(
                entries,
                (0..=total)
                    .map(|completed| (completed, total))
                    .collect::<Vec<_>>()
            );
        }
    }
    assert!(Connection::open(&ep)
        .unwrap()
        .inventory()
        .unwrap()
        .is_empty());
    verify_shared_ownership(&ep);
    verify_registry_mismatch(&ep);
    verify_unrelated_corrupt_registry(&ep);
    verify_openssh_hooks(&ep);
    if std::env::var_os("ARMORY_QA_NO_TAR").is_none() {
        verify_restore_after_post_hook_failure(&ep);
    }
    verify_payload_directory_visibility(&ep);
    verify_failed_uninstall(&ep);
    verify_multi_file_install(&ep);
}

fn verify_multi_file_install(ep: &Endpoint) {
    let names: Vec<_> = (0..24).map(|i| format!("binary-{i}")).collect();
    let mut seed = 17u32;
    let payload: Vec<_> = (0..256 * 1024)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), payload.as_slice(), 0o755))
        .collect();
    let kit = fixture_item("@qa/binaries@1.0.0", "opt", &files, &[]);
    let started = std::time::Instant::now();
    fixture_apply(ep, Install(vec![kit], &|_| ())).unwrap();
    eprintln!("24 files / 6 MiB install: {:?}", started.elapsed());
    for name in names {
        assert_eq!(contents(ep, &format!("/opt/armory-qa/{name}")), payload);
    }
}

fn installed_record(ep: &Endpoint, path: &str) -> Record {
    serde_json::from_slice(&contents(ep, &format!("{path}/amr.json"))).unwrap()
}

fn no_approval(_: ApplyApproval) -> Result<(), String> {
    panic!("script-free operation requested approval")
}

fn fixture_apply(ep: &Endpoint, change: Install<'_>) -> Result<Vec<String>, Failure> {
    let inventory = Connection::open(ep).unwrap().inventory().unwrap();
    let expected = inventory.iter().map(|r| r.spec()).collect();
    execute(ep, &expected, change, |_| panic!("unexpected approval"))
}

fn verify_unrelated_corrupt_registry(ep: &Endpoint) {
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    let namespace = "/var/lib/amr/@qa-broken";
    let broken = format!("{namespace}/malformed@1.0.0");
    let missing = format!("{namespace}/missing@1.0.0");
    let invalid = format!("{broken}/amr.json");
    let raw = b"{\"invalid-legacy-record\"";
    for path in [namespace, &broken, &missing] {
        sftp.mkdir(Path::new(path), 0o755).unwrap();
    }
    let mut file = sftp.create(Path::new(&invalid)).unwrap();
    file.write_all(raw).unwrap();
    file.close().unwrap();

    let name = "clean-unrelated";
    let live = format!("/opt/armory-qa/{name}");
    let make = |version, body| named_item_at(name, "opt", version, body, &[]);
    let initial = BTreeSet::from([
        "@qa-broken/malformed@1.0.0".into(),
        "@qa-broken/missing@1.0.0".into(),
    ]);
    let denied = |item| {
        execute(ep, &initial, Install(vec![item], &|_| ()), |_| {
            panic!("selected damaged records must stop first")
        })
    };
    for spec in ["@qa-broken/malformed@2.0.0", "@qa-broken/missing@2.0.0"] {
        assert!(
            matches!(denied(fixture_item(spec, "opt", &[(name, b"never", 0o600)], &[])),
            Err(Failure::Rejected(reason)) if reason.contains("旧安装记录缺失或损坏"))
        );
        assert!(sftp.lstat(Path::new(&live)).is_err());
    }

    const CLEAN: &str = "@qa/clean-unrelated@1.0.0";
    execute(
        ep,
        &initial,
        Install(vec![make("1.0.0", b"new unrelated payload")], &|_| ()),
        |_| panic!("no file collision"),
    )
    .unwrap();
    let mut with_clean = initial.clone();
    with_clean.insert(CLEAN.into());
    let covered = execute(
        ep,
        &with_clean,
        Install(vec![make("2.0.0", b"must not overwrite")], &|_| ()),
        |request| {
            let ApplyApproval::Overwrite(paths) = request else {
                panic!("existing file needs explicit approval")
            };
            assert_eq!(paths, [live.clone()]);
            Err("fixture rejected overwrite".into())
        },
    );
    assert_eq!(
        covered,
        Err(Failure::Rejected("fixture rejected overwrite".into()))
    );
    assert_eq!(contents(ep, &live), b"new unrelated payload");
    assert_eq!(
        uninstall(ep, CLEAN, None, &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
    assert_eq!(contents(ep, &invalid), raw);
    assert!(sftp.readdir(Path::new(&missing)).unwrap().is_empty());
    assert!(sftp.lstat(Path::new(&live)).is_err());

    sftp.unlink(Path::new(&invalid)).unwrap();
    for path in [&broken, &missing, namespace] {
        sftp.rmdir(Path::new(path)).unwrap();
    }
}

fn verify_shared_ownership(ep: &Endpoint) {
    const V1: &str = "@qa/tool@1.0.0";
    const V2: &str = "@qa/tool@2.0.0";
    const PEER: &str = "@qa/other@1.0.0";
    const SHARED: &str = "/opt/armory-qa/tool";
    const DROPPED: &str = "/opt/armory-qa/dropped";
    const STAMP: u64 = 946684800;
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    let install = |pkg| fixture_apply(ep, Install(vec![pkg], &|_| ()));
    let dir = |spec: &str| format!("/var/lib/amr/{spec}");
    let remove = |spec: &str| {
        assert_eq!(
            uninstall(ep, spec, None, &|_| ()).unwrap(),
            RemovalReceipt::Uninstalled
        );
        assert!(sftp.lstat(Path::new(&dir(spec))).is_err());
    };
    let shared_files: &[(&str, &[u8], u32)] =
        &[("tool", b"shared", 0o755), ("dropped", b"drop", 0o644)];
    assert!(install(fixture_item(V1, "opt", shared_files, &[]))
        .unwrap()
        .is_empty());
    for path in [SHARED, DROPPED] {
        sftp.setstat(
            Path::new(path),
            ssh2::FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: None,
                atime: Some(STAMP),
                mtime: Some(STAMP),
            },
        )
        .unwrap();
    }
    let unchanged = || {
        for (path, bytes) in [
            (SHARED, b"shared".as_slice()),
            (DROPPED, b"drop".as_slice()),
        ] {
            assert_eq!(contents(ep, path), bytes);
            assert_eq!(
                sftp.stat(Path::new(path)).unwrap().mtime,
                Some(STAMP),
                "rewrote {path}"
            );
        }
    };
    let other = || fixture_item(PEER, "opt", shared_files, &[]);
    let expected = BTreeSet::from([V1.to_owned()]);
    let duplicate = execute(
        ep,
        &expected,
        Install(
            vec![other(), fixture_item(V1, "opt", shared_files, &[])],
            &|_| (),
        ),
        |_| panic!("duplicate paths cannot be approved"),
    );
    assert!(
        matches!(duplicate, Err(Failure::Rejected(ref reason)) if reason.contains(PEER) && reason.contains(V1)),
        "{duplicate:?}"
    );
    unchanged();
    let approve = |expected: Vec<&'static str>, allow| {
        move |request| {
            let ApplyApproval::Overwrite(paths) = request else {
                panic!("expected overwrite notice")
            };
            assert_eq!(paths, expected);
            if allow {
                Ok(())
            } else {
                Err("cancelled overwrite".into())
            }
        }
    };
    assert_eq!(
        execute(
            ep,
            &expected,
            Install(vec![other()], &|_| ()),
            approve(vec![DROPPED, SHARED], false)
        ),
        Err(Failure::Rejected("cancelled overwrite".into()))
    );
    unchanged();
    assert!(sftp.lstat(Path::new(&dir(PEER))).is_err());
    execute(
        ep,
        &expected,
        Install(vec![other()], &|_| ()),
        approve(vec![DROPPED, SHARED], true),
    )
    .unwrap();
    assert_ne!(
        sftp.stat(Path::new(SHARED)).unwrap().mtime,
        Some(STAMP),
        "an authorized overwrite must publish even when bytes match"
    );
    let peer = installed_record(ep, &dir(PEER));
    let expected = BTreeSet::from([V1.to_owned(), PEER.to_owned()]);
    let upgrade = || {
        fixture_item(
            V2,
            "opt",
            &[
                ("tool", b"new shared", 0o644),
                ("replacement", b"v2", 0o755),
            ],
            &[],
        )
    };
    execute(
        ep,
        &expected,
        Install(vec![upgrade()], &|_| ()),
        approve(vec![SHARED], true),
    )
    .unwrap();
    assert_eq!(contents(ep, SHARED), b"new shared");
    let expected_mode = if std::env::var_os("ARMORY_QA_NO_TAR").is_some() {
        0o777
    } else {
        0o644
    };
    assert_eq!(
        sftp.stat(Path::new(SHARED)).unwrap().perm.unwrap() & 0o777,
        expected_mode
    );
    assert!(!installed_record(ep, &dir(V2))
        .files
        .iter()
        .any(|f| f == DROPPED));
    assert!(sftp.lstat(Path::new(&dir(V1))).is_err());
    assert_eq!(contents(ep, DROPPED), b"drop");
    remove(V2);
    assert!(
        sftp.lstat(Path::new(SHARED)).is_err(),
        "The uninstall script removes shared files"
    );
    assert!(sftp.lstat(Path::new("/opt/armory-qa/replacement")).is_err());
    assert_eq!(installed_record(ep, &dir(PEER)), peer);
    assert_eq!(contents(ep, DROPPED), b"drop");
    remove(PEER);
    for path in [SHARED, DROPPED] {
        assert!(sftp.lstat(Path::new(path)).is_err());
    }

    let drift = "@qa/customized@1.0.0";
    let tracked = fixture_item(
        drift,
        "opt",
        &[("changed", b"first", 0o644), ("missing", b"gone", 0o644)],
        &[],
    );
    assert!(install(tracked).unwrap().is_empty());
    let changed = "/opt/armory-qa/changed";
    let mut edited = sftp.create(Path::new(changed)).unwrap();
    edited.write_all(b"local").unwrap();
    edited.close().unwrap();
    sftp.unlink(Path::new("/opt/armory-qa/missing")).unwrap();
    remove(drift);
    assert!(sftp.lstat(Path::new(changed)).is_err());

    let legacy = "@qa/legacy@1.0.0";
    let path = "/opt/armory-qa/legacy";
    assert!(
        install(named_item_at("legacy", "opt", "1.0.0", b"keep", &[]))
            .unwrap()
            .is_empty()
    );
    remove(legacy);
    assert!(sftp.lstat(Path::new(path)).is_err());
    assert!(Connection::open(ep)
        .unwrap()
        .inventory()
        .unwrap()
        .is_empty());
}

fn verify_registry_mismatch(ep: &Endpoint) {
    let no_approval = |_| panic!("script-free operation requested approval");
    let target = item("1.0.0", b"target");
    let other = named_item_at("other", "opt", "1.0.0", b"other", &[]);
    let target_spec = target.record.spec();
    let other_spec = other.record.spec();
    execute(
        ep,
        &BTreeSet::new(),
        Install(vec![target], &|_| ()),
        no_approval,
    )
    .unwrap();
    execute(
        ep,
        &BTreeSet::from([target_spec.clone()]),
        Install(vec![other], &|_| ()),
        no_approval,
    )
    .unwrap();
    let mut expected = BTreeSet::from([target_spec, other_spec]);
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    let other_dir = "/var/lib/amr/@qa/other@1.0.0";
    let record_path = format!("{other_dir}/amr.json");
    let mut doc: serde_json::Value = serde_json::from_slice(&contents(ep, &record_path)).unwrap();
    doc["name"] = "copied".into();
    doc["version"] = "9.9.9".into();
    let mut file = sftp.create(Path::new(&record_path)).unwrap();
    file.write_all(&serde_json::to_vec_pretty(&doc).unwrap())
        .unwrap();
    file.close().unwrap();

    execute(
        ep,
        &expected,
        Install(vec![item("1.0.0", b"new target")], &|_| ()),
        no_approval,
    )
    .unwrap();
    assert_eq!(contents(ep, "/opt/armory-qa/tool"), b"new target");
    uninstall(ep, "@qa/tool@1.0.0", None, &|_| ()).unwrap();
    expected.remove("@qa/tool@1.0.0");
    assert!(sftp.stat(Path::new("/opt/armory-qa/tool")).is_err());

    let overlapping = || fixture_item("@qa/reuse@1.0.0", "opt", &[("other", b"other", 0o755)], &[]);
    for allow in [false, true] {
        let mut noticed = false;
        let result = execute(
            ep,
            &expected,
            Install(vec![overlapping()], &|_| ()),
            |request| {
                if let ApplyApproval::Overwrite(paths) = request {
                    assert_eq!(paths, ["/opt/armory-qa/other"]);
                    return Ok(());
                }
                let ApplyApproval::RegistryMismatch(records) = request else {
                    panic!("unexpected hook authorization")
                };
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].directory, "@qa/other@1.0.0");
                assert_eq!(records[0].declared, "@qa/copied@9.9.9");
                assert_eq!(records[0].paths, ["/opt/armory-qa/other"]);
                noticed = true;
                if allow {
                    Ok(())
                } else {
                    Err("cancelled".into())
                }
            },
        );
        assert!(noticed);
        assert_eq!(result.is_ok(), allow);
        assert_eq!(contents(ep, "/opt/armory-qa/other"), b"other");
    }
    let _runtime = tokio::runtime::Runtime::new().unwrap();
    let _entered = _runtime.enter();
    let (url, requests) = crate::commands::catalog::tests::mirror(vec![
        r#"{"status":-1,"message":"dependency service unavailable"}"#.into(),
        crate::commands::catalog::tests::ok(
            serde_json::json!([{"namespace":"qa", "name":"reuse", "version":"1.0.0"}]),
        ),
        crate::commands::catalog::tests::ok(serde_json::json!([])),
    ]);
    let repo = crate::commands::ConfiguredRepo {
        alias: None,
        url,
        token: None,
        original_token: None,
    };
    let other = "@qa/other@1.0.0";
    assert!(matches!(
        uninstall(ep, other, Some(&repo), &|_| ()).unwrap(),
        RemovalReceipt::DependencyCheckFailed { .. }
    ));
    assert_eq!(contents(ep, "/opt/armory-qa/other"), b"other");
    assert_eq!(
        uninstall(ep, other, Some(&repo), &|_| ()).unwrap(),
        RemovalReceipt::Dependents {
            packages: BTreeSet::from(["@qa/reuse@1.0.0".into()])
        }
    );
    assert_eq!(contents(ep, "/opt/armory-qa/other"), b"other");
    assert_eq!(
        uninstall(ep, other, None, &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
    assert!(sftp.lstat(Path::new(other_dir)).is_err());
    assert!(sftp.lstat(Path::new("/opt/armory-qa/other")).is_err());

    let reuse_dir = "/var/lib/amr/@qa/reuse@1.0.0";
    sftp.unlink(Path::new(&format!("{reuse_dir}/amr.json")))
        .unwrap();
    let script_path = format!("{reuse_dir}/uninst.sh");
    let script_backup = format!("{reuse_dir}/uninst.saved");
    sftp.rename(Path::new(&script_path), Path::new(&script_backup), None)
        .unwrap();
    assert!(
        matches!(uninstall(ep, "@qa/reuse@1.0.0", Some(&repo), &|_| ()), Err(Failure::Rejected(reason)) if reason.contains("缺少可用的卸载脚本"))
    );
    sftp.rename(Path::new(&script_backup), Path::new(&script_path), None)
        .unwrap();
    assert_eq!(
        uninstall(ep, "@qa/reuse@1.0.0", Some(&repo), &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
    let requests = requests.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|r| r.starts_with("GET /v1/dependents?")));
    assert!(Connection::open(ep)
        .unwrap()
        .inventory()
        .unwrap()
        .is_empty());
}

fn verify_failed_uninstall(ep: &Endpoint) {
    let item = named_item_at("failed-uninstall", "opt", "1.0.0", b"fixture", &[]);
    let spec = item.record.spec();
    let dir = item.record.dir();
    fixture_apply(ep, Install(vec![item], &|_| ())).unwrap();
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    let mut script = sftp.create(Path::new(&format!("{dir}/uninst.sh"))).unwrap();
    script.write_all(b"exit 19\n").unwrap();
    script.close().unwrap();
    assert!(matches!(uninstall(ep, &spec, None, &|_| ()),
        Err(Failure::Unconfirmed(reason)) if reason.contains("返回状态 19")));
    assert!(sftp.stat(Path::new(&dir)).unwrap().is_dir());
    assert_eq!(contents(ep, "/opt/armory-qa/failed-uninstall"), b"fixture");
}

fn verify_restore_after_post_hook_failure(ep: &Endpoint) {
    const OLD: &str = "@qa/tool@1.0.0";
    const LIVE: &str = "/opt/armory-qa/tool";
    const OLD_DIR: &str = "/var/lib/amr/@qa/tool@1.0.0";
    const NEW_DIR: &str = "/var/lib/amr/@qa/tool@2.0.0";
    execute(
        ep,
        &BTreeSet::new(),
        Install(vec![item("1.0.0", b"old")], &|_| ()),
        no_approval,
    )
    .unwrap();
    assert_eq!(contents(ep, LIVE), b"old");
    let recorded = contents(ep, &format!("{OLD_DIR}/amr.json"));
    let failing = item_at("opt", "2.0.0", b"new", &[("postinst.sh", b"exit 19\n")]);
    assert!(matches!(
        execute(
            ep,
            &BTreeSet::from([OLD.into()]),
            Install(vec![failing], &|_| ()),
            no_approval
        ),
        Err(Failure::Unconfirmed(reason)) if reason.contains("返回状态 19")
    ));
    assert_eq!(contents(ep, LIVE), b"old");
    assert_eq!(contents(ep, &format!("{OLD_DIR}/amr.json")), recorded);
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    for path in [NEW_DIR, "/var/lib/amr/@qa/tool@2.0.0.upgrading"] {
        assert!(sftp.lstat(Path::new(path)).is_err(), "left {path}");
    }
    if let Ok(entries) = sftp.readdir(Path::new("/tmp/.amr/backups")) {
        for (path, _) in entries {
            let name = path.to_str().unwrap().rsplit('/').next().unwrap();
            assert!(matches!(name, "." | ".."), "left backup {name}");
        }
    }
    assert_eq!(
        Connection::open(ep)
            .unwrap()
            .inventory()
            .unwrap()
            .iter()
            .map(|row| row.spec())
            .collect::<Vec<_>>(),
        [OLD]
    );
    assert_eq!(
        uninstall(ep, OLD, None, &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
}

fn verify_payload_directory_visibility(ep: &Endpoint) {
    const ROOT: &str = "/opt/qa-late-directory";
    const INNER: &str = "/opt/qa-late-directory/armory-qa";
    const LEAF: &str = "/opt/qa-late-directory/armory-qa/tool";
    const SPEC: &str = "@qa/tool@7.1.0";
    let direct = std::env::var_os("ARMORY_QA_NO_TAR").is_some();
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    assert!(sftp.lstat(Path::new(ROOT)).is_err());
    let pre = if direct {
        format!("test \"$(cat '{LEAF}')\" = directory-fixture\n")
    } else {
        format!("test ! -e '{ROOT}'\ntest ! -e '{LEAF}'\n")
    };
    let post = format!("test \"$(cat '{LEAF}')\" = directory-fixture\n");
    let fixture = item_at(
        "opt/qa-late-directory",
        "7.1.0",
        b"directory-fixture",
        &[
            ("preinst.sh", pre.as_bytes()),
            ("postinst.sh", post.as_bytes()),
        ],
    );
    execute(
        ep,
        &BTreeSet::new(),
        Install(vec![fixture], &|_| ()),
        no_approval,
    )
    .unwrap();
    assert_eq!(contents(ep, LEAF), b"directory-fixture");
    assert_eq!(
        uninstall(ep, SPEC, None, &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
    assert!(sftp.lstat(Path::new(LEAF)).is_err());
    for path in [INNER, ROOT] {
        sftp.rmdir(Path::new(path)).unwrap();
    }
}

fn verify_openssh_hooks(ep: &Endpoint) {
    let direct = std::env::var_os("ARMORY_QA_NO_TAR").is_some();
    let first_pre: &[u8] = if direct {
        b"test \"$(cat /opt/armory-qa/tool)\" = first\nprintf 'pre1\\n' > /opt/armory-qa/hooks\n"
    } else {
        b"test ! -e /opt/armory-qa/tool\nprintf 'pre1\\n' > /opt/armory-qa/hooks\n"
    };
    let first = || {
        item_at("opt", "1.0.0", b"first", &[
            ("preinst.sh", first_pre),
            ("postinst.sh", b"test \"$(cat /opt/armory-qa/tool)\" = first\ntest ! -d /var/lib/amr/@qa/tool@1.0.0\nprintf 'post1\\n' >> /opt/armory-qa/hooks\n"),
            ("prerm.sh", b"exit 79\n"),
            ("postrm.sh", b"exit 79\n"),
        ])
    };
    let second_pre = if direct {
        "test \"$(cat /opt/armory-qa/tool)\" = second\ntest -d /var/lib/amr/@qa/tool@1.0.0\nprintf 'pre2\\n' >> /opt/armory-qa/hooks\n".to_owned()
    } else {
        "test \"$(cat /opt/armory-qa/tool)\" = first\ntest -d /var/lib/amr/@qa/tool@1.0.0\n\
            printf migrated > /opt/armory-qa/tool\n\
            test \"$(cat '/tmp/.amr/backups/opt/armory-qa/tool&@qa_tool_1.0.0')\" = first\n\
            printf 'pre2\\n' >> /opt/armory-qa/hooks\n"
            .to_owned()
    };
    let second = item_at("opt", "2.0.0", b"second", &[
        ("preinst.sh", second_pre.as_bytes()),
        ("postinst.sh", b"test \"$(cat /opt/armory-qa/tool)\" = second\ntest ! -d /var/lib/amr/@qa/tool@2.0.0\nprintf 'post2\\n' >> /opt/armory-qa/hooks\n"),
        ("prerm.sh", b"test \"$(cat /opt/armory-qa/tool)\" = second\nprintf 'prerm2\\n' >> /opt/armory-qa/hooks\n"),
        ("postrm.sh", b"test ! -e /opt/armory-qa/tool\ntest -d /var/lib/amr/@qa/tool@2.0.0\nprintf 'postrm2\\n' >> /opt/armory-qa/hooks\n"),
    ]);
    let trace = "/opt/armory-qa/hooks";
    let tool = "/opt/armory-qa/tool";
    let Connection::Linux(_, sftp) = Connection::open(ep).unwrap() else {
        panic!("expected SFTP")
    };
    let no_packages = BTreeSet::new();
    let no_approval = |_: ApplyApproval| -> Result<(), String> {
        panic!("script-free operation requested approval")
    };
    assert!(sftp.stat(Path::new(trace)).is_err() && sftp.stat(Path::new(tool)).is_err());
    assert!(Connection::open(ep)
        .unwrap()
        .inventory()
        .unwrap()
        .is_empty());
    execute(
        ep,
        &no_packages,
        Install(vec![first()], &|_| ()),
        no_approval,
    )
    .unwrap();
    let old = installed_record(ep, "/var/lib/amr/@qa/tool@1.0.0");
    assert_eq!(contents(ep, trace), b"pre1\npost1\n");
    execute(
        ep,
        &BTreeSet::from([old.spec()]),
        Install(vec![second], &|_| ()),
        no_approval,
    )
    .unwrap();
    let new = installed_record(ep, "/var/lib/amr/@qa/tool@2.0.0");
    assert!(sftp.stat(Path::new(&old.dir())).is_err());
    assert_eq!(contents(ep, trace), b"pre1\npost1\npre2\npost2\n");
    assert_eq!(
        uninstall(ep, &new.spec(), None, &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
    assert!(sftp.stat(Path::new(tool)).is_err() && sftp.stat(Path::new(&new.dir())).is_err());
    assert_eq!(
        contents(ep, trace),
        b"pre1\npost1\npre2\npost2\nprerm2\npostrm2\n"
    );
    sftp.unlink(Path::new(trace)).unwrap();

    let assert_missing = |path: &str| {
        let err = sftp.lstat(Path::new(path)).unwrap_err();
        assert_eq!(err.code(), ssh2::ErrorCode::SFTP(2), "{path}: {err}");
    };
    let final_dir = "/var/lib/amr/@qa/tool@3.0.0";
    let progress_dir = "/var/lib/amr/@qa/tool@3.0.0.installing";
    let body = b"preinst-failure-payload";
    for (script, error) in [
        (b"exit 17\n".as_slice(), "返回状态 17"),
        (b"kill -TERM \"$$\"\n".as_slice(), "未收到完整执行回执"),
    ] {
        assert_missing(tool);
        assert_missing(progress_dir);
        let failed = item_at("opt", "3.0.0", body, &[("preinst.sh", script)]);
        let result = execute(ep, &no_packages, Install(vec![failed], &|_| ()), |_| Ok(()));
        assert!(
            matches!(&result, Err(Failure::Unconfirmed(reason)) if reason.contains(error)),
            "{}: {result:?}",
            String::from_utf8_lossy(script).trim()
        );
        assert_missing(final_dir);
        let mut fresh = Connection::open(ep).unwrap();
        assert!(fresh.inventory().unwrap().is_empty());
        assert!(!fresh
            .entries("/tmp/.amr")
            .unwrap()
            .iter()
            .any(|entry| entry.name.starts_with("@qa_tool_3.0.0_")));
        if direct {
            assert_eq!(contents(ep, tool), body);
            let staged = installed_record(ep, progress_dir);
            assert_eq!(staged.spec(), "@qa/tool@3.0.0");
            assert_eq!(staged.files, [tool]);
            assert_eq!(contents(ep, &format!("{progress_dir}/preinst.sh")), script);
            sftp.unlink(Path::new(tool)).unwrap();
            for name in ["amr.json", "preinst.sh", "uninst.sh"] {
                sftp.unlink(Path::new(&format!("{progress_dir}/{name}")))
                    .unwrap();
            }
            sftp.rmdir(Path::new(progress_dir)).unwrap();
        } else {
            assert_missing(tool);
            assert_missing(progress_dir);
        }
    }
}

fn ownership_checkpoint(version: &str) {
    if std::env::var_os("ARMORY_QA_OWNERSHIP").is_none() {
        return;
    }
    println!("ARMORY_OWNERSHIP:{version}");
    std::io::stdout().flush().unwrap();
    let mut receipt = String::new();
    std::io::stdin().read_line(&mut receipt).unwrap();
    assert_eq!(receipt.trim(), "observed");
}

#[test]
#[ignore = "requires scripts/fixtures/ssh-sudo-device.sh (private chroot and pinned loopback OpenSSH)"]
fn isolated_openssh_sudo_files() {
    let fixture =
        |key| std::env::var(key).expect("launch with scripts/fixtures/ssh-sudo-device.sh");
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: "qa".into(),
        password: fixture("ARMORY_QA_SSH_PASSWORD"),
        ssh: fixture("ARMORY_QA_SSH_PORT").parse().unwrap(),
        ftp: 0,
        telnet: 0,
        transport: Transport::Ssh,
    };
    let nonce = fixture("ARMORY_QA_SSH_CHALLENGE");
    assert!(ep.ssh > 1024 && nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut ordinary = Connection::open(&ep).unwrap();
    assert!(ordinary
        .entries("/opt")
        .unwrap()
        .iter()
        .any(|entry| entry.directory && entry.name == nonce));
    let observe = std::env::var_os("ARMORY_QA_OWNERSHIP").is_some();
    assert_eq!(ordinary.entries("/var/lib/amr").is_ok(), observe);
    let Connection::Linux(_, files) = &ordinary else {
        panic!("expected SFTP")
    };
    assert_eq!(
        files
            .mkdir(Path::new("/opt/armory-qa/ordinary"), 0o700)
            .unwrap_err()
            .code(),
        ssh2::ErrorCode::SFTP(3)
    );
    let expected = BTreeSet::new();
    if fixture("ARMORY_QA_SUDO_POLICY") == "denied" {
        assert!(matches!(
            execute(
                &ep,
                &expected,
                Install(vec![item("1.0.0", b"ignored")], &|_| ()),
                |_| Ok(())
            ),
            Err(Failure::Rejected(_))
        ));
        return;
    }
    let shared = std::env::var_os("ARMORY_QA_SHARED_LOCK").is_some();
    let mut held = Lease::acquire(&ep).unwrap();
    assert!(
        matches!(Lease::acquire(&ep), Err(Failure::Rejected(reason)) if reason.contains("未取得设备安装锁"))
    );
    if shared {
        let lock = files.lstat(Path::new("/tmp/.amr/locks/apm.lock")).unwrap();
        assert_eq!((lock.uid, lock.gid), (Some(19740), Some(19740)));
        assert_eq!(independent_lock_probe(&ep), 1);
    }
    let stage = super::transaction::StagedPath::new(format!("/opt/armory-qa/.amr-{nonce}"));
    held.create_link(stage.as_str(), "untouched").unwrap();
    let Connection::Linux(ssh, io) = &held.connection else {
        panic!("expected SFTP")
    };
    assert_eq!(io.link_target(ssh, stage.as_str()).unwrap(), "untouched");
    assert!(matches!(
        io.sudo
            .as_ref()
            .unwrap()
            .rename(ssh, stage.as_str(), "/opt/armory-qa/untouched"),
        Err(crate::commands::device::ssh::files::FileFailure::Rejected(
            _
        ))
    ));
    assert_eq!(io.link_target(ssh, stage.as_str()).unwrap(), "untouched");
    super::store::Files(&mut held.connection)
        .remove(stage.as_str(), false)
        .unwrap();
    held.release().unwrap();
    if shared {
        assert_eq!(independent_lock_probe(&ep), 0);
        verify_foreign_lock_excludes_desktop(&ep);
    }
    let archive = fixture("ARMORY_QA_SUDO_MODE") == "archive";
    let make = |version, bytes, hooks: &[(&str, &str)]| {
        let commands: Vec<_> = hooks
            .iter()
            .map(|(name, body)| {
                let script: String = body
                    .lines()
                    .map(|line| {
                        let command = crate::commands::device::ssh::shell_word(line);
                        format!("sh -ec {command}\n")
                    })
                    .collect();
                (*name, script)
            })
            .collect();
        let hooks: Vec<_> = commands
            .iter()
            .map(|(name, script)| (*name, script.as_bytes()))
            .collect();
        fixture_item(version, "opt", &[("tool", bytes, 0o600)], &hooks)
    };
    let check = |bytes: &[u8]| {
        let mut privileged = Connection::open_for_packages(&ep).unwrap();
        let mut files = super::store::Files(&mut privileged);
        assert_eq!(
            files.read_regular("/opt/armory-qa", "tool", 128).unwrap(),
            bytes
        );
        assert_eq!(
            files.entry("/opt/armory-qa/tool").unwrap().unwrap().mode,
            Some(if archive { 0o600 } else { 0o777 })
        );
    };
    let connection = Connection::open_for_packages(&ep).unwrap();
    if archive {
        super::native::verify_linux_install_tools(&connection).unwrap();
    } else {
        assert!(super::native::verify_linux_install_tools(&connection)
            .unwrap_err()
            .contains("缺少安装必需的 tar"));
        let flag = Path::new("/tmp/armory-qa-tar-once");
        files.create(flag).unwrap().close().unwrap();
        super::native::verify_linux_install_tools(&connection).unwrap();
        assert!(files.lstat(flag).is_err());
    }
    let check_payload = if archive {
        "test ! -e /opt/armory-qa/tool"
    } else {
        "test \"$(cat /opt/armory-qa/tool)\" = first"
    };
    let pre1 = format!(
        "test \"$(id -u)\" = 0\n{check_payload}\nprintf 'pre1\\n' > /opt/armory-qa/hooks\n"
    );
    let first = make(
        "@qa/tool@1.0.0",
        b"first",
        &[
            ("preinst.sh", &pre1),
            ("postinst.sh", "printf 'post1\\n' >> /opt/armory-qa/hooks\n"),
            ("prerm.sh", "exit 79\n"),
            ("postrm.sh", "exit 79\n"),
        ],
    );
    let phases = RefCell::new(Vec::new());
    execute(
        &ep,
        &expected,
        Install(vec![first], &|phase| phases.borrow_mut().push(phase)),
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(
        phases.borrow().contains(&InstallPhase::Unpack),
        fixture("ARMORY_QA_SUDO_MODE") == "archive"
    );
    check(b"first");
    ownership_checkpoint("1.0.0");
    let backup = "/tmp/.amr/backups/opt/armory-qa/tool&@qa_tool_1.0.0";
    let mut pre2 = format!(
        "test \"$(cat /opt/armory-qa/tool)\" = {}\ntest \"$(cat '{backup}')\" = {}\necho pre2 >> /opt/armory-qa/hooks\n",
        if archive { "first" } else { "second" },
        if archive { "first" } else { "second" }
    );
    if observe {
        pre2.push_str(&format!(
            "stat -c '%u:%g:%a' '{backup}' > /opt/armory-qa/backup-owner\n"
        ));
        pre2.push_str("stat -c '%u:%g:%a' /tmp/.amr/locks/apm.lock > /opt/armory-qa/lock-owner\n");
    }
    let second = make("@qa/tool@2.0.0", b"second", &[
        ("preinst.sh", &pre2),
        ("postinst.sh", "test \"$(cat /opt/armory-qa/tool)\" = second\nprintf 'post2\\n' >> /opt/armory-qa/hooks\n"),
        ("prerm.sh", "printf 'prerm2\\n' >> /opt/armory-qa/hooks\n"),
        ("postrm.sh", "test ! -e /opt/armory-qa/tool\nprintf 'postrm2\\n' >> /opt/armory-qa/hooks\n"),
    ]);
    execute(
        &ep,
        &BTreeSet::from(["@qa/tool@1.0.0".into()]),
        Install(vec![second], &|_| ()),
        |_| Ok(()),
    )
    .unwrap();
    check(b"second");
    ownership_checkpoint("2.0.0");
    assert_eq!(
        uninstall(&ep, "@qa/tool@2.0.0", None, &|_| ()).unwrap(),
        RemovalReceipt::Uninstalled
    );
    assert!(Connection::open_for_packages(&ep)
        .unwrap()
        .inventory()
        .unwrap()
        .is_empty());
    if shared {
        Lease::acquire(&ep).unwrap().release().unwrap();
        assert!(files.lstat(Path::new("/tmp/.amr/locks/apm.lock")).is_err());
    }
}

#[test]
#[ignore = "requires scripts/fixtures/sylix-device.py (private QEMU overlay and loopback ports)"]
fn isolated_sylixos_device() {
    let env = |name| std::env::var(name).expect("use scripts/fixtures/sylix-device.py");
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: env("ARMORY_QA_SYLIX_USER"),
        password: env("ARMORY_QA_SYLIX_PASSWORD"),
        ftp: env("ARMORY_QA_SYLIX_FTP").parse().unwrap(),
        telnet: env("ARMORY_QA_SYLIX_PORT").parse().unwrap(),
        ssh: 0,
        transport: Transport::Ftp,
    };
    let nonce = env("ARMORY_QA_SYLIX_CHALLENGE");
    assert!(
        ep.ftp > 1024
            && ep.telnet > 1024
            && nonce.len() == 32
            && nonce.bytes().all(|b| b.is_ascii_hexdigit())
    );
    let mut conn = Connection::open(&ep).unwrap();
    let read = |con: &mut Connection, path: &str| {
        let Connection::Sylix(ftp) = con else {
            panic!("expected FTP")
        };
        ftp.transfer_type(suppaftp::types::FileType::Binary)
            .unwrap();
        ftp.retr(path, |r| {
            let mut bytes = Vec::new();
            r.take(4096)
                .read_to_end(&mut bytes)
                .map_err(suppaftp::FtpError::ConnectionError)?;
            Ok(bytes)
        })
        .unwrap()
    };
    assert_eq!(
        read(&mut conn, &format!("/tmp/armory-qa-{nonce}.id")),
        nonce.as_bytes()
    );
    let original: BTreeSet<_> = conn.inventory().unwrap().iter().map(|p| p.spec()).collect();
    assert!(!original.iter().any(|s| s.starts_with("@qa/tool@")));
    let mut expected = original.clone();
    for (version, body) in [
        ("1.0.0", b"first".as_slice()),
        ("2.0.0", b"second".as_slice()),
    ] {
        let pre = format!("cd /tmp\necho pre{version} >>/apps/armory-qa/hooks\n");
        let post = format!("echo post{version} >>/apps/armory-qa/hooks\n");
        let package = item_at(
            "apps",
            version,
            body,
            &[
                ("preinst.sh", pre.as_bytes()),
                ("postinst.sh", post.as_bytes()),
                ("prerm.sh", b"echo prerm >>/apps/armory-qa/hooks\n"),
                ("postrm.sh", b"echo postrm >>/apps/armory-qa/hooks\n"),
            ],
        );
        let dir = package.record.dir();
        execute(
            &ep,
            &expected,
            Install(vec![package], &|p| eprintln!("{p:?}")),
            no_approval,
        )
        .unwrap();
        assert_eq!(read(&mut conn, "/apps/armory-qa/tool"), body);
        let record: Record =
            serde_json::from_slice(&read(&mut conn, &format!("{dir}/amr.json"))).unwrap();
        assert_eq!(record.version, version);
        expected = original.clone();
        expected.insert(record.spec());
        if version == "2.0.0" {
            uninstall(&ep, &record.spec(), None, &|_| ()).unwrap();
        }
    }
    assert_eq!(
        String::from_utf8(read(&mut conn, "/apps/armory-qa/hooks"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "pre1.0.0",
            "post1.0.0",
            "pre2.0.0",
            "post2.0.0",
            "prerm",
            "postrm"
        ]
    );
    assert_eq!(
        conn.inventory()
            .unwrap()
            .iter()
            .map(|p| p.spec())
            .collect::<BTreeSet<_>>(),
        original
    );
    let failing = item_at(
        "apps",
        "3.0.0",
        b"not-published",
        &[(
            "preinst.sh",
            b"ls /tmp/armory-qa-absent-file\necho unexpected >>/apps/armory-qa/hooks\n",
        )],
    );
    assert!(matches!(
        execute(&ep, &original, Install(vec![failing], &|_| ()), |_| Ok(())),
        Err(Failure::Unconfirmed(reason)) if reason.contains("返回状态 -1")
    ));
    assert!(!read(&mut conn, "/apps/armory-qa/hooks")
        .windows(10)
        .any(|s| s == b"unexpected"));
    assert!(!conn
        .entries("/apps/armory-qa")
        .unwrap()
        .iter()
        .any(|e| e.name == "tool"));
}
