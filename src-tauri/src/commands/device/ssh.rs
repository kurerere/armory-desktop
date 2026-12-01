use ssh2::{ExtendedData, Session};
use std::{
    io::{Read, Write},
    time::Duration,
};

pub(in crate::commands) mod files;

const AUTH_PROMPT: &str = "ARMORY_SUDO_AUTH:";
const VERIFY_EXIT: &str = "ARMORY_SUDO_VERIFY:";
const REPLY_LIMIT: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub(in crate::commands) enum HookFailure {
    NotStarted,
    NoReceipt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Root,
    Sudo,
    Unprivileged,
}

pub(in crate::commands) struct Hooks<'a> {
    access: Access,
    credential: &'a str,
    timeout: Duration,
}

impl<'a> Hooks<'a> {
    pub(in crate::commands) fn open(
        ssh: &Session,
        credential: &'a str,
        timeout: Duration,
    ) -> Result<Self, &'static str> {
        let access = discover_access(ssh, credential, timeout)?;
        Ok(Self {
            access,
            credential,
            timeout,
        })
    }

    pub(in crate::commands) fn line(&self, ssh: &Session, line: &str) -> Result<i32, HookFailure> {
        with_timeout(ssh, self.timeout, || {
            let first = self.run(ssh, line, false)?;
            if self.access != Access::Sudo || first != 1 {
                return Ok(first);
            }
            self.run(ssh, line, true)
        })
    }

    fn run(&self, ssh: &Session, line: &str, password: bool) -> Result<i32, HookFailure> {
        execute(
            ssh,
            &hook_command(self.access, line, password),
            password.then_some(self.credential),
        )
    }
}

fn discover_access(
    ssh: &Session,
    credential: &str,
    timeout: Duration,
) -> Result<Access, &'static str> {
    with_timeout(ssh, timeout, || {
        let uid = exec(ssh, "id -u", None).ok().and_then(|reply| reply.uid());
        match uid {
            Some(0) => Ok(Access::Root),
            Some(_) => {
                let verify = format!(
                    "sudo -S -v >/dev/null 2>&1; rc=$?; {}",
                    receipt(VERIFY_EXIT)
                );
                let code = exec(ssh, &verify, Some(credential))
                    .ok()
                    .and_then(|reply| reply.receipt(VERIFY_EXIT))
                    .ok_or("未收到完整的 SSH sudo 验证回执，未执行脚本")?;
                Ok(if code == 0 {
                    Access::Sudo
                } else {
                    Access::Unprivileged
                })
            }
            None => Err("无法确认 SSH 登录账户的 UID，未执行脚本"),
        }
    })
}

pub(in crate::commands) fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn receipt(tag: &str) -> String {
    format!("printf '\\n{tag}%s\\n' \"$rc\"; exit \"$rc\"")
}

fn hook_command(access: Access, line: &str, password: bool) -> String {
    match (access, password) {
        (Access::Root, _) => line.to_owned(),
        (Access::Sudo, true) => format!("sudo -S -p '' {}", without_sudo(line)),
        (Access::Sudo, false) => format!("sudo -n -p '' {}", without_sudo(line)),
        (Access::Unprivileged, _) => without_sudo(line).to_owned(),
    }
}

fn without_sudo(line: &str) -> &str {
    line.strip_prefix("sudo ").unwrap_or(line)
}

fn execute(ssh: &Session, command: &str, credential: Option<&str>) -> Result<i32, HookFailure> {
    let mut channel = ssh.channel_session().map_err(|_| HookFailure::NotStarted)?;
    channel
        .handle_extended_data(ExtendedData::Merge)
        .map_err(|_| HookFailure::NotStarted)?;
    channel.exec(command).map_err(|_| HookFailure::NoReceipt)?;
    if let Some(secret) = credential {
        channel
            .write_all(secret.as_bytes())
            .and_then(|()| channel.write_all(b"\n"))
            .and_then(|()| channel.flush())
            .map_err(|_| HookFailure::NoReceipt)?;
        channel.send_eof().map_err(|_| HookFailure::NoReceipt)?;
    }
    let mut buf = [0; 512];
    while channel.read(&mut buf).map_err(|_| HookFailure::NoReceipt)? > 0 {}
    channel.wait_close().map_err(|_| HookFailure::NoReceipt)?;
    if channel
        .exit_signal()
        .map_err(|_| HookFailure::NoReceipt)?
        .exit_signal
        .is_some()
    {
        return Err(HookFailure::NoReceipt);
    }
    channel.exit_status().map_err(|_| HookFailure::NoReceipt)
}

fn with_timeout<T>(ssh: &Session, timeout: Duration, run: impl FnOnce() -> T) -> T {
    let old = ssh.timeout();
    ssh.set_timeout(timeout.as_millis() as u32);
    let result = run();
    ssh.set_timeout(old);
    result
}

struct Reply {
    output: Vec<u8>,
    status: i32,
}

impl Reply {
    fn uid(&self) -> Option<u32> {
        let uid = self.output.strip_suffix(b"\n")?;
        if self.status != 0 || !uid.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(uid).ok()?.parse().ok()
    }

    fn receipt(&self, tag: &str) -> Option<i32> {
        let code = self
            .output
            .strip_suffix(b"\n")?
            .rsplit(|&byte| byte == b'\n')
            .next()?
            .strip_prefix(tag.as_bytes())?;
        let code = std::str::from_utf8(code).ok()?.parse().ok()?;
        (code == self.status && (0..=255).contains(&code)).then_some(code)
    }
}

fn exec(ssh: &Session, command: &str, credential: Option<&str>) -> Result<Reply, HookFailure> {
    let mut channel = ssh.channel_session().map_err(|_| HookFailure::NotStarted)?;
    channel
        .handle_extended_data(ExtendedData::Merge)
        .map_err(|_| HookFailure::NotStarted)?;
    channel.exec(command).map_err(|_| HookFailure::NoReceipt)?;
    if let Some(secret) = credential {
        channel
            .write_all(secret.as_bytes())
            .and_then(|()| channel.write_all(b"\n"))
            .and_then(|()| channel.flush())
            .map_err(|_| HookFailure::NoReceipt)?;
    }
    let output = exchange(&mut channel, |channel| {
        channel.send_eof().map_err(|_| HookFailure::NoReceipt)
    })?;
    channel.wait_close().map_err(|_| HookFailure::NoReceipt)?;
    let status = channel.exit_status().map_err(|_| HookFailure::NoReceipt)?;
    Ok(Reply { output, status })
}

fn exchange<C: Read + Write>(
    channel: &mut C,
    end_input: impl Fn(&mut C) -> Result<(), HookFailure>,
) -> Result<Vec<u8>, HookFailure> {
    end_input(channel)?;
    let mut output = Vec::new();
    let mut buf = [0; 512];
    loop {
        let n = channel.read(&mut buf).map_err(|_| HookFailure::NoReceipt)?;
        if n == 0 {
            return Ok(output);
        }
        if output.len() + n > REPLY_LIMIT {
            return Err(HookFailure::NoReceipt);
        }
        output.extend_from_slice(&buf[..n]);
    }
}

#[cfg(test)]
mod tests;
