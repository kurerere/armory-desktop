use super::*;
use crate::commands::device::Snapshot;
use std::{collections::BTreeMap, fs};

fn tar_body(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut tar = Builder::new(Vec::new());
    for &(path, body, mode) in entries {
        let mut header = Header::new_gnu();
        header.set_mode(mode);
        header.set_size(body.len() as u64);
        tar.append_data(&mut header, path, body).unwrap();
    }
    tar.into_inner().unwrap()
}

fn gzip(body: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

fn insert(
    pack: &mut Pack,
    kind: Kind,
    path: &str,
    body: &[u8],
    options: InstallPayloadOptions,
) -> Result<(), String> {
    let source = NamedTempFile::new().unwrap();
    std::fs::write(source.path(), body).unwrap();
    pack.add_blob(kind, Path::new(path), source.path(), options)
}

fn empty_pack() -> (Pack, NamedTempFile) {
    let archive = NamedTempFile::new().unwrap();
    (Pack::new(archive.reopen().unwrap()), archive)
}

fn regular_files(payload: &Payload) -> BTreeMap<String, (u32, Vec<u8>)> {
    tar::Archive::new(MultiGzDecoder::new(payload.archive.reopen().unwrap()))
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.header().entry_type().is_file())
        .map(|mut entry| {
            let path = safe_name(&entry.path().unwrap()).unwrap();
            let mode = entry.header().mode().unwrap();
            let mut body = vec![];
            entry.read_to_end(&mut body).unwrap();
            (path, (mode, body))
        })
        .collect()
}

#[test]
fn only_top_level_tar_gz_expands_unless_skip_unpack_is_set() {
    let compressed = gzip(&tar_body(&[("bin/tool", b"run", 0o751)]));
    for skip_unpack in [false, true] {
        let options = InstallPayloadOptions {
            skip_unpack,
            ignore_scripts: false,
        };
        let (mut pack, archive) = empty_pack();
        insert(&mut pack, Kind::File, "tool.tar.gz", &compressed, options).unwrap();
        insert(
            &mut pack,
            Kind::File,
            "share/tool.tgz",
            &compressed,
            options,
        )
        .unwrap();
        let payload = pack.finish(archive).unwrap();
        let files = regular_files(&payload);
        assert_eq!(files["share/tool.tgz"].1, compressed);
        if skip_unpack {
            assert_eq!(payload.files, ["tool.tar.gz", "share/tool.tgz"]);
            assert_eq!(files["tool.tar.gz"].1, compressed);
        } else {
            assert_eq!(payload.files, ["bin/tool", "share/tool.tgz"]);
            assert_eq!(files["bin/tool"], (0o751, b"run".to_vec()));
        }
    }
}

#[test]
fn device_root_paths_are_rebased_only_in_top_level_install_archives() {
    let mut tar = Builder::new(Vec::new());
    tar.preserve_absolute(true);
    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::Regular);
    header.set_size(4);
    header.set_mode(0o644);
    tar.append_data(&mut header, "/lib/jsre/ext/tool.so", &b"data"[..])
        .unwrap();
    let body = tar.into_inner().unwrap();
    let (mut pack, archive) = empty_pack();
    let options = InstallPayloadOptions::default();
    insert(&mut pack, Kind::File, "tool.tgz", &gzip(&body), options).unwrap();
    let payload = pack.finish(archive).unwrap();
    assert_eq!(payload.files, ["lib/jsre/ext/tool.so"]);
    assert_eq!(regular_files(&payload)["lib/jsre/ext/tool.so"].1, b"data");
    for (kind, name) in [(Kind::Tar, "folder"), (Kind::File, ".amr.tar")] {
        let (mut pack, _) = empty_pack();
        assert!(insert(&mut pack, kind, name, &body, options).is_err());
    }
}

const MULTI_FILE_ORDER: [&str; 4] = ["lib/zeta", "bin/z-tool", "lib/alpha", "bin/a-tool"];

