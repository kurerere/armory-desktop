use super::{
    archive::MAX_BYTES,
    layout::{relative, Kind, Layout},
    transfer,
};
use crate::commands::{
    metadata::{ReleaseCoordinates, Spec},
    ConfiguredRepo,
};
use flate2::{read::MultiGzDecoder, write::GzEncoder, Compression};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tar::{Builder, EntryType, Header};
use tempfile::NamedTempFile;

mod local;
pub(in crate::commands) use local::LocalSource;

pub(in crate::commands) struct Payload {
    pub archive: NamedTempFile,
    pub files: Vec<String>,
    pub scripts: Vec<String>,
    pub registry: Vec<String>,
    pub directories: Vec<String>,
}

pub(in crate::commands) fn host_file_mode() -> u32 {
    if cfg!(windows) {
        0o666
    } else {
        0o644
    }
}

pub(in crate::commands) fn host_entry_mode(mode: u32) -> u32 {
    if cfg!(windows) {
        host_file_mode()
    } else {
        mode & 0o7777
    }
}

#[derive(Clone, Copy, Default)]
pub(in crate::commands) struct InstallPayloadOptions {
    pub skip_unpack: bool,
    pub ignore_scripts: bool,
}

pub(in crate::commands) fn is_top_level_tar_gz(path: &Path) -> bool {
    path.components().count() == 1
        && path.to_str().is_some_and(|name| {
            name.ends_with(".tar.gz") || (name != ".tgz" && name.ends_with(".tgz"))
        })
}

enum Member {
    Directory,
    File,
    Link(PathBuf),
}

enum TarSource<'a> {
    TopLevel,
    PublishedDirectory(&'a Path),
    Lifecycle,
}

struct Pack {
    output: Builder<GzEncoder<File>>,
    members: IndexMap<PathBuf, Member>,
    count: usize,
    bytes: u64,
}

fn safe_name(path: &Path) -> Result<String, String> {
    let s = path
        .to_str()
        .ok_or("安装路径不是 UTF-8")?
        .replace('\\', "/");
    // These names will also appear in legacy uninstall scripts. Do not admit shell syntax.
    if s.chars()
        .any(|c| !(c.is_alphanumeric() || "/._-+@ =,".contains(c)))
    {
        return Err("制品包含无法在目标系统安全表示的路径".into());
    }
    if ["dev", "proc", "sys", "run", "tmp", "var/lib/amr"]
        .iter()
        .any(|base| s == *base || s.starts_with(&format!("{base}/")))
    {
        return Err("制品试图写入设备管理目录或运行时目录".into());
    }
    Ok(s)
}

fn lifecycle_script(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("preinst.sh" | "postinst.sh" | "prerm.sh" | "postrm.sh")
    )
}

impl Pack {
    fn new(output: File) -> Self {
        Self {
            output: Builder::new(GzEncoder::new(output, Compression::fast())),
            members: IndexMap::new(),
            count: 0,
            bytes: 0,
        }
    }

    fn count_entry(&mut self, size: u64) -> Result<(), String> {
        self.count += 1;
        if self.count > 100_000 || size > MAX_BYTES - self.bytes {
            return Err("安装包展开超过限制".into());
        }
        self.bytes += size;
        Ok(())
    }

