use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub java_path: String,
    pub game_dir: String,
    pub ram_gb: u32,
    pub fullscreen: bool,
    pub username: String,
    pub jvm_args: String,
    pub width: u32,
    pub height: u32,
    /// Profile tab (Python `core/profile.py`): label + cosmetics flags.
    pub display_name: String,
    /// Relative to the data dir (`profile/avatar.png`) or empty.
    pub avatar_path: String,
    pub share_cosmetics: bool,
    pub see_other_cosmetics: bool,
    /// UI language: `uk`, `en` or `ru` (Python `core/i18n.py`).
    pub lang: String,
    pub animated_background: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            java_path: crate::launcher::detect_java(),
            game_dir: default_game_dir().to_string_lossy().into_owned(),
            ram_gb: 4,
            fullscreen: false,
            username: "Player".into(),
            jvm_args: "-XX:+UnlockExperimentalVMOptions -XX:+UseG1GC -XX:G1NewSizePercent=20 -XX:G1ReservePercent=20 -XX:MaxGCPauseMillis=50 -XX:G1HeapRegionSize=32M".into(),
            width: 1280,
            height: 720,
            display_name: String::new(),
            avatar_path: String::new(),
            share_cosmetics: true,
            see_other_cosmetics: true,
            lang: "uk".into(),
            animated_background: false,
        }
    }
}

fn default_game_dir() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let onedrive = home.join("OneDrive").join("Desktop");
    let desktop = if onedrive.is_dir() {
        onedrive
    } else {
        dirs::desktop_dir().unwrap_or_else(|| home.join("Desktop"))
    };
    desktop.join("lunarix client")
}

/// Keep v3 settings/session separate. The Python executable and its files are never rewritten.
pub fn data_dir() -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(windows) {
        for env in ["ProgramFiles", "ProgramData", "APPDATA"] {
            if let Some(base) = std::env::var_os(env) {
                candidates.push(PathBuf::from(base).join("lunarix launcher").join("rust-v3"));
            }
        }
    }
    candidates.push(
        dirs::data_local_dir()
            .or_else(dirs::home_dir)
            .context("Не знайдено папку даних користувача")?
            .join("lunarix launcher")
            .join("rust-v3"),
    );
    for dir in candidates {
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let probe = dir.join(format!(".write-test-{}", uuid::Uuid::new_v4()));
        if std::fs::write(&probe, []).is_ok() {
            let _ = std::fs::remove_file(probe);
            return Ok(dir);
        }
    }
    bail!("Немає доступної для запису папки даних лаунчера")
}

pub fn validate(settings: &Settings) -> Result<()> {
    if settings.game_dir.trim().is_empty() || !Path::new(&settings.game_dir).is_absolute() {
        bail!("Укажіть повний шлях до папки гри")
    }
    if settings.java_path.contains('\0') {
        bail!("Некоректний шлях до Java")
    }
    if !(1..=128).contains(&settings.ram_gb) {
        bail!("Памʼять має бути від 1 до 128 ГБ")
    }
    if !(320..=16384).contains(&settings.width) || !(240..=16384).contains(&settings.height) {
        bail!("Некоректний розмір вікна гри")
    }
    if settings.username.trim().is_empty()
        || settings.username.chars().any(char::is_control)
        || settings.username.len() > 64
    {
        bail!("Укажіть коректний нікнейм (до 64 символів)")
    }
    if settings.jvm_args.contains('\0')
        || crate::launcher::split_arguments(&settings.jvm_args).is_err()
    {
        bail!("Некоректні JVM аргументи: перевірте лапки")
    }
    if settings.display_name.chars().count() > 24
        || settings.display_name.chars().any(char::is_control)
    {
        bail!("Відображуване ім'я має бути до 24 символів")
    }
    if !["uk", "en", "ru"].contains(&settings.lang.as_str()) {
        bail!("Невідома мова інтерфейсу")
    }
    if !settings.avatar_path.is_empty() && settings.avatar_path != crate::profile::AVATAR_RELATIVE {
        bail!("Некоректний шлях до аватара")
    }
    Ok(())
}

/// Windows: store `\\` paths. Python's tkinter folder picker saved `C:/…`,
/// which broke "open folder" (Explorer showed Documents).
fn normalized(mut settings: Settings) -> Settings {
    if cfg!(windows) {
        settings.game_dir = crate::utilities::normalize_windows_dir(&settings.game_dir);
        if settings.java_path.contains('/') {
            settings.java_path = settings.java_path.replace('/', "\\");
        }
    }
    settings
}

