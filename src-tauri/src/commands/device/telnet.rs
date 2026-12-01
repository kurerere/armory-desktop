use super::{dial, Endpoint, IO_TIMEOUT};
mod lock;
pub(in crate::commands) use lock::{LockStep, PackageLock};
use std::{
    io::{BufReader, Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

struct Terminal(BufReader<TcpStream>);

impl Terminal {
    fn byte(&mut self) -> Result<u8, String> {
        let mut b = [0];
        self.0
            .read_exact(&mut b)
            .map_err(|_| "设备 Telnet 未应答")?;
        Ok(b[0])
    }

    fn receive(&mut self, stop: impl Fn(&str) -> bool) -> Result<String, String> {
        self.receive_for(IO_TIMEOUT, stop)
    }

    fn receive_for(
        &mut self,
        timeout: Duration,
        stop: impl Fn(&str) -> bool,
    ) -> Result<String, String> {
        let mut text = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut protocol_bytes = 0;
        while text.len() < 65536 && Instant::now() < deadline && protocol_bytes < 4096 {
            let b = self.byte()?;
            if b == 255 {
                let verb = self.byte()?;
                protocol_bytes += 2;
                match verb {
                    251..=254 => {
                        let option = self.byte()?;
                        if matches!(verb, 251 | 253) {
                            self.0
                                .get_mut()
                                .write_all(&[255, if verb == 251 { 254 } else { 252 }, option])
                                .map_err(|_| "设备 Telnet 协商失败")?;
                        }
                    }
                    250 => {
                        let mut iac = false;
                        loop {
                            let b = self.byte()?;
                            protocol_bytes += 1;
                            if protocol_bytes >= 4096 || Instant::now() >= deadline {
                                return Err("设备 Telnet 协商过长".into());
                            }
                            if iac && b == 240 {
                                break;
                            }
                            iac = !iac && b == 255;
                        }
                    }
                    _ => (),
                }
                continue;
            }
            if !matches!(b, 0 | 7 | 13) {
                text.push(b);
            }
            if matches!(b, b':' | b'#' | b'$' | b'>' | b'\n') {
                let out = String::from_utf8_lossy(&text);
                if stop(
                    out.trim_end_matches('\n')
                        .rsplit('\n')
                        .next()
                        .unwrap_or("")
                        .trim(),
                ) {
                    return Ok(out.into_owned());
                }
            }
        }
        Err("设备 Telnet 提示符无效或响应过长".into())
    }

    fn send(&mut self, line: &str) -> Result<(), String> {
        let stream = self.0.get_mut();
        stream
            .write_all(line.as_bytes())
            .and_then(|_| stream.write_all(b"\r\n"))
            .map_err(|_| "设备 Telnet 连接中断".into())
    }
}

fn prompt_at_end<'a>(line: &'a str, prefix: &str, ending: u8) -> Option<&'a str> {
    let start = line.rfind(prefix)?;
    let tail = &line[start + prefix.len()..];
    (tail.starts_with(':')
        && tail.as_bytes().ends_with(&[b']', ending])
        && !tail[..tail.len() - 2].contains(']'))
    .then_some(&line[start..])
}

pub(in crate::commands) struct Control {
    tty: Terminal,
    prompt: String,
}

impl Control {
    pub(in crate::commands) fn connect(endpoint: &Endpoint) -> Result<Self, String> {
        let mut tty = Terminal(BufReader::new(dial(&endpoint.host, endpoint.telnet)?));
        tty.receive(|s| {
            let s = s.to_ascii_lowercase();
            s.ends_with("login:") || s.ends_with("username:")
        })?;
        tty.send(&endpoint.user)?;
        tty.receive(|s| s.to_ascii_lowercase().ends_with("password:"))?;
        tty.send(&endpoint.password)?;
        let prompt = tty.receive(|s| {
            (s.starts_with('[') && (s.ends_with("]#") || s.ends_with("]$"))) || s.ends_with(":~$")
        })?;
        let prompt = prompt
            .lines()
            .last()
            .ok_or("未识别设备提示符")?
            .trim()
            .to_owned();
        Ok(Self { tty, prompt })
    }

