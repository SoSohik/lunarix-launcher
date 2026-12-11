//! Local Lunarix client configs and in-game friends (Python
//! `core/local_configs.py`, `_save_config_to_client`, `friends.json`).
//!
//! The client reads `C:\lunarix\client1_21_11\config\*.json` on Windows; other
//! OSes use `~/lunarix/client1_21_11/config` for development. Names follow the
//! client's `ConfigManager.validateName()`, so a file can never escape the dir.
use crate::config;
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const RESERVED: &[&str] = &["cosmetics", "draggables", "proxy", "theme"];
const MAX_CONFIG: u64 = 2 * 1024 * 1024;

pub fn client_root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\lunarix\client1_21_11")
    } else {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("lunarix")
            .join("client1_21_11")
    }
}

pub fn config_dir() -> PathBuf {
    client_root().join("config")
}

#[derive(Debug, Serialize, PartialEq)]
pub struct LocalConfig {
    pub name: String,
    pub size: u64,
    pub modified: i64,
}

fn windows_reserved(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["con", "prn", "aux", "nul"].contains(&n.as_str())
        || ((n.starts_with("com") || n.starts_with("lpt"))
            && n.len() == 4
            && matches!(n.as_bytes()[3], b'1'..=b'9'))
}

/// Mirror of the Python/Java validator. Returns the trimmed name.
pub fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("Назва не може бути порожньою")
    }
    if name.chars().count() > 64 {
        bail!("Назва занадто довга (макс. 64 символи)")
    }
    if name
        .chars()
        .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
    {
        bail!(r#"Назва містить заборонені символи \ / : * ? " < > |"#)
    }
    if name.contains("..") {
        bail!("Назва не може містити '..'")
    }
    if name.starts_with('.') || name.ends_with('.') {
        bail!("Назва не може починатися або закінчуватися крапкою")
    }
    if name.to_lowercase().ends_with(".json") {
        bail!("Назва не може закінчуватися на '.json'")
    }
    if RESERVED.contains(&name.to_lowercase().as_str()) || windows_reserved(name) {
        bail!("Ця назва зарезервована системою")
    }
    Ok(name.into())
}

fn path(dir: &Path, name: &str) -> Result<PathBuf> {
    Ok(dir.join(format!("{}.json", validate_name(name)?)))
}

pub fn list(dir: &Path) -> Vec<LocalConfig> {
    let mut out: Vec<LocalConfig> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            let name = file
                .strip_suffix(".json")
                .or(file.strip_suffix(".JSON"))?
                .to_owned();
            if RESERVED.contains(&name.to_lowercase().as_str()) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| LocalConfig {
                name,
                size: meta.len(),
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64),
            })
        })
        .collect();
    out.sort_by_key(|c| c.name.to_lowercase());
    out
}

pub fn create(dir: &Path, name: &str) -> Result<String> {
    let target = path(dir, name)?;
    ensure!(!target.exists(), "Конфіг '{}' вже існує", name.trim());
    std::fs::create_dir_all(dir).context("Не вдалося створити папку конфігів")?;
    write_value(&target, &json!({"modules": {}}))?;
    Ok(name.trim().into())
}

pub fn rename(dir: &Path, old: &str, new: &str) -> Result<String> {
    let from = path(dir, old)?;
    let to = path(dir, new)?;
    ensure!(from.is_file(), "Конфіг не знайдено");
    ensure!(!to.exists(), "Конфіг '{}' вже існує", new.trim());
    std::fs::rename(from, to).context("Не вдалося перейменувати конфіг")?;
    Ok(new.trim().into())
}

pub fn delete(dir: &Path, name: &str) -> Result<()> {
    let target = path(dir, name)?;
    if target.exists() {
        std::fs::remove_file(target).context("Не вдалося видалити конфіг")?;
    }
    Ok(())
}

/// Returns the parsed JSON object (or an error the editor shows as text).
pub fn read(dir: &Path, name: &str) -> Result<Value> {
    let target = path(dir, name)?;
    let meta = std::fs::metadata(&target).context("Конфіг не знайдено")?;
    ensure!(meta.len() <= MAX_CONFIG, "Конфіг завеликий");
    let bytes = std::fs::read(&target)?;
    let value: Value =
        serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
            .context("Не вдалося прочитати конфіг JSON")?;
    ensure!(value.is_object(), "Корінь конфігу має бути об'єктом {{}}");
    Ok(value)
}

pub fn write(dir: &Path, name: &str, value: &Value) -> Result<()> {
    ensure!(value.is_object(), "Корінь конфігу має бути об'єктом {{}}");
    let target = path(dir, name)?;
    ensure!(target.is_file(), "Конфіг не знайдено");
    write_value(&target, value)
}

fn write_value(target: &Path, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    ensure!(bytes.len() as u64 <= MAX_CONFIG, "Конфіг завеликий");
    bytes.push(b'\n');
    config::atomic_write(target, &bytes).context("Не вдалося зберегти конфіг")
}

/// Python `_save_config_to_client` name cleaning (alnum, `-`, `_`, space).
pub fn clean_cloud_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .take(64)
        .collect();
    let clean = clean.trim().to_string();
    if clean.is_empty() || validate_name(&clean).is_err() {
        "config".into()
    } else {
        clean
    }
}

