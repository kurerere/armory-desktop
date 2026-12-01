use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
};

#[test]
fn platform_names_come_from_uname_text() {
    assert_eq!(
        resolve_platform("SylixOS xs2 3.9.0 arm64_generic").unwrap(),
        "SylixOS"
    );
    assert_eq!(
        resolve_platform("Linux board 5.10.0 aarch64 GNU/Linux").unwrap(),
        "Linux"
    );
    assert!(resolve_platform("Darwin board 23.0.0 arm64").is_err());
}

#[test]
fn telnet_detection_falls_back_to_uname_when_shfile_is_missing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: "tester".into(),
        password: "fixture".into(),
        ftp: 0,
        telnet: port,
        ssh: 0,
        transport: Transport::Detect,
    };
    let server = thread::spawn(move || {
        let (mut wire, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(wire.try_clone().unwrap()).lines();
        let prompt = "tester@board:~$ ";
        for (message, want) in [
            ("login:", "tester"),
            ("Password:", "fixture"),
            (prompt, "shfile"),
            (
                &format!("\r\nsh: shfile: command not found\r\n{prompt}"),
                "uname -a",
            ),
        ] {
            wire.write_all(message.as_bytes()).unwrap();
            assert_eq!(lines.next().unwrap().unwrap(), want);
        }
        write!(wire, "\r\nLinux board 5.10.0 aarch64 GNU/Linux\r\n{prompt}").unwrap();
    });
    assert_eq!(telnet::detect_platform(&ep).unwrap(), "Linux");
    server.join().unwrap();
}