    fn command(&mut self, cmd: &str) -> Result<Vec<String>, String> {
        self.tty.send(cmd)?;
        let response = self.tty.receive(|s| s.ends_with(&self.prompt))?;
        let output = response
            .trim_end()
            .strip_suffix(self.prompt.as_str())
            .ok_or("未识别设备命令提示符")?
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != cmd)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Ok(output)
    }

    fn one(&mut self, cmd: &str) -> Result<String, String> {
        let out = self.command(cmd)?;
        match out.as_slice() {
            [s] => Ok(s.clone()),
            _ => Err("设备未返回唯一的命令结果".into()),
        }
    }

    fn status(&mut self) -> Result<i32, String> {
        self.one("echo $?")?
            .split_ascii_whitespace()
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "设备未返回可核验的命令状态".into())
    }

    pub(in crate::commands) fn hook_timeout(&self, timeout: Duration) -> Result<(), String> {
        self.tty
            .0
            .get_ref()
            .set_read_timeout(Some(timeout))
            .map_err(|_| "无法配置设备脚本会话超时".into())
    }

    pub(in crate::commands) fn script_line(
        &mut self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<i32, String> {
        let (prefix, _) = self.prompt.split_once(':').ok_or("设备提示符格式无效")?;
        let ending = self.prompt.as_bytes()[self.prompt.len() - 1];
        self.tty.send(cmd)?;
        let output = self.tty.receive_for(timeout, |line| {
            prompt_at_end(line, prefix, ending).is_some()
        })?;
        if output.lines().map(str::trim).find(|line| !line.is_empty()) != Some(cmd.trim()) {
            return Err("未确认设备完整接收脚本命令".into());
        }
        self.prompt = output
            .lines()
            .last()
            .and_then(|line| prompt_at_end(line.trim(), prefix, ending))
            .ok_or("未识别脚本结束提示符")?
            .to_owned();
        self.status()
    }

    fn checked(&mut self, cmd: &str) -> Result<(), String> {
        if !self.command(cmd)?.is_empty() {
            return Err("设备报告了文件操作诊断，未确认成功".into());
        }
        if self.status()? != 0 {
            return Err("设备操作未返回成功状态".into());
        }
        Ok(())
    }

    pub(in crate::commands) fn read_tool_probe(
        &mut self,
        cmd: &str,
    ) -> Result<(i32, Vec<String>), String> {
        if !matches!(
            cmd,
            "uname -v"
                | "uname --version"
                | "flock -v"
                | "flock --version"
                | "tar -v"
                | "tar --version"
        ) {
            return Err("无效的只读工具检查".into());
        }
        let output = self.command(cmd)?;
        Ok((self.status()?, output))
    }

    pub(in crate::commands) fn flush_packages(&mut self) -> Result<(), String> {
        self.checked("sync")
    }

    #[cfg(test)]
    pub(in crate::commands) fn make_package_link(
        &mut self,
        target: &str,
        stage: &str,
    ) -> Result<(), String> {
        let safe = |s: &str| {
            !s.is_empty()
                && s.len() <= 4096
                && s.chars()
                    .all(|c| c.is_alphanumeric() || "/._-+@ =,".contains(c))
        };
        if !safe(target)
            || target.starts_with(['-', '/'])
            || !safe(stage)
            || !stage.starts_with('/')
        {
            return Err("制品链接无效".into());
        }
        self.checked(&format!("ln -s \"{target}\" \"{stage}\""))
    }
}

pub(super) fn identity(endpoint: &Endpoint) -> Result<(String, String), String> {
    let mut control = Control::connect(endpoint)?;
    if !control.one("uname -s")?.eq_ignore_ascii_case("SylixOS") {
        return Err("Telnet 设备未报告 SylixOS 系统信息".into());
    }
    Ok((control.one("uname -i")?, control.one("uname -v")?))
}

#[derive(Debug)]
pub(in crate::commands) enum DetectFailure {
    Unreachable(String),
    Unsupported(String),
}

