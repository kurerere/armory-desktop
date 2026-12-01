use super::transaction::{Failure, Node, Store};
use crate::commands::device::{Connection, Entry};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use suppaftp::{FtpError, Status};
mod staging;
#[cfg(test)]
mod tests;

fn ftp_result(result: Result<(), FtpError>) -> Result<(), Failure> {
    match result {
        Ok(()) => Ok(()),
        Err(FtpError::UnexpectedResponse(r))
            if matches!(
                r.status,
                Status::BadCommand
                    | Status::BadArguments
                    | Status::NotImplemented
                    | Status::BadSequence
                    | Status::NotImplementedParameter
                    | Status::NotLoggedIn
                    | Status::FileUnavailable
                    | Status::BadFilename
                    | Status::RequestFileActionIgnored
            ) =>
        {
            Err(Failure::Rejected(format!(
                "设备 FTP 拒绝文件操作（{}）",
                r.status.code()
            )))
        }
        Err(_) => Err(Failure::Unconfirmed("FTP 文件操作未得到确定回执".into())),
    }
}

fn ftp_chmod(
    ftp: &mut suppaftp::FtpStream,
    mode: impl std::fmt::Octal,
    path: &str,
) -> Result<(), Failure> {
    let response = ftp.custom_command(
        format!("SITE CHMOD {mode:o} {path}"),
        &[Status::CommandOk, Status::PathCreated],
    );
    ftp_result(response.map(|_| ()))
}

fn sftp_result(result: Result<(), ssh2::Error>) -> Result<(), Failure> {
    result.map_err(|err| match err.code() {
        ssh2::ErrorCode::SFTP(2 | 3 | 8 | 10 | 11 | 12 | 13 | 17 | 18 | 19 | 20 | 21 | 22) => {
            Failure::Rejected("设备 SFTP 拒绝文件操作".into())
        }
        _ => Failure::Unconfirmed("SFTP 文件操作未得到确定回执".into()),
    })
}

pub(super) fn components(path: &str) -> Result<impl Iterator<Item = &str>, Failure> {
    let raw = path
        .strip_prefix('/')
        .ok_or_else(|| Failure::Rejected("设备路径必须为绝对路径".into()))?;
    if raw.is_empty()
        || raw.len() > 4096
        || raw.split('/').any(|s| {
            s.is_empty()
                || matches!(s, "." | "..")
                || s.len() > 255
                || !s
                    .chars()
                    .all(|c| c.is_alphanumeric() || "._-+@ =,&".contains(c))
        })
    {
        return Err(Failure::Rejected("设备事务路径无效".into()));
    }
    Ok(raw.split('/'))
}

pub(super) struct Files<'a>(pub(super) &'a mut Connection);

#[derive(Default)]
pub(super) struct PlanDirectory {
    path: String,
    entries: BTreeMap<String, Option<Entry>>,
}

impl PlanDirectory {
    pub(super) fn inspect(&mut self, files: &mut Files<'_>, path: &str) -> Result<Node, Failure> {
        let _ = components(path)?;
        let (dir, name) = path.rsplit_once('/').unwrap();
        let dir = if dir.is_empty() { "/" } else { dir };
        if self.path != dir {
            self.entries.clear();
            if dir == "/" || files.entry(dir)?.is_some() {
                for entry in files.0.entries(dir).map_err(Failure::Rejected)? {
                    self.entries
                        .entry(entry.name.clone())
                        .and_modify(|found| *found = None)
                        .or_insert(Some(entry));
                }
            }
            self.path = dir.to_owned();
        }
        match self.entries.get(name) {
            Some(None) => Err(Failure::Rejected("设备目录条目不唯一".into())),
            entry => node(entry.and_then(Option::as_ref)),
        }
    }
}

impl Files<'_> {
    pub(super) fn remove(&mut self, path: &str, directory: bool) -> Result<(), Failure> {
        match self.0 {
            Connection::Sylix(ftp) => {
                let result = if directory {
                    ftp.rmdir(path)
                } else {
                    ftp.rm(path)
                };
                // Some SylixOS FTP servers acknowledge DELE/RMD with 257.
                match result {
                    Err(FtpError::UnexpectedResponse(r)) if r.status == Status::PathCreated => {
                        Ok(())
                    }
                    other => ftp_result(other),
                }
            }
            Connection::Linux(ssh, io) if io.sudo.is_some() => io
                .sudo
                .as_ref()
                .unwrap()
                .remove(ssh, path, directory)
                .map_err(Failure::from),
            Connection::Linux(_, sftp) => sftp_result(if directory {
                sftp.rmdir(Path::new(path))
            } else {
                sftp.unlink(Path::new(path))
            }),
        }
    }
}

