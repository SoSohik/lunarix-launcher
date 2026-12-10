//! Tauri commands for the surfaces ported from the Python launcher: profile,
//! alts, chat, cloud/local configs, friends, mods, resource packs, updates and
//! data reset. Rules kept from v3: protected install/launch paths still go
//! through `AuthManager::require_active`; community writes use the nickname of
//! the signed-in session; filesystem paths are never taken from the UI.
use crate::{
    catalog::{self, Kind},
    config, downloader, error, local_configs, profile,
    social::{self, CloudConfig, CommunityPack, FriendsData},
    AppState,
};
use anyhow::anyhow;
use serde::Serialize;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{Emitter, State};

type Res<T> = Result<T, String>;

async fn me(state: &AppState) -> Res<String> {
    state.auth.signed_in_username().await.map_err(error)
}

fn game_dir(state: &AppState) -> Res<PathBuf> {
    let settings = state.settings()?;
    config::validate(&settings).map_err(error)?;
    Ok(PathBuf::from(settings.game_dir))
}

fn store_settings(state: &AppState, settings: config::Settings) -> Res<()> {
    config::save(&state.data_dir, &settings).map_err(error)?;
    *state
        .settings
        .lock()
        .map_err(|_| "Не вдалося зберегти налаштування")? = settings;
    Ok(())
}

// ── Profile & alts ───────────────────────────────────────────────────────────

#[derive(Serialize)]
pub(crate) struct ProfileView {
    display_name: String,
    username: String,
    account: Option<String>,
    avatar: Option<String>,
    share_cosmetics: bool,
    see_other_cosmetics: bool,
}

#[tauri::command]
pub(crate) async fn get_profile(state: State<'_, AppState>) -> Res<ProfileView> {
    let settings = state.settings()?;
    Ok(ProfileView {
        display_name: profile::display_name(&settings),
        username: settings.username.clone(),
        account: state.auth.signed_in_username().await.ok(),
        avatar: profile::avatar_data_url(&state.data_dir, &settings),
        share_cosmetics: settings.share_cosmetics,
        see_other_cosmetics: settings.see_other_cosmetics,
    })
}

#[tauri::command]
pub(crate) fn save_profile(
    state: State<'_, AppState>,
    display_name: String,
    share_cosmetics: bool,
    see_other_cosmetics: bool,
) -> Res<()> {
    let _op = state.begin(3)?;
    let mut settings = state.settings()?;
    settings.display_name = display_name.trim().into();
    settings.share_cosmetics = share_cosmetics;
    settings.see_other_cosmetics = see_other_cosmetics;
    store_settings(&state, settings.clone())?;
    profile::export(&state.data_dir, &settings).map_err(error)?;
    Ok(())
}

#[tauri::command]
pub(crate) fn set_avatar(state: State<'_, AppState>, png: String) -> Res<String> {
    let _op = state.begin(3)?;
    profile::store_avatar(&state.data_dir, &png).map_err(error)?;
    let mut settings = state.settings()?;
    settings.avatar_path = profile::AVATAR_RELATIVE.into();
    store_settings(&state, settings.clone())?;
    profile::avatar_data_url(&state.data_dir, &settings).ok_or_else(|| "Аватар не збережено".into())
}

#[tauri::command]
pub(crate) fn clear_avatar(state: State<'_, AppState>) -> Res<()> {
    let _op = state.begin(3)?;
    profile::clear_avatar(&state.data_dir);
    let mut settings = state.settings()?;
    settings.avatar_path.clear();
    store_settings(&state, settings)
}

#[tauri::command]
pub(crate) fn alts_list(state: State<'_, AppState>) -> Res<profile::Alts> {
    Ok(profile::list_alts(
        &state.data_dir,
        &state.settings()?.username,
    ))
}

#[tauri::command]
pub(crate) fn alts_add(state: State<'_, AppState>, name: String) -> Res<profile::Alts> {
    profile::add_alt(&state.data_dir, &state.settings()?.username, &name).map_err(error)
}

#[tauri::command]
pub(crate) fn alts_remove(state: State<'_, AppState>, name: String) -> Res<profile::Alts> {
    profile::remove_alt(&state.data_dir, &state.settings()?.username, &name).map_err(error)
}

