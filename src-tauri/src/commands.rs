use crate::{
    approval::{Approval, ApprovalEvent},
    config::{edit_repo_in, home_dir, RepoIdentity},
    DesktopState,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::Manager;
mod account;
mod catalog;
pub mod deployment;
mod device;
mod device_config;
mod download;
mod metadata;
mod preflight;

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub os: &'static str,
    pub arch: &'static str,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoEntry {
    pub alias: String,
    pub url: String,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub healthy: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageSummary {
    pub namespace: String,
    pub name: String,
    pub version: Option<String>,
    #[serde(default, deserialize_with = "catalog::installability")]
    pub installable: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub labels: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub user_name: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub published_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub count: u64,
    pub page_num: u32,
    pub page_size: u32,
    #[serde(default)]
    pub packages: Vec<PackageSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub logged_in: bool,
    pub username: Option<String>,
    pub namespace: Option<String>,
    pub email: Option<String>,
    pub auth_mode: Option<String>,
    pub valid: Option<bool>,
    pub checked: bool,
    pub identity_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_origin: Option<String>,
}

impl AccountStatus {
    pub fn logged_out() -> Self {
        Self {
            logged_in: false,
            username: None,
            namespace: None,
            email: None,
            auth_mode: None,
            valid: None,
            checked: false,
            identity_source: None,
            verification_origin: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteDevice {
    pub alias: String,
    pub url: String,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InstalledPackage {
    #[serde(default)]
    namespace: String,
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
}

impl InstalledPackage {
    fn spec(&self) -> String {
        if self.namespace.is_empty() || self.namespace == "global" {
            format!("{}@{}", self.name, self.version)
        } else {
            format!("@{}/{}@{}", self.namespace, self.name, self.version)
        }
    }
}

fn installed_specs(packages: &[InstalledPackage]) -> HashSet<String> {
    packages.iter().map(InstalledPackage::spec).collect()
}

#[tauri::command]
pub async fn list_installed_packages(
    state: tauri::State<'_, DesktopState>,
    alias: String,
    expected_url: Option<String>,
) -> Result<Vec<InstalledPackage>, String> {
    let alias = validate_alias(&alias, "Remote")?;
    let _config = state.config_lock.read().await;
    let doc = crate::config::load().await?;
    let endpoint = match expected_url {
        Some(url) => device_config::selected_endpoint(
            &doc,
            &DeviceTarget {
                alias: alias.clone(),
                url,
            },
        )?,
        None => device_config::endpoint(&doc, &alias)?,
    };
    let snapshot = tokio::task::spawn_blocking(move || device::Snapshot::read(&endpoint))
        .await
        .map_err(|_| "读取设备状态任务中断")??;
    let _ = device_config::remember_profile(&alias, &snapshot.platform, &snapshot.arch).await;
    Ok(snapshot.installed)
}

#[tauri::command]
pub(crate) async fn uninstall_package(
    state: tauri::State<'_, DesktopState>,
    alias: String,
    expected_url: String,
    spec: String,
    force: bool,
    on_approval: Channel<ApprovalEvent>,
    on_progress: Channel<deployment::UninstallPhase>,
) -> Result<deployment::removal::RemovalReceipt, String> {
    let device = DeviceTarget {
        alias: validate_alias(&alias, "Remote")?,
        url: expected_url,
    };
    let _config = state.config_lock.read().await;
    let doc = crate::config::load().await?;
    let approval = Approval::new(Arc::clone(&state.approvals), on_approval);
    deployment::removal::uninstall(&doc, &device, spec, force, &approval, move |phase| {
        let _ = on_progress.send(phase);
    })
    .await
}

#[tauri::command]
pub(crate) async fn uninstall_package_selection(
    state: tauri::State<'_, DesktopState>,
    alias: String,
    expected_url: String,
    spec: String,
    force: bool,
    ignore_scripts: bool,
    on_approval: Channel<ApprovalEvent>,
    on_progress: Channel<deployment::UninstallPhase>,
) -> Result<deployment::removal::RemovalOutcome, String> {
    let target = DeviceTarget {
        alias: validate_alias(&alias, "Remote")?,
        url: expected_url,
    };
    let _config = state.config_lock.read().await;
    let doc = crate::config::load().await?;
    let approval = Approval::new(Arc::clone(&state.approvals), on_approval);
    deployment::removal::uninstall_with_options(
        &doc,
        &target,
        spec,
        deployment::removal::RemovalOptions {
            force,
            ignore_scripts,
        },
        &approval,
        move |phase| {
            let _ = on_progress.send(phase);
        },
    )
    .await
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchInstallRequest {
    pub packages: Vec<PackageTarget>,
    pub devices: Vec<DeviceTarget>,
    pub from_local: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(flatten)]
    pub options: InstallOptions,
    #[serde(default)]
    pub simulate: bool,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct InstallOptions {
    reinstall_same_version: bool,
    upgrade_from: Option<String>,
    force_upgrade: bool,
    force: bool,
    ignore_scripts: bool,
    skip_unpack: bool,
    platform: Option<String>,
    arch: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct DeviceTarget {
    alias: String,
    url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageTarget {
    pub repo_alias: String,
    pub repo_url: String,
    pub spec: String,
}

#[derive(Deserialize)]
struct ConfiguredRepositories {
    #[serde(deserialize_with = "read_named_repositories")]
    repo: indexmap::IndexMap<String, ConfiguredRepo>,
    repo_use: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
struct ConfiguredRepo {
    #[serde(skip)]
    alias: Option<String>,
    url: String,
    token: Option<String>,
    #[serde(rename = "originalToken")]
    original_token: Option<String>,
}

fn read_named_repositories<'de, D>(
    input: D,
) -> Result<indexmap::IndexMap<String, ConfiguredRepo>, D::Error>
where
    D: Deserializer<'de>,
{
    let mut repositories = indexmap::IndexMap::<String, ConfiguredRepo>::deserialize(input)?;
    for (alias, repo) in &mut repositories {
        repo.alias = Some(alias.clone());
    }
    Ok(repositories)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstallStatus {
    Queued,
    Running,
    Succeeded,
    AlreadyInstalled,
    Cancelled,
    Unconfirmed,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallTaskResult {
    pub repo_alias: String,
    pub package: String,
    pub device: String,
    pub status: InstallStatus,
    pub message: String,
    pub already_installed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retained_files: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub upgrade_warnings: Vec<String>,
}

fn validate_alias(alias: &str, label: &str) -> Result<String, String> {
    let trimmed = alias.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} alias cannot be empty"));
    }
    if trimmed.contains('=') || trimmed.chars().any(char::is_whitespace) {
        return Err(format!(
            "{label} alias `{trimmed}` cannot contain whitespace or `=`"
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_repo_alias(alias: &str) -> Result<String, String> {
    let alias = alias.trim();
    if alias.is_empty()
        || alias.starts_with('-')
        || alias.contains('=')
        || alias.chars().any(char::is_control)
        || matches!(alias, "__proto__" | "prototype" | "constructor")
    {
        return Err("请输入有效的镜像源别名".into());
    }
    Ok(alias.to_owned())
}

pub fn validate_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("URL cannot be empty".into());
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|err| format!("Invalid URL `{trimmed}`: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "Mirror URL must use http or https scheme, got `{}`",
            parsed.scheme()
        ));
    }
    if parsed.host_str().map(str::trim).unwrap_or("").is_empty() {
        return Err("Mirror URL must include a host".into());
    }
    Ok(trimmed.to_string())
}

pub fn validate_remote_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Remote URL cannot be empty".into());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Remote URL cannot contain whitespace".into());
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|err| format!("Invalid remote URL `{trimmed}`: {err}"))?;
    if parsed.scheme() != "remote" {
        return Err(format!(
            "Remote URL must use `remote://` scheme, got `{}://`",
            parsed.scheme()
        ));
    }
    if parsed.host_str().map(str::trim).unwrap_or("").is_empty() {
        return Err("Remote URL must include a host".into());
    }
    Ok(trimmed.to_string())
}

pub fn format_remote_url(
    username: &str,
    password: Option<&str>,
    host: &str,
    port: Option<u16>,
    ftp_port: Option<u16>,
    ssh_port: Option<u16>,
    telnet_port: Option<u16>,
) -> Result<String, String> {
    let user = username.trim();
    let host = host.trim();
    if host.is_empty() {
        return Err("Remote host cannot be empty".into());
    }
    let mut url = url::Url::parse(&format!("remote://{host}"))
        .map_err(|err| format!("Invalid remote host `{host}`: {err}"))?;
    if !user.is_empty() {
        url.set_username(user)
            .map_err(|()| "Invalid username in remote URL".to_string())?;
    }
    if let Some(pass) = password.filter(|p| !p.is_empty()) {
        url.set_password(Some(pass))
            .map_err(|()| "Invalid password in remote URL".to_string())?;
    }
    if let Some(p) = port {
        url.set_port(Some(p))
            .map_err(|()| "Invalid port in remote URL".to_string())?;
    }
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(ftp) = ftp_port {
            pairs.append_pair("ftpPort", &ftp.to_string());
        }
        if let Some(ssh) = ssh_port {
            pairs.append_pair("sshPort", &ssh.to_string());
        }
        if let Some(telnet) = telnet_port {
            pairs.append_pair("telnetPort", &telnet.to_string());
        }
    }
    if url.query() == Some("") {
        url.set_query(None);
    }
    Ok(url.into())
}

pub fn mask_remote_url(raw: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(raw.trim()) else {
        return raw.trim().to_string();
    };
    if parsed.password().is_some() {
        let _ = parsed.set_password(Some("***"));
    }
    parsed.into()
}

fn clean_optional_repo(repo: Option<String>) -> Option<String> {
    repo.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

async fn repo_rows() -> Result<Vec<RepoEntry>, String> {
    let config = ConfiguredRepositories::load().await?;
    Ok(config
        .repo
        .into_iter()
        .map(|(alias, mirror)| RepoEntry {
            current: config.repo_use.as_ref() == Some(&alias),
            alias,
            url: mirror.url,
            healthy: None,
        })
        .collect())
}

async fn fetch_remotes() -> Result<Vec<RemoteDevice>, String> {
    device_config::list(&crate::config::load().await?)
}

async fn mirror_snapshot(
    state: &DesktopState,
    alias: &str,
    expected_url: &str,
) -> Result<ConfiguredRepo, String> {
    let _lock = state.config_lock.read().await;
    let config = ConfiguredRepositories::load().await?;
    let mirror = config.select(Some(alias))?;
    if mirror.url.trim_end_matches('/') != expected_url.trim_end_matches('/') {
        return Err("镜像源已变化，请刷新后重试".into());
    }
    Ok(mirror.clone())
}

async fn change_account<T>(
    state: &DesktopState,
    alias: &str,
    expected: &ConfiguredRepo,
    edit: impl FnOnce(&mut Value) -> Result<T, String>,
) -> Result<T, String> {
    let _lock = state.config_lock.write().await;
    crate::config::change(|doc| {
        let entry = doc["repo"].get(alias).ok_or("镜像源已删除")?;
        let mut stored: ConfiguredRepo =
            serde_json::from_value(entry.clone()).map_err(|_| "镜像源配置无效")?;
        stored.alias = Some(alias.into());
        if stored != *expected {
            return Err("镜像地址或账号已变化，请重新操作".into());
        }
        edit(doc)
    })
    .await
}

#[tauri::command]
pub fn app_info(app: tauri::AppHandle) -> AppInfo {
    let package = app.package_info();
    AppInfo {
        name: package.name.clone(),
        version: package.version.to_string(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    }
}

#[tauri::command]
pub fn echo_command(input: String) -> String {
    format!("echo: {}", input.trim())
}

#[tauri::command]
pub async fn list_repos(
    state: tauri::State<'_, DesktopState>,
    probe: Option<bool>,
) -> Result<Vec<RepoEntry>, String> {
    let mut rows = {
        let _lock = state.config_lock.read().await;
        repo_rows().await?
    };
    if probe != Some(false) {
        let mut checks = tokio::task::JoinSet::new();
        for (i, row) in rows.iter().enumerate() {
            let url = row.url.clone();
            checks.spawn(async move { (i, catalog::healthy(&url).await) });
        }
        while let Some(next) = checks.join_next().await {
            let (i, healthy) = next.map_err(|_| "镜像检查中断")?;
            rows[i].healthy = Some(healthy);
        }
    }
    Ok(rows)
}

#[tauri::command]
pub async fn upsert_repo(
    state: tauri::State<'_, DesktopState>,
    alias: String,
    url: String,
    previous: Option<RepoIdentity>,
) -> Result<Vec<RepoEntry>, String> {
    let alias = validate_repo_alias(&alias)?;
    let url = validate_http_url(&url)?;

    let _lock = state.config_lock.write().await;
    if let Some(previous) = previous {
        let previous = RepoIdentity {
            alias: validate_repo_alias(&previous.alias)?,
            url: validate_http_url(&previous.url)?,
        };
        let next = RepoIdentity { alias, url };
        edit_repo_in(&home_dir()?, &previous, &next).await?;
    } else {
        crate::config::change(|doc| {
            let repos = doc["repo"].as_object_mut().ok_or("镜像配置格式无效")?;
            if repos.contains_key(&alias) {
                return Err(format!("镜像源别名 {alias} 已存在"));
            }
            repos.insert(alias, serde_json::json!({"url":url}));
            Ok(())
        })
        .await?;
    }
    repo_rows().await
}

#[tauri::command]
pub async fn remove_repo(
    state: tauri::State<'_, DesktopState>,
    alias: String,
) -> Result<Vec<RepoEntry>, String> {
    let alias = validate_repo_alias(&alias)?;

    let _lock = state.config_lock.write().await;
    crate::config::change(|doc| {
        let current = doc["repo_use"] == alias;
        let repos = doc["repo"].as_object_mut().ok_or("镜像配置格式无效")?;
        if !repos.contains_key(&alias) {
            return Err(format!("未找到镜像源：{alias}"));
        }
        if repos.len() == 1 {
            return Err("至少保留一个镜像源".into());
        }
        repos.shift_remove(&alias);
        if current {
            doc["repo_use"] = serde_json::json!(repos.keys().next().ok_or("至少保留一个镜像源")?);
        }
        Ok(())
    })
    .await?;
    repo_rows().await
}

#[tauri::command]
pub async fn search_packages(
    state: tauri::State<'_, DesktopState>,
    repo: Option<String>,
    repo_url: Option<String>,
    keyword: String,
    page_num: u32,
    page_size: u32,
) -> Result<SearchResponse, String> {
    let repo = clean_optional_repo(repo);
    let config = {
        let _lock = state.config_lock.read().await;
        ConfiguredRepositories::load().await?
    };
    let mirror = config.select(repo.as_deref())?;
    if repo_url
        .as_deref()
        .is_some_and(|u| u.trim_end_matches('/') != mirror.url.trim_end_matches('/'))
    {
        return Err("镜像源已变化，请刷新后重试".into());
    }
    catalog::search(
        mirror,
        keyword.trim(),
        page_num.max(1),
        page_size.clamp(1, 100),
    )
    .await
}

#[tauri::command]
pub async fn get_package_info(
    state: tauri::State<'_, DesktopState>,
    repo: String,
    expected_url: String,
    package_spec: String,
) -> Result<Value, String> {
    let spec = metadata::Spec::parse(package_spec.trim())?;
    let _permit = state
        .catalog_checks
        .acquire()
        .await
        .map_err(|e| e.to_string())?;
    let mirror = mirror_snapshot(&state, &repo, &expected_url).await?;
    spec.info(&mirror).await
}

#[tauri::command]
pub async fn get_latest_installable_version(
    state: tauri::State<'_, DesktopState>,
    repo: String,
    expected_url: String,
    namespace: String,
    name: String,
) -> Result<Option<String>, String> {
    let _permit = state
        .catalog_checks
        .acquire()
        .await
        .map_err(|e| e.to_string())?;
    let mirror = mirror_snapshot(&state, &repo, &expected_url).await?;
    metadata::Spec::latest_installable(&namespace, &name, &mirror).await
}

impl PackageTarget {
    fn normalized(self) -> Result<Self, String> {
        let repo_alias = validate_repo_alias(&self.repo_alias)?;
        let spec = self.spec.trim();
        let version = metadata::Spec::parse(spec)?
            .version
            .ok_or("请选择精确版本")?;
        semver::Version::parse(version).map_err(|_| "请选择精确版本")?;
        Ok(Self {
            repo_alias,
            repo_url: validate_http_url(&self.repo_url)?,
            spec: spec.to_owned(),
        })
    }
}

impl ConfiguredRepositories {
    fn select(&self, alias: Option<&str>) -> Result<&ConfiguredRepo, String> {
        let alias = alias
            .or(self.repo_use.as_deref())
            .ok_or("未配置默认镜像源")?;
        self.repo.get(alias).ok_or_else(|| "未找到镜像源".into())
    }
    async fn load() -> Result<Self, String> {
        serde_json::from_value(crate::config::load().await?)
            .map_err(|_| "镜像源配置格式无效".into())
    }

    fn verify(&self, package: &PackageTarget) -> Result<(), String> {
        if self
            .repo
            .get(&package.repo_alias)
            .is_some_and(|repo| repo.url.trim().trim_end_matches('/') == package.repo_url)
        {
            return Ok(());
        }
        Err(format!(
            "镜像源 {} 的地址已变化，请刷新镜像源并重新选择制品",
            package.repo_alias
        ))
    }
}

#[tauri::command]
pub(crate) async fn download_package(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopState>,
    target: PackageTarget,
    on_approval: Channel<ApprovalEvent>,
) -> Result<PathBuf, String> {
    let target = target.normalized()?;
    let downloads = match app.path().download_dir() {
        Ok(directory) => directory,
        Err(_) => home_dir()?.join("Downloads"),
    };
    let repo = mirror_snapshot(&state, &target.repo_alias, &target.repo_url).await?;
    let cache = download::configured_cache().await?;
    let approval = Approval::new(Arc::clone(&state.approvals), on_approval);
    download::materialize(repo, &target.spec, &downloads, cache, Some(approval)).await
}

#[tauri::command]
pub(crate) fn answer_operation_approval(
    state: tauri::State<'_, DesktopState>,
    id: String,
    allow: bool,
    remember: Option<bool>,
    choice_index: Option<usize>,
) {
    if let Ok(id) = id.parse() {
        if let (true, Some(index)) = (allow, choice_index) {
            state.approvals.choose(id, index);
        } else {
            state
                .approvals
                .answer(id, allow, remember.unwrap_or_default());
        }
    }
}

async fn fetch_installability(
    state: &DesktopState,
    package: &PackageTarget,
) -> Result<Option<bool>, String> {
    let _permit = state
        .catalog_checks
        .acquire()
        .await
        .map_err(|err| err.to_string())?;
    let mirror = mirror_snapshot(state, &package.repo_alias, &package.repo_url).await?;
    let spec = metadata::Spec::parse(&package.spec)?;
    let pkg = spec.release(&mirror, false).await?;
    let capability =
        metadata::Capability::deserialize(spec.exact(&pkg)?).map_err(|_| "安装清单无效")?;
    Ok(capability.installable)
}

async fn lookup_installability(
    app: &tauri::AppHandle,
    packages: &[PackageTarget],
    on_checked: impl Fn(usize, Option<bool>),
) -> Vec<Option<bool>> {
    let mut pending = tokio::task::JoinSet::new();
    for (index, package) in packages.iter().cloned().enumerate() {
        let app = app.clone();
        pending.spawn(async move {
            let state = app.state::<DesktopState>();
            (index, fetch_installability(&state, &package).await)
        });
    }
    let mut result = vec![None; packages.len()];
    while let Some(checked) = pending.join_next().await {
        if let Ok((index, value)) = checked {
            let flag = value.ok().flatten();
            result[index] = flag;
            on_checked(index, flag);
        }
    }
    result
}

#[tauri::command]
pub async fn check_package_installability(
    app: tauri::AppHandle,
    packages: Vec<PackageTarget>,
    on_checked: tauri::ipc::Channel<(usize, Option<bool>)>,
) -> Result<Vec<Option<bool>>, String> {
    let packages = packages
        .into_iter()
        .map(PackageTarget::normalized)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lookup_installability(&app, &packages, |index, flag| {
        let _ = on_checked.send((index, flag));
    })
    .await)
}

#[tauri::command]
pub async fn get_account_status(
    state: tauri::State<'_, DesktopState>,
    repo: String,
    expected_url: String,
    approved_origin: Option<String>,
) -> Result<AccountStatus, String> {
    let mirror = mirror_snapshot(&state, &repo, &expected_url).await?;
    Ok(account::status(&mirror, approved_origin.as_deref()).await)
}

#[tauri::command]
pub async fn login_account(
    state: tauri::State<'_, DesktopState>,
    repo: String,
    expected_url: String,
    username: String,
    password: String,
    approved_origin: Option<String>,
) -> Result<AccountStatus, account::LoginError> {
    let user = username.trim();
    if user.is_empty() || password.is_empty() {
        return Err("用户名和密码不能为空".into());
    }
    let mirror = mirror_snapshot(&state, &repo, &expected_url).await?;
    let grant = account::login(&mirror, user, &password, approved_origin.as_deref()).await?;
    change_account(&state, &repo, &mirror, |doc| {
        grant.store(&mut doc["repo"][&repo]);
        Ok(())
    })
    .await?;
    let updated = mirror_snapshot(&state, &repo, &expected_url).await?;
    Ok(account::status(&updated, approved_origin.as_deref()).await)
}

#[tauri::command]
pub async fn save_repo_token(
    state: tauri::State<'_, DesktopState>,
    alias: String,
    expected_url: String,
    token: String,
) -> Result<AccountStatus, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("Token 不能为空".into());
    }
    catalog::cookie("armory_token", token)?;
    let mirror = mirror_snapshot(&state, &alias, &expected_url).await?;
    change_account(&state, &alias, &mirror, |doc| {
        crate::config::set_manual_token(doc, &alias, token)
    })
    .await?;
    let updated = mirror_snapshot(&state, &alias, &expected_url).await?;
    Ok(account::status(&updated, None).await)
}

#[tauri::command]
pub async fn logout_account(
    state: tauri::State<'_, DesktopState>,
    repo: String,
    expected_url: String,
) -> Result<AccountStatus, String> {
    let mirror = mirror_snapshot(&state, &repo, &expected_url).await?;
    change_account(&state, &repo, &mirror, |doc| {
        crate::config::forget_credentials(doc, Some(&repo))
    })
    .await?;
    Ok(AccountStatus::logged_out())
}

#[tauri::command]
pub async fn list_remotes(
    state: tauri::State<'_, DesktopState>,
) -> Result<Vec<RemoteDevice>, String> {
    let _lock = state.config_lock.read().await;
    fetch_remotes().await
}

#[tauri::command]
pub async fn upsert_remote(
    state: tauri::State<'_, DesktopState>,
    alias: String,
    url: String,
    preserve_password: bool,
) -> Result<Vec<RemoteDevice>, String> {
    let alias = validate_alias(&alias, "Remote")?;
    let url = validate_remote_url(&url)?;

    let _lock = state.config_lock.write().await;
    crate::config::change(|doc| device_config::set(doc, &alias, &url, preserve_password)).await?;
    fetch_remotes().await
}

#[tauri::command]
pub async fn remove_remote(
    state: tauri::State<'_, DesktopState>,
    alias: String,
) -> Result<Vec<RemoteDevice>, String> {
    let alias = validate_alias(&alias, "Remote")?;

    let _lock = state.config_lock.write().await;
    crate::config::change(|doc| device_config::remove(doc, &alias)).await?;
    fetch_remotes().await
}

#[tauri::command]
pub async fn clear_remote_cache(
    state: tauri::State<'_, DesktopState>,
    alias: String,
) -> Result<Vec<RemoteDevice>, String> {
    let alias = validate_alias(&alias, "Remote")?;

    let _lock = state.config_lock.write().await;
    crate::config::change(|doc| device_config::clear(doc, &alias)).await?;
    fetch_remotes().await
}

fn dedupe_non_empty(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, DesktopState>) -> Result<Value, String> {
    let _lock = state.config_lock.read().await;
    crate::config::public_settings(&crate::config::load().await?)
}

#[tauri::command]
pub(crate) async fn revoke_http_redirect_grant(
    grant: crate::config::HttpRedirectGrant,
) -> Result<Value, String> {
    crate::config::revoke_http_redirect_grant_at(&crate::config::config_path()?, &grant).await
}

#[tauri::command]
pub async fn set_settings(
    state: tauri::State<'_, DesktopState>,
    pairs: Vec<(String, String)>,
) -> Result<(), String> {
    let _lock = state.config_lock.write().await;
    crate::config::change(|doc| crate::config::update_settings(doc, &pairs)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keeps_an_unreleased_package_without_breaking_page_two() {
        let page: SearchResponse = serde_json::from_value(serde_json::json!({"count":465,"pageNum":2,"pageSize":16,
            "packages":[{"namespace":"qa","name":"license13","version":null,"description":"","labels":["test"],"userName":null,"publishedTime":null}]
        })).expect("decode the second page");
        let wire = serde_json::to_value(page).expect("encode the bridge response");
        assert_eq!(wire["pageNum"], 2);
        assert_eq!(wire["count"], 465);
        assert_eq!(wire["packages"][0]["name"], "license13");
        assert!(wire["packages"][0]["version"].is_null());
    }

    #[test]
    fn validates_and_masks_remote_urls() {
        let valid = "remote://root:s3cr3t@198.51.100.10:22?ftpPort=21&sshPort=22&telnetPort=23";
        assert_eq!(validate_remote_url(valid).unwrap(), valid);
        assert_eq!(
            mask_remote_url(valid),
            "remote://root:***@198.51.100.10:22?ftpPort=21&sshPort=22&telnetPort=23"
        );

        let no_pass = "remote://root@198.51.100.10";
        assert_eq!(mask_remote_url(no_pass), no_pass);

        assert!(validate_remote_url("http://198.51.100.10").is_err());
        assert!(validate_remote_url("remote://").is_err());

        let formatted = format_remote_url(
            "root",
            Some("pass123"),
            "198.51.100.11",
            None,
            Some(21),
            Some(22),
            Some(23),
        )
        .unwrap();
        assert_eq!(
            formatted,
            "remote://root:pass123@198.51.100.11?ftpPort=21&sshPort=22&telnetPort=23"
        );
        assert_eq!(
            mask_remote_url(&formatted),
            "remote://root:***@198.51.100.11?ftpPort=21&sshPort=22&telnetPort=23"
        );
    }

    #[test]
    fn editing_remote_keeps_the_saved_password_without_reverting_the_endpoint() {
        let mut config =
            serde_json::json!({"remote":{"lab":"remote://operator:original%40pass@127.0.0.1"}});
        let next = "remote://operator@127.0.0.2?telnetPort=2323";
        device_config::set(&mut config, "lab", next, true).unwrap();
        assert_eq!(
            config["remote"]["lab"]["url"],
            "remote://operator:original%40pass@127.0.0.2?telnetPort=2323"
        );
        assert!(device_config::set(&mut config, "removed", next, true).is_err());
        let mut config = serde_json::json!({"remote":{"default":"","lab":{"url":"remote://admin:secret@localhost"}}});
        device_config::set(&mut config, "lab", next, true).unwrap();
        assert_eq!(
            config["remote"]["lab"]["url"],
            "remote://operator:secret@127.0.0.2?telnetPort=2323"
        );
    }

    #[test]
    fn matches_binutils_by_namespace_and_version_from_the_device_inventory() {
        let packages: Vec<InstalledPackage> = serde_json::from_str(
            r#"[{"namespace":"cloudnative","name":"binutils","version":"1.0.9","installedAt":null},
                {"namespace":"sylixos","name":"binutils","version":"1.0.16","installedAt":null}]"#,
        )
        .unwrap();
        let installed = installed_specs(&packages);
        assert!(installed.contains("@sylixos/binutils@1.0.16"));
        assert!(!installed.contains("@sylixos/binutils@1.0.9"));
        assert!(!installed.contains("@cloudnative/binutils@1.0.16"));
    }

    #[test]
    fn rejects_a_selected_package_when_its_mirror_alias_points_elsewhere() {
        let config: ConfiguredRepositories =
            serde_json::from_str(r#"{"repo":{"mirror":{"url":"https://new.example.test/"}}}"#)
                .expect("decode configured repositories");
        let mut target = PackageTarget {
            repo_alias: "mirror".into(),
            repo_url: "https://old.example.test".into(),
            spec: "@demo/pkg@1.0.0".into(),
        };
        assert!(config.verify(&target).is_err());
        target.repo_url = "https://new.example.test".into();
        assert!(config.verify(&target).is_ok());
    }

    #[test]
    fn package_manifest_reads_installability_with_javascript_boolean_semantics() {
        for (value, expected) in [
            (serde_json::json!({"installable":true}), Some(true)),
            (serde_json::json!({"installable":false}), Some(false)),
            (serde_json::json!({"name":"old"}), None),
            (serde_json::json!({"installable":null}), Some(false)),
            (serde_json::json!({"installable":"yes"}), Some(true)),
            (serde_json::json!({"installable":""}), Some(false)),
            (serde_json::json!({"installable":0}), Some(false)),
            (serde_json::json!({"installable":[]}), Some(true)),
        ] {
            let cap: metadata::Capability = serde_json::from_value(value).unwrap();
            assert_eq!(cap.installable, expected);
        }
    }

    #[test]
    fn settings_ipc_never_returns_repository_or_device_credentials() {
        let config = serde_json::json!({"repo_use":"team","lang":"en","repo":{"team":{"token":"private"}},"remote":{"board":"secret"},"other":"private"});
        assert_eq!(
            crate::config::public_settings(&config).unwrap(),
            serde_json::json!({"config":{"repo_use":"team","lang":"en","httpRedirectGrants":[]}})
        );
        assert!(
            !crate::config::public_settings(&Value::String("private".into()))
                .unwrap_err()
                .contains("private")
        );
    }

    #[tokio::test]
    async fn empty_home_lists_the_default_mirror_and_has_no_gateway_identity() {
        let home = tempfile::tempdir().unwrap();
        let config = crate::config::read_at(&crate::config::config_file_path(home.path()))
            .await
            .unwrap();
        let mirrors: ConfiguredRepositories = serde_json::from_value(config).unwrap();
        let default = mirrors.select(None).unwrap();
        assert_eq!(default.url, "https://armory.acoinfo.com");
        let identity = account::status(default, None).await;
        assert!(!identity.logged_in && !identity.checked && identity.username.is_none());
    }
}