impl Files<'_> {
    pub(super) fn set_mode(&mut self, path: &str, mode: u32) -> Result<(), Failure> {
        match self.0 {
            Connection::Sylix(ftp) => ftp_chmod(ftp, mode & 0o777, path),
            Connection::Linux(ssh, io) if io.sudo.is_some() => io
                .sudo
                .as_ref()
                .unwrap()
                .set_mode(ssh, path, mode)
                .map_err(Failure::from),
            Connection::Linux(_, sftp) => sftp_result(sftp.setstat(
                Path::new(path),
                ssh2::FileStat {
                    size: None,
                    uid: None,
                    gid: None,
                    perm: Some(mode),
                    atime: None,
                    mtime: None,
                },
            )),
        }
    }

    fn child(&mut self, parent: &str, name: &str) -> Result<Option<Entry>, Failure> {
        let entries = self.0.entries(parent).map_err(Failure::Rejected)?;
        let mut matches = entries.into_iter().filter(|v| v.name == name);
        let entry = matches.next();
        if matches.next().is_some() {
            return Err(Failure::Rejected("设备目录条目不唯一".into()));
        }
        Ok(entry)
    }

    pub(super) fn entry(&mut self, path: &str) -> Result<Option<Entry>, Failure> {
        let mut parts = components(path)?.peekable();
        let mut parent = String::from("/");
        while let Some(name) = parts.next() {
            let Some(entry) = self.child(&parent, name)? else {
                return Ok(None);
            };
            if parts.peek().is_none() {
                return Ok(Some(entry));
            }
            if parent.len() > 1 {
                parent.push('/');
            }
            parent.push_str(name);
        }
        Err(Failure::Rejected("设备路径缺少条目".into()))
    }

    pub(super) fn prepare_backup(
        &mut self,
        path: &str,
        prepared_dirs: &mut BTreeSet<String>,
    ) -> Result<Node, Failure> {
        let _ = components(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap();
        if !prepared_dirs.contains(parent) {
            self.ensure_directory(parent, 0o777, &mut Vec::new())?;
            prepared_dirs.insert(parent.to_owned());
        }
        node(self.child(parent, name)?.as_ref())
    }
}

impl Files<'_> {
    pub(super) fn remove_tree(&mut self, path: &str) -> Result<(), Failure> {
        match self.inspect(path)? {
            Node::Missing => return Ok(()),
            Node::Leaf => return self.remove(path, false),
            Node::Directory => (),
        }
        let mut pending = vec![(path.to_owned(), true)];
        let mut entries = Vec::new();
        while let Some((current, directory)) = pending.pop() {
            if directory {
                for entry in self.0.entries(&current).map_err(Failure::Rejected)? {
                    if matches!(entry.name.as_str(), "." | "..") {
                        continue;
                    }
                    pending.push((format!("{current}/{}", entry.name), entry.directory));
                }
            }
            entries.push((current, directory));
        }
        for (current, directory) in entries.into_iter().rev() {
            self.remove(&current, directory)?;
        }
        Ok(())
    }
}

fn node(entry: Option<&Entry>) -> Result<Node, Failure> {
    match entry {
        None => Ok(Node::Missing),
        Some(e) if e.directory => Ok(Node::Directory),
        Some(e) if e.leaf => Ok(Node::Leaf),
        _ => Err(Failure::Rejected("拒绝修改特殊设备节点".into())),
    }
}

impl Store for Files<'_> {
    fn inspect(&mut self, path: &str) -> Result<Node, Failure> {
        node(self.entry(path)?.as_ref())
    }

    fn rename_new(&mut self, from: &str, to: &str) -> Result<(), Failure> {
        if self.inspect(from)? == Node::Missing || self.inspect(to)? != Node::Missing {
            return Err(Failure::Rejected("设备改名前源或目标已变化".into()));
        }
        match self.0 {
            Connection::Sylix(ftp) => ftp_result(ftp.rename(from, to)),
            Connection::Linux(ssh, io) if io.sudo.is_some() => io
                .sudo
                .as_ref()
                .unwrap()
                .rename(ssh, from, to)
                .map_err(Failure::from),
            Connection::Linux(_, sftp) => sftp_result(sftp.rename(
                Path::new(from),
                Path::new(to),
                Some(ssh2::RenameFlags::empty()),
            )),
        }
    }
}
