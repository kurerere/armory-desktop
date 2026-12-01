use super::{store::Files, transaction::Failure};
use crate::commands::{device::Connection, download::payload::Payload};
use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{self, Read},
};

const MAX_BYTES: u64 = 16 << 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum Fingerprint {
    File {
        sha256: String,
        size: u64,
        mode: u32,
    },
    Link {
        target: String,
    },
}

fn hash(source: impl Read, size: u64) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let count = io::copy(&mut source.take(size + 1), &mut hash)?;
    Ok((count, format!("{:x}", hash.finalize())))
}

pub(super) fn from_payload(payload: &Payload) -> Result<BTreeMap<String, Fingerprint>, String> {
    let invalid = || "安装载荷的文件指纹与清单不符".to_owned();
    let archive = payload.archive.reopen().map_err(|_| invalid())?;
    let mut tar = tar::Archive::new(MultiGzDecoder::new(archive));
    let mut files = BTreeMap::new();
    let mut remaining = MAX_BYTES;
    for (i, entry) in tar.entries().map_err(|_| invalid())?.enumerate() {
        let mut e = entry.map_err(|_| invalid())?;
        let size = e.size();
        remaining = remaining.checked_sub(size).ok_or_else(invalid)?;
        if i >= 100_000 {
            return Err(invalid());
        }
        let path = e
            .path()
            .map_err(|_| invalid())?
            .to_str()
            .ok_or_else(invalid)?
            .replace('\\', "/");
        let kind = e.header().entry_type();
        if kind.is_dir() || path.starts_with(".amr/") {
            continue;
        }
        let fingerprint = if kind.is_file() {
            let mode = e.header().mode().map_err(|_| invalid())? & 0o7777;
            let (count, sha256) = hash(&mut e, size).map_err(|_| invalid())?;
            if count != size {
                return Err(invalid());
            }
            Fingerprint::File { sha256, size, mode }
        } else if kind.is_symlink() {
            let target = e.link_name().map_err(|_| invalid())?.ok_or_else(invalid)?;
            Fingerprint::Link {
                target: target.to_str().ok_or_else(invalid)?.to_owned(),
            }
        } else {
            return Err(invalid());
        };
        if files.insert(format!("/{path}"), fingerprint).is_some() {
            return Err(invalid());
        }
    }
    let expected: std::collections::BTreeSet<_> =
        payload.files.iter().map(|s| format!("/{s}")).collect();
    if expected.len() != payload.files.len() || !expected.iter().eq(files.keys()) {
        return Err(invalid());
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};

    #[test]
    fn payload_fingerprints_only_the_declared_files_and_preserves_raw_link_targets() {
        let mut payload = Payload {
            archive: tempfile::NamedTempFile::new().unwrap(),
            files: vec!["lib/tool".into(), "bin/tool".into()],
            directories: vec!["lib".into(), "bin".into()],
            scripts: vec!["preinst.sh".into()],
            registry: vec![],
        };
        let mut archive = tar::Builder::new(GzEncoder::new(
            payload.archive.reopen().unwrap(),
            Compression::fast(),
        ));
        for name in ["lib/tool", ".amr/preinst.sh"] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o751);
            header.set_size(4);
            archive
                .append_data(&mut header, name, &b"tool"[..])
                .unwrap();
        }
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        archive
            .append_link(&mut link, "bin/tool", "../lib/tool")
            .unwrap();
        archive.into_inner().unwrap().finish().unwrap();
        let entries = from_payload(&payload).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries["/lib/tool"],
            Fingerprint::File {
                sha256: format!("{:x}", Sha256::digest(b"tool")),
                mode: 0o751,
                size: 4
            }
        );
        assert_eq!(
            entries["/bin/tool"],
            Fingerprint::Link {
                target: "../lib/tool".into()
            }
        );
        payload.files.push("lib/tool".into());
        assert!(from_payload(&payload).is_err());
        payload.files.truncate(1);
        assert!(from_payload(&payload).is_err());
    }
}

impl Files<'_> {
    pub(in crate::commands::deployment) fn matches_fingerprint(
        &mut self,
        path: &str,
        expected: &Fingerprint,
    ) -> Result<bool, Failure> {
        let Some(entry) = self.entry(path)? else {
            return Ok(false);
        };
        let failed = || Failure::Rejected(format!("无法核对设备文件指纹：{path}"));
        match expected {
            Fingerprint::Link { target } => {
                if !entry.leaf || entry.regular {
                    return Ok(false);
                }
                match self.0 {
                    Connection::Linux(ssh, io) => {
                        Ok(io.link_target(ssh, path).map_err(|_| failed())? == *target)
                    }
                    Connection::Sylix(_) => {
                        Ok(entry.link_target.as_deref().ok_or_else(failed)? == target)
                    }
                }
            }
            Fingerprint::File { sha256, size, mode } => {
                if !entry.regular || *size > MAX_BYTES {
                    return Ok(false);
                }
                if entry.size.ok_or_else(failed)? != *size
                    || entry.mode.ok_or_else(failed)? != *mode
                {
                    return Ok(false);
                }
                let (count, actual) = match self.0 {
                    Connection::Sylix(ftp) => {
                        ftp.transfer_type(suppaftp::types::FileType::Binary)
                            .map_err(|_| failed())?;
                        ftp.retr(path, |stream| {
                            hash(stream, *size).map_err(suppaftp::FtpError::ConnectionError)
                        })
                        .map_err(|_| failed())?
                    }
                    Connection::Linux(ssh, io) => io
                        .read_regular(ssh, path, *size, Some(*mode), |source| hash(source, *size))
                        .map_err(|_| failed())?,
                };
                Ok(count == *size && actual == *sha256)
            }
        }
    }
}