fn assert_archive_file_order(payload: &Payload) {
    assert_eq!(payload.files, MULTI_FILE_ORDER);
    let order: Vec<_> = tar::Archive::new(MultiGzDecoder::new(payload.archive.reopen().unwrap()))
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| !entry.header().entry_type().is_dir())
        .map(|entry| safe_name(&entry.path().unwrap()).unwrap())
        .collect();
    assert_eq!(order, MULTI_FILE_ORDER);
}

#[test]
fn registration_order_matches_non_alphabetical_archive_member_order() {
    let body: Vec<_> = MULTI_FILE_ORDER
        .into_iter()
        .map(|path| (path, &b"fixture"[..], 0o644))
        .collect();
    let compressed = gzip(&tar_body(&body));
    let (mut pack, archive) = empty_pack();
    insert(
        &mut pack,
        Kind::File,
        "source.tar.gz",
        &compressed,
        InstallPayloadOptions::default(),
    )
    .unwrap();
    assert_archive_file_order(&pack.finish(archive).unwrap());
}

#[test]
#[ignore = "requires an external TAR fixture"]
fn shared_tar_member_order_fixture() {
    let fixture = PathBuf::from(std::env::var_os("ARMORY_QA_MEMBER_ORDER_ARCHIVE").unwrap());
    assert_eq!(
        fixture.file_name().and_then(|name| name.to_str()),
        Some("fixture.tar.gz")
    );
    assert!(std::fs::metadata(&fixture).unwrap().len() < 64 * 1024);
    let (mut pack, archive) = empty_pack();
    pack.add_blob(
        Kind::File,
        Path::new("source.tar.gz"),
        &fixture,
        InstallPayloadOptions::default(),
    )
    .unwrap();
    let payload = pack.finish(archive).unwrap();
    assert_archive_file_order(&payload);
    println!(
        "ARMORY_MEMBER_ORDER {}",
        serde_json::to_string(&payload.files).unwrap()
    );
}

#[test]
fn published_directory_is_rebased_with_install_modes_but_cannot_be_skipped() {
    let folder = tar_body(&[("tool", b"data", 0o640)]);
    let options = InstallPayloadOptions::default();
    let (mut pack, archive) = empty_pack();
    insert(&mut pack, Kind::Tar, "lib/armory", &folder, options).unwrap();
    let payload = pack.finish(archive).unwrap();
    assert_eq!(payload.files, ["lib/armory/tool"]);
    assert_eq!(
        regular_files(&payload)["lib/armory/tool"],
        (0o755, b"data".to_vec())
    );

    let (mut pack, _) = empty_pack();
    assert!(insert(
        &mut pack,
        Kind::Tar,
        "lib/armory",
        &folder,
        InstallPayloadOptions {
            skip_unpack: true,
            ..options
        },
    )
    .unwrap_err()
    .contains("未安装的文件"));
    assert!(insert(&mut pack, Kind::Zip, "lib/armory", b"", options)
        .unwrap_err()
        .contains("TAR"));
}

#[test]
fn lifecycle_hooks_only_come_from_the_recognized_archive() {
    let lifecycle = tar_body(&[
        ("postinst.sh", b"hook", 0o755),
        ("unknown.sh", b"unknown", 0o755),
        ("extras/preinst.sh", b"nested", 0o755),
        ("uninst.sh", b"untrusted", 0o755),
    ]);
    for (kind, path) in [(Kind::File, ".amr.tar"), (Kind::Tar, ".amr")] {
        for ignore_scripts in [false, true] {
            let (mut pack, archive) = empty_pack();
            let options = InstallPayloadOptions {
                skip_unpack: true,
                ignore_scripts,
            };
            insert(&mut pack, Kind::File, "bin/tool", b"tool", options).unwrap();
            insert(&mut pack, Kind::File, ".amr/preinst.sh", b"direct", options).unwrap();
            insert(
                &mut pack,
                kind,
                path,
                if ignore_scripts {
                    b"not a tar"
                } else {
                    &lifecycle
                },
                options,
            )
            .unwrap();
            let payload = pack.finish(archive).unwrap();
            let files = regular_files(&payload);
            assert_eq!(payload.files, ["bin/tool"]);
            if ignore_scripts {
                assert!(payload.scripts.is_empty());
                assert_eq!(files.len(), 1);
            } else {
                assert_eq!(payload.scripts, ["postinst.sh"]);
                assert_eq!(
                    payload.registry,
                    ["unknown.sh", "extras", "extras/preinst.sh"]
                );
                assert_eq!(
                    files.keys().collect::<Vec<_>>(),
                    [
                        ".amr/extras/preinst.sh",
                        ".amr/postinst.sh",
                        ".amr/unknown.sh",
                        "bin/tool"
                    ]
                );
                assert_eq!(files[".amr/postinst.sh"].1, b"hook");
                assert_eq!(files[".amr/unknown.sh"].1, b"unknown");
            }
        }
    }

    let (mut pack, _) = empty_pack();
    let disguised = gzip(&tar_body(&[(".amr/postinst.sh", b"not a hook", 0o755)]));
    assert!(insert(
        &mut pack,
        Kind::File,
        "payload.tgz",
        &disguised,
        InstallPayloadOptions::default()
    )
    .unwrap_err()
    .contains("生命周期目录"));
}

