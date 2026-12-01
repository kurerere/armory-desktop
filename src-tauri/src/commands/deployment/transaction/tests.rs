use super::super::{
    file_plan::{Action, FilePlan, InspectFiles},
    fingerprint::Fingerprint,
    ownership::Record,
};
use super::*;
use crate::commands::download::payload::Payload;
use flate2::{write::GzEncoder, Compression};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

struct Sandbox {
    root: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }
    fn path(&self, p: &str) -> PathBuf {
        self.root.path().join(p.strip_prefix('/').unwrap())
    }
    fn write(&self, p: &str, data: &[u8]) {
        let local = self.path(p);
        fs::create_dir_all(local.parent().unwrap()).unwrap();
        fs::write(local, data).unwrap();
    }
}

impl InspectFiles for Sandbox {
    fn matches(&mut self, path: &str, expected: &Fingerprint) -> Result<bool, Failure> {
        let file = self.path(path);
        let rejected_io = |e: io::Error| Failure::Rejected(e.to_string());
        let metadata = fs::symlink_metadata(&file).map_err(rejected_io)?;
        match expected {
            Fingerprint::File { sha256, size, mode } if metadata.is_file() => {
                let bytes = fs::read(&file).map_err(rejected_io)?;
                Ok(*mode == 0o644
                    && bytes.len() as u64 == *size
                    && format!("{:x}", Sha256::digest(&bytes)) == *sha256)
            }
            Fingerprint::Link { target } if metadata.is_symlink() => {
                Ok(fs::read_link(file).map_err(rejected_io)? == Path::new(target))
            }
            _ => Ok(false),
        }
    }
}

impl Store for Sandbox {
    fn inspect(&mut self, path: &str) -> Result<Node, Failure> {
        match fs::symlink_metadata(self.path(path)) {
            Ok(m) if m.is_dir() => Ok(Node::Directory),
            Ok(_) => Ok(Node::Leaf),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Node::Missing),
            Err(e) => Err(Failure::Rejected(e.to_string())),
        }
    }

    fn rename_new(&mut self, _: &str, _: &str) -> Result<(), Failure> {
        Err(rejected("夹具不执行设备改名"))
    }
}

fn record(version: &str, files: &[&str], body: &[u8]) -> Record {
    named_record(&format!("@qa/tool@{version}"), files, body)
}

