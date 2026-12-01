use std::sync::Arc;
use tokio::sync::{RwLock, Semaphore};

pub struct DesktopState {
    pub config_lock: RwLock<()>,
    pub catalog_checks: Semaphore,
    pub(crate) approvals: Arc<approval::PendingApprovals>,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            config_lock: RwLock::default(),
            catalog_checks: Semaphore::new(4),
            approvals: Arc::default(),
        }
    }
}

mod approval;
pub mod commands;
mod config;
mod reachability;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(DesktopState::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::echo_command,
            commands::list_repos,
            commands::upsert_repo,
            commands::remove_repo,
            commands::search_packages,
            commands::get_package_info,
            commands::get_latest_installable_version,
            commands::download_package,
            commands::answer_operation_approval,
            commands::check_package_installability,
            commands::get_account_status,
            commands::login_account,
            commands::save_repo_token,
            commands::logout_account,
            commands::list_remotes,
            commands::list_installed_packages,
            commands::uninstall_package,
            commands::uninstall_package_selection,
            reachability::probe_telnet_port,
            commands::upsert_remote,
            commands::remove_remote,
            commands::clear_remote_cache,
            commands::deployment::install_packages,
            commands::deployment::check_install,
            commands::get_settings,
            commands::revoke_http_redirect_grant,
            commands::set_settings,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
