//! Community surfaces of the Python launcher (`core/cloud_configs.py`):
//! cloud configs with share codes, global chat, presence, friends and the
//! community resource-pack catalogue.
//!
//! The live tables are the same ones the Python launcher uses, through the
//! same public anon PostgREST role (never `service_role`). The author of every
//! write is the nickname of the signed-in Supabase session, passed in by the
//! command layer, never a value typed in the UI. Server bodies and URLs are
//! never returned to the UI.
use crate::auth::{SUPABASE_ANON_KEY, SUPABASE_URL};
use anyhow::{anyhow, bail, ensure, Result};
use reqwest::{Client, Method, StatusCode};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, time::Duration};

const NETWORK: &str = "Не вдалося з’єднатися із сервером спільноти. Спробуй ще раз.";
const RESERVED_NAMES: &[&str] = &[
    "verification_code",
    "account_metadata",
    "rename_request",
    "global_chat",
    "player_status",
    "resourcepack",
];
const RESERVED_PREFIXES: &[&str] = &["CODE_", "ACC_", "REN_", "CHAT_", "STATUS_", "RP_"];
const MAX_CONFIG_BYTES: usize = 512 * 1024;
const ONLINE_WINDOW_SECS: i64 = 130;

pub struct Social {
    client: Option<Client>,
    base: String,
    key: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CloudConfig {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub downloads: i64,
    pub content: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatMessage {
    pub author: String,
    pub text: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Presence {
    pub is_online: bool,
    pub in_game: bool,
    pub text: String,
    pub activity: String,
    pub server: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Request {
    pub id: String,
    pub user: String,
}

/// Public profile as the website shows it: display name and avatar URL.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct PlayerProfile {
    pub display_name: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct FriendsData {
    pub me: String,
    pub profiles: BTreeMap<String, PlayerProfile>,
    pub friends: Vec<String>,
    pub incoming: Vec<Request>,
    pub outgoing: Vec<Request>,
    pub users: Vec<String>,
    pub presence: BTreeMap<String, Presence>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CommunityPack {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub file_url: String,
    pub file_name: String,
    pub downloads: i64,
}

// ── Pure helpers (tested) ────────────────────────────────────────────────────

/// Python `fix_mojibake_text`: UTF-8 bytes that were decoded as cp1251/latin-1.
pub fn fix_mojibake(text: &str) -> String {
    if !["Р", "С", "Ð", "Ñ", "â", "Ã"]
        .iter()
        .any(|c| text.contains(c))
    {
        return text.into();
    }
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(text);
    if !errors {
        if let Ok(fixed) = String::from_utf8(bytes.into_owned()) {
            return fixed;
        }
    }
    if text.chars().all(|c| (c as u32) <= 0xff) {
        let bytes: Vec<u8> = text.chars().map(|c| c as u32 as u8).collect();
        if let Ok(fixed) = String::from_utf8(bytes) {
            return fixed;
        }
    }
    text.into()
}

/// Python `sanitize_config_encoding`: recursive over keys and strings.
pub fn sanitize(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(fix_mojibake(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(sanitize).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (fix_mojibake(&k), sanitize(v)))
                .collect::<Map<_, _>>(),
        ),
        other => other,
    }
}

fn text(value: &Value, key: &str, fallback: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => fallback.into(),
    }
}

fn number(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Nicknames and share codes are interpolated into PostgREST filters, so they
/// are validated and always quoted (`"…"`) inside `or=(…)` expressions.
pub fn validate_user(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(!name.is_empty(), "Нікнейм не може бути порожнім");
    ensure!(
        name.chars().count() <= 64
            && !name
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '\\' | '(' | ')' | ',')),
        "Некоректний нікнейм"
    );
    Ok(name.into())
}

fn quoted(value: &str) -> String {
    format!("\"{value}\"")
}

pub fn validate_code(code: &str) -> Result<String> {
    let code = code.trim().to_uppercase();
    ensure!(
        (4..=16).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric()),
        "Код конфігу складається з латинських літер і цифр"
    );
    Ok(code)
}

fn validate_row_id(id: &Value) -> Result<String> {
    let id = match id {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => bail!("Некоректна заявка"),
    };
    ensure!(
        !id.is_empty()
            && id.len() <= 64
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Некоректна заявка"
    );
    Ok(id)
}

pub fn share_code() -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    uuid::Uuid::new_v4()
        .as_bytes()
        .iter()
        .take(6)
        .map(|b| alphabet[*b as usize % alphabet.len()] as char)
        .collect()
}