#[tauri::command]
pub(crate) fn alts_select(state: State<'_, AppState>, name: String) -> Res<profile::Alts> {
    let _op = state.begin(3)?;
    let current = state.settings()?.username;
    let list = profile::list_alts(&state.data_dir, &current);
    if !list.alts.contains(&name) {
        return Err("Акаунт не знайдено в альт менеджері".into());
    }
    let mut settings = state.settings()?;
    settings.username = name.clone();
    store_settings(&state, settings)?;
    profile::save_alts(&state.data_dir, &list.alts).map_err(error)?;
    Ok(profile::list_alts(&state.data_dir, &name))
}

#[tauri::command]
pub(crate) async fn skin_head(state: State<'_, AppState>, username: String) -> Res<Option<String>> {
    Ok(state.catalog.skin_head(&username, 64).await.ok())
}

#[tauri::command]
pub(crate) async fn catalog_image(state: State<'_, AppState>, url: String) -> Res<Option<String>> {
    Ok(state.catalog.image(&url).await.ok())
}

// ── Chat ─────────────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub(crate) struct ChatView {
    me: String,
    messages: Vec<social::ChatMessage>,
}

#[tauri::command]
pub(crate) async fn chat_messages(state: State<'_, AppState>) -> Res<ChatView> {
    let me = me(&state).await?;
    let messages = state.social.chat(50).await.map_err(error)?;
    Ok(ChatView { me, messages })
}

#[tauri::command]
pub(crate) async fn chat_send(state: State<'_, AppState>, message: String) -> Res<()> {
    let me = me(&state).await?;
    state.social.send_chat(&me, &message).await.map_err(error)
}

// ── Cloud configs ────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub(crate) struct CloudView {
    me: String,
    configs: Vec<CloudConfig>,
}

#[tauri::command]
pub(crate) async fn cloud_configs(state: State<'_, AppState>) -> Res<CloudView> {
    let me = me(&state).await?;
    Ok(CloudView {
        me,
        configs: state.social.list_configs().await.map_err(error)?,
    })
}

#[tauri::command]
pub(crate) async fn cloud_config_by_code(
    state: State<'_, AppState>,
    code: String,
) -> Res<CloudConfig> {
    me(&state).await?;
    state.social.config_by_code(&code).await.map_err(error)
}

#[tauri::command]
pub(crate) async fn cloud_config_install(
    state: State<'_, AppState>,
    id: String,
    name: String,
    content: Value,
    downloads: i64,
) -> Res<String> {
    me(&state).await?;
    let game = state.settings().ok().map(|s| PathBuf::from(s.game_dir));
    let content = social::sanitize(content);
    let target = local_configs::install_cloud(
        &local_configs::config_dir(),
        game.as_deref(),
        &name,
        &content,
    )
    .map_err(error)?;
    state.social.bump_downloads(&id, downloads).await;
    Ok(target.to_string_lossy().into_owned())
}

#[tauri::command]
pub(crate) async fn cloud_config_export(name: String, content: Value) -> Res<Option<String>> {
    if !content.is_object() {
        return Err("Конфіг має бути JSON-обʼєктом".into());
    }
    let file = format!("{}.json", local_configs::clean_cloud_name(&name));
    let Some(path) = crate::utilities::save_dialog(&file).await? else {
        return Ok(None);
    };
    let bytes = serde_json::to_vec_pretty(&social::sanitize(content)).map_err(|e| e.to_string())?;
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|_| "Не вдалося зберегти файл")?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Publish one of the local client configs (Python picked a file in that dir).
#[tauri::command]
pub(crate) async fn cloud_config_publish(
    state: State<'_, AppState>,
    name: String,
    description: String,
) -> Res<String> {
    let me = me(&state).await?;
    let content = local_configs::read(&local_configs::config_dir(), &name).map_err(error)?;
    let description = if description.trim().is_empty() {
        "Published from Lunarix Launcher".to_string()
    } else {
        description
    };
    state
        .social
        .publish_config(&name, &me, content, &description)
        .await
        .map_err(error)
}

// ── Local configs ────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub(crate) struct LocalView {
    dir: String,
    configs: Vec<local_configs::LocalConfig>,
}