/// Install a cloud config into the client dir (overwrite like Python) and a
/// copy into `<game_dir>/config` when that game dir already exists.
pub fn install_cloud(
    dir: &Path,
    game_dir: Option<&Path>,
    name: &str,
    content: &Value,
) -> Result<PathBuf> {
    ensure!(content.is_object(), "Конфіг має бути JSON-обʼєктом");
    let name = clean_cloud_name(name);
    std::fs::create_dir_all(dir).context("Не вдалося створити папку конфігів")?;
    let target = dir.join(format!("{name}.json"));
    write_value(&target, content)?;
    if let Some(game) = game_dir.filter(|g| g.is_dir()) {
        let game_cfg = game.join("config");
        if std::fs::create_dir_all(&game_cfg).is_ok() {
            let _ = write_value(&game_cfg.join(format!("{name}.json")), content);
        }
    }
    Ok(target)
}

// ── In-game friends (friends.json in the client root) ────────────────────────

pub fn friends_file(root: &Path) -> PathBuf {
    root.join("friends.json")
}

pub fn load_friends(root: &Path) -> Vec<String> {
    std::fs::read(friends_file(root))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn add_friend(root: &Path, name: &str) -> Result<bool> {
    let name = crate::social::validate_user(name)?;
    let mut list = load_friends(root);
    if list.iter().any(|f| f.eq_ignore_ascii_case(&name)) {
        return Ok(false);
    }
    list.push(name);
    save_friends(root, &list)?;
    Ok(true)
}

pub fn remove_friend(root: &Path, name: &str) -> Result<()> {
    let mut list = load_friends(root);
    list.retain(|f| !f.eq_ignore_ascii_case(name.trim()));
    save_friends(root, &list)
}

pub fn auto_sync_file(root: &Path) -> PathBuf {
    root.join("auto_friend_sync.json")
}

/// Whether the game client should add Lunarix friends to friends.json on its own.
pub fn load_auto_sync(root: &Path) -> bool {
    std::fs::read(auto_sync_file(root))
        .ok()
        .and_then(|b| serde_json::from_slice::<bool>(&b).ok())
        .unwrap_or(false)
}

pub fn set_auto_sync(root: &Path, on: bool) -> Result<()> {
    std::fs::create_dir_all(root).context("Не вдалося створити папку клієнта")?;
    config::atomic_write(&auto_sync_file(root), &serde_json::to_vec(&on)?)
        .context("Не вдалося зберегти auto_friend_sync.json")
}

fn save_friends(root: &Path, list: &[String]) -> Result<()> {
    std::fs::create_dir_all(root).context("Не вдалося створити папку клієнта")?;
    config::atomic_write(&friends_file(root), &serde_json::to_vec_pretty(list)?)
        .context("Не вдалося зберегти friends.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunarix-localcfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn names_follow_client_validator() {
        assert_eq!(validate_name(" PvP 1 ").unwrap(), "PvP 1");
        for bad in [
            "",
            "a/b",
            "..",
            "x..y",
            ".x",
            "x.",
            "a.json",
            "theme",
            "CON",
            "lpt3",
            &"x".repeat(65),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
        assert_eq!(clean_cloud_name("../../etc/passwd"), "etcpasswd");
        assert_eq!(clean_cloud_name("theme"), "config");
        assert_eq!(clean_cloud_name("Мій конфіг!"), "Мій конфіг");
    }

    #[test]
    fn crud_round_trip_stays_inside_dir() {
        let dir = temp();
        create(&dir, "Main").unwrap();
        assert!(create(&dir, "Main").is_err());
        std::fs::write(dir.join("theme.json"), "{}").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        assert_eq!(
            list(&dir)
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["Main"]
        );
        let mut value = read(&dir, "Main").unwrap();
        value["modules"]["Fly"] = json!({"enabled": true, "key": 70});
        write(&dir, "Main", &value).unwrap();
        assert_eq!(read(&dir, "Main").unwrap()["modules"]["Fly"]["key"], 70);
        assert!(write(&dir, "Main", &json!([1])).is_err());
        rename(&dir, "Main", "PvP").unwrap();
        assert!(read(&dir, "Main").is_err());
        assert!(rename(&dir, "PvP", "../x").is_err());
        delete(&dir, "PvP").unwrap();
        assert!(list(&dir).is_empty());
        let game = dir.join("game");
        std::fs::create_dir_all(&game).unwrap();
        let path = install_cloud(&dir, Some(&game), "Cloud/1", &json!({"modules":{}})).unwrap();
        assert_eq!(path, dir.join("Cloud1.json"));
        assert!(game.join("config/Cloud1.json").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn friends_json_is_deduplicated() {
        let dir = temp();
        assert!(add_friend(&dir, "Steve").unwrap());
        assert!(!add_friend(&dir, "steve").unwrap());
        assert!(add_friend(&dir, "bad,name").is_err());
        assert_eq!(load_friends(&dir), vec!["Steve"]);
        remove_friend(&dir, "STEVE").unwrap();
        assert!(load_friends(&dir).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