pub fn parse_configs(rows: &Value) -> Vec<CloudConfig> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            let name = text(item, "name", "");
            let id = text(item, "id", "");
            !RESERVED_NAMES.contains(&name.as_str())
                && !RESERVED_PREFIXES.iter().any(|p| id.starts_with(p))
                && !id.is_empty()
        })
        .map(parse_config)
        .collect()
}

fn parse_config(item: &Value) -> CloudConfig {
    let content = match item.get("content").cloned().unwrap_or(Value::Null) {
        Value::String(raw) => serde_json::from_str(&raw).unwrap_or(Value::String(raw)),
        other => other,
    };
    CloudConfig {
        id: text(item, "id", ""),
        name: fix_mojibake(&text(item, "name", "Config")),
        author: fix_mojibake(&text(item, "author", "Unknown")),
        description: fix_mojibake(&text(item, "description", "")),
        downloads: number(item, "downloads"),
        content: sanitize(content),
        created_at: text(item, "created_at", ""),
    }
}

pub fn parse_chat(rows: &Value) -> Vec<ChatMessage> {
    let mut messages: Vec<ChatMessage> = rows
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| ChatMessage {
            author: text(m, "author", "Player"),
            text: m
                .get("content")
                .and_then(|c| c.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| text(m, "description", "")),
            created_at: text(m, "created_at", ""),
        })
        .collect();
    messages.reverse(); // Server returns newest first; UI shows oldest → newest.
    messages
}

pub fn validate_chat(message: &str) -> Result<String> {
    let message = message.trim();
    ensure!(!message.is_empty(), "Повідомлення не може бути порожнім!");
    ensure!(
        message.chars().count() <= 300,
        "Повідомлення занадто довге (максимум 300 символів)!"
    );
    ensure!(
        !message.chars().any(|c| c.is_control() && c != '\n'),
        "Повідомлення містить недозволені символи"
    );
    Ok(message.into())
}

/// Python `fetch_players_presence`: online if seen < 130 s ago and not offline.
pub fn parse_presence(rows: &Value, now: i64) -> BTreeMap<String, Presence> {
    let mut map = BTreeMap::new();
    for item in rows.as_array().into_iter().flatten() {
        let author = text(item, "author", "");
        if author.is_empty() {
            continue;
        }
        let empty = json!({});
        let content = item
            .get("content")
            .filter(|c| c.is_object())
            .unwrap_or(&empty);
        let last_seen = content
            .get("last_seen")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let status = text(content, "status", "offline");
        let activity = text(content, "activity", "В лаунчері");
        let server = text(content, "server", "");
        let active = now - last_seen < ONLINE_WINDOW_SECS && status != "offline";
        let in_game = active && status == "in_game";
        let label = if !active {
            "Офлайн".to_string()
        } else if in_game && !server.is_empty() {
            format!("Грає на сервері: {server}")
        } else if in_game
            && (activity.to_lowercase().contains("single")
                || activity.to_lowercase().contains("одиноч"))
        {
            "Грає в одиночному режимі (Singleplayer)".into()
        } else if in_game {
            format!("Грає в клієнті ({activity})")
        } else {
            "В мережі (У лаунчері)".into()
        };
        map.insert(
            author.to_lowercase(),
            Presence {
                is_online: active,
                in_game,
                text: label,
                activity: if active {
                    activity
                } else {
                    "Офлайн".into()
                },
                server: if active { server } else { String::new() },
            },
        );
    }
    map
}