pub(super) fn detect_platform(endpoint: &Endpoint) -> Result<&'static str, DetectFailure> {
    let mut control = Control::connect(endpoint).map_err(DetectFailure::Unreachable)?;
    let files = control
        .command("shfile")
        .map_err(DetectFailure::Unreachable)?;
    if !files.iter().any(|line| line.contains("command not found")) {
        return Ok("SylixOS");
    }
    let uname = control
        .command("uname -a")
        .map_err(DetectFailure::Unreachable)?
        .join("\n");
    super::resolve_platform(&uname).map_err(DetectFailure::Unsupported)
}

pub(super) fn detect_arch(endpoint: &Endpoint) -> Result<String, String> {
    let mut control = Control::connect(endpoint)?;
    let arch = control.command("uname -i")?.join("\n").trim().to_owned();
    if control.status()? != 0 {
        return Err("设备未返回架构信息".into());
    }
    Ok(arch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::device_config::Transport;
    use std::{io::BufRead, net::TcpListener, thread};

    #[test]
    fn sylix_reads_an_attached_colored_prompt_after_command_and_hook_output() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = Endpoint {
            host: "127.0.0.1".into(),
            telnet: listener.local_addr().unwrap().port(),
            user: "qa".into(),
            password: "fixture".into(),
            ftp: 0,
            ssh: 0,
            transport: Transport::Ftp,
        };
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(conn.try_clone().unwrap()).lines();
            let root = "[\x1b[00;33mqa@xs2\x1b[00m:\x1b[01;94m/root\x1b[00m]# ";
            let tmp = "[\x1b[00;33mqa@xs2\x1b[00m:\x1b[01;94m/tmp\x1b[00m]# ";
            for (message, command) in [
                ("login:", "qa"),
                ("Password:", "fixture"),
                (root, "cat /proc/436/cmdline"),
                (
                    &format!("cat /proc/436/cmdline\r\nflock -f /tmp/qa -x -H -n{root}"),
                    "cd /tmp",
                ),
                (&format!("cd /tmp\r\n{tmp}"), "echo $?"),
                (&format!("echo $?\r\n0\r\n{tmp}"), "cat test"),
                (
                    &format!("cat test\r\noutput-without-newline{tmp}"),
                    "echo $?",
                ),
            ] {
                conn.write_all(message.as_bytes()).unwrap();
                assert_eq!(lines.next().unwrap().unwrap(), command);
            }
            write!(conn, "echo $?\r\n0\r\n{tmp}").unwrap();
        });
        let mut control = Control::connect(&endpoint).unwrap();
        assert_eq!(
            control.one("cat /proc/436/cmdline").unwrap(),
            "flock -f /tmp/qa -x -H -n"
        );
        assert_eq!(control.script_line("cd /tmp", IO_TIMEOUT).unwrap(), 0);
        assert_eq!(control.script_line("cat test", IO_TIMEOUT).unwrap(), 0);
        server.join().unwrap();
    }

    #[test]
    #[ignore = "requires scripts/fixtures/sylix-device.py --shell-only"]
    fn isolated_sylixos_hook_shell() {
        let env = |name| std::env::var(name).expect("use scripts/fixtures/sylix-device.py");
        let nonce = env("ARMORY_QA_SYLIX_CHALLENGE");
        assert!(nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
        let endpoint = Endpoint {
            host: "127.0.0.1".into(),
            telnet: env("ARMORY_QA_SYLIX_PORT").parse().unwrap(),
            user: env("ARMORY_QA_SYLIX_USER"),
            password: env("ARMORY_QA_SYLIX_PASSWORD"),
            ftp: 0,
            ssh: 0,
            transport: Transport::Ftp,
        };
        assert!(endpoint.telnet > 1024);
        let mut shell = Control::connect(&endpoint).unwrap();
        let challenge = format!("armory-qa-{nonce}.id");
        assert_eq!(shell.one(&format!("cat /tmp/{challenge}")).unwrap(), nonce);
        shell.hook_timeout(IO_TIMEOUT).unwrap();
        assert_eq!(shell.script_line("cd /tmp", IO_TIMEOUT).unwrap(), 0);
        assert_eq!(
            shell
                .script_line(&format!("cat {challenge}"), IO_TIMEOUT)
                .unwrap(),
            0
        );
        assert_eq!(
            shell
                .script_line(&format!("ls {challenge}.absent"), IO_TIMEOUT)
                .unwrap(),
            -1
        );
    }
}