#[tauri::command]
pub(crate) fn local_configs_list() -> LocalView {
    let dir = local_configs::config_dir();
    LocalView {
        configs: local_configs::list(&dir),
        dir: dir.to_string_lossy().into_owned(),
    }
}

#[tauri::command]
pub(crate) fn local_config_create(name: String) -> Res<String> {
    local_configs::create(&local_configs::config_dir(), &name).map_err(error)
}

#[tauri::command]
pub(crate) fn local_config_rename(old: String, new: String) -> Res<String> {
    local_configs::rename(&local_configs::config_dir(), &old, &new).map_err(error)
}

#[tauri::command]
pub(crate) fn local_config_delete(name: String) -> Res<()> {
    local_configs::delete(&local_configs::config_dir(), &name).map_err(error)
}

#[tauri::command]
pub(crate) fn local_config_read(name: String) -> Res<Value> {
    local_configs::read(&local_configs::config_dir(), &name).map_err(error)
}

#[tauri::command]
pub(crate) fn local_config_write(name: String, data: Value) -> Res<()> {
    local_configs::write(&local_configs::config_dir(), &name, &data).map_err(error)
}

#[tauri::command]
pub(crate) async fn open_client_config_folder() -> Res<()> {
    let dir = local_configs::config_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|_| "Не вдалося створити папку конфігів")?;
    crate::utilities::open_path(&dir)
}

// ── Friends ──────────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub(crate) struct FriendsView {
    #[serde(flatten)]
    cloud: FriendsData,
    local: Vec<String>,
    local_file: String,
}

#[tauri::command]
pub(crate) async fn friends_data(state: State<'_, AppState>) -> Res<FriendsView> {
    let me = me(&state).await?;
    let root = local_configs::client_root();
    Ok(FriendsView {
        cloud: state.social.friends(&me).await.map_err(error)?,
        local: local_configs::load_friends(&root),
        local_file: local_configs::friends_file(&root)
            .to_string_lossy()
            .into_owned(),
    })
}

#[tauri::command]
pub(crate) async fn friend_request_send(state: State<'_, AppState>, target: String) -> Res<String> {
    let me = me(&state).await?;
    state
        .social
        .send_friend_request(&me, &target)
        .await
        .map_err(error)
}

#[tauri::command]
pub(crate) async fn friend_request_accept(state: State<'_, AppState>, id: Value) -> Res<()> {
    let me = me(&state).await?;
    state.social.accept_request(&me, &id).await.map_err(error)
}

#[tauri::command]
pub(crate) async fn friend_request_delete(state: State<'_, AppState>, id: Value) -> Res<()> {
    let me = me(&state).await?;
    state.social.delete_request(&me, &id).await.map_err(error)
}

#[tauri::command]
pub(crate) async fn friend_remove(state: State<'_, AppState>, name: String) -> Res<()> {
    let me = me(&state).await?;
    state.social.remove_friend(&me, &name).await.map_err(error)
}

#[tauri::command]
pub(crate) fn local_friend_add(name: String) -> Res<bool> {
    local_configs::add_friend(&local_configs::client_root(), &name).map_err(error)
}

#[tauri::command]
pub(crate) fn local_friend_remove(name: String) -> Res<()> {
    local_configs::remove_friend(&local_configs::client_root(), &name).map_err(error)
}

// ── Mods & resource packs ────────────────────────────────────────────────────

#[derive(Serialize)]
pub(crate) struct Sources {
    curseforge: bool,
}

#[tauri::command]
pub(crate) fn catalog_sources() -> Sources {
    Sources {
        curseforge: catalog::curseforge_available(),
    }
}

#[tauri::command]
pub(crate) async fn catalog_search(
    state: State<'_, AppState>,
    source: String,
    kind: String,
    query: String,
    page: u32,
) -> Res<catalog::Page> {
    let kind = Kind::parse(&kind).map_err(error)?;
    state
        .catalog
        .search(&source, kind, &query, page)
        .await
        .map_err(error)
}

#[tauri::command]
pub(crate) fn installed_content(
    state: State<'_, AppState>,
    kind: String,
) -> Res<Vec<catalog::InstalledFile>> {
    let kind = Kind::parse(&kind).map_err(error)?;
    Ok(catalog::list_installed(&game_dir(&state)?, kind))
}

