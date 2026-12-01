use super::{discover_access, shell_word, with_timeout, Access, AUTH_PROMPT};
use crate::commands::device::Entry;
use ssh2::{Channel, ExtendedData, OpenFlags, OpenType, Session, Sftp};
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    ops::Deref,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

const READY: &[u8] = b"ARMORY_SUDO_READY";
const ACK: &[u8] = b"armory-go\n";
const RESULT: &[u8] = b"\nARMORY_SUDO_RESULT:";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const LIST_LIMIT: usize = 16 << 20;

pub(in crate::commands) fn write_sftp(
    source: &mut impl Read,
    file: &mut ssh2::File,
) -> io::Result<u64> {
    // Larger writes let libssh2 pipeline multiple SFTP packets before waiting for an ACK.
    let mut buffer = io::BufReader::with_capacity(256 << 10, source);
    let count = io::copy(&mut buffer, file)?;
    file.flush()?;
    Ok(count)
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::commands) enum FileFailure {
    Rejected(String),
    Unconfirmed(String),
}

impl FileFailure {
    pub(in crate::commands) fn message(self) -> String {
        match self {
            Self::Rejected(message) | Self::Unconfirmed(message) => message,
        }
    }
}

fn rejected(reason: &str) -> FileFailure {
    FileFailure::Rejected(reason.into())
}

