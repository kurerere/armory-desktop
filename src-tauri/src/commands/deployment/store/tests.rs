use super::*;
use crate::commands::deployment::transaction::StagedPath;
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    thread,
};
use suppaftp::FtpStream;

#[derive(Clone, Copy)]
enum Response {
    Confirm,
    Refuse,
    Lose,
}

#[derive(Default)]
struct Requests {
    root_lists: usize,
    lists: usize,
    reads: usize,
}

fn fixture(root: PathBuf, ack: Response) -> (Connection, thread::JoinHandle<Requests>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut ctl, _) = server.accept().unwrap();
        let input = BufReader::new(ctl.try_clone().unwrap());
        let mut data = None;
        let mut requests = Requests::default();
        ctl.write_all(b"220 Fixture\r\n").unwrap();
        for line in input.lines() {
            let line = line.unwrap();
            let reply = match line.as_str() {
                "PASV" => {
                    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                    let port = listener.local_addr().unwrap().port();
                    data = Some(listener);
                    format!("227 Passive (127,0,0,1,{},{})", port >> 8, port & 255)
                }
                cmd if cmd.starts_with("LIST ") => {
                    requests.lists += 1;
                    let base = match &cmd[5..] {
                        "/" => {
                            requests.root_lists += 1;
                            Some(root.clone())
                        }
                        "/bin" => Some(root.join("bin")),
                        "/bin/dir" => Some(root.join("bin/realdir")),
                        path if path.starts_with("/var") => Some(root.join(&path[1..])),
                        _ => None,
                    };
                    match base {
                        None => "550 Not a directory".into(),
                        Some(base) if base.is_dir() => {
                            ctl.write_all(b"150 Opening\r\n").unwrap();
                            let (mut writer, _) = data.take().unwrap().accept().unwrap();
                            for f in fs::read_dir(base).unwrap() {
                                let f = f.unwrap();
                                let mode = if f.file_type().unwrap().is_dir() {
                                    "drwxr-xr-x"
                                } else {
                                    "-rw-r--r--"
                                };
                                write!(
                                    writer,
                                    "{mode} 1 qa qa {} Jan 01 2026 {}\r\n",
                                    f.metadata().unwrap().len(),
                                    f.file_name().to_string_lossy()
                                )
                                .unwrap();
                            }
                            if cmd == "LIST /bin" {
                                writer.write_all(b"lrwxrwxrwx 1 qa qa 8 Jan 01 2026 dir -> realdir\r\nlrwxrwxrwx 1 qa qa 5 Jan 01 2026 link -> final\r\n-rwsr-xr-x 1 qa qa 7 Jan 01 2026 privileged\r\n").unwrap();
                            }
                            drop(writer);
                            "226 Done".into()
                        }
                        Some(_) => "550 Not a directory".into(),
                    }
                }
                "RNFR /bin/staged" => "350 Ready".into(),
                "TYPE I" => "200 Binary".into(),
                "RETR /bin/unreadable" => "550 Denied".into(),
                "RETR /bin/final" => {
                    ctl.write_all(b"150 Data\r\n").unwrap();
                    let (mut stream, _) = data.take().unwrap().accept().unwrap();
                    stream
                        .write_all(&fs::read(root.join("bin/final")).unwrap())
                        .unwrap();
                    drop(stream);
                    "226 Transferred".into()
                }
                cmd if cmd.starts_with("RETR /var/lib/amr/") => {
                    requests.reads += 1;
                    let bytes = fs::read(root.join(&cmd[6..])).unwrap();
                    ctl.write_all(b"150 Data\r\n").unwrap();
                    let (mut stream, _) = data.take().unwrap().accept().unwrap();
                    stream.write_all(&bytes).unwrap();
                    drop(stream);
                    "226 Transferred".into()
                }
                cmd if cmd.starts_with("STOR /bin/.amr-") => {
                    let leaf = cmd.strip_prefix("STOR /bin/").unwrap();
                    assert!(leaf.starts_with(".amr-") && !leaf.contains(['/', '\\']));
                    let dest = root.join("bin").join(leaf);
                    ctl.write_all(b"150 Data\r\n").unwrap();
                    let (mut stream, _) = data.take().unwrap().accept().unwrap();
                    let mut file = fs::File::create_new(dest).unwrap();
                    io::copy(&mut stream, &mut file).unwrap();
                    drop(stream);
                    "226 Transferred".into()
                }
                cmd if cmd.starts_with("SITE CHMOD 755 /bin/.amr-") => {
                    "257 CHMOD successful.".into()
                }
                "RNTO /bin/final" => match ack {
                    Response::Refuse => "550 Denied".into(),
                    other => {
                        fs::rename(root.join("bin/staged"), root.join("bin/final")).unwrap();
                        if matches!(other, Response::Lose) {
                            break;
                        }
                        "250 Renamed".into()
                    }
                },
                _ => panic!("unexpected fixture command: {line}"),
            };
            write!(ctl, "{reply}\r\n").unwrap();
        }
        requests
    });
    let ftp = FtpStream::connect(endpoint).unwrap();
    (Connection::Sylix(ftp), worker)
}