/// Website-compatible public profiles keyed by lowercase nickname. The avatar
/// path is a Supabase Storage object path; anything odd is dropped, never fetched.
pub fn parse_profiles(rows: &[Value], base: &str) -> BTreeMap<String, PlayerProfile> {
    let mut out = BTreeMap::new();
    for row in rows {
        let Some(name) = row.get("username").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let display_name = row
            .get("display_name")
            .and_then(Value::as_str)
            .map(|s| s.trim().chars().take(48).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.to_owned());
        let avatar_url = row
            .get("avatar_path")
            .and_then(Value::as_str)
            .filter(|p| {
                !p.is_empty()
                    && p.len() <= 256
                    && !p.starts_with('/')
                    && !p.contains("..")
                    && p.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.')
                    })
            })
            .map(|p| format!("{base}/storage/v1/object/public/avatars/{p}"));
        out.insert(
            name.to_ascii_lowercase(),
            PlayerProfile {
                display_name,
                avatar_url,
            },
        );
    }
    out
}

pub fn parse_friends(rows: &Value, me: &str) -> Vec<String> {
    let me = me.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for row in rows.as_array().into_iter().flatten() {
        let sender = text(row, "sender", "");
        let receiver = text(row, "receiver", "");
        let other = if !sender.is_empty() && sender.to_lowercase() != me {
            sender
        } else if !receiver.is_empty() && receiver.to_lowercase() != me {
            receiver
        } else {
            continue;
        };
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&other)) {
            out.push(other);
        }
    }
    out.sort_by_key(|n| n.to_lowercase());
    out
}

fn parse_requests(rows: &Value, user_key: &str) -> Vec<Request> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(Request {
                id: validate_row_id(row.get("id")?).ok()?,
                user: text(row, user_key, ""),
            })
        })
        .filter(|r| !r.user.is_empty())
        .collect()
}

pub fn parse_packs(rows: &Value) -> Vec<CommunityPack> {
    rows.as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let empty = json!({});
            let c = item
                .get("content")
                .filter(|c| c.is_object())
                .unwrap_or(&empty);
            CommunityPack {
                id: text(item, "id", ""),
                name: fix_mojibake(&text(
                    c,
                    "pack_name",
                    &text(item, "description", "Resource Pack"),
                )),
                author: fix_mojibake(&text(item, "author", "Unknown")),
                description: fix_mojibake(&text(c, "description", "")),
                file_url: text(c, "file_url", ""),
                file_name: text(c, "file_name", "pack.zip"),
                downloads: number(item, "downloads"),
            }
        })
        .collect()
}

pub fn pack_file_name(name: &str) -> String {
    let base: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let base = if base.trim_matches('_').is_empty() {
        "pack".to_string()
    } else {
        base
    };
    format!("{base}.zip")
}

/// Site loadout row → the game's `cosmetics.json` (`{"CAPE": 3, "HAT": 12}`):
/// drops `updated_at` (site revision) and anything that is not `TYPE: index >= 0`.
pub fn loadout_from_rows(rows: &Value) -> Option<Map<String, Value>> {
    let content = rows.as_array()?.first()?.get("content")?;
    let parsed;
    let content = match content {
        Value::String(raw) => {
            parsed = serde_json::from_str::<Value>(raw).ok()?;
            &parsed
        }
        other => other,
    };
    let mut out = Map::new();
    for (key, value) in content.as_object()? {
        let valid_key = key != "updated_at"
            && (1..=32).contains(&key.len())
            && key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
        if !valid_key {
            continue;
        }
        if let Some(index) = value.as_i64().filter(|n| *n >= 0) {
            out.insert(key.clone(), json!(index));
        }
    }
    Some(out)
}

