//! Native utility commands. No arbitrary shell/open URL command is exposed.
use crate::{config, downloader, error, AppState};
use serde::Serialize;
use std::{path::PathBuf, sync::Arc};
use tauri::{Emitter, State};

#[derive(Serialize)]
pub(crate) struct DefaultPaths {
    minecraft: String,
    data: String,
}

#[tauri::command]
pub(crate) fn default_paths(state: State<'_, AppState>) -> DefaultPaths {
    let home = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .unwrap_or_default();
    DefaultPaths {
        minecraft: home.join(".minecraft").to_string_lossy().into_owned(),
        data: state.data_dir.to_string_lossy().into_owned(),
    }
}

#[tauri::command]
pub(crate) async fn download_standalone(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    minecraft_dir: String,
    laby: bool,
) -> Result<String, String> {
    let _op = state.begin(1)?;
    // The direct Download-tab entry point has the same fresh backend gate.
    state.auth.require_active().await.map_err(error)?;
    downloader::install_standalone(
        std::path::Path::new(&minecraft_dir),
        laby,
        state.cancelled.clone(),
        Arc::new(move |progress: downloader::Progress| {
            let _ = app.emit("launcher-progress", progress);
        }),
    )
    .await
    .map_err(error)
}

fn allowed_folder(folder: &str) -> Option<&str> {
    match folder {
        "" | "mods" | "resourcepacks" | "lunarix/configs" => Some(folder),
        _ => None,
    }
}

#[tauri::command]
pub(crate) async fn open_content_folder(
    state: State<'_, AppState>,
    folder: String,
) -> Result<(), String> {
    let folder = allowed_folder(&folder).ok_or("Невідома папка")?;
    let settings = state.settings()?;
    config::validate(&settings).map_err(error)?;
    let path = PathBuf::from(settings.game_dir).join(folder);
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|_| "Не вдалося створити папку")?;
    #[cfg(windows)]
    let mut command = tokio::process::Command::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let mut command = tokio::process::Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = tokio::process::Command::new("xdg-open");
    command
        .arg(path)
        .spawn()
        .map_err(|_| "Не вдалося відкрити папку")?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn pick_path(kind: String, initial: String) -> Result<Option<String>, String> {
    if !["folder", "java"].contains(&kind.as_str()) {
        return Err("Невідомий тип вибору".into());
    }
    #[cfg(windows)]
    let output = {
        // Fixed script, user paths only through environment, never shell interpolation.
        let script = if kind == "folder" {
            "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.SelectedPath=$env:LUNARIX_INITIAL; if($d.ShowDialog() -eq 'OK'){[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; [Console]::Write($d.SelectedPath)}"
        } else {
            "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Filter='Java|java.exe;javaw.exe|All files|*.*'; if($d.ShowDialog() -eq 'OK'){[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; [Console]::Write($d.FileName)}"
        };
        tokio::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", script])
            .env("LUNARIX_INITIAL", &initial)
            .output()
            .await
    };
    #[cfg(target_os = "macos")]
    let output = tokio::process::Command::new("osascript")
        .args([
            "-e",
            if kind == "folder" {
                "POSIX path of (choose folder)"
            } else {
                "POSIX path of (choose file)"
            },
        ])
        .env("LUNARIX_INITIAL", &initial)
        .output()
        .await;
    #[cfg(all(unix, not(target_os = "macos")))]
    let output = {
        let mut command = tokio::process::Command::new("zenity");
        command
            .arg("--file-selection")
            .arg("--title=Обери шлях Lunarix");
        if kind == "folder" {
            command.arg("--directory");
        }
        if !initial.is_empty() {
            command.arg(format!("--filename={initial}"));
        }
        command.output().await
    };
    let output = output.map_err(|_| "Діалог недоступний. Введи повний шлях у полі вручну.")?;
    if !output.status.success() {
        return Ok(None);
    }
    let path =
        String::from_utf8(output.stdout).map_err(|_| "Не вдалося прочитати вибраний шлях")?;
    let path = path.trim().trim_start_matches('\u{feff}');
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn content_folder_cannot_escape_game() {
        for invalid in ["../", "config/../../", "/etc", "C:\\Windows", "mods/../"] {
            assert!(allowed_folder(invalid).is_none());
        }
        assert_eq!(allowed_folder("mods"), Some("mods"));
    }
}

#[tauri::command]
pub(crate) fn changelog() -> Result<serde_json::Value, String> {
    serde_json::from_str(include_str!("../ui/changelog.json"))
        .map_err(|_| "Не вдалося прочитати історію".into())
}