pub fn load(dir: &Path) -> Result<Settings> {
    load_raw(dir).map(normalized)
}

fn load_raw(dir: &Path) -> Result<Settings> {
    let path = dir.join("config.json");
    if !path.exists() {
        // One-time read-only import, with serde defaults for new fields.
        let old = dir.parent().unwrap_or(dir).join("config.json");
        if let Ok(bytes) = std::fs::read(old) {
            if let Ok(settings) =
                serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
            {
                return Ok(settings);
            }
        }
        return Ok(Settings::default());
    }
    let bytes = std::fs::read(&path).context("Не вдалося прочитати налаштування")?;
    serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes)).context(
        "Файл налаштувань пошкоджений. Перейменуйте rust-v3/config.json і повторіть запуск",
    )
}

pub fn save(dir: &Path, settings: &Settings) -> Result<()> {
    let settings = &normalized(settings.clone());
    validate(settings)?;
    std::fs::create_dir_all(dir).context("Не вдалося створити папку налаштувань")?;
    atomic_write(
        &dir.join("config.json"),
        &serde_json::to_vec_pretty(settings)?,
    )
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // Same-directory replacement is atomic; Rust uses MoveFileExW(REPLACE_EXISTING) on Windows.
        replace_file(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.context("Не вдалося зберегти налаштування")
}

/// Same-directory atomic replace of a finished `.part` file.
pub fn atomic_replace(source: &Path, target: &Path) -> Result<()> {
    replace_file(source, target).context("Не вдалося замінити файл")
}

fn replace_file(source: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::rename(source, target)
}

/// Match Python's safety ceiling: leave 1.5 GiB to Windows, with a 2 GiB floor.
pub fn safe_ram_gb(requested: u32, total_bytes: u64) -> u32 {
    if total_bytes == 0 {
        return requested.max(1);
    }
    let total_gb = total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let ceiling = ((total_gb - 1.5).max(0.0) as u32).max(2);
    requested.max(1).min(ceiling)
}

#[cfg(windows)]
pub fn physical_memory_bytes() -> u64 {
    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    }
    let mut status = MemoryStatus {
        length: std::mem::size_of::<MemoryStatus>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    // SAFETY: status has the Windows MEMORYSTATUSEX layout and its exact byte length.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        0
    } else {
        status.total_phys
    }
}

#[cfg(not(windows))]
pub fn physical_memory_bytes() -> u64 {
    0 // Python applies the automatic hardware ceiling on Windows only.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_ceiling_matches_python() {
        assert_eq!(safe_ram_gb(16, 8 * 1024 * 1024 * 1024), 6);
        assert_eq!(safe_ram_gb(4, 8 * 1024 * 1024 * 1024), 4);
        assert_eq!(safe_ram_gb(8, 3 * 1024 * 1024 * 1024), 2);
        assert_eq!(safe_ram_gb(16, 0), 16);
        assert_eq!(safe_ram_gb(0, 0), 1);
    }

    #[test]
    fn settings_round_trip_and_validation() {
        let dir = std::env::temp_dir().join(format!("lunarix-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = Settings {
            game_dir: dir.join("гра").to_string_lossy().into_owned(),
            ..Settings::default()
        };
        save(&dir, &settings).unwrap();
        settings.ram_gb = 8;
        save(&dir, &settings).unwrap();
        assert_eq!(load(&dir).unwrap(), settings);
        settings.ram_gb = 0;
        assert!(save(&dir, &settings).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_settings_read_is_not_a_write() {
        let dir = std::env::temp_dir().join(format!("lunarix-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("rust-v3")).unwrap();
        let old = br#"{"username":"OldPlayer","ram_gb":6,"unknown_python_field":true}"#;
        std::fs::write(dir.join("config.json"), old).unwrap();
        let settings = load(&dir.join("rust-v3")).unwrap();
        assert_eq!(settings.username, "OldPlayer");
        assert_eq!(settings.ram_gb, 6);
        assert!(!dir.join("rust-v3/config.json").exists());
        assert_eq!(std::fs::read(dir.join("config.json")).unwrap(), old);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
