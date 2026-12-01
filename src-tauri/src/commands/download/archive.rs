use super::layout::{relative, Kind};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_ENTRIES: u32 = 100_000;
pub(super) const MAX_BYTES: u64 = 16 << 30;

#[derive(Default)]
pub(super) struct Tree {
    entries: u32,
    bytes: u64,
    links: Vec<PendingLink>,
}

struct PendingLink {
    path: PathBuf,
    target: PathBuf,
    scope: PathBuf,
    hard: bool,
}

fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s.to_owned())
}

fn inside(raw: &str) -> io::Result<PathBuf> {
    relative(raw).map_err(|e| invalid(&e))
}

impl Tree {
    fn count(&mut self) -> io::Result<()> {
        if self.entries >= MAX_ENTRIES {
            return Err(invalid("制品条目数超过限制"));
        }
        self.entries += 1;
        Ok(())
    }

    fn file(
        &mut self,
        path: &Path,
        size: u64,
        source: &mut impl Read,
        mode: u32,
    ) -> io::Result<()> {
        self.count()?;
        if size > MAX_BYTES - self.bytes {
            return Err(invalid("制品展开大小超过限制"));
        }
        self.bytes += size;
        fs::create_dir_all(path.parent().ok_or_else(|| invalid("输出目录无效"))?)?;
        let mut out = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)?;
        if io::copy(&mut source.take(size + 1), &mut out)? != size {
            return Err(invalid("制品文件长度不一致"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(fs::Permissions::from_mode((mode & 0o755) | 0o600))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }

    fn link(&mut self, scope: &Path, path: PathBuf, raw: &str, hard: bool) -> io::Result<()> {
        self.count()?;
        if raw.len() > 4096 || raw.is_empty() || raw.starts_with(['/', '\\']) {
            return Err(invalid("归档链接目标无效"));
        }
        let parent = path.parent().ok_or_else(|| invalid("归档链接缺少父目录"))?;
        fs::create_dir_all(parent)?;
        let mut target = if hard {
            scope.to_owned()
        } else {
            parent.to_owned()
        };
        for part in raw.split(['/', '\\']) {
            match part {
                "" | "." => (),
                ".." if target != scope => {
                    target.pop();
                }
                ".." => return Err(invalid("归档链接超出制品目录")),
                p => target.push(inside(p)?),
            }
        }
        self.links.push(PendingLink {
            path,
            target,
            scope: scope.to_owned(),
            hard,
        });
        Ok(())
    }

    pub(super) fn write_blob(&mut self, kind: Kind, input: &Path, dest: &Path) -> io::Result<()> {
        let mut file = fs::File::open(input)?;
        if kind == Kind::File {
            return self.file(dest, file.metadata()?.len(), &mut file, 0o644);
        }
        fs::create_dir_all(dest)?;
        match kind {
            Kind::Tar => {
                for item in tar::Archive::new(file).entries()? {
                    let mut item = item?;
                    let name = item.path()?;
                    let local =
                        inside(name.to_str().ok_or_else(|| invalid("归档路径不是 UTF-8"))?)?;
                    let path = dest.join(&local);
                    let ty = item.header().entry_type();
                    if ty.is_dir() {
                        self.count()?;
                        fs::create_dir_all(path)?;
                    } else if local.as_os_str().is_empty() {
                        return Err(invalid("空文件路径"));
                    } else if ty.is_file() {
                        let size = item.size();
                        let mode = item.header().mode()?;
                        self.file(&path, size, &mut item, mode)?;
                    } else if ty.is_symlink() || ty.is_hard_link() {
                        let target = item
                            .link_name()?
                            .ok_or_else(|| invalid("归档链接缺少目标"))?;
                        self.link(
                            dest,
                            path,
                            target.to_str().ok_or_else(|| invalid("归档链接目标无效"))?,
                            ty.is_hard_link(),
                        )?;
                    } else {
                        return Err(invalid("不支持的 TAR 条目类型"));
                    }
                }
            }
            Kind::Zip => {
                let mut zip = zip::ZipArchive::new(file)?;
                if zip.len() > (MAX_ENTRIES - self.entries) as usize {
                    return Err(invalid("ZIP 条目数超过限制"));
                }
                for i in 0..zip.len() {
                    let mut item = zip.by_index(i)?;
                    let local = inside(&item.name()?)?;
                    let path = dest.join(&local);
                    if item.is_symlink() {
                        if local.as_os_str().is_empty() || item.size() > 4096 {
                            return Err(invalid("ZIP 链接无效"));
                        }
                        let mut target = String::new();
                        item.take(4097).read_to_string(&mut target)?;
                        self.link(dest, path, &target, false)?;
                    } else if item.is_dir() {
                        self.count()?;
                        fs::create_dir_all(path)?;
                    } else if local.as_os_str().is_empty() {
                        return Err(invalid("空文件路径"));
                    } else {
                        let size = item.size();
                        let mode = item.unix_mode().unwrap_or(0o644);
                        if !matches!(mode & 0o170000, 0 | 0o100000) {
                            return Err(invalid("不支持的 ZIP 条目类型"));
                        }
                        self.file(&path, size, &mut item, mode)?;
                    }
                }
            }
            Kind::File => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn finish(self) -> io::Result<()> {
        // No archive link exists during file writes. Resolve bounded link chains only after all files exist.
        let mut links = self.links;
        for _ in 0..32 {
            if links.is_empty() {
                return Ok(());
            }
            let previous = links.len();
            let mut deferred = Vec::new();
            for link in links {
                let scope = fs::canonicalize(&link.scope)?;
                let parent = link
                    .path
                    .parent()
                    .ok_or_else(|| invalid("归档链接缺少父目录"))?;
                if !fs::canonicalize(parent)?.starts_with(&scope) {
                    return Err(invalid("归档链接父目录越界"));
                }
                let target = match fs::canonicalize(&link.target) {
                    Ok(target) => target,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        deferred.push(link);
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if !target.starts_with(&scope) {
                    return Err(invalid("归档链接目标越界"));
                }
                if link.hard {
                    fs::hard_link(target, link.path)?;
                } else {
                    let parent = fs::canonicalize(parent)?;
                    let mut common = parent.as_path();
                    let mut relative = PathBuf::new();
                    while !target.starts_with(common) {
                        common = common.parent().ok_or_else(|| invalid("归档链接越界"))?;
                        relative.push("..");
                    }
                    relative.push(
                        target
                            .strip_prefix(common)
                            .map_err(|_| invalid("归档链接越界"))?,
                    );
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&relative, &link.path)?;
                    #[cfg(windows)]
                    if target.is_dir() {
                        std::os::windows::fs::symlink_dir(&relative, &link.path)?;
                    } else {
                        std::os::windows::fs::symlink_file(&relative, &link.path)?;
                    }
                }
            }
            if deferred.is_empty() {
                return Ok(());
            }
            if deferred.len() == previous {
                break;
            }
            links = deferred;
        }
        Err(invalid("归档链接缺少目标或形成循环"))
    }
}
