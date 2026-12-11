//! Mods and resource packs from Modrinth / CurseForge / the community catalogue
//! (Python `core/modrinth.py`, `core/curseforge.py`, community packs), plus
//! cached images (project icons, Minecraft skin heads) as `data:` URLs so the
//! strict CSP (`img-src 'self' data:`) stays unchanged.
//!
//! Every download: HTTPS, host allowlist checked on each redirect, bounded
//! size, `.part` file, SHA-1 verification when the source publishes one and an
//! atomic rename; filenames are reduced to a single safe path component.
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::Engine;
use futures_util::StreamExt;
use reqwest::{header, Client, Url};
use serde::Serialize;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::io::AsyncWriteExt;

pub const GAME_VERSION: &str = "1.21.11";
const USER_AGENT: &str = concat!(
    "LunarixLauncher/",
    env!("CARGO_PKG_VERSION"),
    " (contact@lunarix.client)"
);
const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_IMAGE: usize = 1024 * 1024;
const PAGE: u32 = 6;
/// Not in source: provided at build time (`LUNARIX_CURSEFORGE_API_KEY`) or at
/// runtime by the same environment variable. Without it CurseForge is hidden.
const BUILD_CF_KEY: Option<&str> = option_env!("LUNARIX_CURSEFORGE_API_KEY");

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Mod,
    ResourcePack,
}

