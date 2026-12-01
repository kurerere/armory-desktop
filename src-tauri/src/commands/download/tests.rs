use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Write},
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn directory_tar() -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_gnu();
    h.set_size(6);
    h.set_mode(0o755);
    h.set_cksum();
    builder
        .append_data(&mut h, "bin/tool", &b"native"[..])
        .unwrap();
    builder.into_inner().unwrap()
}

fn zipped(path: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(path, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"zip-data").unwrap();
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn delivery_contains_only_verified_contents_and_never_keeps_a_failed_job() {
    let tar = directory_tar();
    let zip = zipped("include/defs.h");
    let contents = [
        b"file".to_vec(),
        tar,
        zip,
        b"readme".to_vec(),
        b"license".to_vec(),
        b"image".to_vec(),
    ];
    let make = |idx: usize, path: &str, name: &str| {
        json!({"path":path,"name":name,"signedCode":format!("ticket-{idx}"),
        "sha256":hash(&contents[idx]),"isFolder":idx==1||idx==2})
    };
    let pkg = json!({"namespace":"qa","name":"kit","description":"A kit","versions":[{"version":"1.0.0","installable":false,
    "readmeType":"md","readme":hash(&contents[3]),"readmeSignedCode":"ticket-3",
    "licenseFile":hash(&contents[4]),"licenseFileSignedCode":"ticket-4",
    "readmeAssets":[{"local":"images/a.png","sha256":hash(&contents[5]),"signedCode":"ticket-5"}],
    "releases":[{"platform":"Generic","architecture":"noarch","baseDir":"generic","blobsInfo":[
        make(0,"plain","plain"),make(1,"tools","tools.tar"),make(2,"sdk","sdk.zip")
    ]}]}]});
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let downloads = root.path().join("downloads");
    let digests = contents.each_ref().map(|bytes| hash(bytes));
    let cache_entry = |i: usize| {
        let digest = &digests[i];
        cache.join(&digest[..2]).join(digest)
    };
    for (i, bytes) in [(0, &b"corrupt cache"[..]), (4, &b"license"[..])] {
        let p = cache_entry(i);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let repo = ConfiguredRepo {
        alias: None,
        url: format!("http://{}", socket.local_addr().unwrap()),
        token: Some("fixture".into()),
        original_token: None,
    };
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let broken = Arc::clone(&fail);
    let licenses = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&licenses);
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = socket.accept().await.unwrap();
            let mut input = BufReader::new(stream);
            let mut request = String::new();
            input.read_line(&mut request).await.unwrap();
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                if input.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
            }
            let target = request.split_whitespace().nth(1).unwrap();
            let data = if !headers.contains("armory_token=fixture") {
                Vec::new()
            } else if target == "/v1/package?namespace=qa&name=kit&version=1.0.0" {
                json!({"status":200,"data":pkg}).to_string().into_bytes()
            } else {
                let idx: usize = target
                    .strip_prefix("/v1/blob/download?signedCode=ticket-")
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap();
                if idx == 4 {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
                if idx == 0 && broken.load(Ordering::Relaxed) {
                    b"wrong".to_vec()
                } else {
                    contents[idx].clone()
                }
            };
            let first = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                data.len()
            );
            let stream = input.get_mut();
            if stream.write_all(first.as_bytes()).await.is_ok() {
                let _ = stream.write_all(&data).await;
            }
        }
    });
    let path = materialize(
        repo.clone(),
        "@qa/kit@1.0.0",
        &downloads,
        Some(cache.clone()),
    )
    .await
    .unwrap();
    assert_eq!(licenses.load(Ordering::Relaxed), 0);
    for (name, bytes) in [
        ("generic/plain", "file"),
        ("generic/tools/bin/tool", "native"),
        ("generic/sdk/include/defs.h", "zip-data"),
        ("README.md", "readme"),
        ("LICENSE", "license"),
        ("images/a.png", "image"),
    ] {
        assert_eq!(std::fs::read(path.join(name)).unwrap(), bytes.as_bytes());
    }
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(path.join("armory.json")).unwrap()).unwrap();
    assert_eq!(manifest["name"], "@qa/kit");
    assert_eq!(manifest["installable"], false);
    assert_eq!(
        manifest["platforms"][0]["files"],
        json!(["plain", "tools", "sdk"])
    );
    let checksum: Value =
        serde_json::from_slice(&std::fs::read(path.join("checksum.json")).unwrap()).unwrap();
    assert_eq!(
        checksum["files"][0],
        json!({"name":"plain","checksum":format!("sha256:{}",hash(b"file"))})
    );
    assert_eq!(std::fs::read(cache_entry(0)).unwrap(), b"file");
    assert_eq!(std::fs::read(cache_entry(4)).unwrap(), b"license");
    fail.store(true, Ordering::Relaxed);
    assert!(materialize(repo, "@qa/kit@1.0.0", &downloads, None)
        .await
        .unwrap_err()
        .contains("SHA-256"));
    assert_eq!(std::fs::read_dir(downloads).unwrap().count(), 1);
    server.abort();
}