fn local_device(installed: Value) -> Snapshot {
    Snapshot {
        platform: "SylixOS".into(),
        arch: "ARM64_GENERIC".into(),
        release: "3.9.0".into(),
        installed: serde_json::from_value(installed).unwrap(),
    }
}

fn local_manifest(dir: &Path, name: &str, version: &str, dependencies: Value, platforms: Value) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("armory.json"),
        serde_json::to_vec(&json!({
            "name": name, "version": version, "installable": true,
            "dependencies": dependencies, "platforms": platforms
        }))
        .unwrap(),
    )
    .unwrap();
}

fn local_package(
    home: &Path,
    folder: &str,
    name: &str,
    version: &str,
    dependencies: Value,
) -> PathBuf {
    let dir = home.join(folder);
    local_manifest(
        &dir,
        name,
        version,
        dependencies,
        json!([{"name":"Generic", "arch":"noarch", "files":["lib/data"]}]),
    );
    fs::create_dir_all(dir.join("lib")).unwrap();
    fs::write(dir.join("lib/data"), version).unwrap();
    dir
}

#[test]
fn local_source_selects_release_and_repacks_only_declared_paths() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("@qa/kit@1.2.0");
    local_manifest(
        &root,
        "@qa/kit",
        "v1.2.0+toolchain",
        json!([]),
        json!([
            {"name":"Generic", "arch":"noarch", "files":["share/generic"]},
            {"name":"SylixOS", "arch":"noarch", "files":["share/portable"]},
            {"name":"SylixOS", "arch":"arm64-generic", "baseDir":"./out", "minSupportedVersion":"SylixOS 3.8.0",
                "files":["lib/component", "software.tgz", ".amr", "bin/tool"]}
        ]),
    );
    for dir in ["out/lib/component/empty", "out/.amr", "out/bin", "share"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (path, body) in [
        ("out/lib/component/default.ini", b"setting".as_slice()),
        ("out/.amr/postinst.sh", b"hook".as_slice()),
        ("out/.amr/uninst.sh", b"ignored".as_slice()),
        ("out/bin/tool", b"binary".as_slice()),
        ("share/portable", b"portable".as_slice()),
        ("share/generic", b"generic".as_slice()),
        ("out/other", b"not declared".as_slice()),
    ] {
        fs::write(root.join(path), body).unwrap();
    }
    fs::write(
        root.join("out/software.tgz"),
        gzip(&tar_body(&[("usr/share/asset", b"from tar", 0o640)])),
    )
    .unwrap();
    let source = LocalSource::open(&root.join("armory.json")).unwrap();
    assert_eq!(source.root_spec(), "@qa/kit@1.2.0");
    let mut device = local_device(json!([]));
    let options = InstallPayloadOptions::default();
    let (payload, version) = source
        .prepare(source.root_spec(), &device, options)
        .unwrap();
    assert_eq!(version.as_deref(), Some("v1.2.0+toolchain"));
    assert_eq!(
        payload.files,
        ["lib/component/default.ini", "usr/share/asset", "bin/tool"]
    );
    assert!(payload.directories.contains(&"lib/component/empty".into()));
    assert_eq!(payload.scripts, ["postinst.sh"]);
    let files = regular_files(&payload);
    assert_eq!(files["bin/tool"], (host_file_mode(), b"binary".to_vec()));
    assert_eq!(
        files["lib/component/default.ini"],
        (0o755, b"setting".to_vec())
    );
    assert_eq!(files["usr/share/asset"], (0o640, b"from tar".to_vec()));
    assert_eq!(files[".amr/postinst.sh"].1, b"hook");
    let (no_hooks, _) = source
        .prepare(
            source.root_spec(),
            &device,
            InstallPayloadOptions {
                ignore_scripts: true,
                ..options
            },
        )
        .unwrap();
    assert!(no_hooks.scripts.is_empty());
    assert!(source
        .prepare(
            source.root_spec(),
            &device,
            InstallPayloadOptions {
                skip_unpack: true,
                ..options
            }
        )
        .err()
        .unwrap()
        .contains("未安装的文件"));
    device.release = "3.7.0".into();
    assert!(source.plan(&device).err().unwrap().contains("系统版本"));
    device.arch = "arm".into();
    assert_eq!(
        source
            .prepare(source.root_spec(), &device, options)
            .unwrap()
            .0
            .files,
        ["share/portable"]
    );
    device.platform = "Linux".into();
    assert_eq!(
        source
            .prepare(source.root_spec(), &device, options)
            .unwrap()
            .0
            .files,
        ["share/generic"]
    );
}