impl Kind {
    pub fn parse(kind: &str) -> Result<Self> {
        match kind {
            "mod" => Ok(Self::Mod),
            "resourcepack" => Ok(Self::ResourcePack),
            _ => bail!("Невідомий тип вмісту"),
        }
    }
    pub fn folder(self) -> &'static str {
        match self {
            Self::Mod => "mods",
            Self::ResourcePack => "resourcepacks",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    pub id: String,
    pub title: String,
    pub description: String,
    pub author: String,
    pub downloads: u64,
    pub icon_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Page {
    pub hits: Vec<Hit>,
    pub total: u64,
    pub page: u32,
    pub pages: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InstalledFile {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileChoice {
    pub filename: String,
    pub url: String,
    pub size: u64,
    pub sha1: Option<String>,
}

pub fn curseforge_key() -> Option<String> {
    std::env::var("LUNARIX_CURSEFORGE_API_KEY")
        .ok()
        .or_else(|| BUILD_CF_KEY.map(str::to_owned))
        .filter(|k| !k.trim().is_empty())
}

pub fn curseforge_available() -> bool {
    curseforge_key().is_some()
}

// ── Pure helpers ─────────────────────────────────────────────────────────────

/// One path component, no traversal/hidden/reserved names, expected extension.
pub fn safe_file_name(name: &str, extensions: &[&str]) -> Result<String> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.len() <= 160
            && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
            && !name.chars().any(char::is_control)
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name.ends_with(' ')
            && !name.contains(".."),
        "Некоректна назва файлу"
    );
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or_default();
    ensure!(
        !["con", "prn", "aux", "nul"].contains(&stem)
            && !((stem.starts_with("com") || stem.starts_with("lpt"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit()),
        "Некоректна назва файлу"
    );
    ensure!(
        extensions.iter().any(|ext| lower.ends_with(ext)),
        "Непідтримуваний тип файлу"
    );
    Ok(name.into())
}

fn host_allowed(host: &str, hosts: &[&str]) -> bool {
    hosts.contains(&host)
}

fn checked(raw: &str, hosts: &[&str]) -> Result<Url> {
    let url = Url::parse(raw).context("Некоректне посилання")?;
    #[cfg(test)]
    if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
        return Ok(url);
    }
    ensure!(url.scheme() == "https", "Потрібне HTTPS-посилання");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Посилання з обліковими даними заборонені"
    );
    ensure!(url.port().is_none_or(|p| p == 443), "Нестандартний порт");
    let host = url.host_str().context("Посилання без хоста")?;
    ensure!(
        hosts.is_empty() || host_allowed(host, hosts),
        "Недовірений хост завантаження"
    );
    Ok(url)
}

/// Community packs are user links (Python accepted any): HTTPS only, no
/// credentials, no literal/private IPs or localhost.
pub fn community_url(raw: &str) -> Result<Url> {
    let url = checked(raw, &[])?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    ensure!(
        host.contains('.')
            && !host.ends_with(".local")
            && !host.ends_with(".internal")
            && host != "localhost"
            && host.parse::<std::net::IpAddr>().is_err()
            && !host.starts_with('['),
        "Недозволений хост"
    );
    Ok(url)
}

const MODRINTH_HOSTS: &[&str] = &["api.modrinth.com", "cdn.modrinth.com"];
const CURSEFORGE_HOSTS: &[&str] = &[
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
    "media.forgecdn.net",
];
const IMAGE_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "media.forgecdn.net",
    "mediafilez.forgecdn.net",
    "minotar.net",
    "crafatar.com",
    // Public `avatars` bucket of the Lunarix project (site profile pictures).
    "bgbglvqfrfswopxukdga.supabase.co",
];

pub fn modrinth_search_url(kind: Kind, query: &str, page: u32) -> Result<Url> {
    let facets = match kind {
        Kind::Mod => {
            format!(r#"[["categories:fabric"],["versions:{GAME_VERSION}"],["project_type:mod"]]"#)
        }
        Kind::ResourcePack => r#"[["project_type:resourcepack"]]"#.to_owned(),
    };
    Ok(Url::parse_with_params(
        "https://api.modrinth.com/v2/search",
        &[
            ("query", query.trim().to_string()),
            ("facets", facets),
            ("limit", PAGE.to_string()),
            ("offset", (page * PAGE).to_string()),
            ("index", "downloads".into()),
        ],
    )?)
}

pub fn parse_modrinth_page(data: &Value, page: u32) -> Page {
    let hits = data["hits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| {
            let id = h["slug"].as_str().or(h["project_id"].as_str())?;
            Some(Hit {
                id: id.into(),
                title: h["title"].as_str().unwrap_or("Без назви").into(),
                description: h["description"].as_str().unwrap_or_default().into(),
                author: h["author"].as_str().unwrap_or_default().into(),
                downloads: h["downloads"].as_u64().unwrap_or(0),
                icon_url: h["icon_url"].as_str().unwrap_or_default().into(),
            })
        })
        .collect();
    page_of(hits, data["total_hits"].as_u64().unwrap_or(0), page)
}

pub fn parse_curseforge_page(data: &Value, page: u32) -> Page {
    let hits: Vec<Hit> = data["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(Hit {
                id: m["id"].as_u64()?.to_string(),
                title: m["name"].as_str().unwrap_or("Без назви").into(),
                description: m["summary"].as_str().unwrap_or_default().into(),
                author: m["authors"][0]["name"].as_str().unwrap_or_default().into(),
                downloads: m["downloadCount"].as_f64().unwrap_or(0.0) as u64,
                icon_url: m["logo"]["thumbnailUrl"]
                    .as_str()
                    .or(m["logo"]["url"].as_str())
                    .unwrap_or_default()
                    .into(),
            })
        })
        .collect();
    let total = data["pagination"]["totalCount"]
        .as_u64()
        .unwrap_or(hits.len() as u64);
    page_of(hits, total, page)
}

fn page_of(hits: Vec<Hit>, total: u64, page: u32) -> Page {
    let pages = (total.div_ceil(PAGE as u64)).clamp(1, 10_000) as u32;
    Page {
        hits,
        total,
        page,
        pages,
    }
}

/// Python `get_mod_download_info` / `get_resourcepack_download_info`.
pub fn pick_modrinth_file(versions: &Value, kind: Kind) -> Option<FileChoice> {
    let files = versions.as_array()?.first()?["files"].as_array()?;
    let choose = |f: &Value| FileChoice {
        filename: f["filename"].as_str().unwrap_or_default().into(),
        url: f["url"].as_str().unwrap_or_default().into(),
        size: f["size"].as_u64().unwrap_or(0),
        sha1: f["hashes"]["sha1"].as_str().map(str::to_owned),
    };
    let wanted: &[&str] = match kind {
        Kind::Mod => &[".jar"],
        Kind::ResourcePack => &[".zip", ".jar"],
    };
    files
        .iter()
        .find(|f| {
            let name = f["filename"].as_str().unwrap_or_default();
            wanted.iter().any(|ext| name.ends_with(ext))
        })
        .or(if kind == Kind::ResourcePack {
            files.first()
        } else {
            None
        })
        .map(choose)
}