#[test]
fn detects_sylixos_through_telnet_even_when_the_ftp_banner_is_generic() {
    let ftp = TcpListener::bind("127.0.0.1:0").unwrap();
    let tty = TcpListener::bind("127.0.0.1:0").unwrap();
    let ssh = TcpListener::bind("127.0.0.1:0").unwrap();
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: "tester".into(),
        password: "fixture".into(),
        ftp: ftp.local_addr().unwrap().port(),
        telnet: tty.local_addr().unwrap().port(),
        ssh: ssh.local_addr().unwrap().port(),
        transport: Transport::Detect,
    };
    let thread_ftp = thread::spawn(move || {
        let (mut ctl, _) = ftp.accept().unwrap();
        let read = BufReader::new(ctl.try_clone().unwrap());
        ctl.write_all(b"220 FTP ready\r\n").unwrap();
        let mut data = None;
        let mut visited = vec![];
        for line in read.lines() {
            let line = line.unwrap();
            let reply = match line.as_str() {
                "USER tester" => "331 Password required".into(),
                "PASS fixture" => "230 OK".into(),
                "PASV" => {
                    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                    let p = listener.local_addr().unwrap().port();
                    data = Some(listener);
                    format!("227 Passive mode (127,0,0,1,{},{})", p >> 8, p & 255)
                }
                "LIST /var/lib/amr" | "LIST /var/lib/amr/@qa" => {
                    ctl.write_all(b"150 Opening\r\n").unwrap();
                    let (mut out, _) = data.take().unwrap().accept().unwrap();
                    let names: &[&str] = if line.ends_with("@qa") {
                        &["kit@1.0.0", "kit@2.0.0.installing", "notes"]
                    } else {
                        &["@qa"]
                    };
                    for n in names {
                        write!(out, "drwxr-xr-x 1 root root 512 Jan 12 2024 {n}\r\n").unwrap();
                    }
                    drop(out);
                    visited.push(line);
                    "226 OK".into()
                }
                _ => panic!("unexpected FTP operation"),
            };
            write!(ctl, "{reply}\r\n").unwrap();
        }
        assert_eq!(visited, ["LIST /var/lib/amr", "LIST /var/lib/amr/@qa"]);
    });
    let thread_tty = thread::spawn(move || {
        let prompt = "[t@board:/]# ";
        let (mut detect, _) = tty.accept().unwrap();
        {
            let mut lines = BufReader::new(detect.try_clone().unwrap()).lines();
            for (message, want) in [
                ("login:", "tester"),
                ("Password:", "fixture"),
                (prompt, "shfile"),
            ] {
                detect.write_all(message.as_bytes()).unwrap();
                assert_eq!(lines.next().unwrap().unwrap(), want);
            }
            write!(detect, "\r\nshfile: missing operand\r\n{prompt}").unwrap();
            assert!(lines.next().is_none());
        }
        let (mut ctl, _) = tty.accept().unwrap();
        let mut lines = BufReader::new(ctl.try_clone().unwrap()).lines();
        for (message, expected) in [
            ("login:", "tester"),
            ("Password:", "fixture"),
            ("\r\n[t@board:/]# ", "uname -s"),
            ("\r\nsylixos\r\n[t@board:/]# ", "uname -i"),
            ("\r\narm64_generic\r\n[t@board:/]# ", "uname -v"),
        ] {
            ctl.write_all(message.as_bytes()).unwrap();
            assert_eq!(lines.next().unwrap().unwrap(), expected);
        }
        ctl.write_all(b"\r\n3.9.0\r\n[t@board:/]# ").unwrap();
    });
    let snapshot = {
        let mut connection = Connection::open(&ep).unwrap();
        assert_eq!(connection.transport(&ep), Transport::Ftp);
        Snapshot::from_connection(&mut connection, &ep).unwrap()
    };
    assert_eq!(snapshot.platform, "SylixOS");
    assert_eq!(snapshot.arch, "arm64_generic");
    assert_eq!(snapshot.release, "3.9.0");
    assert_eq!(snapshot.installed.len(), 1);
    assert_eq!(snapshot.installed[0].spec(), "@qa/kit@1.0.0");
    ssh.set_nonblocking(true).unwrap();
    assert!(matches!(ssh.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    thread_ftp.join().unwrap();
    thread_tty.join().unwrap();
}

#[test]
fn auto_detection_never_sends_credentials_to_generic_ftp() {
    let ftp = TcpListener::bind("127.0.0.1:0").unwrap();
    ftp.set_nonblocking(true).unwrap();
    let closed = |listener: TcpListener| {
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        port
    };
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: "tester".into(),
        password: "fixture".into(),
        ftp: ftp.local_addr().unwrap().port(),
        telnet: closed(TcpListener::bind("127.0.0.1:0").unwrap()),
        ssh: closed(TcpListener::bind("127.0.0.1:0").unwrap()),
        transport: Transport::Detect,
    };
    let error = Connection::open(&ep).err().unwrap();
    assert!(
        error.contains("无法通过 Telnet 或 SSH 识别设备平台"),
        "{error}"
    );
    assert!(matches!(ftp.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
}

#[test]
fn telnet_reports_an_unsupported_platform_without_trying_ssh() {
    let tty = TcpListener::bind("127.0.0.1:0").unwrap();
    let ssh = TcpListener::bind("127.0.0.1:0").unwrap();
    ssh.set_nonblocking(true).unwrap();
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        user: "tester".into(),
        password: "fixture".into(),
        ftp: 0,
        telnet: tty.local_addr().unwrap().port(),
        ssh: ssh.local_addr().unwrap().port(),
        transport: Transport::Detect,
    };
    let server = thread::spawn(move || {
        let (mut wire, _) = tty.accept().unwrap();
        let mut lines = BufReader::new(wire.try_clone().unwrap()).lines();
        let prompt = "tester@board:~$ ";
        for (message, want) in [
            ("login:", "tester"),
            ("Password:", "fixture"),
            (prompt, "shfile"),
            (
                &format!("\r\nsh: shfile: command not found\r\n{prompt}"),
                "uname -a",
            ),
        ] {
            wire.write_all(message.as_bytes()).unwrap();
            assert_eq!(lines.next().unwrap().unwrap(), want);
        }
        write!(wire, "\r\nDarwin board 23.0.0 arm64\r\n{prompt}").unwrap();
    });
    let error = Connection::open(&ep).err().unwrap();
    assert_eq!(error, "不支持此设备的平台");
    assert!(matches!(ssh.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    server.join().unwrap();
}