fn reporter(app: tauri::AppHandle) -> impl Fn(f64, &str) + Send + Sync {
    move |percent: f64, name: &str| {
        let _ = app.emit(
            "content-progress",
            serde_json::json!({"percent": percent.clamp(0.0, 100.0), "name": name}),
        );
    }
}

#[tauri::command]
pub(crate) async fn catalog_install(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    source: String,
    kind: String,
    id: String,
) -> Res<String> {
    let _op = state.begin(4)?;
    let kind = Kind::parse(&kind).map_err(error)?;
    let game = game_dir(&state)?;
    let report = reporter(app);
    state
        .catalog
        .install(&game, &source, kind, &id, state.cancelled.clone(), &report)
        .await
        .map_err(error)
}

#[derive(Serialize)]
pub(crate) struct PacksView {
    me: String,
    packs: Vec<CommunityPack>,
}

#[tauri::command]
pub(crate) async fn community_packs(state: State<'_, AppState>) -> Res<PacksView> {
    let me = me(&state).await?;
    Ok(PacksView {
        me,
        packs: state.social.packs().await.map_err(error)?,
    })
}

#[tauri::command]
pub(crate) async fn community_pack_install(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Res<String> {
    me(&state).await?;
    let _op = state.begin(4)?;
    let pack = state
        .social
        .packs()
        .await
        .map_err(error)?
        .into_iter()
        .find(|p| p.id == id)
        .ok_or("Ресурспак не знайдено")?;
    let game = game_dir(&state)?;
    let report = reporter(app);
    let name = state
        .catalog
        .install_community(
            &game,
            &pack.file_url,
            &pack.file_name,
            state.cancelled.clone(),
            &report,
        )
        .await
        .map_err(error)?;
    state.social.bump_downloads(&pack.id, pack.downloads).await;
    Ok(name)
}

#[tauri::command]
pub(crate) async fn community_pack_publish(
    state: State<'_, AppState>,
    name: String,
    url: String,
    description: String,
) -> Res<String> {
    let me = me(&state).await?;
    state
        .social
        .publish_pack(&name, &me, &url, &description)
        .await
        .map_err(error)
}

// ── Updates, site, data reset ────────────────────────────────────────────────

#[tauri::command]
pub(crate) async fn launcher_update_check() -> Res<Option<downloader::UpdateInfo>> {
    downloader::check_launcher_update(env!("CARGO_PKG_VERSION"))
        .await
        .map_err(error)
}

/// Windows self-update like Python: rename the running exe to `.old`, move the
/// verified download in place, start it and exit. Never without a hash.
#[tauri::command]
pub(crate) async fn launcher_update_apply(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Res<()> {
    let _op = state.begin(5)?;
    if !cfg!(windows) {
        return Err("Автооновлення доступне лише у Windows-збірці".into());
    }
    let info = downloader::check_launcher_update(env!("CARGO_PKG_VERSION"))
        .await
        .map_err(error)?
        .ok_or("Оновлень не знайдено")?;
    let data = downloader::download_launcher_update(&info)
        .await
        .map_err(error)?;
    let current = std::env::current_exe().map_err(|_| "Не знайдено файл лаунчера")?;
    swap_executable(&current, &data).map_err(error)?;
    std::process::Command::new(&current)
        .spawn()
        .map_err(|_| "Оновлення встановлено, але перезапуск не вдався")?;
    app.exit(0);
    Ok(())
}

fn swap_executable(current: &Path, data: &[u8]) -> anyhow::Result<()> {
    let mut paths = vec![current.to_path_buf()];
    let dir = current
        .parent()
        .ok_or_else(|| anyhow!("Missing executable directory"))?;
    // Existing shortcuts may target either historic spelling. Do not leave one
    // of those files stale, and never create or scan arbitrary executable names.
    for name in ["Lunarix Launcher.exe", "Lunarix.Launcher.exe"] {
        let path = dir.join(name);
        let same = |p: &std::path::PathBuf| {
            if cfg!(windows) {
                p.to_string_lossy()
                    .eq_ignore_ascii_case(&path.to_string_lossy())
            } else {
                p == &path
            }
        };
        if path.exists() && !paths.iter().any(same) {
            paths.push(path);
        }
    }
    let mut moved: Vec<std::path::PathBuf> = Vec::new();
    let result = (|| -> anyhow::Result<()> {
        for path in &paths {
            anyhow::ensure!(path.is_file(), "Launcher path is not a file");
            let new = path.with_extension("exe.new");
            let old = path.with_extension("exe.old");
            std::fs::write(&new, data)?;
            if old.exists() {
                std::fs::remove_file(&old)?;
            }
            std::fs::rename(path, &old)?;
            moved.push(path.clone());
            std::fs::rename(&new, path)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        let mut failed = Vec::new();
        for path in moved.iter().rev() {
            // Windows rename does not replace an existing destination.
            if path.exists() && std::fs::remove_file(path).is_err() {
                failed.push(path.display().to_string());
                continue;
            }
            if std::fs::rename(path.with_extension("exe.old"), path).is_err() {
                failed.push(path.display().to_string());
            }
        }
        for path in &paths {
            let _ = std::fs::remove_file(path.with_extension("exe.new"));
        }
        return Err(anyhow!(
            "Не вдалося замінити лаунчер: {e}; rollback failures: {failed:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod update_swap_tests {
    use super::*;

    #[test]
    fn swap_updates_invoked_exe_and_both_existing_shortcut_names() {
        let dir = std::env::temp_dir().join(format!("lunarix-оновлення-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let current = dir.join("renamed.exe");
        for name in [
            "renamed.exe",
            "Lunarix Launcher.exe",
            "Lunarix.Launcher.exe",
        ] {
            std::fs::write(dir.join(name), b"MZold").unwrap();
        }
        swap_executable(&current, b"MZnew").unwrap();
        for name in [
            "renamed.exe",
            "Lunarix Launcher.exe",
            "Lunarix.Launcher.exe",
        ] {
            assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"MZnew");
            assert_eq!(
                std::fs::read(dir.join(name).with_extension("exe.old")).unwrap(),
                b"MZold"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn alias_failure_restores_previous_executable() {
        let dir = std::env::temp_dir().join(format!("lunarix-swap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let current = dir.join("renamed.exe");
        std::fs::write(&current, b"MZold").unwrap();
        std::fs::create_dir(dir.join("Lunarix Launcher.exe")).unwrap();
        assert!(swap_executable(&current, b"MZnew").is_err());
        assert_eq!(std::fs::read(&current).unwrap(), b"MZold");
        assert!(!current.with_extension("exe.new").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tauri::command]
pub(crate) async fn client_update_check(
    state: State<'_, AppState>,
) -> Res<Option<downloader::ClientUpdate>> {
    let game = game_dir(&state)?;
    downloader::check_client_update(&game).await.map_err(error)
}

#[tauri::command]
pub(crate) fn open_site(state: State<'_, AppState>) -> Res<()> {
    let url = state.auth.site_url().to_string();
    let parsed = reqwest::Url::parse(&url).map_err(|_| "Некоректна адреса сайту")?;
    if parsed.scheme() != "https" {
        return Err("Некоректна адреса сайту".into());
    }
    crate::utilities::open_url(parsed.as_str())
}

/// Python `clear_all_launcher_data` for the v3 folder only (the Python
/// launcher's own files are never touched), then restart.
#[tauri::command]
pub(crate) async fn clear_data(app: tauri::AppHandle, state: State<'_, AppState>) -> Res<()> {
    let _op = state.begin(5)?;
    let _ = state.auth.logout().await;
    if let Ok(entries) = std::fs::read_dir(&state.data_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
    app.restart();
}

/// Python presence heartbeat: in game every 45 s, back to "online" on exit.
pub(crate) fn start_presence(
    state: &AppState,
    username: Option<String>,
) -> Option<Arc<std::sync::atomic::AtomicBool>> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let username = username?;
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    let social = state.social.clone();
    tauri::async_runtime::spawn(async move {
        while flag.load(Ordering::Acquire) {
            let _ = social
                .update_presence(&username, "in_game", "У грі (Запуск)", "")
                .await;
            for _ in 0..45 {
                if !flag.load(Ordering::Acquire) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
        let _ = social
            .update_presence(&username, "online", "У лаунчері", "")
            .await;
    });
    Some(running)
}
