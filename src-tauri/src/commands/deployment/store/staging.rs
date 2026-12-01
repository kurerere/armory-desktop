use super::{
    components, ftp_chmod, ftp_result, sftp_result, Connection, Failure, Files, Node, Store,
};
use crate::commands::deployment::{ownership::Record, transaction::StagedPath, Timing};
use crate::commands::{device::ssh::files::UploadTarget, InstalledPackage};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    path::Path,
};

fn read_limited<T: Read + ?Sized>(source: &mut T, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "设备登记文件超过限制",
        ));
    }
    Ok(bytes)
}

struct TransferReader<'a> {
    source: &'a mut dyn Read,
    progress: &'a mut dyn FnMut(u64),
    count: u64,
}

impl Read for TransferReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read(buf)?;
        self.count += n as u64;
        if n != 0 {
            (self.progress)(self.count);
        }
        Ok(n)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::commands::deployment) enum OpaqueRecord {
    Missing,
    InvalidJson { sha256: String, mode: Option<u32> },
}

pub(in crate::commands::deployment) struct InstallInventory {
    pub records: Vec<Record>,
    pub opaque: BTreeMap<String, OpaqueRecord>,
}

fn registry_path(pkg: &InstalledPackage) -> String {
    format!(
        "/var/lib/amr/@{}/{}@{}",
        pkg.namespace, pkg.name, pkg.version
    )
}