#[test]
fn ftp_fingerprints_compare_bytes_modes_and_link_text_without_following_links() {
    use crate::commands::deployment::fingerprint::Fingerprint;
    use sha2::{Digest, Sha256};
    let disk = tempfile::tempdir().unwrap();
    fs::create_dir(disk.path().join("bin")).unwrap();
    fs::write(disk.path().join("bin/final"), b"package").unwrap();
    fs::write(disk.path().join("bin/unreadable"), b"package").unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let mut files = Files(&mut connection);
    let file = |mode, body: &[u8]| Fingerprint::File {
        mode,
        size: body.len() as u64,
        sha256: format!("{:x}", Sha256::digest(body)),
    };
    let link = |s: &str| Fingerprint::Link {
        target: s.to_owned(),
    };
    assert!(files
        .matches_fingerprint("/bin/final", &file(0o644, b"package"))
        .unwrap());
    assert!(!files
        .matches_fingerprint("/bin/final", &file(0o644, b"changed"))
        .unwrap());
    assert!(files
        .matches_fingerprint("/bin/unreadable", &file(0o644, b"package"))
        .is_err());
    assert!(!files
        .matches_fingerprint("/bin/final", &file(0o600, b"package"))
        .unwrap());
    assert!(!files
        .matches_fingerprint("/bin/privileged", &file(0o755, b"package"))
        .unwrap());
    assert!(files
        .matches_fingerprint("/bin/link", &link("final"))
        .unwrap());
    assert!(!files
        .matches_fingerprint("/bin/link", &link("other"))
        .unwrap());
    assert!(!files
        .matches_fingerprint("/bin/link", &file(0o644, b"package"))
        .unwrap());
    assert!(!files
        .matches_fingerprint("/bin/final", &link("final"))
        .unwrap());
    assert!(files
        .matches_fingerprint("/bin/link/child", &link("final"))
        .is_err());
    drop(connection);
    worker.join().unwrap();
}

#[test]
fn ftp_paths_traverse_directory_links_and_reject_file_links() {
    use crate::commands::deployment::transaction::{Node, Store};
    let disk = tempfile::tempdir().unwrap();
    fs::create_dir_all(disk.path().join("bin/realdir")).unwrap();
    fs::write(disk.path().join("bin/realdir/tool"), b"package").unwrap();
    fs::write(disk.path().join("bin/final"), b"package").unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let mut files = Files(&mut connection);
    let entry = files.entry("/bin/dir/tool").unwrap().unwrap();
    assert_eq!(entry.name, "tool");
    assert!(entry.regular);
    assert_eq!(files.inspect("/bin/dir").unwrap(), Node::Leaf);
    assert!(
        matches!(files.entry("/bin/link/child"), Err(Failure::Rejected(msg))
        if msg.contains("LIST /bin/link") && msg.contains("550"))
    );
    drop(connection);
    worker.join().unwrap();
}

#[test]
fn multi_file_plan_shares_listings_only_within_the_read_only_check() {
    let disk = tempfile::tempdir().unwrap();
    fs::create_dir(disk.path().join("bin")).unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let mut files = Files(&mut connection);
    let mut dir = PlanDirectory::default();
    for i in 0..24 {
        assert_eq!(
            dir.inspect(&mut files, &format!("/bin/tool-{i}")).unwrap(),
            Node::Missing
        );
    }
    fs::write(disk.path().join("bin/tool-0"), b"new").unwrap();
    assert_eq!(files.inspect("/bin/tool-0").unwrap(), Node::Leaf);
    drop(connection);
    assert_eq!(worker.join().unwrap().root_lists, 2);
}

#[test]
fn backups_reuse_the_parent_but_observe_each_destination_live() {
    let disk = tempfile::tempdir().unwrap();
    fs::create_dir(disk.path().join("bin")).unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let mut files = Files(&mut connection);
    let mut dirs = BTreeSet::new();
    let dest = "/bin/tool&@qa_kit_1.0.0";
    assert_eq!(
        files.prepare_backup(dest, &mut dirs).unwrap(),
        Node::Missing
    );
    fs::write(disk.path().join(&dest[1..]), b"previous backup").unwrap();
    assert_eq!(files.prepare_backup(dest, &mut dirs).unwrap(), Node::Leaf);
    assert!(files.prepare_backup("/bin/../secret", &mut dirs).is_err());
    drop(connection);
    assert_eq!(worker.join().unwrap().root_lists, 1);
}

