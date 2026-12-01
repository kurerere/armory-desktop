use super::{
    lease::Lease,
    store::Files,
    transaction::{rejected, Failure, StagedPath},
    InstallPhase,
};
use flate2::{write::GzEncoder, Compression};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read},
};
use tar::{Builder, EntryType, Header};
use tempfile::NamedTempFile;

pub(super) struct Pack {
    file: NamedTempFile,
    archive: Builder<GzEncoder<File>>,
    entries: BTreeSet<String>,
}

fn invalid() -> Failure {
    rejected("无法生成完整的设备安装归档，未发布")
}

struct CountingReader<'a> {
    source: &'a mut dyn Read,
    size: u64,
}

impl Read for CountingReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let size = self.source.read(buffer)?;
        self.size += size as u64;
        Ok(size)
    }
}

fn stamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

impl Pack {
    pub(super) fn new() -> Result<Self, Failure> {
        let file = NamedTempFile::new().map_err(|_| invalid())?;
        let writer = file.reopen().map_err(|_| invalid())?;
        Ok(Self {
            file,
            archive: Builder::new(GzEncoder::new(writer, Compression::fast())),
            entries: BTreeSet::new(),
        })
    }

    fn destination(&mut self, path: &str) -> Result<String, Failure> {
        let relative = path.strip_prefix('/').ok_or_else(invalid)?;
        if relative.is_empty()
            || relative.len() > 4096
            || !relative
                .split('/')
                .all(|name| !name.is_empty() && name != "." && name != ".." && !name.contains('\\'))
        {
            return Err(invalid());
        }
        if !self.entries.insert(relative.to_owned()) {
            return Err(rejected("安装归档包含重复路径"));
        }
        Ok(relative.to_owned())
    }

    pub(super) fn directory(&mut self, destination: &str, mode: u32) -> Result<(), Failure> {
        let path = self.destination(destination)?;
        let mut h = Header::new_gnu();
        h.set_entry_type(EntryType::Directory);
        h.set_size(0);
        h.set_mode(mode & 0o7777);
        h.set_mtime(stamp());
        self.archive
            .append_data(&mut h, format!("{path}/"), io::empty())
            .map_err(|_| invalid())
    }

    pub(super) fn file(
        &mut self,
        destination: &str,
        data: &mut dyn Read,
        size: u64,
        mode: u32,
    ) -> Result<(), Failure> {
        let path = self.destination(destination)?;
        let mut h = Header::new_gnu();
        h.set_mode(mode & 0o7777);
        h.set_size(size);
        h.set_mtime(stamp());
        h.set_entry_type(EntryType::Regular);
        let mut input = CountingReader {
            source: data,
            size: 0,
        };
        self.archive
            .append_data(&mut h, &path, (&mut input).take(size + 1))
            .map_err(|_| invalid())?;
        if input.size != size {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn link(&mut self, destination: &str, target: &str) -> Result<(), Failure> {
        let path = self.destination(destination)?;
        let mut h = Header::new_gnu();
        h.set_entry_type(EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        h.set_mtime(stamp());
        self.archive
            .append_link(&mut h, path, target)
            .map_err(|_| invalid())
    }

    pub(super) fn upload(
        self,
        lease: &mut Lease,
        remote: &str,
        report: &dyn Fn(InstallPhase),
    ) -> Result<(), Failure> {
        self.archive
            .into_inner()
            .and_then(GzEncoder::finish)
            .map_err(|_| invalid())?;
        let mut reader = self.file.reopen().map_err(|_| invalid())?;
        let size = reader.metadata().map_err(|_| invalid())?.len();
        let path = StagedPath::new(remote.into());
        let mut last = Instant::now();
        report(InstallPhase::UploadArchive {
            completed: 0,
            total: size,
        });
        Files(&mut lease.connection).upload_file(&path, &mut reader, size, 0o600, |completed| {
            if completed < size && last.elapsed() >= Duration::from_millis(150) {
                report(InstallPhase::UploadArchive {
                    completed,
                    total: size,
                });
                last = Instant::now();
            }
        })?;
        report(InstallPhase::UploadArchive {
            completed: size,
            total: size,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;

    #[test]
    fn archive_publishes_relative_paths_modes_and_links() {
        let mut pack = Pack::new().unwrap();
        pack.directory("/opt/test", 0o755).unwrap();
        pack.file("/opt/test/tool", &mut &b"data"[..], 4, 0o751)
            .unwrap();
        pack.link("/opt/test/alias", "tool").unwrap();
        assert!(pack
            .file("/opt/test/tool", &mut &b""[..], 0, 0o600)
            .is_err());
        assert!(pack.directory("/", 0o755).is_err());
        assert!(pack
            .file("/opt/../escape", &mut &b""[..], 0, 0o600)
            .is_err());
        pack.archive.into_inner().unwrap().finish().unwrap();
        let mut archive = tar::Archive::new(GzDecoder::new(pack.file.reopen().unwrap()));
        let mut entries = archive.entries().unwrap();
        let dir = entries.next().unwrap().unwrap();
        assert_eq!(dir.path().unwrap().to_str(), Some("opt/test/"));
        assert!(dir.header().entry_type().is_dir());
        let mut first = entries.next().unwrap().unwrap();
        assert_eq!(first.path().unwrap().to_str(), Some("opt/test/tool"));
        assert_eq!(first.header().mode().unwrap(), 0o751);
        let mut body = Vec::new();
        first.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"data");
        let link = entries.next().unwrap().unwrap();
        assert_eq!(link.path().unwrap().to_str(), Some("opt/test/alias"));
        assert!(link.header().entry_type().is_symlink());
        assert_eq!(link.link_name().unwrap().unwrap().to_str(), Some("tool"));
        assert!(entries.next().is_none());
    }
}