impl Files<'_> {
    pub(in crate::commands::deployment) fn install_inventory(
        &mut self,
        expected: &BTreeSet<String>,
        locked: bool,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<InstallInventory, Failure> {
        let timing = Timing::start();
        let entries = if locked {
            self.0.inventory_for_install()
        } else {
            self.0.inventory()
        };
        timing.finish("install list registry");
        let entries = entries.map_err(Failure::Rejected)?;
        let specs: BTreeSet<_> = entries.iter().map(InstalledPackage::spec).collect();
        if specs.len() != entries.len() {
            return Err(Failure::Rejected("设备返回了重复的精确版本记录".into()));
        }
        if specs != *expected {
            return Err(Failure::Rejected("设备清单已变化，请重新预检".into()));
        }
        if locked && !entries.is_empty() && self.inspect("/var/lib/amr")? != Node::Directory {
            return Err(Failure::Rejected("设备安装记录根目录已变化".into()));
        }
        let timing = Timing::start();
        let mut inventory = InstallInventory {
            records: Vec::with_capacity(entries.len()),
            opaque: BTreeMap::new(),
        };
        let total = entries.len();
        for (completed, package) in entries.into_iter().enumerate() {
            progress(completed, total);
            let spec = package.spec();
            let dir = registry_path(&package);
            let record = if locked {
                self.read_listed_regular(&dir, "amr.json", 8 << 20)
            } else {
                self.read_optional_regular(&dir, "amr.json", 8 << 20)
            };
            let Some((bytes, mode)) = record? else {
                inventory.opaque.insert(spec, OpaqueRecord::Missing);
                continue;
            };
            match Record::read(&package, &bytes) {
                Ok(record) => inventory.records.push(record),
                Err(_) => {
                    inventory.opaque.insert(
                        spec,
                        OpaqueRecord::InvalidJson {
                            sha256: format!("{:x}", Sha256::digest(&bytes)),
                            mode,
                        },
                    );
                }
            }
        }
        progress(total, total);
        timing.finish("install read records");
        Ok(inventory)
    }

    pub(in crate::commands::deployment) fn read_regular(
        &mut self,
        dir: &str,
        name: &str,
        limit: u64,
    ) -> Result<Vec<u8>, Failure> {
        self.read_optional_regular(dir, name, limit)?
            .map(|(bytes, _)| bytes)
            .ok_or_else(|| Failure::Rejected("设备缺少可以确认归属的普通登记文件".into()))
    }

    fn read_optional_regular(
        &mut self,
        dir: &str,
        name: &str,
        limit: u64,
    ) -> Result<Option<(Vec<u8>, Option<u32>)>, Failure> {
        let invalid = || Failure::Rejected("设备缺少可以确认归属的普通登记文件".into());
        if self.inspect(dir)? != Node::Directory {
            return Err(invalid());
        }
        self.read_listed_regular(dir, name, limit)
    }

    fn read_listed_regular(
        &mut self,
        dir: &str,
        name: &str,
        limit: u64,
    ) -> Result<Option<(Vec<u8>, Option<u32>)>, Failure> {
        let invalid = || Failure::Rejected("设备缺少可以确认归属的普通登记文件".into());
        let _ = components(dir)?;
        let entries = self.0.entries(dir).map_err(Failure::Rejected)?;
        let mut matching = entries.into_iter().filter(|e| e.name == name);
        let Some(entry) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() || !entry.regular {
            return Err(invalid());
        }
        let size = entry.size.filter(|n| *n <= limit).ok_or_else(invalid)?;
        let path = format!("{dir}/{name}");
        let bytes = match self.0 {
            Connection::Sylix(ftp) => {
                ftp.transfer_type(suppaftp::types::FileType::Binary)
                    .map_err(|_| Failure::Rejected("FTP 不支持二进制传输".into()))?;
                ftp.retr(&path, |data| {
                    read_limited(data, limit).map_err(suppaftp::FtpError::ConnectionError)
                })
                .map_err(|_| Failure::Rejected("无法完整读取设备登记文件".into()))
            }
            Connection::Linux(ssh, io) => io
                .read_regular(ssh, &path, size, None, |source| read_limited(source, limit))
                .map_err(|error| Failure::Rejected(error.message())),
        }?;
        if bytes.len() as u64 != size {
            return Err(Failure::Rejected("设备登记文件回读长度与目录不一致".into()));
        }
        Ok(Some((bytes, entry.mode)))
    }

    pub(in crate::commands::deployment) fn ensure_directory(
        &mut self,
        path: &str,
        mode: i32,
        created: &mut Vec<String>,
    ) -> Result<(), Failure> {
        self.create_directories(path, Some(mode), created)
    }

    pub(in crate::commands::deployment) fn ensure_upload_directory(
        &mut self,
        path: &str,
    ) -> Result<(), Failure> {
        self.create_directories(path, None, &mut Vec::new())
    }

    fn create_directories(
        &mut self,
        path: &str,
        mode: Option<i32>,
        created: &mut Vec<String>,
    ) -> Result<(), Failure> {
        let mut current = String::new();
        for component in components(path)? {
            current.push('/');
            current.push_str(component);
            match self.inspect(&current)? {
                Node::Directory => continue,
                Node::Leaf => {
                    if self.0.entries(&current).is_ok() {
                        continue;
                    }
                    return Err(Failure::Rejected("所需目录已被文件占用".into()));
                }
                Node::Missing => (),
            }
            match self.0 {
                Connection::Sylix(ftp) => ftp_result(ftp.mkdir(&current))?,
                Connection::Linux(ssh, io) if io.sudo.is_some() => io
                    .sudo
                    .as_ref()
                    .unwrap()
                    .mkdir(ssh, &current, mode.map(|mode| mode as u32))?,
                Connection::Linux(_, sftp) => {
                    sftp_result(sftp.mkdir(Path::new(&current), mode.unwrap_or(0o777)))?
                }
            }
            created.push(current.clone());
            if let (Connection::Sylix(ftp), Some(mode)) = (&mut *self.0, mode) {
                ftp_chmod(ftp, mode & 0o777, &current)?;
            }
        }
        Ok(())
    }

    pub(in crate::commands::deployment) fn upload_file(
        &mut self,
        stage: &StagedPath,
        data: &mut dyn Read,
        size: u64,
        mode: u32,
        progress: impl FnMut(u64),
    ) -> Result<(), Failure> {
        self.upload_at(
            stage.as_str(),
            data,
            size,
            mode,
            UploadTarget::New,
            progress,
        )
    }

    pub(in crate::commands::deployment) fn upload_replace(
        &mut self,
        path: &str,
        data: &mut dyn Read,
        size: u64,
        mode: u32,
    ) -> Result<(), Failure> {
        self.upload_at(path, data, size, mode, UploadTarget::Replace, |_| {})
    }

    pub(in crate::commands::deployment) fn upload_tree_file(
        &mut self,
        path: &str,
        data: &mut dyn Read,
        size: u64,
    ) -> Result<(), Failure> {
        self.upload_at(
            path,
            data,
            size,
            0o777,
            UploadTarget::ReplaceKeepingOwner,
            |_| {},
        )
    }

    fn upload_at(
        &mut self,
        path: &str,
        data: &mut dyn Read,
        size: u64,
        mode: u32,
        target: UploadTarget,
        mut progress: impl FnMut(u64),
    ) -> Result<(), Failure> {
        let exclusive = target == UploadTarget::New;
        if size > 16 << 30 || (exclusive && self.inspect(path)? != Node::Missing) {
            return Err(Failure::Rejected("暂存位置被占用或文件过大".into()));
        }
        let mut input = TransferReader {
            source: data,
            progress: &mut progress,
            count: 0,
        };
        match self.0 {
            Connection::Sylix(ftp) => {
                ftp_result(ftp.transfer_type(suppaftp::types::FileType::Binary))?;
                if let Err(err) = ftp_result(
                    ftp.put_file(path, &mut (&mut input).take(size + 1))
                        .map(|_| ()),
                ) {
                    return Err(if input.count == 0 {
                        err
                    } else {
                        Failure::Unconfirmed("已发送暂存内容，但 FTP 未确认上传完成".into())
                    });
                }
                ftp_chmod(ftp, mode & 0o777, path)
                    .map_err(|_| Failure::Unconfirmed("暂存文件已上传，但权限未得到确认".into()))?;
            }
            Connection::Linux(ssh, io) if io.sudo.is_some() => {
                io.sudo
                    .as_ref()
                    .unwrap()
                    .upload(ssh, io, path, mode, size, &mut input, target)?;
            }
            Connection::Linux(_, sftp) => {
                use ssh2::{OpenFlags, OpenType};
                let p = Path::new(path);
                let flags = OpenFlags::CREATE
                    | OpenFlags::WRITE
                    | if exclusive {
                        OpenFlags::EXCLUSIVE
                    } else {
                        OpenFlags::TRUNCATE
                    };
                let mut out = sftp
                    .open_mode(p, flags, (mode & 0o777) as i32, OpenType::File)
                    .map_err(|_| Failure::Unconfirmed("SFTP 未确认暂存文件已创建".into()))?;
                crate::commands::device::ssh::files::write_sftp(
                    &mut (&mut input).take(size + 1),
                    &mut out,
                )
                .map_err(|_| Failure::Unconfirmed("SFTP 暂存传输中断".into()))?;
                out.setstat(ssh2::FileStat {
                    perm: Some(mode & 0o777),
                    size: None,
                    uid: None,
                    gid: None,
                    atime: None,
                    mtime: None,
                })
                .map_err(|_| Failure::Unconfirmed("SFTP 未确认暂存文件权限".into()))?;
                sftp_result(out.close())
                    .map_err(|_| Failure::Unconfirmed("SFTP 未确认暂存文件已关闭".into()))?;
            }
        }
        if input.count != size {
            return Err(Failure::Unconfirmed("暂存文件长度与清单不一致".into()));
        }
        Ok(())
    }
}