#[cfg(test)]
mod loadout_tests {
    use super::*;

    #[test]
    fn loadout_keeps_only_game_slots() {
        let rows = json!([{ "content": { "CAPE": 3, "HAT": 58, "updated_at": 1797000000, "WINGS": -1, "bad key": 1, "PET": "x" } }]);
        let out = loadout_from_rows(&rows).unwrap();
        assert_eq!(Value::Object(out), json!({ "CAPE": 3, "HAT": 58 }));
    }

    #[test]
    fn loadout_accepts_string_content_and_missing_row() {
        let rows = json!([{ "content": "{\"CAPE\":1,\"updated_at\":5}" }]);
        assert_eq!(
            Value::Object(loadout_from_rows(&rows).unwrap()),
            json!({ "CAPE": 1 })
        );
        assert!(loadout_from_rows(&json!([])).is_none());
    }

    #[test]
    fn profiles_follow_the_website_and_reject_unsafe_avatar_paths() {
        let base = "https://x.supabase.co";
        let rows = json!([
            {"username": "Comet", "display_name": "  Зоряний  ", "avatar_path": "u1/avatar.png"},
            {"username": "plain", "display_name": null, "avatar_path": null},
            {"username": "evil", "display_name": "", "avatar_path": "../secret.png"},
            {"username": "odd", "avatar_path": "a b?x=1"},
            {"username": "", "display_name": "nobody"}
        ]);
        let map = parse_profiles(rows.as_array().unwrap(), base);
        assert_eq!(map.len(), 4);
        let comet = &map["comet"];
        assert_eq!(comet.display_name, "Зоряний");
        assert_eq!(
            comet.avatar_url.as_deref(),
            Some("https://x.supabase.co/storage/v1/object/public/avatars/u1/avatar.png")
        );
        assert_eq!(map["plain"].display_name, "plain");
        assert!(map["plain"].avatar_url.is_none());
        assert_eq!(map["evil"].display_name, "evil");
        assert!(map["evil"].avatar_url.is_none());
        assert!(map["odd"].avatar_url.is_none());
    }
}

// ── Network layer ────────────────────────────────────────────────────────────

impl Default for Social {
    fn default() -> Self {
        Self::new()
    }
}

