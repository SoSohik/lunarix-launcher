pub mod auth;
pub mod catalog;
mod commands;
pub mod config;
pub mod downloader;
pub mod launcher;
pub mod local_configs;
pub mod profile;
pub mod social;
mod utilities;

use auth::{AccountView, AuthManager, SignupResult};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex,
    },
};
use tauri::{Emitter, Manager, State};

struct AppState {
    client: reqwest::Client,
    auth: AuthManager,
    social: Arc<social::Social>,
    catalog: catalog::Catalog,
    settings: Mutex<config::Settings>,
    data_dir: PathBuf,
    operation: AtomicU8,
    cancelled: Arc<AtomicBool>,
    game: Mutex<Option<launcher::StopGame>>,
}

/// The Rust boundary, not button state, serializes protected side effects.
struct Operation<'a>(&'a AtomicU8);

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::SeqCst);
    }
}

impl AppState {
    fn begin(&self, kind: u8) -> Result<Operation<'_>, String> {
        self.operation
            .compare_exchange(0, kind, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "Інша операція вже виконується. Дочекайтеся її завершення.".to_string())?;
        self.cancelled.store(false, Ordering::SeqCst);
        Ok(Operation(&self.operation))
    }

    fn settings(&self) -> Result<config::Settings, String> {
        self.settings
            .lock()
            .map(|s| s.clone())
            .map_err(|_| "Не вдалося прочитати налаштування".into())
    }

    fn set_username(&self, username: &str) {
        if let Ok(mut settings) = self.settings.lock() {
            settings.username = username.into();
            // Login must not fail only because imported old settings need user correction.
            let _ = config::save(&self.data_dir, &settings);
        }
    }
}

fn error(error: anyhow::Error) -> String {
    // Auth hides server bodies; do not use debug formatting (may contain request secrets).
    error.to_string()
}

#[tauri::command]
async fn login(
    state: State<'_, AppState>,
    email: String,
    password: String,
    remember: bool,
) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    let account = state
        .auth
        .login(email, password, remember)
        .await
        .map_err(error)?;
    state.set_username(&account.username);
    Ok(account)
}

#[tauri::command]
async fn signup(
    state: State<'_, AppState>,
    email: String,
    password: String,
    username: String,
) -> Result<SignupResult, String> {
    let _op = state.begin(3)?;
    let result = state
        .auth
        .signup(email, password, username)
        .await
        .map_err(error)?;
    if let Some(account) = &result.account {
        state.set_username(&account.username);
    }
    Ok(result)
}

#[tauri::command]
async fn verify_signup(
    state: State<'_, AppState>,
    email: String,
    code: String,
    remember: bool,
) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    let account = state
        .auth
        .verify_signup(email, code, remember)
        .await
        .map_err(error)?;
    state.set_username(&account.username);
    Ok(account)
}

#[tauri::command]
async fn resend_signup(state: State<'_, AppState>, email: String) -> Result<(), String> {
    state.auth.resend_signup(email).await.map_err(error)
}

#[tauri::command]
async fn verify_totp(state: State<'_, AppState>, code: String) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    state.auth.verify_totp(code).await.map_err(error)
}

#[tauri::command]
async fn enroll_totp(state: State<'_, AppState>) -> Result<auth::TotpEnrollment, String> {
    state.auth.enroll_totp().await.map_err(error)
}

#[tauri::command]
async fn confirm_totp(
    state: State<'_, AppState>,
    factor_id: String,
    code: String,
) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    state
        .auth
        .confirm_totp(factor_id, code)
        .await
        .map_err(error)
}

#[tauri::command]
async fn disable_totp(state: State<'_, AppState>) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    state.auth.disable_totp().await.map_err(error)
}

#[tauri::command]
async fn send_email_code(state: State<'_, AppState>) -> Result<(), String> {
    state.auth.send_email_code().await.map_err(error)
}

#[tauri::command]
async fn verify_email_code(
    state: State<'_, AppState>,
    code: String,
    enable: bool,
) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    state
        .auth
        .verify_email_code(code, enable)
        .await
        .map_err(error)
}

#[tauri::command]
async fn disable_email_code(state: State<'_, AppState>) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    state.auth.disable_email_code().await.map_err(error)
}

