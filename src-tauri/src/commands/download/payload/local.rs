use super::{
    io, json, lifecycle_script, relative, safe_name, File, InstallPayloadOptions, Kind, Member,
    NamedTempFile, Pack, Path, PathBuf, Payload, Read, Spec, MAX_BYTES,
};
use crate::commands::{
    device::Snapshot,
    installed_specs,
    metadata::valid_spec_component,
    preflight::{choose_release, dependency_range, Plan},
};
use indexmap::IndexMap;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, Metadata, OpenOptions},
    path::Component,
    sync::{Arc, Mutex},
};

const MAX_MANIFEST: u64 = 1 << 20;
const MAX_DEPENDENCIES: usize = 256;

#[derive(Deserialize)]
struct Manifest {
    name: String,
    version: String,
    installable: Option<bool>,
    platforms: Vec<Release>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    name: String,
    arch: String,
    min_supported_version: Option<String>,
    base_dir: Option<String>,
    files: Vec<String>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    version: String,
}

struct Package {
    directory: PathBuf,
    spec: String,
    original_version: Option<String>,
    manifest: Manifest,
}

pub(in crate::commands) struct LocalSource {
    root: Package,
    repository: PathBuf,
    packages: Mutex<HashMap<String, Arc<Package>>>,
}

fn spec_text(namespace: &str, name: &str, version: &str) -> String {
    if namespace == "global" {
        format!("{name}@{version}")
    } else {
        format!("@{namespace}/{name}@{version}")
    }
}

fn package_name(value: &str) -> Result<Spec<'_>, String> {
    let spec = Spec::parse(value)?;
    if spec.version.is_some() {
        return Err("本地清单的制品名称不能包含版本".into());
    }
    Ok(spec)
}

fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn inspect(root: &Path, path: &Path) -> io::Result<Metadata> {
    let mut location = root.to_owned();
    let mut metadata = fs::symlink_metadata(&location)?;
    for part in path.components() {
        if linked(&metadata) || !metadata.is_dir() {
            return Err(io::Error::other("本地制品路径经过链接或非普通目录"));
        }
        let Component::Normal(name) = part else {
            return Err(io::Error::other("本地制品路径必须是相对路径"));
        };
        location.push(name);
        metadata = fs::symlink_metadata(&location)?;
    }
    Ok(metadata)
}

fn check_anchor(path: &Path) -> Result<(), String> {
    if fs::canonicalize(path).as_deref().ok() != Some(path) {
        return Err("本地制品目录已变化或经过链接".into());
    }
    Ok(())
}

