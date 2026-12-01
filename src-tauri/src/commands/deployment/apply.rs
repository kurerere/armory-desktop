use super::{
    archive::Pack,
    file_plan::{Action, FilePlan},
    fingerprint::Fingerprint,
    hooks::{Hook, Runner},
    lease::Lease,
    ownership::Record,
    store::Files,
    transaction::{rejected, Failure, Node, Store},
    InstallPhase,
};
use crate::approval::RecordMismatchNotice;
use crate::commands::{
    device::{ftp_read_error, Connection, Entry},
    device_config::Endpoint,
    download::payload::{host_file_mode, Payload},
};
use flate2::read::MultiGzDecoder;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Seek},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SCRIPT_LIMIT: u64 = 256 * 1024;
const PREINST: &str = "preinst.sh";
const POSTINST: &str = "postinst.sh";

pub(super) struct InstallItem {
    pub payload: Payload,
    pub record: Record,
}

enum Part<'a> {
    Script { name: &'a str, size: u64 },
    RegistryFile { name: &'a str, size: u64 },
    RegistryDirectory { name: &'a str, mode: u32 },
    Directory { path: &'a str, mode: u32 },
    File { path: &'a str, size: u64, mode: u32 },
    Link { path: &'a str, target: &'a str },
}

fn walk_payload(
    item: &InstallItem,
    plan: &FilePlan<'_>,
    visit: impl FnMut(Part<'_>, &mut dyn Read) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let bad = || rejected("无法读取已校验的安装包");
    let mut decoded = MultiGzDecoder::new(item.payload.archive.reopen().map_err(|_| bad())?);
    if item.record.files.len() < 2 {
        return visit_payload(item, plan, decoded, visit);
    }
    std::thread::scope(|scope| {
        let (reader, mut writer) = io::pipe().map_err(|_| bad())?;
        let producer = std::thread::Builder::new()
            .spawn_scoped(scope, move || io::copy(&mut decoded, &mut writer))
            .map_err(|_| bad())?;
        let visited = visit_payload(item, plan, reader, visit);
        let produced = producer.join();
        visited?;
        match produced.map_err(|_| bad())? {
            Err(err) if err.kind() != io::ErrorKind::BrokenPipe => Err(bad()),
            _ => Ok(()),
        }
    })
}

fn visit_payload(
    item: &InstallItem,
    plan: &FilePlan<'_>,
    source: impl Read,
    mut visit: impl FnMut(Part<'_>, &mut dyn Read) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let bad = || rejected("已校验的安装包与文件清单不一致");
    let writer = item.record.spec();
    let mut leaves: BTreeSet<_> = item.record.files.iter().cloned().collect();
    let mut dirs: BTreeSet<_> = item
        .payload
        .directories
        .iter()
        .map(String::as_str)
        .collect();
    let mut scripts: BTreeSet<_> = item.payload.scripts.iter().map(String::as_str).collect();
    let mut registry: BTreeSet<_> = item.payload.registry.iter().map(String::as_str).collect();
    for entry in tar::Archive::new(source).entries().map_err(|_| bad())? {
        let mut entry = entry.map_err(|_| bad())?;
        let path = entry
            .path()
            .map_err(|_| bad())?
            .to_str()
            .ok_or_else(bad)?
            .replace('\\', "/");
        let ty = entry.header().entry_type();
        let size = entry.size();
        let mode = entry.header().mode().map_err(|_| bad())? & 0o7777;
        if path == ".amr" && ty.is_dir() {
            continue;
        }
        if let Some(name) = path.strip_prefix(".amr/") {
            if ty.is_file() && scripts.remove(name) {
                visit(Part::Script { name, size }, &mut entry)?;
                continue;
            }
            if !registry.remove(name) {
                return Err(bad());
            }
            if ty.is_dir() {
                visit(Part::RegistryDirectory { name, mode }, &mut entry)?;
            } else if ty.is_file() {
                visit(Part::RegistryFile { name, size }, &mut entry)?;
            } else {
                return Err(bad());
            }
            continue;
        }
        let absolute = format!("/{path}");
        if ty.is_dir() {
            if !dirs.remove(path.as_str()) {
                return Err(bad());
            }
            visit(
                Part::Directory {
                    path: &absolute,
                    mode,
                },
                &mut entry,
            )?;
            continue;
        }
        if !leaves.remove(&absolute) {
            return Err(bad());
        }
        match plan.paths.get(absolute.as_str()) {
            Some(Action::Publish { writer: owner, .. }) if *owner == writer => (),
            _ => return Err(bad()),
        }
        if ty.is_file() {
            visit(
                Part::File {
                    path: &absolute,
                    size,
                    mode,
                },
                &mut entry,
            )?;
        } else if ty.is_symlink() {
            let link = entry.link_name().map_err(|_| bad())?.ok_or_else(bad)?;
            let link = link.to_str().ok_or_else(bad)?.to_owned();
            visit(
                Part::Link {
                    path: &absolute,
                    target: &link,
                },
                &mut entry,
            )?;
        } else {
            return Err(bad());
        }
    }
    if !leaves.is_empty() || !dirs.is_empty() || !scripts.is_empty() || !registry.is_empty() {
        return Err(bad());
    }
    Ok(())
}

fn payload_script(item: &InstallItem, name: &str) -> Result<Option<Vec<u8>>, Failure> {
    let bad = || rejected("已校验的安装包与文件清单不一致");
    let wanted = format!(".amr/{name}");
    let source = item.payload.archive.reopen().map_err(|_| bad())?;
    for entry in tar::Archive::new(MultiGzDecoder::new(source))
        .entries()
        .map_err(|_| bad())?
    {
        let mut entry = entry.map_err(|_| bad())?;
        let path = entry
            .path()
            .map_err(|_| bad())?
            .to_str()
            .ok_or_else(bad)?
            .replace('\\', "/");
        if path != wanted {
            continue;
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(SCRIPT_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| bad())?;
        if bytes.len() as u64 > SCRIPT_LIMIT {
            return Err(bad());
        }
        return Ok(Some(bytes));
    }
    Ok(None)
}

struct Staging<'a> {
    lease: &'a mut Lease,
    pack: Option<Pack>,
    upload_parent: String,
}

enum Followed {
    File(Vec<u8>),
    Directory,
}

impl Staging<'_> {
    fn file(
        &mut self,
        path: &str,
        data: &mut dyn Read,
        size: u64,
        mode: u32,
    ) -> Result<(), Failure> {
        match self.pack.as_mut() {
            Some(pack) => pack.file(path, data, size, mode),
            None => {
                let mut files = Files(&mut self.lease.connection);
                if let Some((parent, _)) = path.rsplit_once('/').filter(|(dir, _)| !dir.is_empty())
                {
                    if parent != self.upload_parent {
                        files.ensure_upload_directory(parent)?;
                        self.upload_parent.clear();
                        self.upload_parent.push_str(parent);
                    }
                }
                files.upload_tree_file(path, data, size)
            }
        }
    }

    fn link(&mut self, path: &str, target: &str) -> Result<(), Failure> {
        match self.pack.as_mut() {
            Some(pack) => pack.link(path, target),
            None => Ok(()),
        }
    }

    fn directory(&mut self, path: &str, mode: u32) -> Result<(), Failure> {
        match self.pack.as_mut() {
            Some(pack) => pack.directory(path, mode),
            None => {
                let mut created = Vec::new();
                Files(&mut self.lease.connection).ensure_directory(
                    path,
                    mode as i32,
                    &mut created,
                )?;
                self.upload_parent.clear();
                self.upload_parent.push_str(path);
                Ok(())
            }
        }
    }
}

fn resolve_link(path: &str, target: &str) -> Result<String, Failure> {
    let bad = || Failure::Rejected("安装包的符号链接越过载荷根目录".into());
    if target.is_empty() || target.starts_with('/') || target.contains('\\') {
        return Err(bad());
    }
    let mut parts: Vec<String> = path
        .split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    parts.pop();
    for part in target.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                if parts.pop().is_none() {
                    return Err(bad());
                }
            }
            name => parts.push(name.to_owned()),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn followed_links(item: &InstallItem) -> Result<BTreeMap<String, Followed>, Failure> {
    let unresolved = || rejected("安装包的符号链接目标不在已校验的载荷中");
    let mut links = BTreeMap::new();
    let mut wanted = BTreeSet::new();
    for (path, fingerprint) in &item.record.fingerprints {
        let Fingerprint::Link { target } = fingerprint else {
            continue;
        };
        let mut current = resolve_link(path, target)?;
        let mut followed = None;
        for _ in 0..32 {
            let name = current.trim_start_matches('/');
            match item.record.fingerprints.get(&current) {
                Some(Fingerprint::File { .. }) => {
                    wanted.insert(name.to_owned());
                    followed = Some((current.clone(), true));
                    break;
                }
                Some(Fingerprint::Link { target }) => current = resolve_link(&current, target)?,
                _ if item.payload.directories.iter().any(|dir| dir == name) => {
                    followed = Some((current.clone(), false));
                    break;
                }
                _ => break,
            }
        }
        let Some((target, file)) = followed else {
            return Err(unresolved());
        };
        links.insert(path.clone(), (target, file));
    }
    let mut contents = BTreeMap::new();
    if !wanted.is_empty() {
        let bad = || rejected("已校验的安装包与文件清单不一致");
        let source = item.payload.archive.reopen().map_err(|_| bad())?;
        for entry in tar::Archive::new(MultiGzDecoder::new(source))
            .entries()
            .map_err(|_| bad())?
        {
            let mut entry = entry.map_err(|_| bad())?;
            let path = entry
                .path()
                .map_err(|_| bad())?
                .to_str()
                .ok_or_else(bad)?
                .replace('\\', "/");
            if !wanted.remove(&path) {
                continue;
            }
            let size = entry.size();
            let mut bytes = Vec::new();
            (&mut entry)
                .take(size + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| bad())?;
            if bytes.len() as u64 != size {
                return Err(bad());
            }
            contents.insert(format!("/{path}"), bytes);
        }
        if !wanted.is_empty() {
            return Err(unresolved());
        }
    }
    let mut followed = BTreeMap::new();
    for (path, (target, file)) in links {
        let entry = if file {
            Followed::File(contents.remove(&target).ok_or_else(unresolved)?)
        } else {
            Followed::Directory
        };
        followed.insert(path, entry);
    }
    Ok(followed)
}

fn stage_package(
    staging: &mut Staging<'_>,
    item: &InstallItem,
    plan: &FilePlan<'_>,
    registry: &str,
    mut finished_leaf: impl FnMut(),
) -> Result<(), Failure> {
    let bad = || rejected("已校验的安装包与文件清单不一致");
    let followed =
        match staging.pack.is_none() && matches!(staging.lease.connection, Connection::Linux(..)) {
            true => followed_links(item)?,
            false => BTreeMap::new(),
        };
    walk_payload(item, plan, |part, data| {
        let leaf = matches!(part, Part::File { .. } | Part::Link { .. });
        match part {
            Part::Script { name, size, .. } => {
                staging.file(&format!("{registry}/{name}"), data, size, host_file_mode())
            }
            Part::RegistryFile { name, size, .. } => {
                staging.file(&format!("{registry}/{name}"), data, size, host_file_mode())
            }
            Part::RegistryDirectory { name, mode } => {
                staging.directory(&format!("{registry}/{name}"), mode)
            }
            Part::Directory { path, mode } => staging.directory(path, mode),
            Part::File { path, size, mode } => staging.file(path, data, size, mode),
            Part::Link { path, target } => match followed.get(path) {
                Some(Followed::File(bytes)) => {
                    staging.file(path, &mut &bytes[..], bytes.len() as u64, 0o777)
                }
                Some(Followed::Directory) => staging.directory(path, 0o755),
                None => staging.link(path, target),
            },
        }?;
        if leaf {
            finished_leaf();
        }
        Ok(())
    })?;
    let manifest = item.record.registry_bytes().map_err(|_| bad())?;
    staging.file(
        &format!("{registry}/amr.json"),
        &mut &manifest[..],
        manifest.len() as u64,
        host_file_mode(),
    )?;
    let script = item.record.uninstall_script();
    staging.file(
        &format!("{registry}/uninst.sh"),
        &mut script.as_bytes(),
        script.len() as u64,
        host_file_mode(),
    )
}

fn size_of(entry: &crate::commands::device::Entry, path: &str) -> Result<u64, Failure> {
    entry
        .size
        .filter(|size| *size <= 16 << 30)
        .ok_or_else(|| Failure::Unconfirmed(format!("设备未返回 {path} 的大小")))
}

fn mode_of(entry: &crate::commands::device::Entry, path: &str) -> Result<u32, Failure> {
    entry
        .mode
        .filter(|mode| *mode <= 0o7777)
        .ok_or_else(|| Failure::Unconfirmed(format!("设备未返回 {path} 的权限")))
}

fn copy_file(lease: &mut Lease, from: &str, to: &str) -> Result<(), Failure> {
    let entry = Files(&mut lease.connection)
        .entry(from)?
        .filter(|entry| entry.leaf)
        .ok_or_else(|| Failure::Rejected(format!("设备文件不存在：{from}")))?;
    copy_entry(lease, from, to, &entry)
}

fn copy_entry(lease: &mut Lease, from: &str, to: &str, entry: &Entry) -> Result<(), Failure> {
    let failed = || Failure::Unconfirmed(format!("未能复制设备文件：{from}"));
    let size = size_of(entry, from)?;
    let mode = mode_of(entry, from)?;
    let mut spool = tempfile::tempfile().map_err(|_| rejected("无法创建设备拷贝缓冲文件"))?;
    let count = match &mut lease.connection {
        Connection::Sylix(ftp) => {
            ftp.transfer_type(suppaftp::types::FileType::Binary)
                .map_err(|_| failed())?;
            ftp.retr(from, |source| {
                io::copy(&mut source.take(size + 1), &mut spool)
                    .map_err(suppaftp::FtpError::ConnectionError)
            })
            .map_err(|err| Failure::Unconfirmed(ftp_read_error("RETR", from, err)))?
        }
        Connection::Linux(ssh, io) => io
            .read_regular(ssh, from, size, Some(mode), |source| {
                io::copy(&mut source.take(size + 1), &mut spool)
            })
            .map_err(Failure::from)?,
    };
    if count != size {
        return Err(failed());
    }
    spool.rewind().map_err(|_| failed())?;
    Files(&mut lease.connection).upload_replace(to, &mut spool, size, mode)
}

fn backup_files(
    lease: &mut Lease,
    items: &[InstallItem],
    current: &[Option<Record>],
    has_tar: bool,
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<(String, String, String)>, Failure> {
    let mut backups = Vec::new();
    let total = current.iter().flatten().map(|old| old.files.len()).sum();
    let mut prepared_dirs = BTreeSet::new();
    for (item, old) in items.iter().zip(current) {
        let Some(old) = old else { continue };
        let spec = format!("@{}_{}_{}", old.namespace, old.name, old.version);
        let target = format!(
            "@{}_{}_{}",
            item.record.namespace, item.record.name, item.record.version
        );
        for file in &old.files {
            progress(backups.len(), total);
            let backup = format!("/tmp/.amr/backups{file}&{spec}");
            if Files(&mut lease.connection).prepare_backup(&backup, &mut prepared_dirs)?
                != Node::Missing
            {
                backups.push((backup, file.clone(), target.clone()));
                continue;
            }
            let copied = match Files(&mut lease.connection).entry(file)? {
                Some(entry) if entry.leaf => match &lease.connection {
                    Connection::Linux(ssh, io) if !has_tar => io
                        .copy_backup(
                            ssh,
                            file,
                            &backup,
                            size_of(&entry, file)?,
                            mode_of(&entry, file)?,
                        )
                        .map_err(Failure::from),
                    _ => copy_entry(lease, file, &backup, &entry),
                },
                _ => Err(Failure::Rejected(format!("设备文件不存在：{file}"))),
            };
            if let Err(error) = copied {
                if !matches!(error, Failure::Rejected(_)) {
                    return Err(error);
                }
            }
            backups.push((backup, file.clone(), target.clone()));
        }
    }
    if total != 0 {
        progress(total, total);
    }
    Ok(backups)
}

fn remove_file(lease: &mut Lease, path: &str) -> Result<(), Failure> {
    match Files(&mut lease.connection).remove(path, false) {
        Err(error) if matches!(lease.connection, Connection::Linux(..)) => {
            if Files(&mut lease.connection).inspect(path)? == Node::Missing {
                Ok(())
            } else {
                Err(error)
            }
        }
        other => other,
    }
}

fn restore(
    lease: &mut Lease,
    items: &[InstallItem],
    registry: &[String],
    cleaned: &[bool],
    renamed: bool,
    backups: &[(String, String, String)],
) -> Result<(), Failure> {
    for ((item, staged), clean) in items.iter().zip(registry).zip(cleaned) {
        if *clean {
            for file in &item.record.files {
                remove_file(lease, file)?;
            }
            let path = if renamed {
                item.record.dir()
            } else {
                staged.clone()
            };
            Files(&mut lease.connection).remove_tree(&path)?;
        }
    }
    let mut index = 0;
    while index < backups.len() {
        let (backup, source, spec) = &backups[index];
        if copy_file(lease, backup, source).is_ok()
            && Files(&mut lease.connection).remove(backup, false).is_ok()
        {
            index += 1;
            continue;
        }
        let record = format!("/tmp/.amr/records/{spec}.arb");
        if let Some((parent, _)) = record.rsplit_once('/') {
            let mut created = Vec::new();
            let _ = Files(&mut lease.connection).ensure_directory(parent, 0o777, &mut created);
        }
        let body = backups[index..]
            .iter()
            .map(|(backup, _, _)| backup.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let _ = Files(&mut lease.connection).upload_replace(
            &record,
            &mut body.as_bytes(),
            body.len() as u64,
            0o644,
        );
        return Err(Failure::Unconfirmed(format!(
            "恢复失败，剩余备份已记录在 {record}"
        )));
    }
    Ok(())
}

fn cleanup(lease: &mut Lease, tmp: &str) -> Result<(), Failure> {
    if lease.inspect(tmp)? != Node::Missing {
        Files(&mut lease.connection).remove_tree(tmp)?;
    }
    let backups = "/tmp/.amr/backups";
    if lease.inspect(backups)? != Node::Missing {
        for entry in Files(&mut lease.connection)
            .0
            .entries(backups)
            .map_err(Failure::Rejected)?
        {
            if matches!(entry.name.as_str(), "." | "..") {
                continue;
            }
            let path = format!("{backups}/{}", entry.name);
            if entry.directory {
                Files(&mut lease.connection).remove_tree(&path)?;
            } else {
                Files(&mut lease.connection).remove(&path, false)?;
            }
        }
    }
    Ok(())
}

pub(super) struct Install<'a>(pub Vec<InstallItem>, pub &'a dyn Fn(InstallPhase));

pub(super) enum ApplyApproval {
    Overwrite(Vec<String>),
    RegistryMismatch(Vec<RecordMismatchNotice>),
}

fn receipt(records: &[Record]) -> Result<BTreeMap<String, &Record>, Failure> {
    let mut indexed = BTreeMap::new();
    for record in records {
        if indexed.insert(record.spec(), record).is_some() {
            return Err(rejected("设备返回了重复的精确版本记录"));
        }
    }
    Ok(indexed)
}

fn run_id(items: &[InstallItem]) -> Result<String, Failure> {
    let main = items.last().ok_or_else(|| rejected("安装计划为空"))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    Ok(format!(
        "@{}_{}_{}_{stamp}",
        main.record.namespace, main.record.name, main.record.version
    ))
}

fn registry_path(record: &Record, current: Option<&Record>) -> String {
    let dir = record.dir();
    match current {
        None => format!("{dir}.installing"),
        Some(old) if old.version == record.version => dir,
        Some(_) => format!("{dir}.upgrading"),
    }
}

#[derive(Default)]
struct Progress {
    published: bool,
    renamed: bool,
    registry: Vec<String>,
    cleaned: Vec<bool>,
    backups: Vec<(String, String, String)>,
}

#[cfg(test)]
pub(super) fn execute(
    endpoint: &Endpoint,
    expected: &BTreeSet<String>,
    install: Install<'_>,
    authorize: impl FnMut(ApplyApproval) -> Result<(), String>,
) -> Result<Vec<String>, Failure> {
    execute_on(endpoint, expected, install, false, authorize)
}

pub(super) fn execute_on(
    endpoint: &Endpoint,
    expected: &BTreeSet<String>,
    Install(items, report): Install<'_>,
    bootstrap: bool,
    mut authorize: impl FnMut(ApplyApproval) -> Result<(), String>,
) -> Result<Vec<String>, Failure> {
    report(InstallPhase::ConnectForInstall);
    let mut lease = if bootstrap {
        Lease::bootstrap(endpoint)?
    } else {
        Lease::acquire_with_progress(endpoint, report)?
    };
    let tmp = format!("/tmp/.amr/{}", run_id(&items)?);
    let mut progress = Progress::default();
    let outcome = install(
        &mut lease,
        endpoint,
        expected,
        &items,
        &tmp,
        &mut authorize,
        report,
        &mut progress,
    );
    let restored = if outcome.is_err() && progress.published {
        restore(
            &mut lease,
            &items,
            &progress.registry,
            &progress.cleaned,
            progress.renamed,
            &progress.backups,
        )
    } else {
        Ok(())
    };
    let cleaned = if bootstrap {
        Ok(())
    } else {
        report(InstallPhase::Cleanup);
        cleanup(&mut lease, &tmp)
    };
    finish_install(outcome, restored, cleaned, lease.release())
}

fn finish_install<T>(
    mut outcome: Result<T, Failure>,
    restored: Result<(), Failure>,
    cleaned: Result<(), Failure>,
    released: Result<(), Failure>,
) -> Result<T, Failure> {
    let reason = |error| match error {
        Failure::Rejected(text) | Failure::Unconfirmed(text) => text,
    };
    for (stage, result) in [
        ("回滚", restored),
        ("清理", cleaned),
        ("释放安装锁", released),
    ] {
        if let Err(error) = result {
            let detail = format!("{stage}失败：{}", reason(error));
            outcome = Err(Failure::Unconfirmed(match outcome {
                Err(first) => format!("{}；{detail}", reason(first)),
                Ok(_) => detail,
            }));
        }
    }
    outcome
}

fn counted_phase<'a>(
    report: &'a dyn Fn(InstallPhase),
    phase: impl Fn(usize, usize) -> InstallPhase + 'a,
) -> impl FnMut(usize, usize) + 'a {
    let mut last = Instant::now();
    move |completed, total| {
        if completed == 0 || completed == total || last.elapsed() >= Duration::from_millis(150) {
            report(phase(completed, total));
            last = Instant::now();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install(
    lease: &mut Lease,
    endpoint: &Endpoint,
    expected: &BTreeSet<String>,
    items: &[InstallItem],
    tmp: &str,
    authorize: &mut impl FnMut(ApplyApproval) -> Result<(), String>,
    report: &dyn Fn(InstallPhase),
    progress: &mut Progress,
) -> Result<Vec<String>, Failure> {
    report(InstallPhase::RecheckInventory);
    let inventory = Files(&mut lease.connection)
        .install_inventory(counted_phase(report, |completed, total| {
            InstallPhase::ReadRecords { completed, total }
        }))?;
    report(InstallPhase::CheckInstallPlan);
    let records = &inventory.records;
    if inventory.specs != *expected {
        return Err(rejected("设备清单已变化，请重新预检"));
    }
    let mut changes = Vec::new();
    let mut after = receipt(records)?;
    let mut selected = BTreeSet::new();
    for item in items {
        let r = &item.record;
        if !selected.insert((&r.namespace, &r.name)) {
            return Err(rejected("安装计划包含重复制品"));
        }
        if let Some(broken) = inventory.opaque.keys().find(|raw| {
            crate::commands::metadata::Spec::parse(raw)
                .is_ok_and(|spec| spec.namespace == r.namespace && spec.name == r.name)
        }) {
            return Err(rejected(&format!(
                "所选制品的旧安装记录缺失或损坏：{broken}；未覆盖文件"
            )));
        }
        let mut found = records
            .iter()
            .filter(|o| o.name == r.name && o.namespace == r.namespace);
        let old = found.next();
        if found.next().is_some() {
            return Err(rejected("设备已有同一制品的多个版本，未自动选择"));
        }
        if let Some(old) = old {
            let ver = |s: &str| semver::Version::parse(s).map_err(|_| rejected("安装记录版本无效"));
            if ver(&old.version)? > ver(&r.version)? {
                return Err(rejected("设备已有更高版本，未降级"));
            }
            after.remove(&old.spec());
        }
        after.insert(r.spec(), r);
        changes.push((old, Some(r)));
    }
    for (_, new) in &changes {
        let Some(new) = new else { continue };
        if new
            .resolved_dependencies
            .iter()
            .flatten()
            .any(|dep| !after.contains_key(dep))
        {
            return Err(rejected("应用安装计划后将缺少所需的精确依赖"));
        }
    }
    let plan = FilePlan::for_install(
        lease,
        records,
        &changes,
        !inventory.opaque.is_empty(),
        counted_phase(report, |completed, total| InstallPhase::InspectPaths {
            completed,
            total,
        }),
    )?;
    let mismatches: Vec<_> = records
        .iter()
        .filter_map(|record| {
            let declared = record.mismatched_identity.as_ref()?;
            let paths: Vec<_> = record
                .files
                .iter()
                .filter(|p| plan.paths.contains_key(p.as_str()))
                .cloned()
                .collect();
            let replaced = changes
                .iter()
                .any(|(old, _)| old.is_some_and(|r| r == record));
            (replaced || !paths.is_empty()).then(|| RecordMismatchNotice {
                directory: record.spec(),
                declared: declared.spec(),
                paths,
            })
        })
        .collect();
    let overwrite = plan.overwrite_paths();
    if !mismatches.is_empty() || !overwrite.is_empty() {
        report(InstallPhase::Authorize);
        if !mismatches.is_empty() {
            authorize(ApplyApproval::RegistryMismatch(mismatches)).map_err(Failure::Rejected)?;
        }
        if !overwrite.is_empty() {
            authorize(ApplyApproval::Overwrite(overwrite)).map_err(Failure::Rejected)?;
        }
    }
    let current: Vec<Option<Record>> = changes.iter().map(|(old, _)| old.cloned()).collect();
    let registry: Vec<String> = items
        .iter()
        .zip(&current)
        .map(|(item, old)| registry_path(&item.record, old.as_ref()))
        .collect();
    progress.registry = registry.clone();
    progress.cleaned = current
        .iter()
        .zip(items)
        .map(|(old, item)| {
            old.as_ref()
                .is_none_or(|old| old.version != item.record.version)
        })
        .collect();

    report(InstallPhase::PrepareUpload);
    Files(&mut lease.connection).ensure_directory(tmp, 0o777, &mut Vec::new())?;
    let has_tar = lease.has_install_tar()?;
    let main = &items[items.len() - 1].record;
    let tar = format!(
        "{tmp}/@{}_{}_{}.tar.gz",
        main.namespace, main.name, main.version
    );
    {
        let mut staging = Staging {
            pack: if has_tar { Some(Pack::new()?) } else { None },
            lease,
            upload_parent: String::new(),
        };
        let total = items.iter().map(|item| item.record.files.len()).sum();
        let mut done = 0;
        let mut files = counted_phase(report, |completed, total| {
            if has_tar {
                InstallPhase::PackFiles { completed, total }
            } else {
                InstallPhase::UploadFiles { completed, total }
            }
        });
        files(0, total);
        for (item, dir) in items.iter().zip(&registry) {
            stage_package(&mut staging, item, &plan, dir, || {
                done += 1;
                files(done, total);
            })?;
        }
        if let Some(pack) = staging.pack.take() {
            pack.upload(staging.lease, &tar, report)?;
        }
    }
    for item in items
        .iter()
        .filter(|item| item.record.scripts.contains_key("preinst"))
    {
        report(InstallPhase::PrepareHooks);
        let Some(bytes) = payload_script(item, PREINST)? else {
            return Err(rejected("已校验的安装包与文件清单不一致"));
        };
        let dir = format!("{tmp}/{}", item.record.spec());
        Files(&mut lease.connection).ensure_directory(&dir, 0o777, &mut Vec::new())?;
        Files(&mut lease.connection).upload_replace(
            &format!("{dir}/{PREINST}"),
            &mut &bytes[..],
            bytes.len() as u64,
            0o755,
        )?;
    }
    progress.backups = backup_files(
        lease,
        items,
        &current,
        has_tar,
        counted_phase(report, |completed, total| InstallPhase::BackupFiles {
            completed,
            total,
        }),
    )?;

    let mut pre_hooks = Vec::new();
    for item in items {
        if !item.record.scripts.contains_key("preinst") {
            continue;
        }
        report(InstallPhase::PrepareHooks);
        let dir = format!("{tmp}/{}", item.record.spec());
        let mut files = Files(&mut lease.connection);
        if let Some(hook) = Hook::read(&mut files, &dir, PREINST, item.record.spec())? {
            pre_hooks.push(hook);
        }
    }
    let mut runner = if pre_hooks.is_empty() {
        None
    } else {
        Some(Runner::open(lease, endpoint)?)
    };
    if !pre_hooks.is_empty() {
        report(InstallPhase::PreInstall);
        runner.as_mut().unwrap().run(lease, &pre_hooks)?;
    }
    if has_tar {
        report(InstallPhase::Unpack);
        lease.unpack_install_archive(&tar)?;
        progress.published = true;
    }

    let mut post_hooks = Vec::new();
    for (item, dir) in items.iter().zip(&registry) {
        if !item.record.scripts.contains_key("postinst") {
            continue;
        }
        let mut files = Files(&mut lease.connection);
        if let Some(hook) = Hook::read(&mut files, dir, POSTINST, item.record.spec())? {
            post_hooks.push(hook);
        }
    }
    if !post_hooks.is_empty() {
        if runner.is_none() {
            runner = Some(Runner::open(lease, endpoint)?);
        }
        report(InstallPhase::PostInstall);
        runner.as_mut().unwrap().run(lease, &post_hooks)?;
    }
    drop(runner);

    report(InstallPhase::Finalize);
    for (item, dir) in items.iter().zip(&registry) {
        if dir != &item.record.dir() {
            lease.rename_new(dir, &item.record.dir())?;
        }
    }
    progress.renamed = true;
    for (item, old) in items.iter().zip(&current) {
        let Some(old) = old else { continue };
        if old.version != item.record.version {
            Files(&mut lease.connection).remove_tree(&old.dir())?;
        }
    }
    report(InstallPhase::Flush);
    lease.sync()?;
    Ok(plan.retained())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_failure_does_not_mask_the_failed_transfer_or_allow_more_installs() {
        let result = finish_install::<()>(
            Err(Failure::Unconfirmed("RETR /usr/local/bin/tool 超时".into())),
            Ok(()),
            Err(rejected("LIST /tmp 失败")),
            Ok(()),
        );
        assert_eq!(
            result,
            Err(Failure::Unconfirmed(
                "RETR /usr/local/bin/tool 超时；清理失败：LIST /tmp 失败".into()
            ))
        );
        assert!(matches!(
            finish_install(Ok(()), Ok(()), Err(rejected("LIST /tmp 失败")), Ok(())),
            Err(Failure::Unconfirmed(_))
        ));
    }
}