impl Social {
    pub fn new() -> Self {
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(concat!("LunarixLauncher/", env!("CARGO_PKG_VERSION")))
                .build()
                .ok(),
            base: SUPABASE_URL.trim_end_matches('/').into(),
            key: SUPABASE_ANON_KEY.into(),
        }
    }

    #[cfg(test)]
    pub fn with_base(base: String) -> Self {
        Self {
            base,
            ..Self::new()
        }
    }

    async fn call(
        &self,
        method: Method,
        table: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        prefer: Option<&str>,
    ) -> Result<Value> {
        let client = self.client.as_ref().ok_or_else(|| anyhow!(NETWORK))?;
        let mut request = client
            .request(method, format!("{}/rest/v1/{table}", self.base))
            .header("apikey", &self.key)
            .bearer_auth(&self.key)
            .query(query);
        if let Some(prefer) = prefer {
            request = request.header("Prefer", prefer);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|_| anyhow!(NETWORK))?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|_| anyhow!(NETWORK))?;
        if !status.is_success() {
            return Err(anyhow!(match status {
                StatusCode::CONFLICT => "Такий запис уже існує.",
                StatusCode::TOO_MANY_REQUESTS => "Забагато запитів. Спробуй пізніше.",
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    "Сервер спільноти відхилив дію."
                }
                _ => NETWORK,
            }));
        }
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn get(&self, table: &str, query: &[(&str, String)]) -> Result<Value> {
        self.call(Method::GET, table, query, None, None).await
    }

    // Cloud configs
    pub async fn list_configs(&self) -> Result<Vec<CloudConfig>> {
        let rows = self
            .get(
                "cloud_configs",
                &[("select", "*".into()), ("order", "created_at.desc".into())],
            )
            .await?;
        Ok(parse_configs(&rows))
    }

    pub async fn config_by_code(&self, code: &str) -> Result<CloudConfig> {
        let code = validate_code(code)?;
        let rows = self
            .get(
                "cloud_configs",
                &[("id", format!("eq.{code}")), ("select", "*".into())],
            )
            .await?;
        let item = parse_configs(&rows)
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("Конфіг з таким кодом не знайдено"))?;
        self.bump_downloads(&item.id, item.downloads).await;
        Ok(item)
    }

    /// Best-effort counter, exactly like Python (never fails the user action).
    pub async fn bump_downloads(&self, id: &str, current: i64) {
        if validate_code(id.trim_start_matches("RP_")).is_err() {
            return;
        }
        let _ = self
            .call(
                Method::PATCH,
                "cloud_configs",
                &[("id", format!("eq.{id}"))],
                Some(json!({"downloads": current + 1})),
                None,
            )
            .await;
    }

    pub async fn publish_config(
        &self,
        name: &str,
        author: &str,
        content: Value,
        description: &str,
    ) -> Result<String> {
        let name = fix_mojibake(name.trim());
        ensure!(
            !name.is_empty() && name.chars().count() <= 64,
            "Назва конфігу має бути від 1 до 64 символів"
        );
        ensure!(content.is_object(), "Конфіг має бути JSON-обʼєктом");
        ensure!(
            serde_json::to_vec(&content)?.len() <= MAX_CONFIG_BYTES,
            "Конфіг завеликий для публікації"
        );
        let code = share_code();
        self.call(
            Method::POST,
            "cloud_configs",
            &[],
            Some(json!({
                "id": code,
                "name": name,
                "author": validate_user(author)?,
                "description": fix_mojibake(description.trim()),
                "content": sanitize(content),
                "downloads": 0
            })),
            None,
        )
        .await?;
        Ok(code)
    }

    // Global chat
    pub async fn chat(&self, limit: u32) -> Result<Vec<ChatMessage>> {
        let rows = self
            .get(
                "cloud_configs",
                &[
                    ("name", "eq.global_chat".into()),
                    ("order", "created_at.desc".into()),
                    ("limit", limit.clamp(1, 100).to_string()),
                ],
            )
            .await?;
        Ok(parse_chat(&rows))
    }

    pub async fn send_chat(&self, author: &str, message: &str) -> Result<()> {
        let author = validate_user(author)?;
        let message = validate_chat(message)?;
        let now = chrono::Utc::now();
        let id = format!(
            "CHAT_{}_{}",
            now.timestamp_millis(),
            100 + uuid::Uuid::new_v4().as_bytes()[0] as u32 % 900
        );
        self.call(
            Method::POST,
            "cloud_configs",
            &[],
            Some(json!({
                "id": id, "name": "global_chat", "author": author, "description": message,
                "content": {"message": message, "author": author,
                            "created_at": now.timestamp_millis() as f64 / 1000.0},
                "downloads": 0
            })),
            None,
        )
        .await?;
        Ok(())
    }

    // Presence
    pub async fn update_presence(
        &self,
        username: &str,
        status: &str,
        activity: &str,
        server: &str,
    ) -> Result<()> {
        let username = validate_user(username)?;
        ensure!(
            ["online", "in_game", "offline"].contains(&status),
            "Невідомий статус"
        );
        self.call(
            Method::POST,
            "cloud_configs",
            &[],
            Some(json!({
                "id": format!("STATUS_{}", username.to_uppercase()),
                "name": "player_status", "author": username, "description": status,
                "content": {"status": status, "activity": activity, "server": server,
                            "last_seen": chrono::Utc::now().timestamp()},
                "downloads": 0
            })),
            Some("resolution=merge-duplicates"),
        )
        .await?;
        Ok(())
    }

    pub async fn presence(&self) -> Result<BTreeMap<String, Presence>> {
        let rows = self
            .get(
                "cloud_configs",
                &[("name", "eq.player_status".into()), ("select", "*".into())],
            )
            .await?;
        Ok(parse_presence(&rows, chrono::Utc::now().timestamp()))
    }

    // Friends
    pub async fn friends(&self, me: &str) -> Result<FriendsData> {
        let me = validate_user(me)?;
        let q = quoted(&me);
        // Same public directory as the website search: `profiles`, never legacy `accounts`
        // (which still lists deleted/old nicknames and exposes private columns).
        let users_q = [
            ("select", "username,display_name,avatar_path".to_string()),
            ("username", "not.is.null".to_string()),
            ("order", "username.asc".to_string()),
            ("limit", "1000".to_string()),
        ];
        let accepted_q = [
            ("status", "eq.accepted".to_string()),
            ("or", format!("(sender.eq.{q},receiver.eq.{q})")),
            ("select", "sender,receiver".to_string()),
        ];
        let incoming_q = [
            ("receiver", format!("eq.{me}")),
            ("status", "eq.pending".to_string()),
            ("select", "id,sender,created_at".to_string()),
        ];
        let outgoing_q = [
            ("sender", format!("eq.{me}")),
            ("status", "eq.pending".to_string()),
            ("select", "id,receiver,created_at".to_string()),
        ];
        let (users, accepted, incoming, outgoing, presence) = tokio::join!(
            self.get("profiles", &users_q),
            self.get("friend_requests", &accepted_q),
            self.get("friend_requests", &incoming_q),
            self.get("friend_requests", &outgoing_q),
            self.presence(),
        );
        let accepted = accepted?;
        let rows = users
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let users: Vec<String> = rows
            .iter()
            .filter_map(|u| u.get("username").and_then(Value::as_str).map(str::to_owned))
            .filter(|u| !u.is_empty())
            .collect();
        let profiles = parse_profiles(&rows, &self.base);
        Ok(FriendsData {
            friends: parse_friends(&accepted, &me),
            incoming: parse_requests(&incoming.unwrap_or(Value::Null), "sender"),
            outgoing: parse_requests(&outgoing.unwrap_or(Value::Null), "receiver"),
            users,
            profiles,
            presence: presence.unwrap_or_default(),
            me,
        })
    }

    pub async fn send_friend_request(&self, me: &str, target: &str) -> Result<String> {
        let me = validate_user(me)?;
        let target = validate_user(target)?;
        ensure!(
            !me.eq_ignore_ascii_case(&target),
            "Не можна надіслати заявку самому собі"
        );
        let (a, b) = (quoted(&me), quoted(&target));
        let existing = self
            .get(
                "friend_requests",
                &[
                    (
                        "or",
                        format!("(and(sender.eq.{a},receiver.eq.{b}),and(sender.eq.{b},receiver.eq.{a}))"),
                    ),
                    ("select", "id,status".into()),
                ],
            )
            .await?;
        if let Some(first) = existing.as_array().and_then(|a| a.first()) {
            if text(first, "status", "") == "accepted" {
                bail!("Ви вже є друзями!");
            }
            bail!("Заявку в друзі вже надіслано!");
        }
        self.call(
            Method::POST,
            "friend_requests",
            &[],
            Some(json!({"sender": me, "receiver": target, "status": "pending"})),
            None,
        )
        .await?;
        Ok(target)
    }

    /// Only the receiver can accept (filter by both id and receiver).
    pub async fn accept_request(&self, me: &str, id: &Value) -> Result<()> {
        let me = validate_user(me)?;
        let id = validate_row_id(id)?;
        self.call(
            Method::PATCH,
            "friend_requests",
            &[("id", format!("eq.{id}")), ("receiver", format!("eq.{me}"))],
            Some(json!({"status": "accepted"})),
            None,
        )
        .await?;
        Ok(())
    }

    /// Decline (as receiver) or cancel (as sender); never another pair's row.
    pub async fn delete_request(&self, me: &str, id: &Value) -> Result<()> {
        let me = quoted(&validate_user(me)?);
        let id = validate_row_id(id)?;
        self.call(
            Method::DELETE,
            "friend_requests",
            &[
                ("id", format!("eq.{id}")),
                ("or", format!("(sender.eq.{me},receiver.eq.{me})")),
            ],
            None,
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn remove_friend(&self, me: &str, other: &str) -> Result<()> {
        let (a, b) = (quoted(&validate_user(me)?), quoted(&validate_user(other)?));
        self.call(
            Method::DELETE,
            "friend_requests",
            &[(
                "or",
                format!("(and(sender.eq.{a},receiver.eq.{b}),and(sender.eq.{b},receiver.eq.{a}))"),
            )],
            None,
            None,
        )
        .await?;
        Ok(())
    }

    /// Cosmetics chosen on the website: `cloud_configs` row
    /// `COSMETICS_<UPPER(nick)>` (see lunarix-site `docs/LAUNCHER_SHARED_DATA.md`).
    /// `Ok(None)` = nothing saved yet, keep the game's local file as is.
    pub async fn cosmetic_loadout(&self, username: &str) -> Result<Option<Map<String, Value>>> {
        let me = validate_user(username)?;
        let rows = self
            .get(
                "cloud_configs",
                &[
                    ("id", format!("eq.COSMETICS_{}", me.to_uppercase())),
                    ("name", "eq.cosmetic_loadout".into()),
                    ("select", "content".into()),
                    ("limit", "1".into()),
                ],
            )
            .await?;
        Ok(loadout_from_rows(&rows))
    }

    // Community resource packs
    pub async fn packs(&self) -> Result<Vec<CommunityPack>> {
        let rows = self
            .get(
                "cloud_configs",
                &[
                    ("name", "eq.resourcepack".into()),
                    ("order", "created_at.desc".into()),
                ],
            )
            .await?;
        Ok(parse_packs(&rows))
    }

    pub async fn publish_pack(
        &self,
        name: &str,
        author: &str,
        url: &str,
        description: &str,
    ) -> Result<String> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Назва ресурспаку не може бути порожньою!");
        ensure!(name.chars().count() <= 64, "Назва ресурспаку занадто довга");
        crate::catalog::community_url(url.trim())
            .map_err(|_| anyhow!("Вкажіть пряме HTTPS-посилання на завантаження (.zip)!"))?;
        let author = validate_user(author)?;
        let id = format!("RP_{}", share_code());
        self.call(
            Method::POST,
            "cloud_configs",
            &[],
            Some(json!({
                "id": id, "name": "resourcepack", "author": author, "description": name,
                "content": {"pack_name": name, "author": author, "description": description.trim(),
                            "file_url": url.trim(), "file_name": pack_file_name(name)},
                "downloads": 0
            })),
            None,
        )
        .await?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn mojibake_is_repaired_and_normal_cyrillic_is_kept() {
        let broken: String = encoding_rs::WINDOWS_1251
            .decode("Привіт".as_bytes())
            .0
            .into();
        assert_eq!(fix_mojibake(&broken), "Привіт");
        assert_eq!(fix_mojibake("Слава Україні"), "Слава Україні");
        let latin: String = "Привет".as_bytes().iter().map(|b| *b as char).collect();
        assert_eq!(fix_mojibake(&latin), "Привет");
        let value = sanitize(json!({broken.clone(): [broken.clone(), 1]}));
        assert_eq!(value, json!({"Привіт": ["Привіт", 1]}));
    }

    #[test]
    fn configs_filter_internal_rows_like_python() {
        let rows = json!([
            {"id":"ABC123","name":"PvP","author":"A","downloads":3,"content":"{\"modules\":{}}"},
            {"id":"CHAT_1","name":"global_chat"},
            {"id":"X1Y2Z3","name":"player_status"},
            {"id":"RP_AAAAAA","name":"Pack"},
        ]);
        let configs = parse_configs(&rows);
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].content, json!({"modules":{}}));
        assert_eq!(configs[0].downloads, 3);
    }

    #[test]
    fn validation_blocks_filter_injection() {
        assert!(validate_user("ok_name").is_ok());
        for bad in ["", "a,b", "x)", "\"q", "a\\b", "line\nbreak"] {
            assert!(validate_user(bad).is_err(), "{bad}");
        }
        assert_eq!(validate_code(" abc123 ").unwrap(), "ABC123");
        assert!(validate_code("AB&id=1").is_err());
        assert!(validate_row_id(&json!(42)).is_ok());
        assert!(validate_row_id(&json!("1;drop")).is_err());
        assert!(validate_chat(&"x".repeat(301)).is_err());
        assert!(validate_chat("  ").is_err());
        let code = share_code();
        assert_eq!(code.len(), 6);
        assert!(validate_code(&code).is_ok());
    }

    #[test]
    fn presence_uses_130_second_window() {
        let rows = json!([
            {"author":"On","content":{"status":"online","last_seen":1000}},
            {"author":"Srv","content":{"status":"in_game","server":"mc.example","last_seen":1000}},
            {"author":"Solo","content":{"status":"in_game","activity":"Singleplayer","last_seen":1000}},
            {"author":"Old","content":{"status":"online","last_seen":800}},
            {"author":"Off","content":{"status":"offline","last_seen":1000}},
        ]);
        let p = parse_presence(&rows, 1100);
        assert!(p["on"].is_online && !p["on"].in_game);
        assert_eq!(p["srv"].text, "Грає на сервері: mc.example");
        assert!(p["solo"].text.contains("Singleplayer"));
        assert!(!p["old"].is_online && !p["off"].is_online);
        assert_eq!(p["old"].server, "");
    }

    #[test]
    fn friends_chat_and_packs_parse() {
        let rows = json!([{"sender":"Me","receiver":"Bob"},{"sender":"amy","receiver":"me"},{"sender":"bob","receiver":"Me"}]);
        assert_eq!(parse_friends(&rows, "me"), vec!["amy", "Bob"]);
        let chat = parse_chat(&json!([
            {"author":"B","content":{"message":"second"},"created_at":"2"},
            {"author":"A","description":"first","created_at":"1"}
        ]));
        assert_eq!(chat[0].text, "first");
        assert_eq!(chat[1].text, "second");
        let packs = parse_packs(
            &json!([{"id":"RP_X","author":"A","content":{"pack_name":"Faithful","file_url":"https://e.x/p.zip"}}]),
        );
        assert_eq!(packs[0].name, "Faithful");
        assert_eq!(packs[0].file_name, "pack.zip");
        assert_eq!(pack_file_name("Faithful PvP 64x"), "Faithful_PvP_64x.zip");
        assert_eq!(pack_file_name("../.."), "pack.zip");
    }

    /// Loopback PostgREST fixture: author comes from the caller, filters are quoted.
    #[tokio::test]
    async fn writes_send_session_author_and_quoted_filters() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = vec![0u8; 16384];
                let n = stream.read(&mut buf).unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let body = if seen.len() == 1 { "[]" } else { "" };
                write!(
                    stream,
                    "HTTP/1.1 201 Created\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        let social = Social::with_base(format!("http://{addr}"));
        social.send_friend_request("Me", "Bob").await.unwrap();
        social.send_chat("Me", "привіт").await.unwrap();
        let seen = server.join().unwrap();
        assert!(seen[0].contains("%22Me%22"), "{}", seen[0]);
        assert!(seen[1].contains("\"sender\":\"Me\""));
        assert!(seen[2].contains("\"author\":\"Me\"") && seen[2].contains("global_chat"));
        assert!(!seen.iter().any(|r| r.contains("service_role")));
    }
}
