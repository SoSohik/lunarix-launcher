//! Launcher profile (Python `core/profile.py`) and the alt manager list.
//!
//! The account nickname is never edited here: only the display label, the
//! avatar and the cosmetics flags. They are exported for the game into
//! `<game_dir>/lunarix/profile` exactly like the Python launcher did.
use crate::config::{self, Settings};
use anyhow::{bail, ensure, Context, Result};
use base64::Engine;
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};

pub const AVATAR_RELATIVE: &str = "profile/avatar.png";
const MAX_AVATAR_BYTES: usize = 4 * 1024 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

pub fn display_name(settings: &Settings) -> String {
    let name = settings.display_name.trim();
    let name = if name.is_empty() {
        settings.username.trim()
    } else {
        name
    };
    if name.is_empty() {
        "Player".into()
    } else {
        name.into()
    }
}

pub fn avatar_file(data_dir: &Path) -> PathBuf {
    data_dir.join(AVATAR_RELATIVE)
}

/// The UI crops/resizes to a 256×256 PNG on a canvas; Rust only accepts a
/// bounded, real PNG (no arbitrary file reads from a path the UI picked).
pub fn store_avatar(data_dir: &Path, png_base64: &str) -> Result<()> {
    let payload = png_base64
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(png_base64);
    ensure!(
        payload.len() <= MAX_AVATAR_BYTES * 4 / 3 + 4,
        "Зображення завелике"
    );
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .context("Не вдалося прочитати зображення")?;
    ensure!(bytes.len() <= MAX_AVATAR_BYTES, "Зображення завелике");
    ensure!(bytes.starts_with(PNG_MAGIC), "Аватар має бути PNG");
    let path = avatar_file(data_dir);
    std::fs::create_dir_all(path.parent().context("avatar dir")?)?;
    config::atomic_write(&path, &bytes)
}

pub fn clear_avatar(data_dir: &Path) {
    let _ = std::fs::remove_file(avatar_file(data_dir));
}

pub fn avatar_data_url(data_dir: &Path, settings: &Settings) -> Option<String> {
    if settings.avatar_path.is_empty() {
        return None;
    }
    let bytes = std::fs::read(avatar_file(data_dir)).ok()?;
    if !bytes.starts_with(PNG_MAGIC) || bytes.len() > MAX_AVATAR_BYTES {
        return None;
    }
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// Copy profile.json (+ avatar) into the game dir for the client.
pub fn export(data_dir: &Path, settings: &Settings) -> Result<PathBuf> {
    let game = settings.game_dir.trim();
    ensure!(
        !game.is_empty() && Path::new(game).is_absolute(),
        "Укажіть повний шлях до папки гри"
    );
    let out = Path::new(game).join("lunarix").join("profile");
    std::fs::create_dir_all(&out).context("Не вдалося створити папку профілю")?;
    let mut avatar = "";
    let source = avatar_file(data_dir);
    if !settings.avatar_path.is_empty() && source.is_file() {
        let bytes = std::fs::read(&source)?;
        config::atomic_write(&out.join("avatar.png"), &bytes)?;
        avatar = "lunarix/profile/avatar.png";
    } else {
        let _ = std::fs::remove_file(out.join("avatar.png"));
    }
    let data = json!({
        "username": if settings.username.trim().is_empty() { "Player" } else { settings.username.trim() },
        "displayName": display_name(settings),
        "avatar": avatar,
        "shareCosmetics": settings.share_cosmetics,
        "seeOtherCosmetics": settings.see_other_cosmetics,
    });
    let target = out.join("profile.json");
    config::atomic_write(&target, &serde_json::to_vec_pretty(&data)?)?;
    Ok(target)
}

/// Where the client may already keep its worn cosmetics; the first existing
/// file is replaced, otherwise `lunarix/cosmetics.json` (next to `lunarix/profile`).
pub const COSMETICS_FILES: &[&str] = &[
    "config/cosmetics.json",
    "lunarix/cosmetics.json",
    "config/lunarix/cosmetics.json",
    "cosmetics.json",
];

/// The shipped client (`ConfigManager.java`) ignores `game_dir` and reads its
/// config from the fixed legacy folder, so the loadout has to land there too.
pub const LEGACY_COSMETICS_FILE: &str = "C:/lunarix/client1_21_11/config/cosmetics.json";

/// Write the website loadout into the game's `cosmetics.json` before launch.
pub fn write_cosmetics(
    settings: &Settings,
    loadout: &serde_json::Map<String, serde_json::Value>,
) -> Result<PathBuf> {
    let game = settings.game_dir.trim();
    ensure!(
        !game.is_empty() && Path::new(game).is_absolute(),
        "Укажіть повний шлях до папки гри"
    );
    let root = Path::new(game);
    let target = COSMETICS_FILES
        .iter()
        .map(|relative| root.join(relative))
        .find(|path| path.is_file())
        .unwrap_or_else(|| root.join(COSMETICS_FILES[0]));
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).context("Не вдалося створити папку косметики")?;
    }
    let data = serde_json::Value::Object(loadout.clone());
    let bytes = serde_json::to_vec_pretty(&data)?;
    config::atomic_write(&target, &bytes)?;

    // Mirror into the fixed folder the shipped client actually reads.
    let legacy = Path::new(LEGACY_COSMETICS_FILE);
    let legacy_parent = legacy.parent();
    if legacy != target.as_path() && legacy_parent.is_some_and(Path::is_dir) {
        let _ = config::atomic_write(legacy, &bytes);
    }

    Ok(target)
}