#[test]
fn local_source_intersects_npm_ranges_and_preserves_exact_installed_dependencies() {
    let home = tempfile::tempdir().unwrap();
    let root = local_package(
        home.path(),
        "@qa/root@1.0.0",
        "@qa/root",
        "1.0.0",
        json!([
            {"name":"@qa/left", "version":"^1"},
            {"name":"@qa/right", "version":"1.0.0"},
            {"name":"ready", "version":"~2.0.0"}
        ]),
    );
    for (folder, name, version, deps) in [
        (
            "@qa/left@1.0.0",
            "@qa/left",
            "1.0.0",
            json!([{"name":"@lib/shared", "version":"^1 || ^3"}]),
        ),
        ("@qa/left@1.1.0-rc.1", "@qa/left", "1.1.0-rc.1", json!([])),
        (
            "@qa/right@1.0.0",
            "@qa/right",
            "1.0.0",
            json!([{"name":"@lib/shared", "version":"1.2 - 1.5"}]),
        ),
        ("@lib/shared@1.4.0", "@lib/shared", "1.4.0", json!([])),
        ("@lib/shared@1.5.4", "@lib/shared", "1.5.4", json!([])),
        (
            "@lib/shared@3.0.0",
            "@lib/shared",
            "3.0.0",
            json!([{"name":"@lib/orphan", "version":"*"}]),
        ),
        ("@lib/orphan@1.0.0", "@lib/orphan", "1.0.0", json!([])),
        ("@global/ready@2.0.1", "ready", "2.0.1", json!([])),
    ] {
        local_package(home.path(), folder, name, version, deps);
    }
    let source = LocalSource::open(&root).unwrap();
    let device = local_device(json!([{"namespace":"global", "name":"ready", "version":"2.0.1"}]));
    let plan = source.plan(&device).unwrap();
    assert_eq!(
        plan.decision_order,
        ["@qa/left@1.0.0", "@qa/right@1.0.0", "@lib/shared@1.5.4"]
    );
    assert_eq!(
        plan.dependencies,
        ["@lib/shared@1.5.4", "@qa/right@1.0.0", "@qa/left@1.0.0"]
    );
    for parent in ["@qa/left@1.0.0", "@qa/right@1.0.0"] {
        assert_eq!(plan.resolved[parent], ["@lib/shared@1.5.4".into()].into());
    }
    assert!(plan.resolved[source.root_spec()].contains("ready@2.0.1"));
    assert!(!plan.resolved.contains_key("@lib/orphan@1.0.0"));
    let (payload, _) = source
        .prepare(
            "@lib/shared@1.5.4",
            &device,
            InstallPayloadOptions::default(),
        )
        .unwrap();
    assert_eq!(regular_files(&payload)["lib/data"].1, b"1.5.4");
}