#[test]
fn unpacking_rejects_paths_outside_delivery_and_never_overwrites_a_generated_manifest() {
    let root = tempfile::tempdir().unwrap();
    for (entry, why) in [
        ("../outside", "越界"),
        ("armory.json", "重名"),
        ("CON.txt", "保留名"),
    ] {
        let file = root.path().join("test.zip");
        std::fs::write(&file, zipped(entry)).unwrap();
        let dest = root.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("armory.json"), "original").unwrap();
        assert!(
            archive::Tree::default()
                .write_blob(layout::Kind::Zip, &file, &dest)
                .is_err(),
            "{why}"
        );
        assert!(!root.path().join("outside").exists());
        assert_eq!(
            std::fs::read(dest.join("armory.json")).unwrap(),
            b"original"
        );
    }
}

#[tokio::test]
async fn object_storage_receives_only_its_own_ticket() {
    use crate::commands::catalog::tests::mirror;
    let (storage, observed) = mirror(vec![
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfile".into(),
    ]);
    let (url, original) = mirror(vec![format!("HTTP/1.1 302 Found\r\nLocation: {storage}/object?access=storage-ticket\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")]);
    let repo = ConfiguredRepo {
        alias: None,
        url,
        token: Some("mirror-only".into()),
        original_token: None,
    };
    let blob = layout::Blob {
        path: "file".into(),
        kind: layout::Kind::File,
        name: None,
        digest: hash(b"file"),
        ticket: "mirror-ticket".into(),
    };
    let delivered = transfer::verified(&repo, &blob, None).await.unwrap();
    assert_eq!(std::fs::read(delivered.path()).unwrap(), b"file");
    assert!(original.join().unwrap()[0].contains("armory_token=mirror-only"));
    let req = &observed.join().unwrap()[0];
    assert!(req.starts_with("GET /object?access=storage-ticket "));
    assert!(!req.contains("mirror-") && !req.to_lowercase().contains("cookie:"));
}

#[tokio::test]
async fn install_style_cache_writes_after_download_without_reading_existing_blobs() {
    use crate::commands::catalog::tests::mirror;
    let reply =
        || "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfile".to_string();
    let (url, requests) = mirror(vec![reply(), reply()]);
    let repo = ConfiguredRepo {
        alias: None,
        url,
        token: Some("mirror-only".into()),
        original_token: None,
    };
    let blob = layout::Blob {
        path: "file".into(),
        kind: layout::Kind::File,
        name: None,
        digest: hash(b"file"),
        ticket: "mirror-ticket".into(),
    };
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let entry = cache.join(&blob.digest[..2]).join(&blob.digest);
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    for seeded in ["file", "bad"] {
        std::fs::write(&entry, seeded).unwrap();
        let delivered = transfer::verified(
            &repo,
            &blob,
            Some(transfer::Cache::write_only(cache.clone())),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(delivered.path()).unwrap(), b"file");
        assert_eq!(std::fs::read(&entry).unwrap(), b"file");
    }
    assert_eq!(requests.join().unwrap().len(), 2);
}