#[tauri::command]
async fn recover(state: State<'_, AppState>, email: String) -> Result<(), String> {
    let _op = state.begin(3)?;
    state.auth.recover(email).await.map_err(error)
}

#[tauri::command]
async fn restore_session(state: State<'_, AppState>) -> Result<Option<AccountView>, String> {
    let _op = state.begin(3)?;
    let account = state.auth.restore().await.map_err(error)?;
    if let Some(account) = &account {
        state.set_username(&account.username);
    }
    Ok(account)
}

#[tauri::command]
async fn refresh_session(state: State<'_, AppState>) -> Result<AccountView, String> {
    let _op = state.begin(3)?;
    let account = state.auth.refresh().await.map_err(error)?;
    state.set_username(&account.username);
    Ok(account)
}

#[tauri::command]
async fn my_subscription(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let _op = state.begin(3)?;
    state.auth.my_subscription().await.map_err(error)
}

#[tauri::command]
async fn logout(state: State<'_, AppState>) -> Result<(), String> {
    let _op = state.begin(3)?;
    state.auth.logout().await.map_err(error)
}

#[tauri::command]
async fn fetch_manifest(state: State<'_, AppState>) -> Result<downloader::Manifest, String> {
    downloader::fetch_manifest(&state.client)
        .await
        .map_err(error)
}