// ── Alt manager (Python `load_alts`/`save_alts`) ─────────────────────────────

#[derive(Debug, Serialize, PartialEq)]
pub struct Alts {
    pub alts: Vec<String>,
    pub current: String,
}

pub fn validate_alt(name: &str) -> Result<String> {
    let name = name.trim();
    if name.chars().count() < 3 {
        bail!("Нікнейм має містити щонайменше 3 символи!")
    }
    if name.len() > 64 || name.chars().any(|c| c.is_control()) {
        bail!("Некоректний нікнейм (до 64 символів)")
    }
    Ok(name.into())
}

fn alts_path(data_dir: &Path) -> PathBuf {
    data_dir.join("alts.json")
}

/// v3 file first; otherwise a read-only import from the Python data dir.
pub fn load_alts(data_dir: &Path) -> Vec<String> {
    let read = |path: PathBuf| -> Option<Vec<String>> {
        let bytes = std::fs::read(path).ok()?;
        let list: Vec<String> =
            serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes)).ok()?;
        Some(list.into_iter().filter_map(|n| validate_alt(&n).ok()).fold(
            Vec::new(),
            |mut acc, n| {
                if !acc.contains(&n) {
                    acc.push(n);
                }
                acc
            },
        ))
    };
    read(alts_path(data_dir))
        .or_else(|| data_dir.parent().and_then(|p| read(p.join("alts.json"))))
        .unwrap_or_default()
}

pub fn save_alts(data_dir: &Path, alts: &[String]) -> Result<()> {
    config::atomic_write(&alts_path(data_dir), &serde_json::to_vec_pretty(alts)?)
}

pub fn list_alts(data_dir: &Path, current: &str) -> Alts {
    let mut alts = load_alts(data_dir);
    if alts.is_empty() {
        alts.push(current.to_string());
    }
    Alts {
        alts,
        current: current.into(),
    }
}

pub fn add_alt(data_dir: &Path, current: &str, name: &str) -> Result<Alts> {
    let name = validate_alt(name)?;
    let mut list = list_alts(data_dir, current);
    if !list.alts.contains(&name) {
        list.alts.push(name);
    }
    save_alts(data_dir, &list.alts)?;
    Ok(list)
}

pub fn remove_alt(data_dir: &Path, current: &str, name: &str) -> Result<Alts> {
    let mut list = list_alts(data_dir, current);
    ensure!(name != current, "Не можна видалити активний акаунт");
    ensure!(list.alts.len() > 1, "Має залишитися хоча б один акаунт");
    list.alts.retain(|n| n != name);
    save_alts(data_dir, &list.alts)?;
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("lunarix-profile-{}", uuid::Uuid::new_v4()))
            .join("rust-v3");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn display_name_falls_back_like_python() {
        let mut s = Settings {
            username: "Nick".into(),
            ..Settings::default()
        };
        assert_eq!(display_name(&s), "Nick");
        s.display_name = "  Зоряний ".into();
        assert_eq!(display_name(&s), "Зоряний");
        s.display_name.clear();
        s.username = " ".into();
        assert_eq!(display_name(&s), "Player");
    }

    #[test]
    fn avatar_accepts_only_bounded_png_and_exports_profile() {
        let dir = temp();
        assert!(store_avatar(&dir, "aGVsbG8=").is_err());
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nfixture");
        store_avatar(&dir, &format!("data:image/png;base64,{png}")).unwrap();
        let game = dir.join("game");
        let settings = Settings {
            game_dir: game.to_string_lossy().into_owned(),
            username: "Nick".into(),
            display_name: "Label".into(),
            avatar_path: AVATAR_RELATIVE.into(),
            share_cosmetics: false,
            ..Settings::default()
        };
        assert!(avatar_data_url(&dir, &settings)
            .unwrap()
            .starts_with("data:image/png;base64,"));
        let target = export(&dir, &settings).unwrap();
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(target).unwrap()).unwrap();
        assert_eq!(data["displayName"], "Label");
        assert_eq!(data["avatar"], "lunarix/profile/avatar.png");
        assert_eq!(data["shareCosmetics"], false);
        assert!(game.join("lunarix/profile/avatar.png").is_file());
        clear_avatar(&dir);
        assert!(avatar_data_url(&dir, &settings).is_none());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn alts_import_add_remove_rules() {
        let dir = temp();
        std::fs::write(
            dir.parent().unwrap().join("alts.json"),
            r#"["Old","x","Old"]"#,
        )
        .unwrap();
        assert_eq!(load_alts(&dir), vec!["Old".to_string()]);
        let list = add_alt(&dir, "Old", "Second").unwrap();
        assert_eq!(list.alts, vec!["Old", "Second"]);
        assert!(add_alt(&dir, "Old", "ab").is_err());
        assert!(remove_alt(&dir, "Old", "Old").is_err());
        let list = remove_alt(&dir, "Old", "Second").unwrap();
        assert_eq!(list.alts, vec!["Old"]);
        assert!(remove_alt(&dir, "Second", "Old").is_err());
        // The Python file was only read.
        assert_eq!(
            std::fs::read_to_string(dir.parent().unwrap().join("alts.json")).unwrap(),
            r#"["Old","x","Old"]"#
        );
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