fn forge_cdn(id: u64, name: &str) -> String {
    let id = id.to_string();
    let (a, b) = id.split_at(id.len().min(4));
    let b = b.trim_start_matches('0');
    format!(
        "https://edge.forgecdn.net/files/{a}/{}/{}",
        if b.is_empty() { "0" } else { b },
        urlencoding_component(name)
    )
}

fn urlencoding_component(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Python `get_curseforge_best_file` (manual filtering branch + extension).
pub fn pick_curseforge_file(files: &[Value], kind: Kind) -> Option<FileChoice> {
    let targets = [GAME_VERSION, "1.21.1", "1.21"];
    let lower = |v: &Value| -> (Vec<String>, String) {
        (
            v["gameVersions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect(),
            v["fileName"].as_str().unwrap_or_default().to_lowercase(),
        )
    };
    let version_match = |gv: &[String], name: &str| {
        targets
            .iter()
            .any(|t| gv.iter().any(|g| g == t) || name.contains(t))
    };
    let mut matched: Vec<&Value> = files
        .iter()
        .filter(|f| {
            let (gv, name) = lower(f);
            if kind == Kind::Mod {
                let fabric = gv.iter().any(|g| g == "fabric") || name.contains("fabric");
                let other = name.contains("forge") || name.contains("neoforge");
                if other && !fabric {
                    return false;
                }
                version_match(&gv, &name) && fabric
            } else {
                version_match(&gv, &name)
            }
        })
        .collect();
    if matched.is_empty() && kind == Kind::ResourcePack {
        matched = files.iter().collect();
    }
    let ext = match kind {
        Kind::Mod => ".jar",
        Kind::ResourcePack => ".zip",
    };
    let file = matched
        .iter()
        .find(|f| lower(f).1.ends_with(ext))
        .or(matched.first())?;
    let name = file["fileName"].as_str()?.to_owned();
    let url = match file["downloadUrl"].as_str() {
        Some(url) if !url.is_empty() => url.to_owned(),
        _ => forge_cdn(file["id"].as_u64()?, &name),
    };
    let sha1 = file["hashes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|h| h["algo"].as_u64() == Some(1))
        .and_then(|h| h["value"].as_str())
        .map(str::to_owned);
    Some(FileChoice {
        filename: name,
        url,
        size: file["fileLength"].as_u64().unwrap_or(0),
        sha1,
    })
}

pub fn list_installed(game_dir: &Path, kind: Kind) -> Vec<InstalledFile> {
    let exts: &[&str] = match kind {
        Kind::Mod => &[".jar"],
        Kind::ResourcePack => &[".zip", ".jar"],
    };
    let mut files: Vec<InstalledFile> = std::fs::read_dir(game_dir.join(kind.folder()))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            let meta = e.metadata().ok()?;
            (meta.is_file() && exts.iter().any(|x| lower.ends_with(x))).then_some(InstalledFile {
                name,
                size: meta.len(),
            })
        })
        .collect();
    files.sort_by_key(|f| f.name.to_lowercase());
    files
}

// ── Network ──────────────────────────────────────────────────────────────────

pub struct Catalog {
    client: Option<Client>,
    cache_dir: PathBuf,
}

impl Catalog {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(300))
                .user_agent(USER_AGENT)
                .build()
                .ok(),
            cache_dir,
        }
    }

    fn client(&self) -> Result<&Client> {
        self.client
            .as_ref()
            .ok_or_else(|| anyhow!("Мережа недоступна"))
    }

    async fn get(&self, url: Url, hosts: &[&str], cf_key: bool) -> Result<reqwest::Response> {
        let mut url = url;
        for _ in 0..6 {
            let mut request = self.client()?.get(url.clone());
            if cf_key && url.host_str() == Some("api.curseforge.com") {
                let key = curseforge_key().context("CurseForge недоступний у цій збірці")?;
                request = request.header("x-api-key", key);
            }
            let resp = request
                .header(header::ACCEPT, "application/json, */*")
                .send()
                .await
                .map_err(|_| anyhow!("Не вдалося з’єднатися з каталогом"))?;
            if resp.status().is_redirection() {
                let location = resp
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .context("Перенаправлення без адреси")?;
                let next = url.join(location)?;
                url = if hosts.is_empty() {
                    community_url(next.as_str())?
                } else {
                    checked(next.as_str(), hosts)?
                };
                continue;
            }
            ensure!(
                resp.status().is_success(),
                "Каталог відповів помилкою ({})",
                resp.status().as_u16()
            );
            return Ok(resp);
        }
        bail!("Забагато перенаправлень")
    }

    async fn json(&self, url: Url, hosts: &[&str]) -> Result<Value> {
        let resp = self.get(url, hosts, true).await?;
        ensure!(
            resp.content_length().unwrap_or(0) <= 16 * 1024 * 1024,
            "Відповідь завелика"
        );
        let bytes = resp.bytes().await?;
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .context("Некоректна відповідь каталогу")
    }

    pub async fn search(&self, source: &str, kind: Kind, query: &str, page: u32) -> Result<Page> {
        ensure!(query.chars().count() <= 100, "Запит задовгий");
        let page = page.min(1000);
        match source {
            "modrinth" => {
                let data = self
                    .json(modrinth_search_url(kind, query, page)?, MODRINTH_HOSTS)
                    .await?;
                Ok(parse_modrinth_page(&data, page))
            }
            "curseforge" => {
                let class = if kind == Kind::Mod { "6" } else { "12" };
                let mut params = vec![
                    ("gameId", "432".to_string()),
                    ("classId", class.into()),
                    ("pageSize", PAGE.to_string()),
                    ("index", (page * PAGE).to_string()),
                    ("sortField", "2".into()),
                    ("sortOrder", "desc".into()),
                ];
                if !query.trim().is_empty() {
                    params.push(("searchFilter", query.trim().into()));
                }
                if kind == Kind::Mod {
                    params.push(("modLoaderType", "4".into()));
                }
                let url = |version: Option<&str>| {
                    let mut p = params.clone();
                    if let Some(v) = version {
                        p.push(("gameVersion", v.into()));
                    }
                    Url::parse_with_params("https://api.curseforge.com/v1/mods/search", &p)
                };
                let hosts = &["api.curseforge.com"];
                if kind == Kind::Mod {
                    let data = self.json(url(Some(GAME_VERSION))?, hosts).await?;
                    if data["data"].as_array().is_some_and(|d| !d.is_empty()) {
                        return Ok(parse_curseforge_page(&data, page));
                    }
                    let data = self.json(url(Some("1.21.1"))?, hosts).await?;
                    return Ok(parse_curseforge_page(&data, page));
                }
                let data = self.json(url(None)?, hosts).await?;
                Ok(parse_curseforge_page(&data, page))
            }
            _ => bail!("Невідоме джерело"),
        }
    }

    async fn resolve(
        &self,
        source: &str,
        kind: Kind,
        id: &str,
    ) -> Result<(FileChoice, Vec<&'static str>)> {
        match source {
            "modrinth" => {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 64
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                    "Некоректний проєкт"
                );
                let mut url =
                    Url::parse(&format!("https://api.modrinth.com/v2/project/{id}/version"))?;
                if kind == Kind::Mod {
                    url.query_pairs_mut()
                        .append_pair("game_versions", &format!(r#"["{GAME_VERSION}"]"#))
                        .append_pair("loaders", r#"["fabric"]"#);
                }
                let versions = self.json(url, MODRINTH_HOSTS).await?;
                let file = pick_modrinth_file(&versions, kind).with_context(|| {
                    if kind == Kind::Mod {
                        format!("Не знайдено файлу для Fabric {GAME_VERSION}")
                    } else {
                        "Не знайдено файлу ресурспаку на Modrinth".into()
                    }
                })?;
                Ok((file, MODRINTH_HOSTS.to_vec()))
            }
            "curseforge" => {
                let id: u64 = id.parse().context("Некоректний проєкт")?;
                let hosts = &["api.curseforge.com"];
                let mut files = Vec::new();
                let versions: &[Option<&str>] = if kind == Kind::Mod {
                    &[Some(GAME_VERSION), Some("1.21.1"), Some("1.21")]
                } else {
                    &[]
                };
                for version in versions {
                    let mut params = vec![
                        ("pageSize", "20".to_string()),
                        ("modLoaderType", "4".into()),
                    ];
                    if let Some(v) = version {
                        params.push(("gameVersion", (*v).into()));
                    }
                    let url = Url::parse_with_params(
                        &format!("https://api.curseforge.com/v1/mods/{id}/files"),
                        &params,
                    )?;
                    let data = self.json(url, hosts).await?;
                    if let Some(list) = data["data"].as_array().filter(|l| !l.is_empty()) {
                        files = list.clone();
                        break;
                    }
                }
                if files.is_empty() {
                    let url = Url::parse_with_params(
                        &format!("https://api.curseforge.com/v1/mods/{id}/files"),
                        &[("pageSize", "50")],
                    )?;
                    files = self.json(url, hosts).await?["data"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                }
                let file = pick_curseforge_file(&files, kind)
                    .context("Не знайдено доступного файлу для завантаження на CurseForge")?;
                Ok((file, CURSEFORGE_HOSTS.to_vec()))
            }
            _ => bail!("Невідоме джерело"),
        }
    }

    /// Install a catalogue project into `<game>/mods` or `<game>/resourcepacks`.
    pub async fn install(
        &self,
        game_dir: &Path,
        source: &str,
        kind: Kind,
        id: &str,
        cancel: Arc<AtomicBool>,
        progress: &(dyn Fn(f64, &str) + Send + Sync),
    ) -> Result<String> {
        let (file, hosts) = self.resolve(source, kind, id).await?;
        let exts: &[&str] = match kind {
            Kind::Mod => &[".jar"],
            Kind::ResourcePack => &[".zip", ".jar"],
        };
        let name = safe_file_name(&file.filename, exts)?;
        let url = checked(&file.url, &hosts)?;
        let target = game_dir.join(kind.folder());
        self.download(
            url,
            &hosts,
            &target,
            &name,
            file.sha1.as_deref(),
            cancel,
            progress,
        )
        .await?;
        Ok(name)
    }

    pub async fn install_community(
        &self,
        game_dir: &Path,
        url: &str,
        file_name: &str,
        cancel: Arc<AtomicBool>,
        progress: &(dyn Fn(f64, &str) + Send + Sync),
    ) -> Result<String> {
        let url = community_url(url)?;
        let mut name = file_name.trim().to_owned();
        if !name.to_ascii_lowercase().ends_with(".zip") {
            name.push_str(".zip");
        }
        let name = safe_file_name(&name, &[".zip"])?;
        self.download(
            url,
            &[],
            &game_dir.join("resourcepacks"),
            &name,
            None,
            cancel,
            progress,
        )
        .await?;
        Ok(name)
    }

    #[allow(clippy::too_many_arguments)]
    async fn download(
        &self,
        url: Url,
        hosts: &[&str],
        dir: &Path,
        name: &str,
        sha1: Option<&str>,
        cancel: Arc<AtomicBool>,
        progress: &(dyn Fn(f64, &str) + Send + Sync),
    ) -> Result<PathBuf> {
        if let Some(hash) = sha1 {
            ensure!(
                hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "Некоректний SHA-1 у каталозі"
            );
        }
        tokio::fs::create_dir_all(dir)
            .await
            .context("Не вдалося створити папку")?;
        let dir = tokio::fs::canonicalize(dir).await?;
        let target = dir.join(name);
        ensure!(
            !tokio::fs::symlink_metadata(&target)
                .await
                .is_ok_and(|m| m.file_type().is_symlink()),
            "Посилання у папці гри заборонені"
        );
        let part = dir.join(format!(".{name}.{}.part", uuid::Uuid::new_v4().simple()));
        let result = async {
            let resp = self.get(url, hosts, false).await?;
            let total = resp.content_length().unwrap_or(0);
            ensure!(total <= MAX_FILE, "Файл завеликий");
            let mut file = tokio::fs::File::create(&part).await?;
            let mut hasher = Sha1::new();
            let mut done = 0u64;
            let mut first = Vec::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                ensure!(!cancel.load(Ordering::Acquire), "Завантаження скасовано");
                let chunk = chunk.map_err(|_| anyhow!("Завантаження перервано"))?;
                done += chunk.len() as u64;
                ensure!(done <= MAX_FILE, "Файл завеликий");
                if first.len() < 4 {
                    first.extend_from_slice(&chunk[..chunk.len().min(4 - first.len())]);
                }
                hasher.update(&chunk);
                file.write_all(&chunk).await?;
                if total > 0 {
                    progress(done as f64 * 100.0 / total as f64, name);
                }
            }
            file.flush().await?;
            file.sync_all().await?;
            drop(file);
            ensure!(done > 0, "Порожній файл");
            ensure!(first.starts_with(b"PK"), "Файл не є архівом JAR/ZIP");
            if let Some(expected) = sha1 {
                ensure!(
                    format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(expected),
                    "Контрольна сума SHA-1 не збігається"
                );
            }
            crate::config::atomic_replace(&part, &target)?;
            progress(100.0, name);
            Ok(target.clone())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        result
    }

    /// Cached image as a `data:` URL. Unknown hosts/types are refused.
    pub async fn image(&self, url: &str) -> Result<String> {
        let parsed = checked(url, IMAGE_HOSTS)?;
        let key = format!("{:x}", Sha1::digest(parsed.as_str().as_bytes()));
        let cache = self.cache_dir.join("thumbs").join(&key);
        if let Ok(bytes) = tokio::fs::read(&cache).await {
            if let Some(url) = image_data_url(&bytes) {
                return Ok(url);
            }
        }
        let resp = self.get(parsed, IMAGE_HOSTS, false).await?;
        ensure!(
            resp.content_length().unwrap_or(0) <= MAX_IMAGE as u64,
            "Зображення завелике"
        );
        let bytes = resp.bytes().await?;
        ensure!(bytes.len() <= MAX_IMAGE, "Зображення завелике");
        let data = image_data_url(&bytes).context("Непідтримуваний формат зображення")?;
        if let Some(parent) = cache.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let _ = tokio::fs::write(&cache, &bytes).await;
        Ok(data)
    }

    /// Python `fetch_skin_head`: minotar, then crafatar; UI falls back to Steve.
    pub async fn skin_head(&self, username: &str, size: u32) -> Result<String> {
        let name = username.trim();
        ensure!(
            !name.is_empty()
                && name.len() <= 32
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "Немає скіна"
        );
        let size = size.clamp(16, 128);
        match self
            .image(&format!("https://minotar.net/helm/{name}/{size}.png"))
            .await
        {
            Ok(url) => Ok(url),
            Err(_) => {
                self.image(&format!(
                    "https://crafatar.com/avatars/{name}?size={size}&overlay=true"
                ))
                .await
            }
        }
    }
}

pub fn image_data_url(bytes: &[u8]) -> Option<String> {
    let mime = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};

    #[test]
    fn filenames_are_single_safe_components() {
        assert!(safe_file_name("sodium-0.8.jar", &[".jar"]).is_ok());
        for bad in [
            "../evil.jar",
            "a/b.jar",
            "a\\b.jar",
            ".hidden.jar",
            "CON.jar",
            "com1.jar",
            "x.exe",
            "",
            "C:evil.jar",
        ] {
            assert!(safe_file_name(bad, &[".jar"]).is_err(), "{bad}");
        }
    }

    #[test]
    fn hosts_are_allowlisted_and_community_links_are_public_https() {
        assert!(checked("https://cdn.modrinth.com/a.jar", MODRINTH_HOSTS).is_ok());
        assert!(checked("https://evil.example/a.jar", MODRINTH_HOSTS).is_err());
        assert!(checked("http://cdn.modrinth.com/a.jar", MODRINTH_HOSTS).is_err());
        assert!(checked("https://u:p@cdn.modrinth.com/a.jar", MODRINTH_HOSTS).is_err());
        assert!(community_url("https://github.com/me/pack.zip").is_ok());
        for bad in [
            "http://github.com/p.zip",
            "https://localhost/p.zip",
            "https://192.168.1.1/p.zip",
            "https://[::1]/p.zip",
            "file:///C:/x.zip",
        ] {
            assert!(community_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn modrinth_query_and_parsing_match_python() {
        let url = modrinth_search_url(Kind::Mod, "iris", 2).unwrap();
        let q = url.query().unwrap();
        assert!(q.contains("offset=12") && q.contains("limit=6") && q.contains("index=downloads"));
        assert!(url.as_str().contains("versions%3A1.21.11"));
        let page = parse_modrinth_page(
            &json!({"hits":[{"slug":"iris","title":"Iris","downloads":5}],"total_hits":13}),
            0,
        );
        assert_eq!(page.pages, 3);
        assert_eq!(page.hits[0].id, "iris");
        let versions = json!([{"files":[{"filename":"a.txt","url":"u0"},{"filename":"a.jar","url":"u","size":3,"hashes":{"sha1":"x"}}]}]);
        let file = pick_modrinth_file(&versions, Kind::Mod).unwrap();
        assert_eq!(file.filename, "a.jar");
        assert_eq!(file.sha1.as_deref(), Some("x"));
        assert!(pick_modrinth_file(
            &json!([{"files":[{"filename":"r.txt","url":"u"}]}]),
            Kind::Mod
        )
        .is_none());
        assert_eq!(
            pick_modrinth_file(
                &json!([{"files":[{"filename":"r.txt","url":"u"}]}]),
                Kind::ResourcePack
            )
            .unwrap()
            .filename,
            "r.txt"
        );
    }

    #[test]
    fn curseforge_file_choice_filters_loader_and_version() {
        let files = vec![
            json!({"id":1,"fileName":"mod-forge-1.21.11.jar","gameVersions":["1.21.11","Forge"]}),
            json!({"id":7_654_321,"fileName":"mod fabric 1.21.11.jar","gameVersions":["1.21.11","Fabric"],
                   "hashes":[{"algo":2,"value":"m"},{"algo":1,"value":"s"}]}),
        ];
        let file = pick_curseforge_file(&files, Kind::Mod).unwrap();
        assert_eq!(file.filename, "mod fabric 1.21.11.jar");
        assert_eq!(
            file.url,
            "https://edge.forgecdn.net/files/7654/321/mod%20fabric%201.21.11.jar"
        );
        assert_eq!(file.sha1.as_deref(), Some("s"));
        assert!(pick_curseforge_file(&files[..1], Kind::Mod).is_none());
        let page = parse_curseforge_page(
            &json!({"data":[{"id":5,"name":"P","downloadCount":10.0,"logo":{"thumbnailUrl":"https://media.forgecdn.net/x.png"}}],
                    "pagination":{"totalCount":7}}),
            1,
        );
        assert_eq!((page.pages, page.hits[0].id.as_str()), (2, "5"));
        assert_eq!(
            forge_cdn(1_000_050, "a.zip"),
            "https://edge.forgecdn.net/files/1000/50/a.zip"
        );
    }

    #[test]
    fn image_types_are_sniffed() {
        assert!(image_data_url(b"\x89PNGxxxx")
            .unwrap()
            .starts_with("data:image/png"));
        assert!(image_data_url(b"<svg onload=alert(1)>").is_none());
    }

    fn serve(body: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        format!("http://{addr}/file")
    }

    #[tokio::test]
    async fn download_verifies_sha1_archive_and_cleans_parts() {
        let dir = std::env::temp_dir().join(format!("lunarix-catalog-{}", uuid::Uuid::new_v4()));
        let catalog = Catalog::new(dir.join("cache"));
        let cancel = Arc::new(AtomicBool::new(false));
        let body = b"PK\x03\x04fixture".to_vec();
        let sha = format!("{:x}", Sha1::digest(&body));
        let url = Url::parse(&serve(body.clone())).unwrap();
        let out = catalog
            .download(
                url,
                &[],
                &dir.join("mods"),
                "a.jar",
                Some(&sha),
                cancel.clone(),
                &|_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(out).unwrap(), body);
        let url = Url::parse(&serve(body.clone())).unwrap();
        let wrong = "0".repeat(40);
        assert!(catalog
            .download(
                url,
                &[],
                &dir.join("mods"),
                "b.jar",
                Some(&wrong),
                cancel.clone(),
                &|_, _| {}
            )
            .await
            .is_err());
        let url = Url::parse(&serve(b"<html>".to_vec())).unwrap();
        assert!(catalog
            .download(
                url,
                &[],
                &dir.join("mods"),
                "c.jar",
                None,
                cancel,
                &|_, _| {}
            )
            .await
            .is_err());
        let names: Vec<_> = list_installed(&dir, Kind::Mod)
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, vec!["a.jar"]);
        assert_eq!(
            std::fs::read_dir(dir.join("mods")).unwrap().count(),
            1,
            "no .part left"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
