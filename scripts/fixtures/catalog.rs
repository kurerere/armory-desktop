use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

const HOOKS: [(&str, &str); 4] = [
    ("preinst", "echo preinst > /opt/armory-qa/lifecycle\n"),
    ("postinst", "echo postinst >> /opt/armory-qa/lifecycle\n"),
    ("prerm", "echo prerm >> /opt/armory-qa/lifecycle\n"),
    ("postrm", "echo postrm >> /opt/armory-qa/lifecycle\n"),
];

fn octal(value: u64, width: usize) -> Vec<u8> {
    let mut text = format!("{:0width$o}", value, width = width - 1).into_bytes();
    text.truncate(width - 1);
    text.push(0);
    text
}

fn ustar(entries: &[(String, Vec<u8>, u32)]) -> Vec<u8> {
    let mut archive = Vec::new();
    for (name, body, mode) in entries {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(&octal(*mode as u64, 8));
        header[108..116].copy_from_slice(&octal(0, 8));
        header[116..124].copy_from_slice(&octal(0, 8));
        header[124..136].copy_from_slice(&octal(body.len() as u64, 12));
        header[136..148].copy_from_slice(&octal(0, 12));
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let checksum: u64 = header.iter().map(|byte| *byte as u64).sum();
        header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        archive.extend_from_slice(&header);
        archive.extend_from_slice(body);
        archive.resize(archive.len() + (512 - body.len() % 512) % 512, 0);
    }
    archive.resize(archive.len() + 1024, 0);
    archive
}

fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bits = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut words = [0u32; 64];
        for index in 0..16 {
            words[index] = u32::from_be_bytes([
                chunk[4 * index],
                chunk[4 * index + 1],
                chunk[4 * index + 2],
                chunk[4 * index + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let first = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let second = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(first);
            d = c;
            c = b;
            b = a;
            a = first.wrapping_add(second);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let redirect_log = env::var_os("ARMORY_REDIRECT_FIXTURE");
    let lifecycle = env::var_os("ARMORY_LIFECYCLE_FIXTURE").is_some();
    let upgrade_log = env::var_os("ARMORY_UPGRADE_FIXTURE");
    let hook_archive = lifecycle.then(|| {
        let entries: Vec<_> = HOOKS
            .iter()
            .map(|(name, body)| (format!("{name}.sh"), body.as_bytes().to_vec(), 0o644))
            .collect();
        let archive = ustar(&entries);
        let entry = format!(
            r#",{{"path":".amr","name":".amr.tar","sha256":"{}","signedCode":"fixture-hooks","isFolder":true}}"#,
            sha256(&archive)
        );
        (entry, archive)
    });
    let hook_blobs = hook_archive.as_ref().map_or("", |(entry, _)| entry.as_str());
    let install = format!(
        r#"{{"status":200,"data":{{"namespace":"qa","name":"stage","versions":[{{"version":"1.0.0","installable":true,"releases":[{{"platform":"Linux","architecture":"noarch","blobsInfo":[{{"path":"opt/armory-qa/tool","name":"tool","sha256":"3e4bbea917c3bae108e167b7e11d8b838753583b9148707091bcb1aee4a54331","signedCode":"fixture-stage"}}{hook_blobs}]}}]}}]}}}}"#
    );
    println!("{}", listener.local_addr().unwrap().port());
    std::io::stdout().flush().unwrap();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let mut input = BufReader::new(&stream);
        let mut request = String::new();
        if input.read_line(&mut request).unwrap_or(0) == 0 {
            continue;
        }
        let mut headers = String::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
            }
            headers.push_str(&line);
        }
        if length > 8192 {
            continue;
        }
        let mut data = vec![0; length];
        if input.read_exact(&mut data).is_err() {
            continue;
        }
        let payload = String::from_utf8_lossy(&data);
        let config = format!(
            r#"{{"status":200,"data":{{"authMode":"gateway","ecmpBaseURL":"http://{}/uc"}}}}"#,
            listener.local_addr().unwrap()
        );
        let package = env::var("ARMORY_DOWNLOAD_FIXTURE").unwrap_or_else(|_| "fixture-file".into());
        let list = format!(
            r#"{{"status":200,"data":{{"count":2,"packages":[{{"namespace":"qa","name":"stage","version":"1.0.0","installable":1}},{{"namespace":"qa","name":"{package}","version":"1.0.0","installable":0}}]}}}}"#
        );
        let release = format!(
            r#"{{"status":200,"data":{{"namespace":"qa","name":"{package}","versions":[{{"version":"1.0.0","installable":false,"releases":[{{"platform":"Generic","architecture":"noarch","blobsInfo":[{{"path":"native.txt","name":"native.txt","sha256":"3e4bbea917c3bae108e167b7e11d8b838753583b9148707091bcb1aee4a54331","signedCode":"fixture-download","size":14}}]}}]}}]}}}}"#
        );
        let path = request.split_whitespace().nth(1).unwrap_or("");
        const OLD_DEPENDENTS: &str = "/v1/dependents?namespace=qa&name=stage&version=0.9.0";
        if let Some(log) = &upgrade_log {
            let event = if path == OLD_DEPENDENTS {
                Some("old-dependents")
            } else if !path.starts_with("/v1/package/info?") && path
                .split_once('?')
                .is_some_and(|(_, query)| query.split('&').any(|p| p == "version=0.9.0"))
            {
                Some("unexpected-old-request")
            } else if path.starts_with("/v1/blob/download?") {
                Some("payload")
            } else {
                None
            };
            if let Some(event) = event {
                let mut file = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log)
                    .unwrap();
                writeln!(file, "{event}").unwrap();
            }
        }
        let hook_body = hook_archive.as_ref().map(|(_, archive)| archive.as_slice());
        let body: &[u8] = match path {
            OLD_DEPENDENTS if upgrade_log.is_some() => {
                br#"{"status":200,"data":[{"namespace":"qa","name":"consumer","version":"2.0.0"},{"namespace":"qa","name":"consumer","version":"2.1.0"}]}"#
            }
            "/v1/config" => config.as_bytes(),
            "/v1/health/ping" => br#"{"status":200}"#,
            "/uc/v1/auth/login"
                if request.starts_with("POST ")
                    && payload.contains(r#""account":"fixture-user""#)
                    && payload.contains(r#""password":"fixture-password""#) =>
            {
                br#"{"status":200,"data":{"accessToken":"fixture-grant"}}"#
            }
            "/v1/auth/token?oaToken=fixture-grant"
                if headers.contains("USER_TOKEN=fixture-grant") =>
            {
                br#"{"status":200,"data":"fixture-token"}"#
            }
            "/uc/v1/auth/user/unify/detail" if headers.contains("Bearer fixture-grant") => {
                br#"{"status":200,"data":{"username":"fixture-verified"}}"#
            }
            path if path.starts_with("/v1/packages?") => list.as_bytes(),
            "/v1/package/version/release/info?namespace=qa&name=stage&version=latest" if upgrade_log.is_some() => install.as_bytes(),
            path if path == format!("/v1/package?namespace=qa&name={package}&version=1.0.0") => {
                release.as_bytes()
            }
            "/v1/blob/download?signedCode=fixture-download&name=native.txt"
                if redirect_log.is_some() =>
            {
                assert!(headers.contains("armory_token=fixture-download-token"));
                let _ = write!(
                    stream,
                    "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/storage?access=fixture-storage\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            "/storage?access=fixture-storage" if redirect_log.is_some() => {
                let mut log = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(redirect_log.as_ref().unwrap())
                    .unwrap();
                let headers = headers.to_ascii_lowercase();
                if headers.contains("cookie:") || headers.contains("authorization:") {
                    writeln!(log, "credentials").unwrap();
                    b"credentials leaked"
                } else {
                    writeln!(log, "clean").unwrap();
                    b"native-fixture"
                }
            }
            "/v1/blob/download?signedCode=fixture-download&name=native.txt" => b"native-fixture",
            path if path.starts_with("/v1/package/version/release/info?namespace=qa&name=stage&version=1.0.0&platform=Linux&arch=") => install.as_bytes(),
            "/v1/package?namespace=qa&name=stage&version=1.0.0&platform=Linux&arch=noarch" => install.as_bytes(),
            "/v1/direct-dependencies?namespace=qa&name=stage&version=1.0.0"
            | "/v1/dependents?namespace=qa&name=stage&version=1.0.0" => {
                br#"{"status":200,"data":[]}"#
            }
            "/v1/blob/download?signedCode=fixture-stage&name=tool" => {
                fs::write(env::var_os("ARMORY_FIXTURE_CLOCK").unwrap(), b"fetch").unwrap();
                thread::sleep(Duration::from_millis(650));
                b"native-fixture"
            }
            "/v1/blob/download?signedCode=fixture-hooks&name=.amr.tar" if lifecycle => {
                hook_body.unwrap()
            }
            _ => br#"{"status":404}"#,
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    }
}