    fn append(
        &mut self,
        p: &Path,
        mode: u32,
        kind: Member,
        size: u64,
        data: impl Read,
    ) -> Result<(), String> {
        if p.as_os_str().is_empty() {
            return if matches!(kind, Member::Directory) {
                Ok(())
            } else {
                Err("安装文件没有路径".into())
            };
        }
        safe_name(p)?;
        self.count_entry(size)?;
        if let Some(known) = self.members.get(p) {
            if matches!((known, &kind), (Member::Directory, Member::Directory)) {
                return Ok(());
            }
            return Err("制品内出现重复的安装路径".into());
        }
        if let Some(parent) = p.parent().filter(|v| !v.as_os_str().is_empty()) {
            if !self.members.contains_key(parent) {
                self.append(parent, 0o755, Member::Directory, 0, io::empty())?;
            }
            if !matches!(self.members.get(parent), Some(Member::Directory)) {
                return Err("安装文件的父目录不是普通目录".into());
            }
        }
        let mut header = Header::new_gnu();
        header.set_size(size);
        header.set_mode(mode & 0o7777);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        let write = match &kind {
            Member::Link(target) => {
                header.set_entry_type(EntryType::Symlink);
                self.output.append_link(&mut header, p, target)
            }
            _ => {
                header.set_entry_type(if matches!(kind, Member::Directory) {
                    EntryType::Directory
                } else {
                    EntryType::Regular
                });
                self.output.append_data(&mut header, p, data)
            }
        };
        write.map_err(|_| "无法生成安装包")?;
        self.members.insert(p.into(), kind);
        Ok(())
    }

    fn add_link(&mut self, path: &Path, raw: &str) -> Result<(), String> {
        if raw.is_empty() || raw.len() > 4096 || raw.starts_with(['/', '\\']) {
            return Err("安装包链接不是相对路径".into());
        }
        let mut target = path.parent().ok_or("安装链接没有父目录")?.to_owned();
        for part in raw.split(['/', '\\']) {
            match part {
                "" | "." => (),
                ".." => {
                    if !target.pop() {
                        return Err("安装包链接越界".into());
                    }
                }
                s => target.push(relative(s)?),
            }
        }
        safe_name(&target)?;
        self.append(
            path,
            0o777,
            Member::Link(raw.replace('\\', "/").into()),
            0,
            io::empty(),
        )
    }

    fn validate_links(&self) -> Result<(), String> {
        for (path, member) in &self.members {
            if !matches!(member, Member::Link(_)) {
                continue;
            }
            let mut pos = path.clone();
            let mut complete = false;
            for _ in 0..32 {
                if pos.starts_with(".amr") {
                    return Err("安装链接目标位于不会发布到原路径的生命周期目录".into());
                }
                match self.members.get(&pos) {
                    Some(Member::File | Member::Directory) => {
                        complete = true;
                        break;
                    }
                    Some(Member::Link(target)) => {
                        pos.pop();
                        for part in target.components() {
                            if pos.starts_with(".amr") {
                                return Err("安装链接穿过生命周期目录".into());
                            }
                            if !pos.as_os_str().is_empty()
                                && !matches!(self.members.get(&pos), Some(Member::Directory))
                            {
                                return Err("制品链接目标穿过非目录条目".into());
                            }
                            match part {
                                std::path::Component::CurDir => (),
                                std::path::Component::ParentDir if pos.pop() => (),
                                std::path::Component::Normal(name) => pos.push(name),
                                _ => return Err("制品链接目标越界".into()),
                            }
                        }
                    }
                    None => return Err("安装链接目标不属于已验证的制品".into()),
                }
            }
            if !complete {
                return Err("制品链接链过长或形成循环".into());
            }
        }
        Ok(())
    }