#[test]
fn install_registry_read_budget() {
    let disk = tempfile::tempdir().unwrap();
    for i in 0..19 {
        let dir = disk.path().join(format!("var/lib/amr/@qa/tool-{i}@1.0.0"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("amr.json"),
            format!(r#"{{"namespace":"qa","name":"tool-{i}","version":"1.0.0","scripts":{{}},"files":[]}}"#),
        ).unwrap();
    }
    let expected = (0..19).map(|i| format!("@qa/tool-{i}@1.0.0")).collect();
    for locked in [false, true] {
        let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
        let inventory = Files(&mut connection)
            .install_inventory(&expected, locked, |_, _| {})
            .unwrap();
        assert_eq!(inventory.records.len(), 19);
        assert!(inventory.opaque.is_empty());
        drop(connection);
        let requests = worker.join().unwrap();
        eprintln!(
            "19 records (locked={locked}): LIST={}, RETR={}",
            requests.lists, requests.reads
        );
        assert_eq!(requests.reads, 19);
        if locked {
            assert!(requests.lists <= 24, "redundant directory requests");
        }
    }
}

#[test]
fn install_rejects_a_changed_inventory_without_fetching_records() {
    let disk = tempfile::tempdir().unwrap();
    fs::create_dir_all(disk.path().join("var/lib/amr/@qa/new@1.0.0")).unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let expected = BTreeSet::from(["@qa/old@1.0.0".to_owned()]);
    assert!(matches!(
        Files(&mut connection).install_inventory(&expected, true, |_, _| {}),
        Err(Failure::Rejected(_))
    ));
    drop(connection);
    let requests = worker.join().unwrap();
    assert_eq!(requests.reads, 0);
    assert_eq!(requests.lists, 2);
}

#[test]
fn install_distinguishes_missing_damaged_and_non_regular_records() {
    use crate::commands::deployment::store::staging::OpaqueRecord;

    let disk = tempfile::tempdir().unwrap();
    let root = disk.path().join("var/lib/amr/@qa");
    fs::create_dir_all(root.join("missing@1.0.0")).unwrap();
    let invalid = root.join("invalid@1.0.0/amr.json");
    fs::create_dir_all(invalid.parent().unwrap()).unwrap();
    fs::write(&invalid, b"broken").unwrap();
    let expected = BTreeSet::from([
        "@qa/missing@1.0.0".to_owned(),
        "@qa/invalid@1.0.0".to_owned(),
    ]);
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let inventory = Files(&mut connection)
        .install_inventory(&expected, true, |_, _| {})
        .unwrap();
    assert!(inventory.records.is_empty());
    assert_eq!(inventory.opaque["@qa/missing@1.0.0"], OpaqueRecord::Missing);
    assert!(matches!(
        inventory.opaque["@qa/invalid@1.0.0"],
        OpaqueRecord::InvalidJson { .. }
    ));
    drop(connection);
    assert_eq!(worker.join().unwrap().reads, 1);

    fs::remove_file(&invalid).unwrap();
    fs::create_dir(&invalid).unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    assert!(matches!(
        Files(&mut connection).install_inventory(&expected, true, |_, _| {}),
        Err(Failure::Rejected(_))
    ));
    drop(connection);
    assert_eq!(worker.join().unwrap().reads, 0);
}

#[test]
fn ftp_rename_distinguishes_rejection_from_a_lost_ack_after_the_file_moved() {
    for ack in [Response::Confirm, Response::Refuse, Response::Lose] {
        let disk = tempfile::tempdir().unwrap();
        fs::create_dir(disk.path().join("bin")).unwrap();
        fs::write(disk.path().join("bin/staged"), b"package").unwrap();
        let (mut connection, worker) = fixture(disk.path().to_owned(), ack);
        let result = Files(&mut connection).rename_new("/bin/staged", "/bin/final");
        drop(connection);
        worker.join().unwrap();
        match ack {
            Response::Confirm => assert!(result.is_ok()),
            Response::Refuse => assert!(matches!(result, Err(Failure::Rejected(_)))),
            Response::Lose => assert!(matches!(result, Err(Failure::Unconfirmed(_)))),
        }
        let path = if matches!(ack, Response::Refuse) {
            "bin/staged"
        } else {
            "bin/final"
        };
        assert_eq!(fs::read(disk.path().join(path)).unwrap(), b"package");
    }
}

#[test]
fn staged_ftp_upload_uses_the_transfer_receipts_only() {
    let disk = tempfile::tempdir().unwrap();
    fs::create_dir(disk.path().join("bin")).unwrap();
    fs::write(disk.path().join("bin/final"), b"old").unwrap();
    let (mut connection, worker) = fixture(disk.path().to_owned(), Response::Confirm);
    let stage = StagedPath::new("/bin/.amr-1234567890abcdef".into());
    let result = Files(&mut connection).upload_file(&stage, &mut &b"package"[..], 7, 0o755, |_| {});
    drop(connection);
    worker.join().unwrap();
    result.unwrap();
    assert_eq!(fs::read(disk.path().join("bin/final")).unwrap(), b"old");
    let private = disk.path().join(stage.as_str().trim_start_matches('/'));
    assert_eq!(fs::read(private).unwrap(), b"package");
}