#[tokio::test]
async fn cross_host_http_download_is_automatic_and_keeps_mirror_credentials_on_the_mirror() {
    use crate::commands::catalog::tests::mirror;
    let (last, last_observed) = mirror(vec![
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfile".into(),
    ]);
    let last = last.replacen("127.0.0.1", "localhost", 1);
    let (storage, observed) = mirror(vec![format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {last}/extra\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )]);
    let storage = storage.replacen("127.0.0.1", "localhost", 1);
    let (url, original) = mirror(vec![format!(
        "HTTP/1.1 302 Found\r\nLocation: {storage}/get?access=object-only\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )]);
    let repo = ConfiguredRepo {
        alias: None,
        url,
        token: Some("mirror-only".into()),
        original_token: None,
    };
    let blob = layout::Blob {
        path: "file".into(),
        kind: layout::Kind::File,
        name: None,
        digest: hash(b"file"),
        ticket: "source-ticket".into(),
    };
    let delivered = transfer::verified(&repo, &blob, None).await.unwrap();
    assert_eq!(std::fs::read(delivered.path()).unwrap(), b"file");
    assert!(original.join().unwrap()[0].contains("armory_token=mirror-only"));
    for (request, expected) in [
        (&observed.join().unwrap()[0], "/get?access=object-only"),
        (&last_observed.join().unwrap()[0], "/extra"),
    ] {
        assert!(request.starts_with(&format!("GET {expected} ")));
        assert!(!request.to_lowercase().contains("cookie:") && !request.contains("source-ticket"));
        assert!(request.to_lowercase().contains("terminal-platform: "));
        assert!(!request.to_lowercase().contains("terminal-version: "));
    }
}

#[tokio::test]
async fn installation_fetches_the_planned_release_and_preserves_nested_tar_modes() {
    use crate::commands::{catalog::tests::ok, metadata::ReleaseCoordinates};
    use flate2::{read::MultiGzDecoder, write::GzEncoder, Compression};
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&directory_tar()).unwrap();
    let body = gz.finish().unwrap();
    let mut scripts = tar::Builder::new(Vec::new());
    let script = b"echo ready\n";
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(script.len() as u64);
    scripts
        .append_data(&mut header, "postinst.sh", script.as_slice())
        .unwrap();
    let scripts = scripts.into_inner().unwrap();
    let pkg = json!({"namespace":"qa","name":"kit","versions":[{"version":"1.0.0","originalVersion":"v1.0","installable":true,
    "releases":[{"platform":"SylixOS","architecture":"arm64","baseDir":"build/arm64",
        "blobsInfo":[
            {"path":"payload.tgz","name":"payload.tgz","signedCode":"fixture-one","sha256":hash(&body)},
            {"path":".amr.tar","name":".amr.tar","signedCode":"fixture-hooks","sha256":hash(&scripts)}
        ]},{"platform":"Linux","architecture":"x86-64","blobsInfo":[]}]}]});
    let http = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let bytes = [http.as_bytes(), body.as_slice()].concat();
    let storage = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination = format!("http://localhost:{}", storage.local_addr().unwrap().port());
    let fetch = tokio::spawn(async move {
        let (stream, _) = storage.accept().await.unwrap();
        let mut input = BufReader::new(stream);
        let mut request = String::new();
        input.read_line(&mut request).await.unwrap();
        assert!(request.starts_with("GET /storage?access=fixture-signed "));
        loop {
            let mut line = String::new();
            let count = input.read_line(&mut line).await.unwrap();
            if count == 0 || line == "\r\n" {
                break;
            }
            assert!(!line.to_lowercase().starts_with("cookie:"));
        }
        input.get_mut().write_all(&bytes).await.unwrap();
    });
    let redirect = format!("HTTP/1.1 302 Found\r\nLocation: {destination}/storage?access=fixture-signed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let repo = ConfiguredRepo {
        alias: None,
        url: format!("http://{}", listener.local_addr().unwrap()),
        token: None,
        original_token: None,
    };
    let hooks_header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        scripts.len()
    );
    let hooks = [hooks_header.as_bytes(), scripts.as_slice()].concat();
    let service = tokio::spawn(async move {
        for (path, reply) in [
            (
                "/v1/package?namespace=qa&name=kit&version=1.0.0&platform=SylixOS&arch=arm64 ",
                ok(pkg).into_bytes(),
            ),
            (
                "/v1/blob/download?signedCode=fixture-one",
                redirect.into_bytes(),
            ),
            (
                "/v1/blob/download?signedCode=fixture-hooks&name=.amr.tar",
                hooks,
            ),
        ] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut input = BufReader::new(stream);
            let mut line = String::new();
            input.read_line(&mut line).await.unwrap();
            assert!(line.starts_with(&format!("GET {path}")));
            loop {
                line.clear();
                input.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            input.get_mut().write_all(&reply).await.unwrap();
        }
    });
    let selected =
        ReleaseCoordinates::from_release(&json!({"platform":"SylixOS","architecture":"arm64"}))
            .unwrap();
    let home = tempfile::tempdir().unwrap();
    let cache = home.path().join("cache");
    let digest = hash(&body);
    let entry = cache.join(&digest[..2]).join(&digest);
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(&entry, &body).unwrap();
    let (artifact, original_version) = payload::prepare_for_install_with_cache(
        &repo,
        "@qa/kit@1.0.0",
        &selected,
        payload::InstallPayloadOptions::default(),
        Some(cache.clone()),
    )
    .await
    .unwrap();
    service.await.unwrap();
    fetch.await.unwrap();
    let hook_digest = hash(&scripts);
    if fs2::available_space(&cache).unwrap() >= 4 << 30 {
        assert_eq!(
            std::fs::read(cache.join(&hook_digest[..2]).join(&hook_digest)).unwrap(),
            scripts
        );
    }
    assert_eq!(original_version.as_deref(), Some("v1.0"));
    assert_eq!(artifact.files, ["bin/tool"]);
    assert_eq!(artifact.directories, ["bin"]);
    assert_eq!(artifact.scripts, ["postinst.sh"]);
    let mut tar = tar::Archive::new(MultiGzDecoder::new(artifact.archive.reopen().unwrap()));
    let mut file = tar
        .entries()
        .unwrap()
        .filter_map(|v| v.ok())
        .find(|v| v.header().entry_type().is_file())
        .unwrap();
    assert_eq!(file.header().mode().unwrap(), 0o755);
    let mut content = String::new();
    std::io::Read::read_to_string(&mut file, &mut content).unwrap();
    assert_eq!(content, "native");
    let mut tar = tar::Archive::new(MultiGzDecoder::new(artifact.archive.reopen().unwrap()));
    let mut hook = tar
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .find(|file| file.path().unwrap() == Path::new(".amr/postinst.sh"))
        .unwrap();
    let mut verified = Vec::new();
    std::io::Read::read_to_end(&mut hook, &mut verified).unwrap();
    assert_eq!(verified, script);
}