    fn untar(&mut self, reader: impl Read, source: TarSource<'_>) -> Result<(), String> {
        for entry in tar::Archive::new(reader)
            .entries()
            .map_err(|_| "无法读取安装 TAR")?
        {
            let mut entry = entry.map_err(|_| "安装 TAR 条目损坏")?;
            let raw = entry.path().map_err(|_| "安装 TAR 路径无效")?;
            let name = raw.to_str().ok_or("安装 TAR 路径不是 UTF-8")?;
            let path = relative(match source {
                TarSource::TopLevel => name.strip_prefix('/').unwrap_or(name),
                _ => name,
            })?;
            let ty = entry.header().entry_type();
            let mode = entry.header().mode().map_err(|_| "安装 TAR 权限无效")?;
            let (path, mode) = match source {
                TarSource::TopLevel => (path, mode),
                TarSource::PublishedDirectory(base) => (base.join(path), 0o755),
                TarSource::Lifecycle => {
                    if !ty.is_file() && !ty.is_dir() {
                        return Err("生命周期归档含符号链接或特殊条目".into());
                    }
                    let reserved = matches!(path.to_str(), Some("amr.json" | "uninst.sh"));
                    let recognized = ty.is_file() && lifecycle_script(&path);
                    let path = Path::new(".amr").join(path);
                    if !recognized {
                        if reserved {
                            continue;
                        }
                        safe_name(&path)?;
                        if ty.is_dir() {
                            self.append(&path, 0o755, Member::Directory, 0, io::empty())?;
                        } else {
                            self.append(
                                &path,
                                host_entry_mode(mode),
                                Member::File,
                                entry.size(),
                                &mut entry,
                            )?;
                        }
                        continue;
                    }
                    (path, mode)
                }
            };
            if !matches!(source, TarSource::Lifecycle) && path.starts_with(".amr") {
                return Err("普通安装归档不能写入生命周期目录".into());
            }
            if ty.is_file() {
                self.append(&path, mode, Member::File, entry.size(), &mut entry)?;
            } else if ty.is_dir() {
                self.append(&path, mode, Member::Directory, 0, io::empty())?;
            } else if ty.is_symlink() {
                let link = entry
                    .link_name()
                    .map_err(|_| "安装 TAR 链接损坏")?
                    .ok_or("安装 TAR 缺少链接目标")?;
                self.add_link(&path, link.to_str().ok_or("安装链接目标不是 UTF-8")?)?;
            } else {
                return Err("安装 TAR 包含不支持的条目类型".into());
            }
        }
        Ok(())
    }

    fn add_blob(
        &mut self,
        kind: Kind,
        path: &Path,
        data: &Path,
        options: InstallPayloadOptions,
    ) -> Result<(), String> {
        self.add_blob_with(kind, path, options, || {
            File::open(data).map_err(|_| "无法读取已校验制品".into())
        })
    }

    fn add_blob_with(
        &mut self,
        kind: Kind,
        path: &Path,
        options: InstallPayloadOptions,
        open: impl FnOnce() -> Result<File, String>,
    ) -> Result<(), String> {
        let name = safe_name(path)?;
        let lifecycle = matches!(kind, Kind::File) && name == ".amr.tar"
            || matches!(kind, Kind::Tar) && name == ".amr";
        if name.starts_with(".amr") && (!lifecycle || options.ignore_scripts) {
            return Ok(());
        }
        if kind == Kind::Tar && !lifecycle && options.skip_unpack {
            return Err("不能跳过发布目录归档的解包：这会登记未安装的文件".into());
        }
        let file = open()?;
        if lifecycle {
            return self.untar(file, TarSource::Lifecycle);
        }
        match kind {
            Kind::File if !options.skip_unpack && is_top_level_tar_gz(path) => {
                self.untar(MultiGzDecoder::new(file), TarSource::TopLevel)
            }
            Kind::File => self.add_regular(path, host_file_mode(), file),
            Kind::Tar => self.untar(file, TarSource::PublishedDirectory(path)),
            Kind::Zip => Err("安装仅支持 TAR 格式的发布目录归档".into()),
        }
    }

    fn add_regular(&mut self, path: &Path, mode: u32, file: File) -> Result<(), String> {
        let size = file.metadata().map_err(|_| "无法读取制品长度")?.len();
        let mut input = file.take(size);
        self.append(path, mode, Member::File, size, &mut input)?;
        if input.limit() != 0 {
            return Err("制品文件在打包期间缩短".into());
        }
        Ok(())
    }