fn open_regular(root: &Path, path: &Path, limit: u64) -> Result<File, String> {
    let before = inspect(root, path).map_err(|e| format!("无法读取本地制品文件：{e}"))?;
    if linked(&before) || !before.is_file() || before.len() > limit {
        return Err("本地制品文件必须是未链接且大小受限的普通文件".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .open(root.join(path))
        .map_err(|_| "无法打开本地制品文件")?;
    let opened = file.metadata().map_err(|_| "无法核对本地制品文件")?;
    if linked(&opened) || !opened.is_file() || opened.len() > limit {
        return Err("本地制品文件已变化".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (opened.dev(), opened.ino()) {
            return Err("本地制品文件已变化".into());
        }
    }
    Ok(file)
}

fn source_metadata(root: &Path, path: &Path) -> Result<Metadata, String> {
    let metadata =
        inspect(root, path).map_err(|e| format!("无法读取发布文件 {}：{e}", path.display()))?;
    if metadata.file_type().is_symlink()
        || (!linked(&metadata) && (metadata.is_dir() || metadata.is_file()))
    {
        return Ok(metadata);
    }
    Err("发布文件包含非普通文件或重解析点".into())
}

impl Package {
    fn open(directory: PathBuf) -> Result<Self, String> {
        let mut data = Vec::new();
        open_regular(&directory, Path::new("armory.json"), MAX_MANIFEST)?
            .take(MAX_MANIFEST + 1)
            .read_to_end(&mut data)
            .map_err(|_| "无法读取本地 armory.json")?;
        if data.len() as u64 > MAX_MANIFEST {
            return Err("本地 armory.json 超过大小限制".into());
        }
        let manifest: Manifest =
            serde_json::from_slice(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data))
                .map_err(|e| format!("本地 armory.json 无效：{e}"))?;
        let name = package_name(&manifest.name)?;
        let original = manifest.version.trim();
        let mut version = dependency_range::version(original.trim_start_matches(['=', 'v']))
            .ok_or("本地清单没有有效的精确版本")?;
        version.build = semver::BuildMetadata::EMPTY;
        let version = version.to_string();
        let spec = spec_text(name.namespace, name.name, &version);
        if manifest.dependencies.len() > MAX_DEPENDENCIES {
            return Err("本地依赖数量超出预检限制".into());
        }
        let original_version = (original != version).then(|| original.to_owned());
        Ok(Self {
            directory,
            spec,
            original_version,
            manifest,
        })
    }

    fn files(&self, device: &Snapshot) -> Result<Vec<(PathBuf, PathBuf, Metadata)>, String> {
        check_anchor(&self.directory)?;
        let releases: Vec<_> = self
            .manifest
            .platforms
            .iter()
            .enumerate()
            .map(|(index, release)| {
                json!({"platform": release.name, "architecture": release.arch,
                "minSupportedVersion": release.min_supported_version, "index": index})
            })
            .collect();
        let manifest = json!({"installable": self.manifest.installable, "releases": releases});
        let selected =
            choose_release(&manifest, device).map_err(|e| format!("{}：{e}", self.spec))?;
        let release = &self.manifest.platforms[selected["index"].as_u64().unwrap() as usize];
        let base = relative(release.base_dir.as_deref().unwrap_or_default())?;
        let mut seen = BTreeSet::new();
        let mut files = Vec::new();
        for raw in &release.files {
            let path = relative(raw)?;
            let name = safe_name(&path)?;
            if name.is_empty()
                || ["armory.json", "checksum.json"]
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(&name))
            {
                return Err("发布路径不能是制品根目录或清单".into());
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            let source = base.join(&path);
            let metadata = source_metadata(&self.directory, &source)?;
            files.push((path, source, metadata));
        }
        Ok(files)
    }
}

impl LocalSource {
    pub(in crate::commands) fn open(input: &Path) -> Result<Self, String> {
        let metadata = fs::symlink_metadata(input).map_err(|_| "找不到所选本地制品")?;
        if linked(&metadata) {
            return Err("所选本地制品不能是链接".into());
        }
        let directory = if metadata.is_dir() {
            input
        } else if metadata.is_file() && input.file_name().is_some_and(|name| name == "armory.json")
        {
            input
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
        } else {
            return Err("请选择制品目录或 armory.json".into());
        };
        let directory = fs::canonicalize(directory).map_err(|_| "无法定位本地制品目录")?;
        let mut repository = directory.parent().ok_or("制品不能选用磁盘根目录")?;
        let root = Package::open(directory.clone())?;
        if let Some(namespace) = repository
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.starts_with('@'))
        {
            let dirname = directory
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("本地制品目录名称无效")?;
            let declared = Spec::parse(&root.spec)?;
            if namespace.strip_prefix('@') != Some(declared.namespace)
                || dirname != format!("{}@{}", declared.name, declared.version.unwrap())
            {
                return Err("本地制品目录与 armory.json 的身份不一致".into());
            }
            repository = repository.parent().ok_or("无法定位离线制品根目录")?;
        }
        Ok(Self {
            root,
            repository: repository.into(),
            packages: Mutex::new(HashMap::new()),
        })
    }

    pub(in crate::commands) fn root_spec(&self) -> &str {
        &self.root.spec
    }

    pub(in crate::commands) fn bootstrap_source(&self, raw: &str) -> Result<Option<Self>, String> {
        let spec = Spec::parse(raw)?;
        let version = match spec
            .version
            .filter(|raw| dependency_range::version(raw).is_some())
        {
            Some(exact) => exact.to_owned(),
            None => {
                let Some((_, latest)) = self.versions(&spec)?.into_iter().max() else {
                    return Ok(None);
                };
                latest
            }
        };
        let exact = spec_text(spec.namespace, spec.name, &version);
        self.with_package(&exact, |package| Self::open(&package.directory))
            .map(Some)
    }

    pub(in crate::commands) fn bootstrap_arches(&self) -> Vec<String> {
        self.root
            .manifest
            .platforms
            .iter()
            .filter(|release| release.name.eq_ignore_ascii_case("SylixOS"))
            .map(|release| release.arch.clone())
            .collect()
    }

    fn with_package<T>(
        &self,
        raw: &str,
        f: impl FnOnce(&Package) -> Result<T, String>,
    ) -> Result<T, String> {
        if raw == self.root_spec() {
            return f(&self.root);
        }
        let spec = Spec::parse(raw)?;
        let version = spec
            .version
            .filter(|v| dependency_range::version(v).is_some())
            .ok_or("本地制品需要精确版本")?;
        check_anchor(&self.repository)?;
        let location =
            PathBuf::from(format!("@{}", spec.namespace)).join(format!("{}@{version}", spec.name));
        let mut packages = self.packages.lock().map_err(|_| "无法访问本地制品清单")?;
        let package = if let Some(package) = packages.get(raw) {
            Arc::clone(package)
        } else {
            let package = self.repository.join(&location);
            let metadata = inspect(&self.repository, &location)
                .map_err(|e| format!("无法读取本地依赖 {raw}：{e}"))?;
            if linked(&metadata) || !metadata.is_dir() {
                return Err(format!("本地依赖 {raw} 不是普通目录"));
            }
            let directory =
                fs::canonicalize(package).map_err(|_| format!("无法定位本地依赖 {raw}"))?;
            if directory.strip_prefix(&self.repository).ok() != Some(&location) {
                return Err(format!("本地依赖 {raw} 目录已变化或经过链接"));
            }
            let package = Arc::new(Package::open(directory)?);
            if package.spec != raw {
                return Err(format!("本地依赖 {raw} 与 armory.json 的身份不一致"));
            }
            packages.insert(raw.to_owned(), Arc::clone(&package));
            package
        };
        drop(packages);
        f(&package)
    }

    fn versions(&self, package: &Spec<'_>) -> Result<Vec<(semver::Version, String)>, String> {
        check_anchor(&self.repository)?;
        let dir = PathBuf::from(format!("@{}", package.namespace));
        let mut versions = Vec::new();
        match inspect(&self.repository, &dir) {
            Ok(meta) if meta.is_dir() && !linked(&meta) => {
                for entry in
                    fs::read_dir(self.repository.join(dir)).map_err(|_| "无法读取本地依赖目录")?
                {
                    let entry = entry.map_err(|_| "无法读取本地依赖目录")?;
                    let filename = entry.file_name();
                    let Some((name, raw)) = filename.to_str().and_then(|s| s.rsplit_once('@'))
                    else {
                        continue;
                    };
                    if name != package.name || !valid_spec_component(raw) {
                        continue;
                    }
                    if let Some(version) = dependency_range::version(raw) {
                        versions.push((version, raw.to_owned()));
                        if versions.len() > 100_000 {
                            return Err("本地依赖版本超出数量限制".into());
                        }
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err("本地依赖命名空间不是可读的普通目录".into()),
        }
        let root = Spec::parse(self.root_spec())?;
        if (root.namespace, root.name) == (package.namespace, package.name) {
            let raw = root.version.unwrap();
            versions.push((dependency_range::version(raw).unwrap(), raw.to_owned()));
        }
        Ok(versions)
    }

    pub(in crate::commands) fn check_root(&self, device: &Snapshot) -> Result<(), String> {
        self.root.files(device).map(|_| ())
    }

    pub(in crate::commands) fn plan(&self, device: &Snapshot) -> Result<Plan, String> {
        self.check_root(device)?;
        let installed = installed_specs(&device.installed);
        let mut solver = Solver {
            source: self,
            installed,
            nodes: IndexMap::from([(self.root.spec.clone(), Node::default())]),
            versions: HashMap::new(),
        };
        solver.visit()?;
        for raw in solver.nodes.keys().skip(1) {
            self.with_package(raw, |pkg| pkg.files(device).map(|_| ()))?;
        }
        Ok(solver.finish())
    }

    pub(in crate::commands) fn prepare(
        &self,
        raw: &str,
        device: &Snapshot,
        options: InstallPayloadOptions,
    ) -> Result<(Payload, Option<String>), String> {
        self.with_package(raw, |package| {
            let files = package.files(device)?;
            let archive = NamedTempFile::new().map_err(|_| "无法创建安装临时包")?;
            let mut pack = Pack::new(archive.reopen().map_err(|_| "无法打开安装临时包")?);
            for (path, source, metadata) in files {
                let name = safe_name(&path)?;
                if metadata.is_dir() {
                    let lifecycle = name == ".amr";
                    if name.starts_with(".amr") && (!lifecycle || options.ignore_scripts) {
                        continue;
                    }
                    if !lifecycle && options.skip_unpack {
                        return Err("不能跳过发布目录归档的解包：这会登记未安装的文件".into());
                    }
                    pack_directory(&mut pack, &package.directory, source, path, lifecycle)?;
                } else if metadata.file_type().is_symlink() {
                    if !name.starts_with(".amr") {
                        pack_link(&mut pack, &package.directory, &source, &path)?;
                    }
                } else {
                    pack.add_blob_with(Kind::File, &path, options, || {
                        open_regular(&package.directory, &source, MAX_BYTES)
                    })?;
                }
            }
            Ok((pack.finish(archive)?, package.original_version.clone()))
        })
    }
}

struct Edge {
    name: String,
    version: dependency_range::Range,
    expression: String,
}

#[derive(Default)]
struct Node {
    parents: IndexMap<String, Vec<dependency_range::Range>>,
    installed: BTreeSet<String>,
}

struct Solver<'a> {
    source: &'a LocalSource,
    installed: HashSet<String>,
    nodes: IndexMap<String, Node>,
    versions: HashMap<String, Vec<(semver::Version, String)>>,
}

fn dependencies(package: &Package) -> Result<std::vec::IntoIter<Edge>, String> {
    package
        .manifest
        .dependencies
        .iter()
        .map(|dep| {
            package_name(&dep.name)?;
            let range = dependency_range::Range::parse(&dep.version, false)
                .filter(|_| !dep.version.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "本地安装不支持依赖标签或无效范围：{}@{}",
                        dep.name, dep.version
                    )
                })?;
            Ok(Edge {
                name: dep.name.clone(),
                version: range,
                expression: dep.version.clone(),
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Vec::into_iter)
}

fn highest<'a>(
    versions: &'a [(semver::Version, String)],
    accepts: impl Fn(&semver::Version) -> bool,
) -> Option<&'a str> {
    versions
        .iter()
        .filter(|(v, _)| accepts(v))
        .max_by(|(v, raw), (other, other_raw)| {
            v.cmp_precedence(other).then_with(|| other_raw.cmp(raw))
        })
        .map(|(_, raw)| raw.as_str())
}

impl Solver<'_> {
    fn discard_orphans(&mut self) {
        let mut reachable = HashSet::from([self.source.root_spec().to_owned()]);
        loop {
            let size = reachable.len();
            for (id, node) in &self.nodes {
                if node.parents.keys().any(|parent| reachable.contains(parent)) {
                    reachable.insert(id.clone());
                }
            }
            if size == reachable.len() {
                break;
            }
        }
        self.nodes.retain(|id, node| {
            node.parents.retain(|parent, _| reachable.contains(parent));
            reachable.contains(id)
        });
    }

    fn visit(&mut self) -> Result<(), String> {
        let mut pending = vec![(
            self.source.root.spec.clone(),
            dependencies(&self.source.root)?,
        )];
        let mut traversals = 0;
        while let Some((parent, direct)) = pending.last_mut() {
            let Some(edge) = direct.next().filter(|_| self.nodes.contains_key(parent)) else {
                pending.pop();
                continue;
            };
            traversals += 1;
            if traversals > 1024 {
                return Err("本地依赖版本无法收敛".into());
            }
            let target = Spec::parse(&edge.name)?;
            let parent_spec = Spec::parse(parent)?;
            if (target.namespace, target.name) == (parent_spec.namespace, parent_spec.name) {
                return Err(format!("本地制品 {parent} 不能依赖自身"));
            }
            let key = format!("@{}/{}", target.namespace, target.name);
            if !self.versions.contains_key(&key) {
                self.versions
                    .insert(key.clone(), self.source.versions(&target)?);
            }
            let versions = &self.versions[&key];
            let v = highest(versions, |v| edge.version.satisfies(v)).ok_or_else(|| {
                format!(
                    "找不到满足依赖范围的本地制品：{}@{}",
                    edge.name, edge.expression
                )
            })?;
            let original = spec_text(target.namespace, target.name, v);
            if self.installed.contains(&original) {
                self.source.with_package(&original, |_| Ok(()))?;
                self.nodes[parent.as_str()].installed.insert(original);
                continue;
            }
            let old = self
                .nodes
                .keys()
                .find(|id| {
                    Spec::parse(id)
                        .is_ok_and(|s| (s.namespace, s.name) == (target.namespace, target.name))
                })
                .cloned();
            let next = if let Some(old) = old {
                let node = &mut self.nodes[&old];
                node.parents
                    .entry(parent.clone())
                    .or_default()
                    .push(edge.version);
                let accepts = |v: &semver::Version| {
                    node.parents
                        .values()
                        .flatten()
                        .all(|range| range.satisfies(v))
                };
                if old == self.source.root_spec() {
                    let version = Spec::parse(&old)?
                        .version
                        .and_then(dependency_range::version)
                        .unwrap();
                    if !accepts(&version) {
                        return Err("本地依赖要求与所选精确版本冲突".into());
                    }
                    continue;
                }
                let v = highest(versions, accepts).ok_or_else(|| {
                    format!("找不到同时满足所有依赖约束的本地版本：{}", edge.name)
                })?;
                let next = spec_text(target.namespace, target.name, v);
                if next == old {
                    continue;
                }
                let node = self.nodes.shift_remove(&old).expect("已收集的依赖");
                self.nodes.insert(
                    next.clone(),
                    Node {
                        parents: node.parents,
                        installed: BTreeSet::new(),
                    },
                );
                self.discard_orphans();
                next
            } else {
                if self.nodes.len() >= MAX_DEPENDENCIES {
                    return Err("本地依赖数量超出预检限制".into());
                }
                self.nodes.insert(
                    original.clone(),
                    Node {
                        parents: IndexMap::from([(parent.clone(), vec![edge.version])]),
                        installed: BTreeSet::new(),
                    },
                );
                original
            };
            if self.nodes.contains_key(&next) {
                let direct = self.source.with_package(&next, dependencies)?;
                pending.push((next, direct));
            }
        }
        Ok(())
    }

    fn finish(self) -> Plan {
        let decision_order: Vec<_> = self.nodes.keys().skip(1).cloned().collect();
        let mut resolved: BTreeMap<_, _> = self
            .nodes
            .iter()
            .map(|(id, node)| (id.clone(), node.installed.clone()))
            .collect();
        for (id, node) in self.nodes {
            for parent in node.parents.keys() {
                resolved
                    .get_mut(parent)
                    .expect("已收集的依赖父节点")
                    .insert(id.clone());
            }
        }
        Plan {
            already_installed: self.installed.contains(self.source.root_spec()),
            dependencies: decision_order.iter().rev().cloned().collect(),
            decision_order,
            resolved,
            online_releases: Default::default(),
        }
    }
}

fn pack_link(pack: &mut Pack, root: &Path, source: &Path, path: &Path) -> Result<(), String> {
    let link = fs::read_link(root.join(source)).map_err(|_| "无法读取本地制品链接")?;
    pack.add_link(path, link.to_str().ok_or("本地链接不是 UTF-8")?)
}

fn pack_directory(
    pack: &mut Pack,
    root: &Path,
    source: PathBuf,
    path: PathBuf,
    lifecycle: bool,
) -> Result<(), String> {
    let read_dir =
        |source: &Path| fs::read_dir(root.join(source)).map_err(|_| "无法遍历本地发布目录");
    pack.append(&path, 0o755, Member::Directory, 0, io::empty())?;
    let mut pending = vec![(read_dir(&source)?, source, path)];
    while let Some((entries, source, path)) = pending.last_mut() {
        let Some(entry) = entries.next() else {
            pending.pop();
            continue;
        };
        let entry = entry.map_err(|_| "无法读取本地发布目录条目")?;
        let basename = entry.file_name();
        let name = basename.to_str().ok_or("本地发布文件名不是 UTF-8")?;
        if relative(name)? != Path::new(&basename) {
            return Err("本地发布文件名不能包含路径分隔符".into());
        }
        let source = source.join(&basename);
        let path = path.join(&basename);
        let name = safe_name(&path)?;
        if name.len() > 4096 {
            return Err("本地发布路径超过长度限制".into());
        }
        let metadata = source_metadata(root, &source)?;
        if lifecycle {
            let script = lifecycle_script(path.strip_prefix(".amr").expect("生命周期目录"));
            if linked(&metadata) || (script && !metadata.is_file()) {
                return Err("生命周期目录含非普通脚本条目".into());
            }
            if !script {
                pack.count_entry(if metadata.is_file() {
                    metadata.len()
                } else {
                    0
                })?;
                continue;
            }
        }
        if metadata.is_dir() {
            pack.append(&path, 0o755, Member::Directory, 0, io::empty())?;
            pending.push((read_dir(&source)?, source, path));
        } else if metadata.file_type().is_symlink() {
            pack_link(pack, root, &source, &path)?;
        } else {
            pack.add_regular(&path, 0o755, open_regular(root, &source, MAX_BYTES)?)?;
        }
    }
    Ok(())
}