#[tauri::command]
async fn install_client(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<downloader::InstallResult, String> {
    let _op = state.begin(1)?;
    state.auth.require_active().await.map_err(error)?;
    let settings = state.settings()?;
    config::validate(&settings).map_err(error)?;
    let report = Arc::new(move |progress: downloader::Progress| {
        let _ = app.emit("launcher-progress", progress);
    });
    let result = downloader::install(
        &state.client,
        std::path::Path::new(&settings.game_dir),
        state.cancelled.clone(),
        report,
    )
    .await
    .map_err(install_error)?;
    config::atomic_write(
        &std::path::Path::new(&settings.game_dir).join(".lunarix-install.json"),
        &serde_json::to_vec(
            &serde_json::json!({"schema":"lunarix-install-v1", "version":result.version}),
        )
        .map_err(|_| "Не вдалося зберегти стан встановлення")?,
    )
    .map_err(|err| {
        format!(
            "Не вдалося записати стан встановлення: {}",
            install_error(err)
        )
    })?;
    Ok(result)
}

fn install_error(err: anyhow::Error) -> String {
    // Keep the full cause chain: "Installing mods/x.jar: HTTP status 404" tells
    // which file failed, unlike a bare "error sending request".
    format!("{err:#}")
}

#[derive(Clone, Serialize)]
struct GameState {
    running: bool,
}

#[tauri::command]
async fn launch_game(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let _op = state.begin(2)?;
    state.auth.require_active().await.map_err(error)?;
    let mut settings = state.settings()?;
    let requested_ram = settings.ram_gb;
    settings.ram_gb = config::safe_ram_gb(requested_ram, config::physical_memory_bytes());
    if requested_ram != settings.ram_gb {
        let _ = app.emit(
            "launcher-log",
            format!(
                "[!] Для безпечного запуску RAM зменшено з {requested_ram} до {} ГБ",
                settings.ram_gb
            ),
        );
    }
    config::validate(&settings).map_err(error)?;
    if let Err(err) = profile::export(&state.data_dir, &settings) {
        let _ = app.emit(
            "launcher-log",
            format!("[!] Профіль не експортовано для гри: {err}"),
        );
    }
    // Cosmetics equipped on the website → game's cosmetics.json (never blocks launch).
    if let Ok(nick) = state.auth.signed_in_username().await {
        match state.social.cosmetic_loadout(&nick).await {
            Ok(Some(loadout)) => match profile::write_cosmetics(&settings, &loadout) {
                Ok(_) => {
                    let _ = app.emit(
                        "launcher-log",
                        "[*] Косметику з сайту застосовано".to_string(),
                    );
                }
                Err(err) => {
                    let _ = app.emit("launcher-log", format!("[!] Косметику не записано: {err}"));
                }
            },
            Ok(None) => {}
            Err(err) => {
                let _ = app.emit(
                    "launcher-log",
                    format!("[!] Косметику з сайту не отримано: {err}"),
                );
            }
        }
    }
    let logs = app.clone();
    let log = Arc::new(move |line: String| {
        let _ = logs.emit("launcher-log", line);
    });
    let presence = commands::start_presence(&state, state.auth.signed_in_username().await.ok());
    let result = launcher::launch(settings, log, state.cancelled.clone(), |stop| {
        let running = stop.is_some();
        if let Ok(mut game) = state.game.lock() {
            *game = stop;
            let _ = app.emit("game-state", GameState { running });
        }
    })
    .await
    .map_err(error);
    if let Some(flag) = presence {
        flag.store(false, Ordering::Release);
    }
    result
}

#[tauri::command]
async fn stop_game(state: State<'_, AppState>) -> Result<(), String> {
    let stop = state.game.lock().ok().and_then(|game| game.clone());
    let Some(stop) = stop else { return Ok(()) };
    let (reply, result) = tokio::sync::oneshot::channel();
    match stop.try_send(reply) {
        Ok(()) => result.await.unwrap_or(Ok(())), // Game exited while the request was queued.
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => Ok(()),
        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
            Err("Запит на закриття вже надіслано".into())
        }
    }
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> Result<config::Settings, String> {
    state.settings()
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, settings: config::Settings) -> Result<(), String> {
    let _op = state.begin(3)?;
    config::save(&state.data_dir, &settings).map_err(error)?;
    *state
        .settings
        .lock()
        .map_err(|_| "Не вдалося зберегти налаштування")? = settings;
    Ok(())
}

#[tauri::command]
fn cancel(state: State<'_, AppState>) -> Result<(), String> {
    if !matches!(state.operation.load(Ordering::SeqCst), 1 | 4) {
        return Err("Немає встановлення для скасування".into());
    }
    state.cancelled.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
fn detect_java() -> String {
    launcher::detect_java()
}

#[tauri::command]
async fn check_java(java_path: String) -> Result<String, String> {
    launcher::check_java(&java_path).await.map_err(error)
}

#[derive(Serialize)]
struct ClientStatus {
    installed: bool,
    version: Option<String>,
}

#[tauri::command]
fn client_status(state: State<'_, AppState>) -> Result<ClientStatus, String> {
    Ok(installed_status(&PathBuf::from(state.settings()?.game_dir)))
}

fn installed_status(game: &std::path::Path) -> ClientStatus {
    let versions = game.join("versions");
    let mut installed = Vec::new();
    if let Ok(entries) = std::fs::read_dir(versions) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("Lunarix")
                && entry
                    .path()
                    .join(format!("{name}.json"))
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() > 0)
                && entry
                    .path()
                    .join(format!("{name}.jar"))
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() > 0)
            {
                installed.push(name);
            }
        }
    }
    installed.sort();
    let has_mod = std::fs::read_dir(game.join("mods")).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with("lunarix")
                && name.ends_with(".jar")
                && entry.metadata().is_ok_and(|m| m.len() > 0)
        })
    });
    let folder = installed.pop();
    let complete = folder.is_some() && has_mod;
    let recorded = std::fs::read(game.join(".lunarix-install.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            value
                .get("version")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    let version = if complete { recorded.or(folder) } else { None };
    ClientStatus {
        installed: complete,
        version,
    }
}

#[tauri::command]
async fn open_game_folder(state: State<'_, AppState>) -> Result<(), String> {
    let settings = state.settings()?;
    config::validate(&settings).map_err(error)?;
    let path = PathBuf::from(settings.game_dir);
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|_| "Не вдалося створити папку гри")?;
    utilities::open_path(&path)
}