#[tokio::test]
#[ignore = "downloads the confirmed real libfftw3 target to temporary host storage; never connects to a device"]
async fn native_payload_real_libfftw3() {
    let alias = std::env::var("ARMORY_QA_MIRROR").unwrap();
    let mirrors = crate::commands::ConfiguredRepositories::load()
        .await
        .unwrap();
    let repo = mirrors.select(Some(&alias)).unwrap();
    let device = crate::commands::device::Snapshot {
        platform: "SylixOS".into(),
        arch: "arm64-generic".into(),
        release: "3.6.5".into(),
        installed: vec![],
    };
    assert_eq!(
        repo.url.trim_end_matches('/'),
        std::env::var("ARMORY_QA_EXPECTED_MIRROR_URL")
            .unwrap()
            .trim_end_matches('/')
    );
    let raw = "@sylixos-middleware/libfftw3@3.3.11";
    let spec = crate::commands::metadata::Spec::parse(raw).unwrap();
    let metadata = spec.release_for_device(repo, &device).await.unwrap();
    let selected =
        crate::commands::preflight::choose_online_release(spec.exact(&metadata).unwrap(), &device)
            .unwrap();
    let (bundle, _) = payload::prepare_for_install(
        repo,
        raw,
        &selected,
        payload::InstallPayloadOptions::default(),
    )
    .await
    .unwrap();
    assert!(bundle.files.iter().any(|p| p
        .rsplit('/')
        .next()
        .is_some_and(|f| f.starts_with("libfftw3.") || f.starts_with("libfftw3_"))));
    println!(
        "Local verified deployment bundle: {} files, {} directories, {} hooks",
        bundle.files.len(),
        bundle.directories.len(),
        bundle.scripts.len()
    );
}