fn unconfirmed() -> FileFailure {
    FileFailure::Unconfirmed("未收到完整的 SSH sudo 文件操作回执，未重试".into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::commands) enum UploadTarget {
    New,
    Replace,
    ReplaceKeepingOwner,
}

pub(in crate::commands) struct LinuxFiles {
    sftp: Sftp,
    pub(in crate::commands) sudo: Option<Elevated>,
}

impl LinuxFiles {
    pub(in crate::commands) fn new(sftp: Sftp) -> Self {
        Self { sftp, sudo: None }
    }

    pub(in crate::commands) fn select_sudo(
        &mut self,
        ssh: &Session,
        credential: &str,
    ) -> Result<(), String> {
        if discover_access(ssh, credential, COMMAND_TIMEOUT)? == Access::Sudo {
            self.sudo = Some(Elevated {
                credential: credential.into(),
            });
        }
        Ok(())
    }
    pub(in crate::commands) fn has_tar(&self, ssh: &Session) -> Result<bool, String> {
        for command in ["tar -v", "tar --version"] {
            let ready = if let Some(sudo) = &self.sudo {
                let (out, code) = sudo
                    .output(ssh, command, 4096, COMMAND_TIMEOUT)
                    .map_err(FileFailure::message)?;
                code == 0 && out.iter().any(|b| !b.is_ascii_whitespace())
            } else {
                const TAG: &str = "ARMORY_TAR_STATUS:";
                let cmd = format!(
                    "{command} </dev/null 2>/dev/null; rc=$?; {}",
                    super::receipt(TAG)
                );
                let reply = with_timeout(ssh, COMMAND_TIMEOUT, || super::exec(ssh, &cmd, None))
                    .map_err(|_| "未收到 Linux tar 检查回执")?;
                let code = reply.receipt(TAG).ok_or("未收到 Linux tar 检查状态")?;
                let output = reply
                    .output
                    .strip_suffix(b"\n")
                    .and_then(|out| out.iter().rposition(|&b| b == b'\n').map(|end| &out[..end]))
                    .ok_or("未收到 Linux tar 检查回执")?;
                code == 0 && output.iter().any(|b| !b.is_ascii_whitespace())
            };
            if ready {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::commands) fn copy_backup(
        &self,
        ssh: &Session,
        from: &str,
        to: &str,
        size: u64,
        mode: u32,
    ) -> Result<(), FileFailure> {
        let (from_guard, from) = checked_path(from, false)?;
        let (to_guard, to) = checked_path(to, false)?;
        // Older cp versions report a skipped no-clobber copy as success.
        let body = format!(
            "{from_guard}{to_guard}[ -f {from} ] && [ ! -L {from} ] && \
             [ \"$(stat -c %s -- {from})\" = {size} ] && \
             [ \"$(stat -c %a -- {from})\" = {mode:o} ] && {} || exit 125; \
             copied=$(cp -nPvT -- {from} {to}) && [ -n \"$copied\" ]",
            absent(&to)
        );
        let timeout = Duration::from_secs(120);
        if let Some(sudo) = &self.sudo {
            return sudo.mutation(ssh, &body, timeout);
        }
        with_timeout(ssh, timeout, || {
            let unknown =
                || FileFailure::Unconfirmed("未收到完整的 SSH 设备备份回执，未重试".into());
            let reply = super::exec(ssh, &file_command(&body), None).map_err(|_| unknown())?;
            let (out, code) = receipt(&reply.output, reply.status).ok_or_else(unknown)?;
            mutation_result(out, code, "SSH")
        })
    }

    pub(in crate::commands) fn read_regular<T>(
        &self,
        ssh: &Session,
        path: &str,
        size: u64,
        mode: Option<u32>,
        read: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<T, FileFailure> {
        let mut file = match self.open(Path::new(path)) {
            Ok(file) => file,
            Err(error) if error.code() == ssh2::ErrorCode::SFTP(3) => {
                return self
                    .sudo
                    .as_ref()
                    .ok_or_else(|| rejected("登录账号无权读取设备文件"))?
                    .read(ssh, path, size, mode, read);
            }
            Err(_) => return Err(rejected("无法通过 SFTP 读取设备文件")),
        };
        let failed = || rejected("设备普通文件与预检不符或读取不完整");
        let stat = file.stat().map_err(|_| failed())?;
        if !stat.is_file()
            || stat.size != Some(size)
            || mode.is_some_and(|mode| stat.perm.map(|bits| bits & 0o7777) != Some(mode))
        {
            return Err(failed());
        }
        read(&mut file).map_err(|_| failed())
    }

    pub(in crate::commands) fn link_target(
        &self,
        ssh: &Session,
        path: &str,
    ) -> Result<String, String> {
        match self.readlink(Path::new(path)) {
            Ok(target) => {
                return target
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "设备链接目标不是 UTF-8".into())
            }
            Err(error) if error.code() == ssh2::ErrorCode::SFTP(3) && self.sudo.is_some() => (),
            Err(_) => return Err("无法读取 SFTP 链接目标".into()),
        }
        let (parent, leaf) = path.rsplit_once('/').ok_or("设备链接路径无效")?;
        let parent = if parent.is_empty() { "/" } else { parent };
        self.sudo
            .as_ref()
            .unwrap()
            .list(ssh, parent)?
            .into_iter()
            .find(|e| e.name == leaf)
            .and_then(|e| e.link_target)
            .ok_or_else(|| "无法读取 sudo 链接目标".into())
    }
}

impl Deref for LinuxFiles {
    type Target = Sftp;

    fn deref(&self) -> &Sftp {
        &self.sftp
    }
}

pub(in crate::commands) struct Elevated {
    credential: String,
}

fn valid_path(path: &str) -> bool {
    path == "/"
        || (path.len() <= 4096
            && path.strip_prefix('/').is_some_and(|tail| {
                tail.split('/').all(|part| {
                    !part.is_empty()
                        && !matches!(part, "." | "..")
                        && part.len() <= 255
                        && !part.chars().any(char::is_control)
                })
            }))
}

fn checked_path(path: &str, include_leaf: bool) -> Result<(String, String), FileFailure> {
    if !valid_path(path) || (!include_leaf && path == "/") {
        return Err(rejected("SSH sudo 文件路径无效"));
    }
    let mut guard = String::new();
    for (idx, _) in path.match_indices('/').filter(|(idx, _)| *idx > 0) {
        let parent = shell_word(&path[..idx]);
        guard.push_str(&format!("[ -d {parent} ] || exit 125; "));
    }
    let quoted = shell_word(path);
    if include_leaf {
        guard.push_str(&format!(
            "[ -d {quoted} ] && [ ! -L {quoted} ] || exit 125; "
        ));
    }
    Ok((guard, quoted))
}

fn absent(quoted: &str) -> String {
    format!("[ ! -e {quoted} ] && [ ! -L {quoted} ]")
}

fn file_command(body: &str) -> String {
    format!("( {body} ) </dev/null 2>/dev/null; code=$?; printf '\\nARMORY_SUDO_RESULT:%s\\n' \"$code\"; exit \"$code\"")
}

fn mutation_result(out: &[u8], code: i32, transport: &str) -> Result<(), FileFailure> {
    match code {
        0 if out.is_empty() => Ok(()),
        125 if out.is_empty() => Err(FileFailure::Rejected(format!(
            "设备文件或父目录已变化，未执行 {transport} 写入"
        ))),
        _ => Err(FileFailure::Unconfirmed(format!(
            "{transport} 文件操作返回 {code}，未确认修改结果"
        ))),
    }
}

fn receipt(reply: &[u8], status: i32) -> Option<(&[u8], i32)> {
    let start = reply
        .windows(RESULT.len())
        .rposition(|window| window == RESULT)?;
    let code = std::str::from_utf8(reply.get(start + RESULT.len()..)?.strip_suffix(b"\n")?)
        .ok()?
        .parse()
        .ok()?;
    (code == status && (0..=255).contains(&code)).then_some((&reply[..start], code))
}

fn handshake(channel: &mut (impl Read + Write), credential: &str) -> Result<(), FileFailure> {
    let refuse = || rejected("SSH 账号未获准以 sudo 执行设备文件操作");
    let mut sent = false;
    let mut line = Vec::new();
    for _ in 0..4096 {
        let mut byte = [0];
        channel.read_exact(&mut byte).map_err(|_| refuse())?;
        match byte[0] {
            b'\n' => {
                if line == READY {
                    return channel
                        .write_all(ACK)
                        .and_then(|()| channel.flush())
                        .map_err(|_| unconfirmed());
                }
                line.clear();
            }
            b'\r' => (),
            other => line.push(other),
        }
        if line == AUTH_PROMPT.as_bytes() {
            if sent {
                return Err(refuse());
            }
            channel
                .write_all(credential.as_bytes())
                .and_then(|()| channel.write_all(b"\n"))
                .and_then(|()| channel.flush())
                .map_err(|_| refuse())?;
            sent = true;
            line.clear();
        }
    }
    Err(refuse())
}

impl Elevated {
    fn begin(&self, ssh: &Session, command: &str) -> Result<Channel, FileFailure> {
        let mut channel = ssh
            .channel_session()
            .map_err(|_| rejected("无法打开 SSH sudo 文件操作通道"))?;
        channel
            .handle_extended_data(ExtendedData::Merge)
            .map_err(|_| rejected("无法配置 SSH sudo 文件操作通道"))?;
        let program = format!(
            "[ \"$(id -u)\" = 0 ] || exit 126; printf 'ARMORY_SUDO_READY\\n'; \
             IFS= read -r gate && [ \"$gate\" = armory-go ] || exit 126; {command}"
        );
        let sudo = format!(
            "sudo -S -u root -p '{AUTH_PROMPT}' -- /bin/sh -c {}",
            shell_word(&program)
        );
        channel
            .exec(&sudo)
            .map_err(|_| rejected("未建立 SSH sudo 文件操作会话"))?;
        handshake(&mut channel, &self.credential)?;
        Ok(channel)
    }

    fn completed(
        &self,
        ssh: &Session,
        body: &str,
        timeout: Duration,
        capture: impl FnOnce(&mut Channel) -> Result<Vec<u8>, FileFailure>,
    ) -> Result<(Vec<u8>, i32), FileFailure> {
        with_timeout(ssh, timeout, || {
            let mut channel = self.begin(ssh, &file_command(body))?;
            channel.send_eof().map_err(|_| unconfirmed())?;
            let buf = capture(&mut channel)?;
            channel.wait_close().map_err(|_| unconfirmed())?;
            let status = channel.exit_status().map_err(|_| unconfirmed())?;
            let (body, code) = receipt(&buf, status).ok_or_else(unconfirmed)?;
            Ok((body.to_owned(), code))
        })
    }

    fn output(
        &self,
        ssh: &Session,
        body: &str,
        limit: usize,
        timeout: Duration,
    ) -> Result<(Vec<u8>, i32), FileFailure> {
        self.completed(ssh, body, timeout, |channel| {
            let mut data = Vec::new();
            if channel
                .take((limit + 1) as u64)
                .read_to_end(&mut data)
                .map_err(|_| unconfirmed())?
                > limit
            {
                return Err(unconfirmed());
            }
            Ok(data)
        })
    }

    fn mutation(&self, ssh: &Session, body: &str, timeout: Duration) -> Result<(), FileFailure> {
        let (out, code) = self.output(ssh, body, 256, timeout)?;
        mutation_result(&out, code, "sudo")
    }

    pub(in crate::commands) fn flush(&self, ssh: &Session) -> Result<(), FileFailure> {
        self.mutation(ssh, "sync", COMMAND_TIMEOUT)
    }

    pub(in crate::commands) fn unpack(&self, ssh: &Session, path: &str) -> Result<(), FileFailure> {
        let (_, path) = checked_path(path, false)?;
        self.mutation(
            ssh,
            &format!("tar -zxopf {path} -C / --overwrite --keep-directory-symlink"),
            Duration::from_secs(120),
        )
    }

    pub(in crate::commands) fn list(
        &self,
        ssh: &Session,
        path: &str,
    ) -> Result<Vec<Entry>, String> {
        let (check, path) = checked_path(path, false).map_err(FileFailure::message)?;
        let body = format!("{check}[ -d {path} ] || exit 125; LC_ALL=C find -H {path} -mindepth 1 -maxdepth 1 -printf '%f\\0%y\\0%s\\0%m\\0%T@\\0%l\\0'");
        let (out, code) = self
            .output(ssh, &body, LIST_LIMIT, COMMAND_TIMEOUT)
            .map_err(FileFailure::message)?;
        if code != 0 {
            return Err("sudo 无法读取设备目录".into());
        }
        directory_entries(&out)
    }

    pub(in crate::commands) fn mkdir(
        &self,
        ssh: &Session,
        path: &str,
        mode: Option<u32>,
    ) -> Result<(), FileFailure> {
        let (check, path) = checked_path(path, false)?;
        let mode = mode.map_or_else(String::new, |mode| format!(" -m {:o}", mode & 0o777));
        self.mutation(
            ssh,
            &format!(
                "{check}{} || exit 125; mkdir{mode} -- {path}",
                absent(&path)
            ),
            COMMAND_TIMEOUT,
        )
    }

    pub(in crate::commands) fn set_mode(
        &self,
        ssh: &Session,
        path: &str,
        mode: u32,
    ) -> Result<(), FileFailure> {
        let (check, path) = checked_path(path, true)?;
        self.mutation(
            ssh,
            &format!("{check}chmod {:o} -- {path}", mode & 0o7777),
            COMMAND_TIMEOUT,
        )
    }

    pub(in crate::commands) fn remove(
        &self,
        ssh: &Session,
        path: &str,
        is_dir: bool,
    ) -> Result<(), FileFailure> {
        let (check, path) = checked_path(path, false)?;
        let body = if is_dir {
            format!("{check}[ -d {path} ] && [ ! -L {path} ] || exit 125; rmdir -- {path}")
        } else {
            format!("{check}{{ [ -e {path} ] || [ -L {path} ]; }} || exit 125; rm -f -- {path}")
        };
        self.mutation(ssh, &body, COMMAND_TIMEOUT)
    }

    pub(in crate::commands) fn rename(
        &self,
        ssh: &Session,
        from: &str,
        to: &str,
    ) -> Result<(), FileFailure> {
        let (from_guard, from) = checked_path(from, false)?;
        let (to_guard, to) = checked_path(to, false)?;
        self.mutation(
            ssh,
            &rename_body(&from_guard, &from, &to_guard, &to, true),
            COMMAND_TIMEOUT,
        )
    }

    #[cfg(test)]
    pub(in crate::commands) fn link(
        &self,
        ssh: &Session,
        target: &str,
        path: &str,
    ) -> Result<(), FileFailure> {
        if target.is_empty()
            || target.len() > 4096
            || target.starts_with('/')
            || target.chars().any(char::is_control)
        {
            return Err(rejected("SSH sudo 链接目标无效"));
        }
        let (check, path) = checked_path(path, false)?;
        let target = shell_word(target);
        self.mutation(
            ssh,
            &format!(
                "{check}{} || exit 125; ln -s -T -- {target} {path}",
                absent(&path)
            ),
            COMMAND_TIMEOUT,
        )
    }

    fn read<T>(
        &self,
        ssh: &Session,
        path: &str,
        size: u64,
        mode: Option<u32>,
        read: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<T, FileFailure> {
        let (check, path) = checked_path(path, false)?;
        let mode_check = mode.map_or_else(String::new, |mode| {
            format!("[ \"$(stat -c %a -- {path})\" = {:o} ] || exit 125; ", mode)
        });
        let body = format!("{check}[ -f {path} ] && [ ! -L {path} ] && [ \"$(stat -c %s -- {path})\" = {size} ] || exit 125; {mode_check}cat -- {path}");
        let mut value = None;
        let (tail, code) = self.completed(ssh, &body, COMMAND_TIMEOUT, |channel| {
            let mut data = channel.take(size);
            value = Some(read(&mut data).map_err(|_| unconfirmed())?);
            let mut tail = Vec::new();
            if data.limit() != 0
                || data
                    .into_inner()
                    .take(257)
                    .read_to_end(&mut tail)
                    .map_err(|_| unconfirmed())?
                    > 256
            {
                return Err(unconfirmed());
            }
            Ok(tail)
        })?;
        if code != 0 || !tail.is_empty() {
            return Err(rejected("sudo 无法确认设备文件内容与预检一致"));
        }
        value.ok_or_else(unconfirmed)
    }

    pub(in crate::commands) fn upload(
        &self,
        ssh: &Session,
        sftp: &Sftp,
        path: &str,
        mode: u32,
        size: u64,
        source: &mut dyn Read,
        target: UploadTarget,
    ) -> Result<(), FileFailure> {
        let (guard, destination) = checked_path(path, false)?;
        let denied = || rejected("无法通过登录账号创建私有 SFTP 暂存，未写入软件包路径");
        let random = tempfile::Builder::new()
            .rand_bytes(24)
            .tempdir()
            .map_err(|_| denied())?;
        let name = random
            .path()
            .file_name()
            .and_then(|x| x.to_str())
            .ok_or_else(denied)?;
        let dir = format!("/tmp/.amr-ssh-{name}");
        let upload = format!("{dir}/data");
        let tmp_info = sftp.lstat(Path::new("/tmp")).map_err(|_| denied())?;
        if !tmp_info.is_dir() || sftp.mkdir(Path::new(&dir), 0o700).is_err() {
            return Err(denied());
        }
        let private = sftp.lstat(Path::new(&dir)).is_ok_and(|entry| {
            entry.is_dir() && entry.perm.is_some_and(|mode| mode & 0o7777 == 0o700)
        });
        let result = (|| {
            if !private {
                return Err(denied());
            }
            let mut file = sftp
                .open_mode(
                    Path::new(&upload),
                    OpenFlags::CREATE | OpenFlags::EXCLUSIVE | OpenFlags::WRITE,
                    0o600,
                    OpenType::File,
                )
                .map_err(|_| denied())?;
            let copied = write_sftp(&mut source.take(size + 1), &mut file).map_err(|_| denied())?;
            file.close().map_err(|_| denied())?;
            if copied != size {
                return Err(rejected("上传长度与制品清单不符，未移动暂存文件"));
            }
            let (from_guard, from) = checked_path(&upload, false)?;
            let move_file = rename_body(
                &from_guard,
                &from,
                &guard,
                &destination,
                target == UploadTarget::New,
            );
            let chown = match target {
                UploadTarget::New | UploadTarget::Replace => {
                    format!("chown 0:0 -- {destination} && ")
                }
                UploadTarget::ReplaceKeepingOwner => String::new(),
            };
            let body = format!(
                "[ -f {from} ] && [ ! -L {from} ] || exit 125; \
                {move_file} && {chown}chmod {:o} -- {destination}",
                mode & 0o777
            );
            self.mutation(ssh, &body, Duration::from_secs(120))
        })();
        if !matches!(&result, Err(FileFailure::Unconfirmed(_))) {
            if private {
                let _ = sftp.unlink(Path::new(&upload));
            }
            if sftp.rmdir(Path::new(&dir)).is_err() && result.is_ok() {
                return Err(FileFailure::Unconfirmed(
                    "sudo 暂存已移动，但私有 SFTP 目录未确认清理".into(),
                ));
            }
        }
        result
    }
}

fn rename_body(from_guard: &str, from: &str, to_guard: &str, to: &str, exclusive: bool) -> String {
    if exclusive {
        return format!(
            "{from_guard}{to_guard}{{ [ -e {from} ] || [ -L {from} ]; }} && {} || exit 125; \
            mv -n -T -- {from} {to} && {}",
            absent(to),
            absent(from)
        );
    }
    format!(
        "{from_guard}{to_guard}{{ [ -e {from} ] || [ -L {from} ]; }} || exit 125; \
        rm -f -- {to}; mv -T -- {from} {to} && {}",
        absent(from)
    )
}

fn directory_entries(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let bad = || "sudo 目录清单格式无效".to_owned();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let data =
        std::str::from_utf8(bytes.strip_suffix(b"\0").ok_or_else(bad)?).map_err(|_| bad())?;
    let fields: Vec<_> = data.split('\0').collect();
    if fields.len() % 6 != 0 || fields.len() / 6 > 100_000 {
        return Err(bad());
    }
    let mut names = HashSet::new();
    fields
        .chunks_exact(6)
        .map(|cols| {
            let [name, kind, size, mode, date, target] = cols.try_into().map_err(|_| bad())?;
            if name.is_empty()
                || name.contains('/')
                || matches!(name, "." | "..")
                || !names.insert(name)
            {
                return Err(bad());
            }
            let perm = u32::from_str_radix(mode, 8)
                .ok()
                .filter(|bits| *bits <= 0o7777)
                .ok_or_else(bad)?;
            let seconds = date
                .split('.')
                .next()
                .and_then(|value| value.parse::<i64>().ok())
                .ok_or_else(bad)?;
            Ok(Entry {
                name: name.into(),
                directory: kind == "d",
                leaf: matches!(kind, "f" | "l"),
                regular: kind == "f",
                size: Some(size.parse().map_err(|_| bad())?),
                mode: Some(perm),
                link_target: (kind == "l").then(|| target.into()),
                modified: UNIX_EPOCH
                    .checked_add(Duration::from_secs(seconds.max(0) as u64))
                    .unwrap_or(UNIX_EPOCH),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