    fn finish(self, archive: NamedTempFile) -> Result<Payload, String> {
        self.validate_links()?;
        let mut files = vec![];
        let mut scripts = vec![];
        let mut registry = vec![];
        let mut directories = vec![];
        for (path, kind) in self.members {
            let path = safe_name(&path)?;
            if path == ".amr" && matches!(kind, Member::Directory) {
                continue;
            }
            if let Some(name) = path.strip_prefix(".amr/") {
                match kind {
                    Member::File if lifecycle_script(Path::new(name)) => {
                        scripts.push(name.to_owned())
                    }
                    Member::File | Member::Directory => registry.push(name.to_owned()),
                    Member::Link(_) => return Err("生命周期归档含链接条目".into()),
                }
            } else if matches!(kind, Member::Directory) {
                directories.push(path);
            } else {
                files.push(path);
            }
        }
        self.output
            .into_inner()
            .and_then(GzEncoder::finish)
            .map_err(|_| "安装包未能完整写入")?;
        Ok(Payload {
            archive,
            files,
            scripts,
            registry,
            directories,
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn link_chains_must_resolve_inside_the_published_payload() {
        let file = tempfile::tempfile().unwrap();
        let mut pack = Pack::new(file);
        for name in ["lib/libtool.so.1.1", ".amr/postinst.sh"] {
            pack.append(Path::new(name), 0o644, Member::File, 0, io::empty())
                .unwrap();
        }
        pack.add_link(Path::new("lib/libtool.so.1"), "libtool.so.1.1")
            .unwrap();
        pack.add_link(Path::new("lib/libtool.so"), "libtool.so.1")
            .unwrap();
        assert!(pack.validate_links().is_ok());
        for target in [
            "../.amr/postinst.sh",
            "../.amr/../lib/libtool.so",
            "missing",
            "bad",
        ] {
            let link = Path::new("lib/bad");
            pack.add_link(link, target).unwrap();
            assert!(pack.validate_links().is_err(), "{target}");
            pack.members.shift_remove(link);
        }
    }
}

pub(in crate::commands) async fn prepare_for_install(
    repo: &ConfiguredRepo,
    raw: &str,
    selected: &ReleaseCoordinates,
    options: InstallPayloadOptions,
) -> Result<(Payload, Option<String>), String> {
    let cache = super::configured_cache().await.ok().flatten();
    prepare_for_install_with_cache(repo, raw, selected, options, cache).await
}

pub(super) async fn prepare_for_install_with_cache(
    repo: &ConfiguredRepo,
    raw: &str,
    selected: &ReleaseCoordinates,
    options: InstallPayloadOptions,
    cache: Option<PathBuf>,
) -> Result<(Payload, Option<String>), String> {
    let spec = Spec::parse(raw)?;
    let pkg = spec.download_release(repo, selected).await?;
    let version = spec.exact(&pkg)?;
    let original_version = version["originalVersion"]
        .as_str()
        .filter(|value| !value.is_empty() && version["version"].as_str() != Some(*value))
        .map(str::to_owned);
    let mut release = version["releases"]
        .as_array()
        .and_then(|releases| releases.first())
        .filter(|release| selected.matches(release))
        .ok_or("镜像取件返回的发布与预检不一致")?
        .clone();
    release["baseDir"] = Value::Null;
    let pv = json!({"version":version["version"],"releases":[release]});
    let layout = Layout::from_package(&pkg, &pv)?;
    let archive = NamedTempFile::new().map_err(|_| "无法创建安装临时包")?;
    let output = archive.reopen().map_err(|_| "无法打开安装临时包")?;
    let mut pack = Pack::new(output);
    let cache = cache.map(transfer::Cache::write_only);
    for blob in layout.blobs {
        let data = transfer::verified(repo, &blob, cache.clone()).await?;
        pack = tokio::task::spawn_blocking(move || {
            pack.add_blob(blob.kind, &blob.path, data.path(), options)?;
            Ok::<_, String>(pack)
        })
        .await
        .map_err(|_| "安装收集任务中断")??;
    }
    let payload = tokio::task::spawn_blocking(move || pack.finish(archive))
        .await
        .map_err(|_| "安装包生成任务中断")??;
    Ok((payload, original_version))
}