fn named_record(spec: &str, files: &[&str], body: &[u8]) -> Record {
    let archive = NamedTempFile::new().unwrap();
    let mut tar = tar::Builder::new(GzEncoder::new(
        archive.reopen().unwrap(),
        Compression::fast(),
    ));
    for path in files {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(body.len() as u64);
        tar.append_data(&mut header, path, body).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    let payload = Payload {
        archive,
        files: files.iter().map(|f| f.to_string()).collect(),
        directories: vec![],
        scripts: vec![],
        registry: vec![],
    };
    Record::from_payload(spec, &payload).unwrap()
}

#[test]
fn installing_with_unrelated_shared_files_keeps_both_owners_and_the_file() {
    let mut device = Sandbox::new();
    let new = named_record("@qa/new@1.0.0", &["bin/new"], b"installed");
    device.write("/bin/shared", b"keep");
    let plan = FilePlan::build(&mut device, &[], &[(None, Some(&new))]).unwrap();
    assert_eq!(
        plan.paths["/bin/new"],
        Action::Publish {
            writer: new.spec(),
            backup: false
        }
    );
    assert!(!plan.paths.contains_key("/bin/shared"));
    assert!(plan.overwrite_paths().is_empty());
    assert!(!plan.paths.contains_key("/bin/unclaimed"));
}

#[test]
fn separate_installs_overwrite_shared_leaves_and_upgrades_respect_remaining_claims() {
    let mut s = Sandbox::new();
    let a = record("1.0.0", &["bin/shared"], b"old");
    let b = named_record("@qa/peer@1.0.0", &["bin/shared"], b"clean");
    s.write("/bin/shared", b"old");
    let before = std::slice::from_ref(&a);
    let changes = [(None, Some(&b))];
    let plan = FilePlan::build(&mut s, before, &changes).unwrap();
    assert_eq!(plan.overwrite_paths(), ["/bin/shared"]);
    plan.protect_from_hooks(true).unwrap();
    let a2 = record("2.0.0", &["bin/new-a"], b"a2");
    let before = [a.clone(), b.clone()];
    let changes = [(Some(&a), Some(&a2))];
    let plan = FilePlan::build(&mut s, &before, &changes).unwrap();
    assert_eq!(plan.paths["/bin/shared"], Action::LeaveShared);
    assert!(plan.overwrite_paths().is_empty());
    assert!(matches!(
        plan.protect_from_hooks(true),
        Err(Failure::Rejected(_))
    ));
}

#[test]
fn duplicate_incoming_paths_are_rejected_even_with_identical_fingerprints() {
    let mut s = Sandbox::new();
    let a = record("1.0.0", &["bin/shared"], b"a");
    for body in [b"a", b"b"] {
        let b = named_record("@qa/peer@2.0.0", &["bin/shared"], body);
        let result = FilePlan::build(&mut s, &[], &[(None, Some(&a)), (None, Some(&b))]);
        assert!(
            matches!(result, Err(Failure::Rejected(reason)) if reason.contains("/bin/shared") && reason.contains(&a.spec()) && reason.contains(&b.spec()))
        );
    }
    assert!(!s.path("/bin/shared").exists());
}

#[test]
fn overwrite_list_only_exempts_missing_and_exclusively_owned_paths() {
    let mut s = Sandbox::new();
    let mut old = record("1.0.0", &["bin/shared", "bin/own"], b"old");
    let peer = named_record(
        "@qa/peer@1.0.0",
        &["bin/shared", "bin/other", "bin/missing"],
        b"new",
    );
    let new = record(
        "2.0.0",
        &[
            "bin/unregistered",
            "bin/shared",
            "bin/own",
            "bin/other",
            "bin/missing",
        ],
        b"new",
    );
    for path in ["/bin/unregistered", "/bin/shared", "/bin/own", "/bin/other"] {
        s.write(path, b"new");
    }
    for mismatched in [false, true] {
        if mismatched {
            old.mismatched_identity = Some(super::super::ownership::ManifestIdentity {
                namespace: "other".into(),
                name: "different".into(),
                version: "1.0.0".into(),
            });
        }
        let before = [old.clone(), peer.clone()];
        let plan = FilePlan::build(&mut s, &before, &[(Some(&old), Some(&new))]).unwrap();
        let mut expected = vec!["/bin/other", "/bin/shared", "/bin/unregistered"];
        if mismatched {
            expected.insert(1, "/bin/own");
        }
        assert_eq!(plan.overwrite_paths(), expected);
        plan.protect_from_hooks(true).unwrap();
        for (&path, action) in &plan.paths {
            assert_eq!(
                action,
                &Action::Publish {
                    writer: new.spec(),
                    backup: path != "/bin/missing"
                }
            );
        }
    }
}

#[test]
fn incomplete_registry_requires_approval_only_for_existing_payload_paths() {
    let mut store = Sandbox::new();
    let before = [record("1.0.0", &["bin/tool"], b"old")];
    let incoming = record("2.0.0", &["bin/tool", "bin/new"], b"new");
    store.write("/bin/tool", b"old");
    let changes = [(Some(&before[0]), Some(&incoming))];
    let mut progress = Vec::new();
    assert!(
        FilePlan::for_install(&mut store, &before, &changes, false, |done, total| progress
            .push((done, total)))
        .unwrap()
        .overwrite_paths()
        .is_empty()
    );
    assert_eq!(progress, [(0, 2), (1, 2), (2, 2)]);
    assert_eq!(
        FilePlan::for_install(&mut store, &before, &changes, true, |_, _| {})
            .unwrap()
            .overwrite_paths(),
        ["/bin/tool"]
    );
}

#[test]
fn overwrite_approval_covers_only_existing_leaves() {
    let mut s = Sandbox::new();
    let a = record("1.0.0", &["bin/overwrite", "bin/new"], b"file");
    s.write("/bin/overwrite", b"file");
    let changes = [(None, Some(&a))];
    let plan = FilePlan::build(&mut s, &[], &changes).unwrap();
    assert_eq!(plan.overwrite_paths(), ["/bin/overwrite"]);
    fs::remove_file(s.path("/bin/overwrite")).unwrap();
    fs::create_dir(s.path("/bin/overwrite")).unwrap();
    assert!(
        matches!(FilePlan::build(&mut s, &[], &changes), Err(Failure::Rejected(reason)) if reason.contains("/bin/overwrite"))
    );
}

#[test]
fn removing_last_owner_keeps_modified_and_unfingerprinted_files() {
    let mut s = Sandbox::new();
    let mut r = record(
        "1.0.0",
        &["bin/live", "bin/local", "bin/legacy", "bin/absent"],
        b"package",
    );
    r.fingerprints.remove("/bin/legacy").unwrap();
    s.write("/bin/live", b"package");
    s.write("/bin/local", b"changed");
    s.write("/bin/legacy", b"package");
    let before = std::slice::from_ref(&r);
    let changes = [(Some(&r), None)];
    let plan = FilePlan::build(&mut s, before, &changes).unwrap();
    assert_eq!(plan.retained(), ["/bin/legacy", "/bin/local"]);
    assert_eq!(
        plan.paths["/bin/live"],
        Action::Remove(&r.fingerprints["/bin/live"])
    );
    assert_eq!(plan.paths["/bin/absent"], Action::Absent);
    assert!(plan.overwrite_paths().is_empty());
    assert!(matches!(
        plan.protect_from_hooks(true),
        Err(Failure::Rejected(_))
    ));
}
