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
    open_path(&path)
}

/// Windows spelling Explorer/ShellExecute accept. Paths imported from the
/// Python launcher come from tkinter's `askdirectory`, which returns forward
/// slashes (`C:/Users/…/lunarix client`); `explorer.exe` cannot parse such an
/// argument and silently falls back to its default folder (Documents). Also
/// strips `\\?\` verbatim prefixes, duplicate and trailing separators.
pub fn normalize_windows_dir(path: &str) -> String {
    let path = crate::launcher::normalize_windows_java_path(path.trim());
    let unc = path.starts_with(r"\\") || path.starts_with("//");
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let c = if c == '/' { '\\' } else { c };
        if c == '\\' && out.ends_with('\\') && !(unc && out.len() == 1) {
            continue;
        }
        out.push(c);
    }
    let is_drive_root = out.len() == 3 && out.as_bytes()[1] == b':';
    while out.ends_with('\\') && !is_drive_root && out.len() > 2 {
        out.pop();
    }
    out
}

/// Open a launcher-chosen folder (never a UI-supplied path). Windows uses
/// `ShellExecuteW("open")` — exactly Python's `os.startfile` — instead of
/// spawning `explorer.exe` with a re-quoted command line.
pub(crate) fn open_path(path: &std::path::Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    {
        let target = normalize_windows_dir(&path.to_string_lossy());
        if !std::path::Path::new(&target).is_dir() {
            return Err("Папку не знайдено".into());
        }
        shell_open(&target).map_err(|_| "Не вдалося відкрити папку".to_string())
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        let mut command = std::process::Command::new("open");
        #[cfg(not(target_os = "macos"))]
        let mut command = std::process::Command::new("xdg-open");
        command
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|_| "Не вдалося відкрити папку".into())
    }
}

/// Open a fixed, validated https URL (the Lunarix site) in the browser.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        shell_open(url).map_err(|_| "Не вдалося відкрити сайт".to_string())
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        let mut command = std::process::Command::new("open");
        #[cfg(not(target_os = "macos"))]
        let mut command = std::process::Command::new("xdg-open");
        command
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|_| "Не вдалося відкрити сайт".into())
    }
}

#[cfg(windows)]
fn shell_open(target: &str) -> Result<(), ()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut std::ffi::c_void;
    }
    let wide = |s: &str| -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (operation, file) = (wide("open"), wide(target));
    // SAFETY: valid NUL-terminated UTF-16 buffers outlive the call; null
    // window/parameters/directory are allowed; SW_SHOWNORMAL = 1.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(())
    }
}

/// Native "save as" dialog for exporting a JSON file.
pub(crate) async fn save_dialog(default_name: &str) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    let output = tokio::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.SaveFileDialog; $d.Filter='JSON Config|*.json'; $d.FileName=$env:LUNARIX_FILE; if($d.ShowDialog() -eq 'OK'){[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; [Console]::Write($d.FileName)}",
        ])
        .env("LUNARIX_FILE", default_name)
        .output()
        .await;
    #[cfg(not(windows))]
    let output = tokio::process::Command::new("zenity")
        .args(["--file-selection", "--save", "--confirm-overwrite"])
        .arg(format!("--filename={default_name}"))
        .output()
        .await;
    let output = output.map_err(|_| "Діалог збереження недоступний")?;
    if !output.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8(output.stdout).map_err(|_| "Не вдалося прочитати шлях")?;
    let path = path.trim().trim_start_matches('\u{feff}');
    if path.is_empty() {
        return Ok(None);
    }
    let mut path = PathBuf::from(path);
    if path
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("json"))
    {
        path.set_extension("json");
    }
    Ok(Some(path))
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

    #[test]
    fn explorer_paths_are_normalized_like_windows_expects() {
        // tkinter (Python launcher) stores forward slashes: the owner's bug.
        assert_eq!(
            normalize_windows_dir("C:/Users/Гравець/OneDrive/Desktop/lunarix client"),
            r"C:\Users\Гравець\OneDrive\Desktop\lunarix client"
        );
        assert_eq!(
            normalize_windows_dir(r"C:/Users/x/lunarix client\mods"),
            r"C:\Users\x\lunarix client\mods"
        );
        assert_eq!(
            normalize_windows_dir(r"\\?\C:\Games\Lunarix\"),
            r"C:\Games\Lunarix"
        );
        assert_eq!(
            normalize_windows_dir(r"\\?\UNC\srv\share\mc"),
            r"\\srv\share\mc"
        );
        assert_eq!(normalize_windows_dir("//srv/share/mc/"), r"\\srv\share\mc");
        assert_eq!(
            normalize_windows_dir(r"C:\\Games\\\Lunarix\\"),
            r"C:\Games\Lunarix"
        );
        assert_eq!(normalize_windows_dir("C:/"), r"C:\");
        assert_eq!(normalize_windows_dir(r" D:\mc "), r"D:\mc");
        // A joined sub-folder (`game_dir.join("mods")`) keeps one separator.
        let joined = std::path::Path::new("C:/Users/x/lunarix client").join("resourcepacks");
        assert!(normalize_windows_dir(&joined.to_string_lossy())
            .ends_with(r"lunarix client\resourcepacks"));
    }
}

#[tauri::command]
pub(crate) fn changelog() -> Result<serde_json::Value, String> {
    serde_json::from_str(include_str!("../ui/changelog.json"))
        .map_err(|_| "Не вдалося прочитати історію".into())
}