/// Python `cleanup_launcher_update_leftovers`: after a self-update (from the
/// Python 2.2.x updater or from 2.3) remove `*.exe.old` / `*.exe.new` beside
/// the running exe. The UI calls this only after it has loaded, so if the new
/// exe cannot show its window (e.g. no WebView2) the old exe stays as rollback.
#[tauri::command]
fn cleanup_update_leftovers() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent().map(std::path::Path::to_path_buf) else {
        return;
    };
    let mut targets = vec![exe.with_extension("exe.old"), exe.with_extension("exe.new")];
    for name in [
        "Lunarix Launcher.exe.old",
        "Lunarix Launcher.exe.new",
        "_lunarix_updater.bat",
    ] {
        targets.push(dir.join(name));
    }
    std::thread::spawn(move || {
        for _ in 0..10 {
            targets.retain(|path| path.exists() && std::fs::remove_file(path).is_err());
            if targets.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    });
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = config::data_dir()?;
            let settings = config::load(&data_dir)?;
            app.manage(AppState {
                client: reqwest::Client::builder()
                    .user_agent(concat!("LunarixLauncher/", env!("CARGO_PKG_VERSION")))
                    .connect_timeout(std::time::Duration::from_secs(20))
                    .timeout(std::time::Duration::from_secs(300))
                    .build()?,
                auth: AuthManager::new(data_dir.join("auth_session.json")),
                social: Arc::new(social::Social::new()),
                catalog: catalog::Catalog::new(data_dir.join("cache")),
                settings: Mutex::new(settings),
                data_dir,
                operation: AtomicU8::new(0),
                cancelled: Arc::new(AtomicBool::new(false)),
                game: Mutex::new(None),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            login,
            signup,
            verify_signup,
            resend_signup,
            verify_totp,
            enroll_totp,
            confirm_totp,
            disable_totp,
            send_email_code,
            verify_email_code,
            disable_email_code,
            recover,
            restore_session,
            refresh_session,
            my_subscription,
            logout,
            fetch_manifest,
            install_client,
            launch_game,
            stop_game,
            get_settings,
            save_settings,
            cancel,
            detect_java,
            check_java,
            client_status,
            open_game_folder,
            utilities::default_paths,
            utilities::download_standalone,
            utilities::open_content_folder,
            utilities::pick_path,
            commands::get_profile,
            commands::save_profile,
            commands::set_avatar,
            commands::clear_avatar,
            commands::alts_list,
            commands::alts_add,
            commands::alts_remove,
            commands::alts_select,
            commands::skin_head,
            commands::catalog_image,
            commands::chat_messages,
            commands::chat_send,
            commands::cloud_configs,
            commands::cloud_config_by_code,
            commands::cloud_config_install,
            commands::cloud_config_export,
            commands::cloud_config_publish,
            commands::local_configs_list,
            commands::local_config_create,
            commands::local_config_rename,
            commands::local_config_delete,
            commands::local_config_read,
            commands::local_config_write,
            commands::open_client_config_folder,
            commands::friends_data,
            commands::friend_request_send,
            commands::friend_request_accept,
            commands::friend_request_delete,
            commands::friend_remove,
            commands::local_friend_add,
            commands::local_friend_remove,
            commands::auto_friend_sync_get,
            commands::auto_friend_sync_set,
            commands::catalog_sources,
            commands::catalog_search,
            commands::installed_content,
            commands::catalog_install,
            commands::community_packs,
            commands::community_pack_install,
            commands::community_pack_publish,
            commands::launcher_update_check,
            commands::launcher_update_apply,
            commands::client_update_check,
            commands::open_site,
            commands::clear_data,
            cleanup_update_leftovers
        ])
        .run(tauri::generate_context!())
        .expect("Не вдалося запустити Lunarix Launcher");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_install_is_not_ready_and_completed_tag_is_preserved() {
        let dir = std::env::temp_dir().join(format!("lunarix-status-{}", uuid::Uuid::new_v4()));
        let version = "Lunarix Client 1.21.11";
        let folder = dir.join("versions").join(version);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{version}.json")), b"{}").unwrap();
        std::fs::write(folder.join(format!("{version}.jar")), b"PKfixture").unwrap();
        assert!(!installed_status(&dir).installed);
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods/Lunarix-Client-fixture.jar"), b"PKfixture").unwrap();
        assert!(installed_status(&dir).installed);
        assert_eq!(installed_status(&dir).version.as_deref(), Some(version));
        config::atomic_write(
            &dir.join(".lunarix-install.json"),
            br#"{"schema":"lunarix-install-v1","version":"fixture-v3"}"#,
        )
        .unwrap();
        assert_eq!(
            installed_status(&dir).version.as_deref(),
            Some("fixture-v3")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn protected_operations_are_exclusive_and_release_after_error() {
        let operation = AtomicU8::new(0);
        assert_eq!(
            operation.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst),
            Ok(0)
        );
        {
            let _guard = Operation(&operation);
            assert!(operation
                .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
                .is_err());
        }
        assert_eq!(operation.load(Ordering::SeqCst), 0);
    }
}