#[test]
fn local_source_rejects_tags_missing_exact_versions_and_mismatched_identity() {
    let home = tempfile::tempdir().unwrap();
    let device = local_device(json!([{"namespace":"qa", "name":"missing", "version":"1.0.0"}]));
    for (dependency, error) in [("latest", "依赖标签"), ("1.0.0", "找不到满足依赖范围")]
    {
        let root = local_package(
            home.path(),
            "chosen",
            "@qa/root",
            "1.0.0",
            json!([
                {"name":"@qa/missing", "version":dependency}
            ]),
        );
        let source = LocalSource::open(&root).unwrap();
        assert!(source.check_root(&device).is_ok());
        assert!(source.plan(&device).err().unwrap().contains(error));
        fs::remove_file(root.join("lib/data")).unwrap();
        assert!(source.check_root(&device).is_err());
    }
    let root = local_package(
        home.path(),
        "@qa/other@1.0.0",
        "@qa/root",
        "1.0.0",
        json!([]),
    );
    assert!(LocalSource::open(&root)
        .err()
        .unwrap()
        .contains("身份不一致"));
}

#[test]
fn local_source_rejects_absolute_and_escaping_manifest_paths() {
    let home = tempfile::tempdir().unwrap();
    let device = local_device(json!([]));
    for (base, file) in [
        ("../outside", "lib/data"),
        ("/outside", "lib/data"),
        ("C:\\outside", "lib/data"),
        ("", "../outside"),
        ("", "/outside"),
        ("", "\\\\server\\share"),
        ("", "C:outside"),
    ] {
        let dir = home.path().join("chosen");
        local_manifest(
            &dir,
            "kit",
            "1.0.0",
            json!([]),
            json!([
                {"name":"Generic","arch":"noarch","baseDir":base,"files":[file]}
            ]),
        );
        let source = LocalSource::open(&dir).unwrap();
        assert!(source.plan(&device).is_err(), "{base} {file}");
        assert!(source
            .prepare(
                source.root_spec(),
                &device,
                InstallPayloadOptions::default()
            )
            .is_err());
    }
}

#[cfg(unix)]
#[test]
fn local_source_only_repackages_links_to_other_archive_members() {
    use std::os::unix::fs::symlink;

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("chosen");
    local_manifest(
        &dir,
        "kit",
        "1.0.0",
        json!([]),
        json!([
            {"name":"Generic","arch":"noarch","files":["lib"]}
        ]),
    );
    fs::create_dir(dir.join("lib")).unwrap();
    fs::write(dir.join("lib/libtool.so.1"), b"library").unwrap();
    symlink("libtool.so.1", dir.join("lib/libtool.so")).unwrap();
    let source = LocalSource::open(&dir).unwrap();
    let device = local_device(json!([]));
    let options = InstallPayloadOptions::default();
    let (payload, _) = source
        .prepare(source.root_spec(), &device, options)
        .unwrap();
    assert_eq!(payload.files, ["lib/libtool.so", "lib/libtool.so.1"]);
    fs::write(home.path().join("outside"), b"not included").unwrap();
    for target in [Path::new("../../outside"), &home.path().join("outside")] {
        let link = dir.join("lib/bad");
        symlink(target, &link).unwrap();
        assert!(source
            .prepare(source.root_spec(), &device, options)
            .is_err());
        fs::remove_file(link).unwrap();
    }
    let linked = home.path().join("linked");
    symlink(&dir, &linked).unwrap();
    assert!(LocalSource::open(&linked).is_err());
    local_manifest(
        &dir,
        "kit",
        "1.0.0",
        json!([]),
        json!([
            {"name":"Generic","arch":"noarch","baseDir":"redirect","files":["outside"]}
        ]),
    );
    symlink(home.path(), dir.join("redirect")).unwrap();
    let source = LocalSource::open(&dir).unwrap();
    assert!(source.plan(&device).err().unwrap().contains("链接"));
}
