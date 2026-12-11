//! Self-contained Lunarix game installer. Authorization belongs to the caller.
//!
//! All game data (including libraries/assets) lives below `game_dir`. Percent is
//! 0..=100; byte counts describe the current transfer. An error never means
//! "ready": failed libraries/assets are fatal. Existing files are replaced only
//! after validation, and cancellation/aborting the future removes active parts.
//!
//! reqwest cannot override a caller Client's redirect policy per request. The
//! public interface accepts that Client for compatibility, but intentionally
//! uses a fresh, credential-free, HTTPS-only transport with checked redirects.
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::{stream, FutureExt, StreamExt, TryStreamExt};
use reqwest::{header, Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const MC_VERSION: &str = "1.21.11";
pub const VERSION_NAME: &str = "Lunarix Client 1.21.11";
const FABRIC_API_JAR: &str = "fabric-api-0.141.6-1.21.11.jar";
const SODIUM_JAR: &str = "sodium-fabric-0.8.15-beta.1+mc1.21.11.jar";
const API: &str = "https://api.github.com/repos/SoSohik/lunarix-client";
const RAW: &str = "https://raw.githubusercontent.com/SoSohik/lunarix-client/main/";
const USER_AGENT: &str = "LunarixLauncher/1.0";
const MAX_METADATA: usize = 32 * 1024 * 1024;
const STALE_MOD_JARS: &[&str] = &[
    "fabric-api-0.161.0+26.2.jar",
    "sodium-fabric-0.9.2+mc26.2.jar",
    "sodium-fabric-0.8.14+mc1.21.11.jar",
    "Lunarix-Client-26.2-1.0.jar",
    "Lunarix-Client-26.2-1.1.jar",
    "Lunarix-Client-26.2-1.2.jar",
];
const MAVEN_REPOS: &[&str] = &[
    "https://maven.fabricmc.net/",
    "https://repo.spongepowered.org/maven/",
    "https://libraries.minecraft.net/",
    "https://repo1.maven.org/maven2/",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub client_version: String,
    pub minecraft_version: String,
    pub fabric_loader: String,
    #[serde(default)]
    pub files: Vec<ManifestFile>,
    #[serde(default)]
    pub launcher: Option<LauncherManifest>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha1: Option<String>,
    pub url: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherManifest {
    pub version: String,
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub phase: String,
    pub message: String,
    pub percent: f64,
    pub downloaded: u64,
    pub total: u64,
}

#[derive(Debug, Serialize)]
pub struct InstallResult {
    /// Latest GitHub release tag, not the potentially stale client_version.
    pub version: String,
}

type Reporter = Arc<dyn Fn(Progress) + Send + Sync>;

fn transport() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        // No total deadline: client JARs are ~145 MB and a fixed 180 s limit aborted
        // every attempt below ~6.5 Mbit/s (nothing was ever saved). Instead fail only
        // when the server goes silent for 60 s between reads.
        .read_timeout(Duration::from_secs(60))
        .user_agent(USER_AGENT)
        .build()?)
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "Installation cancelled");
    Ok(())
}

async fn cancellable<T>(cancel: &AtomicBool, future: impl Future<Output = T>) -> Result<T> {
    tokio::pin!(future);
    let mut clock = tokio::time::interval(Duration::from_millis(50));
    loop {
        check_cancel(cancel)?;
        tokio::select! {
            value = &mut future => { check_cancel(cancel)?; return Ok(value); }
            _ = clock.tick() => {}
        }
    }
}

fn emit(
    report: &Reporter,
    phase: &str,
    message: impl Into<String>,
    percent: f64,
    bytes: u64,
    total: u64,
) {
    report(Progress {
        phase: phase.into(),
        message: message.into(),
        percent: percent.clamp(0.0, 100.0),
        downloaded: bytes,
        total,
    });
}

/// Exact host allowlist: no arbitrary URLs, HTTP, userinfo, custom ports or fragments.
fn checked_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("Invalid download URL")?;
    // Test-only local HTTP fixture server; absent from production builds.
    #[cfg(test)]
    if url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
    {
        return Ok(url);
    }
    ensure!(url.scheme() == "https", "Download URL must use HTTPS");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "URL credentials are forbidden"
    );
    ensure!(
        url.port().is_none_or(|p| p == 443),
        "Custom download ports are forbidden"
    );
    ensure!(url.fragment().is_none(), "URL fragments are forbidden");
    ensure!(
        matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "api.github.com"
                    | "raw.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
                    | "libraries.minecraft.net"
                    | "resources.download.minecraft.net"
                    | "piston-data.mojang.com"
                    | "piston-meta.mojang.com"
                    | "launchermeta.mojang.com"
                    | "launcher.mojang.com"
                    | "maven.fabricmc.net"
                    | "repo.spongepowered.org"
                    | "repo1.maven.org"
                    | "repo.maven.apache.org"
                    | "api.modrinth.com"
                    | "cdn.modrinth.com"
            )
        ),
        "Untrusted download host"
    );
    Ok(url)
}

/// Check every redirect *before* sending it, including GitHub's signed CDN URLs.
async fn response(
    client: &Client,
    raw: &str,
    accept: &str,
    cancel: &AtomicBool,
) -> Result<Response> {
    let mut url = checked_url(raw)?;
    for _ in 0..=8 {
        let resp = cancellable(
            cancel,
            client
                .get(url.clone())
                .header(header::ACCEPT, accept)
                .send(),
        )
        .await??;
        if resp.status().is_redirection() {
            let location = resp
                .headers()
                .get(header::LOCATION)
                .context("Redirect missing Location")?
                .to_str()?;
            url = checked_url(url.join(location)?.as_str())?;
            continue;
        }
        return Ok(resp.error_for_status()?);
    }
    bail!("Too many download redirects")
}

async fn bytes(client: &Client, url: &str, accept: &str, cancel: &AtomicBool) -> Result<Vec<u8>> {
    let mut last = None;
    for attempt in 0..3 {
        check_cancel(cancel)?;
        let result: Result<Vec<u8>> = async {
            let resp = response(client, url, accept, cancel).await?;
            ensure!(
                resp.content_length().unwrap_or(0) <= MAX_METADATA as u64,
                "Metadata too large"
            );
            let mut stream = resp.bytes_stream();
            let mut result = Vec::new();
            while let Some(chunk) = cancellable(cancel, stream.next()).await? {
                let chunk = chunk?;
                ensure!(
                    result.len() + chunk.len() <= MAX_METADATA,
                    "Metadata too large"
                );
                result.extend_from_slice(&chunk);
            }
            Ok(result)
        }
        .await;
        match result {
            Ok(data) => return Ok(data),
            Err(err) => last = Some(err),
        }
        check_cancel(cancel)?;
        if attempt < 2 {
            cancellable(
                cancel,
                tokio::time::sleep(Duration::from_millis(250 * (attempt + 1))),
            )
            .await?;
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("Metadata request failed")))
}

fn json_bytes<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T> {
    Ok(serde_json::from_slice(
        data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data),
    )?)
}

fn validate_sha1(hash: Option<&str>) -> Result<()> {
    if let Some(hash) = hash.filter(|h| !h.is_empty()) {
        ensure!(
            hash.len() == 40 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid SHA1"
        );
    }
    Ok(())
}

/// Portable relative paths: reject Unix traversal and Windows drive/ADS/device paths on every OS.
fn relative(path: &str) -> Result<PathBuf> {
    ensure!(
        !path.is_empty() && !path.starts_with('/') && !path.contains('\\'),
        "Unsafe relative path"
    );
    let mut result = PathBuf::new();
    for component in path.split('/') {
        ensure!(
            !component.is_empty() && component != "." && component != "..",
            "Unsafe path component"
        );
        ensure!(
            !component.ends_with(['.', ' ']),
            "Unsafe Windows path ending"
        );
        ensure!(
            !component
                .chars()
                .any(|c| c.is_control() || r#":*?"<>|"#.contains(c)),
            "Unsafe filename"
        );
        let stem = component
            .split('.')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        ensure!(
            !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9')),
            "Windows device filename"
        );
        result.push(component);
    }
    Ok(result)
}

fn target(root: &Path, path: &str) -> Result<PathBuf> {
    let rel = relative(path)?;
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        cursor.push(component);
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "Symlink in installation path"
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(
                        meta.file_attributes() & 0x400 == 0,
                        "Reparse point in installation path"
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(root.join(rel))
}

impl Manifest {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.client_version.trim().is_empty(),
            "Missing client version"
        );
        ensure!(
            !self.minecraft_version.trim().is_empty(),
            "Missing Minecraft version"
        );
        let mut seen = HashSet::new();
        for file in &self.files {
            relative(&file.path)?;
            ensure!(
                seen.insert(file.path.to_ascii_lowercase()),
                "Duplicate manifest path"
            );
            checked_url(&file.url)?;
            validate_sha1(file.sha1.as_deref())?;
        }
        // Launcher metadata is exposed, but never installed by this game installer.
        if let Some(launcher) = &self.launcher {
            checked_url(&launcher.url)?;
            validate_sha1(launcher.sha1.as_deref())?;
        }
        Ok(())
    }
}

async fn manifest_with(client: &Client, cancel: &AtomicBool) -> Result<Manifest> {
    let result = bytes(
        client,
        &format!("{RAW}manifest.json"),
        "application/json",
        cancel,
    )
    .await;
    let data = match result {
        Ok(data) => data,
        Err(_) => {
            check_cancel(cancel)?;
            bytes(
                client,
                &format!("{API}/contents/manifest.json?ref=main"),
                "application/vnd.github.raw+json",
                cancel,
            )
            .await?
        }
    };
    let manifest: Manifest = json_bytes(&data).context("Invalid Lunarix manifest")?;
    manifest.validate()?;
    Ok(manifest)
}

pub async fn fetch_manifest(_client: &Client) -> Result<Manifest> {
    manifest_with(&transport()?, &AtomicBool::new(false)).await
}

#[derive(Clone, Debug, Default)]
struct FileSpec {
    path: String,
    urls: Vec<String>,
    size: u64,
    sha1: Option<String>,
    sha256: Option<String>,
    force: bool,
}

fn allows_empty(spec: &FileSpec) -> bool {
    spec.sha1
        .as_deref()
        .is_some_and(|hash| hash.eq_ignore_ascii_case("da39a3ee5e6b4b0d3255bfef95601890afd80709"))
        || spec.sha256.as_deref().is_some_and(|hash| {
            hash.eq_ignore_ascii_case(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            )
        })
}

impl From<&ManifestFile> for FileSpec {
    fn from(file: &ManifestFile) -> Self {
        Self {
            path: file.path.clone(),
            urls: vec![file.url.clone()],
            size: file.size,
            sha1: file.sha1.clone(),
            sha256: None,
            force: false,
        }
    }
}

struct Part(PathBuf);
impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn part_for(path: &Path) -> Result<Part> {
    let name = path
        .file_name()
        .context("Missing destination filename")?
        .to_string_lossy();
    Ok(Part(path.with_file_name(format!(
        "{name}.{}.part",
        uuid::Uuid::new_v4()
    ))))
}

async fn file_hashes(path: &Path, cancel: &AtomicBool) -> Result<(u64, String, String)> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hash = Sha1::new();
    let mut hash256 = Sha256::new();
    let mut length = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        check_cancel(cancel)?;
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        length += n as u64;
        hash.update(&buffer[..n]);
        hash256.update(&buffer[..n]);
    }
    Ok((
        length,
        format!("{:x}", hash.finalize()),
        format!("{:x}", hash256.finalize()),
    ))
}

fn validate_kind(path: &Path, name: &str) -> Result<()> {
    if name.to_ascii_lowercase().ends_with(".jar") {
        let file = std::fs::File::open(path)?;
        zip::ZipArchive::new(file).context("Downloaded file is not a valid JAR")?;
    } else if name.to_ascii_lowercase().ends_with(".json") {
        ensure!(
            std::fs::metadata(path)?.len() <= MAX_METADATA as u64,
            "JSON file too large"
        );
        let _: Value =
            json_bytes(&std::fs::read(path)?).context("Downloaded file is not valid JSON")?;
    }
    Ok(())
}

async fn valid_cached(path: &Path, spec: &FileSpec, cancel: &AtomicBool) -> Result<bool> {
    check_cancel(cancel)?;
    let meta = match tokio::fs::metadata(path).await {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file()
        || (meta.len() == 0 && !allows_empty(spec))
        || (spec.size > 0 && meta.len() != spec.size)
    {
        return Ok(false);
    }
    if spec.sha1.as_deref().is_some_and(|h| !h.is_empty()) || spec.sha256.is_some() {
        let (_, sha1, sha256) = file_hashes(path, cancel).await?;
        if spec
            .sha1
            .as_deref()
            .filter(|h| !h.is_empty())
            .is_some_and(|h| !sha1.eq_ignore_ascii_case(h))
            || spec
                .sha256
                .as_deref()
                .is_some_and(|h| !sha256.eq_ignore_ascii_case(h))
        {
            return Ok(false);
        }
    }
    Ok(validate_kind(path, &spec.path).is_ok())
}

struct Installer {
    client: Client,
    root: PathBuf,
    cancel: Arc<AtomicBool>,
    report: Reporter,
}

impl Installer {
    async fn ensure(&self, spec: &FileSpec, phase: &str, start: f64, end: f64) -> Result<PathBuf> {
        check_cancel(&self.cancel)?;
        validate_sha1(spec.sha1.as_deref())?;
        if let Some(hash) = &spec.sha256 {
            ensure!(
                hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
                "Invalid SHA256"
            );
        }
        let path = target(&self.root, &spec.path)?;
        if !spec.force && valid_cached(&path, spec, &self.cancel).await? {
            emit(
                &self.report,
                phase,
                format!("Перевірено: {}", spec.path),
                end,
                spec.size,
                spec.size,
            );
            return Ok(path);
        }
        ensure!(!spec.urls.is_empty(), "No download URL for {}", spec.path);
        let mut last = None;
        for url in &spec.urls {
            checked_url(url)?;
            for attempt in 0..3 {
                check_cancel(&self.cancel)?;
                match self
                    .download_once(spec, &path, url, phase, start, end)
                    .await
                {
                    Ok(()) => return Ok(path),
                    Err(e) => last = Some(e),
                }
                check_cancel(&self.cancel)?;
                if attempt < 2 {
                    emit(
                        &self.report,
                        phase,
                        format!("Повторна спроба: {}", spec.path),
                        start,
                        0,
                        spec.size,
                    );
                    cancellable(
                        &self.cancel,
                        tokio::time::sleep(Duration::from_millis(250 * (attempt + 1))),
                    )
                    .await?;
                }
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("Download failed")))
            .with_context(|| format!("Installing {}", spec.path))
    }

    async fn download_once(
        &self,
        spec: &FileSpec,
        path: &Path,
        url: &str,
        phase: &str,
        start: f64,
        end: f64,
    ) -> Result<()> {
        let parent = path.parent().context("Destination has no parent")?;
        tokio::fs::create_dir_all(parent).await?;
        target(&self.root, &spec.path)?;
        let part = part_for(path)?;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part.0)
            .await?;
        let resp = response(&self.client, url, "application/octet-stream", &self.cancel).await?;
        let wire_size = resp.content_length().unwrap_or(0);
        if spec.size > 0 && wire_size > 0 {
            ensure!(
                spec.size == wire_size,
                "Content-Length differs from expected size"
            );
        }
        let total = if spec.size > 0 { spec.size } else { wire_size };
        let mut downloaded = 0u64;
        let mut hash = Sha1::new();
        let mut hash256 = Sha256::new();
        let mut stream = resp.bytes_stream();
        let mut last_report = std::time::Instant::now() - Duration::from_secs(1);
        while let Some(chunk) = cancellable(&self.cancel, stream.next()).await? {
            let chunk = chunk?;
            downloaded = downloaded
                .checked_add(chunk.len() as u64)
                .context("File size overflow")?;
            ensure!(
                total == 0 || downloaded <= total,
                "Download exceeds expected size"
            );
            file.write_all(&chunk).await?;
            hash.update(&chunk);
            hash256.update(&chunk);
            if last_report.elapsed() >= Duration::from_millis(100) {
                let fraction = if total > 0 {
                    downloaded as f64 / total as f64
                } else {
                    0.0
                };
                emit(
                    &self.report,
                    phase,
                    format!("Завантаження: {}", spec.path),
                    start + (end - start) * fraction,
                    downloaded,
                    total,
                );
                last_report = std::time::Instant::now();
            }
        }
        check_cancel(&self.cancel)?;
        ensure!(
            downloaded > 0 || allows_empty(spec),
            "Downloaded file is empty"
        );
        ensure!(
            total == 0 || downloaded == total,
            "Downloaded size mismatch"
        );
        let actual = format!("{:x}", hash.finalize());
        if let Some(expected) = spec.sha1.as_deref().filter(|h| !h.is_empty()) {
            ensure!(actual.eq_ignore_ascii_case(expected), "SHA1 mismatch");
        }
        if let Some(expected) = &spec.sha256 {
            ensure!(
                format!("{:x}", hash256.finalize()).eq_ignore_ascii_case(expected),
                "GitHub SHA256 digest mismatch"
            );
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        validate_kind(&part.0, &spec.path)?;
        check_cancel(&self.cancel)?;
        target(&self.root, &spec.path)?;
        // Same-directory rename replaces atomically; never unlink the working file first.
        tokio::fs::rename(&part.0, path)
            .await
            .context("Atomic replacement failed")?;
        emit(
            &self.report,
            phase,
            format!("Готово: {}", spec.path),
            end,
            downloaded,
            total,
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    digest: Option<String>,
}

fn latest_client(release: &Release) -> Option<&ReleaseAsset> {
    release
        .assets
        .iter()
        .filter(|a| {
            let name = a.name.to_ascii_lowercase();
            name.starts_with("lunarix") && name.ends_with(".jar")
        })
        .fold(None, |latest: Option<&ReleaseAsset>, candidate| {
            let date = |a: &ReleaseAsset| {
                if a.updated_at.is_empty() {
                    a.created_at.clone()
                } else {
                    a.updated_at.clone()
                }
            };
            match latest {
                Some(latest) if date(latest) >= date(candidate) => Some(latest),
                _ => Some(candidate),
            }
        })
}

/// Launcher-only releases have no client JAR: fall back to the hashed client
/// named by the current manifest so a fresh install still works.
fn manifest_client(manifest: &Manifest) -> Option<&ManifestFile> {
    manifest
        .files
        .iter()
        .filter(|file| {
            let name = file
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            file.path.starts_with("mods/")
                && name.starts_with("lunarix-client")
                && name.ends_with(".jar")
        })
        // A newer generation may be bigger, but never pick a stale one by position.
        .max_by_key(|file| file.size)
}

async fn latest_release(client: &Client, cancel: &AtomicBool) -> Result<Release> {
    if let Ok(data) = bytes(
        client,
        &format!("{API}/releases/latest"),
        "application/json",
        cancel,
    )
    .await
    {
        if let Ok(release) = json_bytes::<Release>(&data) {
            return Ok(release);
        }
    }
    check_cancel(cancel)?;
    if let Ok(data) = bytes(
        client,
        &format!("{API}/releases"),
        "application/json",
        cancel,
    )
    .await
    {
        if let Ok(mut releases) = json_bytes::<Vec<Release>>(&data) {
            if !releases.is_empty() {
                return Ok(releases.remove(0));
            }
        }
    }
    check_cancel(cancel)?;
    let resp = response(
        client,
        "https://github.com/SoSohik/lunarix-client/releases/latest",
        "text/html",
        cancel,
    )
    .await?;
    let tag = resp
        .url()
        .path_segments()
        .and_then(|mut parts| parts.next_back())
        .filter(|tag| !tag.is_empty() && *tag != "latest")
        .context("No latest release tag")?
        .to_owned();
    let html = bytes(
        client,
        &format!("https://github.com/SoSohik/lunarix-client/releases/expanded_assets/{tag}"),
        "text/html",
        cancel,
    )
    .await?;
    let html = String::from_utf8(html)?;
    let pattern = regex::Regex::new(
        r#"href="(/SoSohik/lunarix-client/releases/download/[^"?]+/([^"/?]+))""#,
    )?;
    let mut names = HashSet::new();
    let mut assets = Vec::new();
    for caps in pattern.captures_iter(&html) {
        let url = format!("https://github.com{}", &caps[1]);
        // Encoded asset names are decoded without accepting encoded path separators.
        let name = percent_decode(&caps[2])?;
        relative(&name)?;
        ensure!(!name.contains('/'), "Invalid release filename");
        if names.insert(name.clone()) {
            assets.push(ReleaseAsset {
                name,
                browser_download_url: url,
                url: String::new(),
                size: 0,
                updated_at: String::new(),
                created_at: String::new(),
                digest: None,
            });
        }
    }
    ensure!(!assets.is_empty(), "No assets in latest GitHub release");
    Ok(Release {
        tag_name: tag,
        assets,
    })
}

fn percent_decode(text: &str) -> Result<String> {
    let mut out = Vec::new();
    let mut input = text.as_bytes().iter().copied();
    while let Some(b) = input.next() {
        if b == b'%' {
            let h = input.next().context("Bad percent encoding")?;
            let l = input.next().context("Bad percent encoding")?;
            let pair = [h, l];
            out.push(u8::from_str_radix(std::str::from_utf8(&pair)?, 16)?);
        } else {
            out.push(b);
        }
    }
    Ok(String::from_utf8(out)?)
}

fn release_spec(asset: &ReleaseAsset, path: String, manifest: &Manifest) -> Result<FileSpec> {
    relative(&asset.name)?;
    ensure!(!asset.name.contains('/'), "Invalid release filename");
    let url = if !asset.browser_download_url.is_empty() {
        &asset.browser_download_url
    } else {
        &asset.url
    };
    checked_url(url)?;
    // A release asset may have been replaced in place since manifest publication.
    // Never apply another filename's hash, or stale known-size metadata.
    let matching = manifest
        .files
        .iter()
        .find(|f| f.path == path && asset.size > 0 && f.size == asset.size);
    let sha256 = if let Some(digest) = &asset.digest {
        let hash = digest
            .strip_prefix("sha256:")
            .context("Unsupported GitHub asset digest algorithm")?;
        ensure!(
            hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid GitHub SHA256 digest"
        );
        Some(hash.to_owned())
    } else {
        None
    };
    // The authoritative release digest supersedes even a same-sized stale manifest.
    let sha1 = if sha256.is_some() {
        None
    } else {
        matching.and_then(|f| f.sha1.clone())
    };
    Ok(FileSpec {
        path,
        urls: vec![url.clone()],
        size: asset.size,
        sha1,
        sha256,
        force: false,
    })
}

fn value_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn download_spec(info: &Value, path: String) -> Result<FileSpec> {
    let url = value_str(info, "url").context("Missing file download URL")?;
    checked_url(url)?;
    let sha1 = value_str(info, "sha1").map(str::to_owned);
    validate_sha1(sha1.as_deref())?;
    Ok(FileSpec {
        path,
        urls: vec![url.into()],
        size: info["size"].as_u64().unwrap_or(0),
        sha1,
        sha256: None,
        force: false,
    })
}

fn current_os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "osx",
        _ => "linux",
    }
}

fn rules_allow_for(rules: Option<&Value>, os: &str, arch: &str) -> bool {
    let Some(rules) = rules.and_then(Value::as_array).filter(|r| !r.is_empty()) else {
        return true;
    };
    let mut allowed = false;
    for rule in rules {
        if let Some(name) = value_str(&rule["os"], "name") {
            if name != os {
                continue;
            }
        }
        if let Some(pattern) = value_str(&rule["os"], "arch") {
            let alias = match arch {
                "x86_64" => "amd64",
                "aarch64" => "aarch64",
                other => other,
            };
            if !regex::Regex::new(pattern).is_ok_and(|r| r.is_match(arch) || r.is_match(alias)) {
                continue;
            }
        }
        // A rule requiring a particular OS version cannot be matched portably.
        if value_str(&rule["os"], "version").is_some() {
            continue;
        }
        if let Some(features) = rule["features"].as_object() {
            // No demo/custom-resolution/quick-play feature is enabled by the installer.
            if features.values().any(|value| value != &Value::Bool(false)) {
                continue;
            }
        }
        allowed = value_str(rule, "action") == Some("allow");
    }
    allowed
}

fn classifier_allowed(classifier: &str, os: &str, arch: &str) -> bool {
    if !classifier.starts_with("natives-") {
        return true;
    }
    let platform = match os {
        "osx" => "macos",
        other => other,
    };
    if !classifier.starts_with(&format!("natives-{platform}")) {
        return false;
    }
    let arm = matches!(arch, "aarch64" | "arm" | "arm64");
    let is64 = arch.contains("64");
    if classifier.contains("arm64") {
        return arm && is64;
    }
    if classifier.contains("arm32") {
        return arm && !is64;
    }
    if classifier.ends_with("-x86") {
        return arch == "x86" || arch == "i686";
    }
    // LWJGL's generic Linux/Windows/macOS native is x86_64 (or x86 on 32-bit).
    !arm
}

#[derive(Debug)]
struct Coordinate {
    group: String,
    artifact: String,
    version: String,
    classifier: Option<String>,
}
impl Coordinate {
    fn parse(text: &str) -> Result<Self> {
        let (text, ext) = text.split_once('@').unwrap_or((text, "jar"));
        ensure!(ext == "jar", "Unsupported library extension");
        let parts: Vec<_> = text.split(':').collect();
        ensure!((3..=5).contains(&parts.len()), "Invalid Maven coordinate");
        ensure!(
            parts.len() != 5 || parts[4] == "jar",
            "Unsupported library extension"
        );
        for part in &parts[..parts.len().min(4)] {
            ensure!(
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c)),
                "Unsafe Maven coordinate"
            );
            ensure!(*part != "." && *part != "..", "Unsafe Maven coordinate");
        }
        ensure!(
            parts[0].split('.').all(|p| !p.is_empty()),
            "Invalid Maven group"
        );
        Ok(Self {
            group: parts[0].into(),
            artifact: parts[1].into(),
            version: parts[2].into(),
            classifier: parts.get(3).map(|c| (*c).into()),
        })
    }
    fn path(&self) -> String {
        format!(
            "{}/{}/{}/{}-{}{}.jar",
            self.group.replace('.', "/"),
            self.artifact,
            self.version,
            self.artifact,
            self.version,
            self.classifier
                .as_ref()
                .map(|c| format!("-{c}"))
                .unwrap_or_default()
        )
    }
    fn legacy(&self) -> bool {
        ["ru.legacylauncher", "ru.tlauncher", "ru.tln4"]
            .iter()
            .any(|prefix| self.group == *prefix || self.group.starts_with(&format!("{prefix}.")))
    }
}

struct Library {
    spec: FileSpec,
    native: bool,
    exclude: Vec<String>,
}

fn libraries(version: &Value) -> Result<Vec<Library>> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let libs = version["libraries"]
        .as_array()
        .context("Version JSON missing libraries")?;
    let os = current_os();
    let arch = std::env::consts::ARCH;
    for lib in libs {
        let Some(name) = value_str(lib, "name") else {
            bail!("Library missing Maven coordinate");
        };
        let coord = Coordinate::parse(name)?;
        if coord.legacy() || !rules_allow_for(lib.get("rules"), os, arch) {
            continue;
        }
        let mut variants = Vec::new();
        if coord
            .classifier
            .as_deref()
            .is_none_or(|c| classifier_allowed(c, os, arch))
        {
            variants.push((coord, &lib["downloads"]["artifact"]));
        }
        if let Some(classifier) = value_str(&lib["natives"], os) {
            let classifier =
                classifier.replace("${arch}", if arch.contains("64") { "64" } else { "32" });
            let mut coord = Coordinate::parse(name)?;
            if classifier_allowed(&classifier, os, arch) {
                coord.classifier = Some(classifier.clone());
                variants.push((coord, &lib["downloads"]["classifiers"][&classifier]));
            }
        }
        for (coord, info) in variants {
            let rel = value_str(info, "path")
                .map(str::to_owned)
                .unwrap_or_else(|| coord.path());
            relative(&rel)?;
            let path = format!("libraries/{rel}");
            if !seen.insert(path.clone()) {
                continue;
            }
            let mut urls = Vec::new();
            if let Some(url) = value_str(info, "url") {
                checked_url(url)?;
                urls.push(url.into());
            }
            let mut repos: Vec<&str> = Vec::new();
            if let Some(url) = value_str(lib, "url") {
                // Legacy launcher uses a relative "/libraries/" repository; shims were skipped above.
                checked_url(url)?;
                repos.push(url);
            }
            repos.extend(MAVEN_REPOS.iter().copied());
            for repo in repos {
                let url = format!("{}/{rel}", repo.trim_end_matches('/'));
                if !urls.contains(&url) {
                    urls.push(url);
                }
            }
            let sha1 = value_str(info, "sha1").map(str::to_owned);
            validate_sha1(sha1.as_deref())?;
            let native = coord
                .classifier
                .as_deref()
                .is_some_and(|c| c.starts_with("natives-"));
            let exclude = lib["extract"]["exclude"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            result.push(Library {
                spec: FileSpec {
                    path,
                    urls,
                    size: info["size"].as_u64().unwrap_or(0),
                    sha1,
                    sha256: None,
                    force: false,
                },
                native,
                exclude,
            });
        }
    }
    Ok(result)
}

fn extract_natives(
    root: &Path,
    jar: &Path,
    natives: &str,
    exclude: &[String],
    cancel: &AtomicBool,
) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
    let mut expanded = 0u64;
    for i in 0..archive.len() {
        check_cancel(cancel)?;
        let mut entry = archive.by_index(i)?;
        let name = entry.name().to_owned();
        // Validate even entries that would otherwise be skipped.
        relative(name.trim_end_matches('/'))?;
        ensure!(
            !entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000),
            "Symlink in native JAR"
        );
        ensure!(entry.enclosed_name().is_some(), "Zip slip in native JAR");
        if entry.is_dir()
            || name.starts_with("META-INF/")
            || exclude.iter().any(|p| name.starts_with(p))
        {
            continue;
        }
        expanded = expanded
            .checked_add(entry.size())
            .context("Native archive size overflow")?;
        ensure!(
            entry.size() <= 64 * 1024 * 1024 && expanded <= 512 * 1024 * 1024,
            "Native archive is too large"
        );
        let rel = format!("{natives}/{name}");
        let path = target(root, &rel)?;
        std::fs::create_dir_all(path.parent().context("No native parent directory")?)?;
        target(root, &rel)?;
        let part = part_for(&path)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part.0)?;
        let mut buffer = [0u8; 65536];
        let mut count = 0u64;
        loop {
            check_cancel(cancel)?;
            let n = entry.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            count += n as u64;
            ensure!(
                count <= entry.size() && count <= 64 * 1024 * 1024,
                "Native size overflow"
            );
            file.write_all(&buffer[..n])?;
        }
        ensure!(count == entry.size(), "Truncated native entry");
        file.sync_all()?;
        drop(file);
        check_cancel(cancel)?;
        target(root, &rel)?;
        std::fs::rename(&part.0, path)?;
    }
    Ok(())
}

async fn modrinth(installer: &Installer, slug: &str, start: f64, end: f64) -> Result<PathBuf> {
    let mut url = Url::parse(&format!(
        "https://api.modrinth.com/v2/project/{slug}/version"
    ))?;
    url.query_pairs_mut()
        .append_pair("game_versions", &format!(r#"["{MC_VERSION}"]"#))
        .append_pair("loaders", r#"["fabric"]"#);
    let data = bytes(
        &installer.client,
        url.as_str(),
        "application/json",
        &installer.cancel,
    )
    .await?;
    let versions: Vec<Value> = json_bytes(&data)?;
    let files = versions
        .first()
        .and_then(|v| v["files"].as_array())
        .context("No compatible Modrinth version")?;
    let info = files
        .iter()
        .find(|f| {
            f["primary"] == true && value_str(f, "filename").is_some_and(|n| n.ends_with(".jar"))
        })
        .or_else(|| {
            files
                .iter()
                .find(|f| value_str(f, "filename").is_some_and(|n| n.ends_with(".jar")))
        })
        .context("Modrinth version has no JAR")?;
    let filename = value_str(info, "filename").context("Modrinth filename missing")?;
    relative(filename)?;
    ensure!(!filename.contains('/'), "Invalid Modrinth filename");
    let mut spec = download_spec(info, format!("mods/{filename}"))?;
    spec.sha1 = value_str(&info["hashes"], "sha1").map(str::to_owned);
    installer.ensure(&spec, slug, start, end).await
}

async fn dependency_mod(
    installer: &Installer,
    manifest: &Manifest,
    release: &Release,
    name: &str,
    alias: Option<&str>,
    slug: &str,
    span: (f64, f64),
) -> Result<()> {
    let (start, end) = span;
    let path = format!("mods/{name}");
    if let Some(asset) = release
        .assets
        .iter()
        .find(|a| a.name == name || alias == Some(a.name.as_str()))
    {
        let spec = release_spec(asset, path, manifest)?;
        installer.ensure(&spec, slug, start, end).await?;
        return Ok(());
    }
    let mut fallback_error = None;
    if let Some(file) = manifest.files.iter().find(|f| f.path == path) {
        match installer.ensure(&file.into(), slug, start, end).await {
            Ok(_) => return Ok(()),
            Err(e) => fallback_error = Some(e),
        }
        check_cancel(&installer.cancel)?;
    }
    if slug == "fabric-api" {
        let spec = FileSpec { path: path.clone(), urls: vec![format!(
            "https://maven.fabricmc.net/net/fabricmc/fabric-api/fabric-api/0.141.6+1.21.11/{FABRIC_API_JAR}")],
            size: 2426039, ..Default::default() };
        match installer.ensure(&spec, slug, start, end).await {
            Ok(_) => return Ok(()),
            Err(e) => fallback_error = Some(e),
        }
        check_cancel(&installer.cancel)?;
    }
    modrinth(installer, slug, start, end)
        .await
        .with_context(|| format!("Installing {slug}; earlier source: {fallback_error:?}"))?;
    Ok(())
}

async fn game_assets(installer: &Installer, version: &Value) -> Result<()> {
    game_assets_from(
        installer,
        version,
        "https://resources.download.minecraft.net",
    )
    .await
}

async fn game_assets_from(
    installer: &Installer,
    version: &Value,
    objects_base: &str,
) -> Result<()> {
    let ai = &version["assetIndex"];
    let id = value_str(ai, "id")
        .or_else(|| value_str(version, "assets"))
        .context("No asset index ID")?;
    relative(id)?;
    ensure!(!id.contains('/'), "Invalid asset index ID");
    let spec = download_spec(ai, format!("assets/indexes/{id}.json"))?;
    let index_path = installer.ensure(&spec, "assets-index", 59.0, 61.0).await?;
    let index: Value = json_bytes(&tokio::fs::read(index_path).await?)?;
    let objects = index["objects"]
        .as_object()
        .context("Asset index missing objects")?;
    let mut seen = HashSet::new();
    let mut specs = Vec::new();
    for object in objects.values() {
        let hash = value_str(object, "hash")
            .context("Asset object missing hash")?
            .to_ascii_lowercase();
        validate_sha1(Some(&hash))?;
        if !seen.insert(hash.clone()) {
            continue;
        }
        let size = object["size"]
            .as_u64()
            .context("Asset object missing size")?;
        specs.push(FileSpec {
            path: format!("assets/objects/{}/{hash}", &hash[..2]),
            urls: vec![format!(
                "{}/{}/{hash}",
                objects_base.trim_end_matches('/'),
                &hash[..2]
            )],
            size,
            sha1: Some(hash),
            sha256: None,
            force: false,
        });
    }
    let total = specs.len().max(1);
    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // A dropped collection drops in-flight downloads: Part's Drop cleans every active transfer.
    stream::iter(specs.into_iter().map(|spec| {
        let completed = completed.clone();
        async move {
            installer.ensure(&spec, "assets", 61.0, 61.0).await?;
            let done = completed.fetch_add(1, Ordering::AcqRel) + 1;
            emit(
                &installer.report,
                "assets",
                format!("Assets: {done}/{total}"),
                61.0 + 35.0 * done as f64 / total as f64,
                0,
                0,
            );
            Ok::<(), anyhow::Error>(())
        }
        .boxed()
    }))
    .buffer_unordered(8)
    .try_collect::<Vec<_>>()
    .await?;
    Ok(())
}

fn cleanup_stale(root: &Path, current_client: &str, cancel: &AtomicBool) -> Result<()> {
    for name in STALE_MOD_JARS {
        check_cancel(cancel)?;
        if name.eq_ignore_ascii_case(current_client) {
            continue;
        }
        let path = target(root, &format!("mods/{name}"))?;
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("Cannot remove incompatible managed mod"),
        }
    }
    // Python also owns the lunarix-client*.jar namespace. Keep only the newly
    // verified client, but never sweep unrelated mods, Fabric API or Sodium.
    let mods = target(root, "mods")?;
    let entries = match std::fs::read_dir(mods) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        check_cancel(cancel)?;
        let name = entry?.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("lunarix-client")
            && lower.ends_with(".jar")
            && !name.eq_ignore_ascii_case(current_client)
        {
            std::fs::remove_file(target(root, &format!("mods/{name}"))?)
                .context("Cannot remove previous Lunarix client")?;
        }
    }
    Ok(())
}

pub async fn install(
    _client: &Client,
    game_dir: &Path,
    cancel: Arc<AtomicBool>,
    report: Arc<dyn Fn(Progress) + Send + Sync>,
) -> Result<InstallResult> {
    check_cancel(&cancel)?;
    ensure!(!game_dir.as_os_str().is_empty(), "Game directory is empty");
    tokio::fs::create_dir_all(game_dir).await?;
    let root = tokio::fs::canonicalize(game_dir).await?;
    // Serialize callbacks from concurrent assets and keep overall progress monotonic.
    let last = std::sync::Mutex::new(0.0f64);
    let monotonic: Reporter = Arc::new(move |mut progress| {
        if let Ok(mut last) = last.lock() {
            progress.percent = progress.percent.max(*last);
            *last = progress.percent;
            report(progress);
        }
    });
    let installer = Installer {
        client: transport()?,
        root,
        cancel,
        report: monotonic,
    };
    emit(
        &installer.report,
        "metadata",
        "Перевірка маніфесту та останнього релізу…",
        0.0,
        0,
        0,
    );
    let (manifest, release) = tokio::try_join!(
        manifest_with(&installer.client, &installer.cancel),
        latest_release(&installer.client, &installer.cancel)
    )?;
    ensure!(
        manifest.minecraft_version == MC_VERSION,
        "Unsupported Minecraft version: {}",
        manifest.minecraft_version
    );
    let v_json = format!("versions/{VERSION_NAME}/{VERSION_NAME}.json");
    // Version JSON always comes from current main first, not the stale release/manifest.
    let json_url = Url::parse(RAW)?.join(&v_json)?.to_string();
    let data = match bytes(
        &installer.client,
        &json_url,
        "application/json",
        &installer.cancel,
    )
    .await
    {
        Ok(data) => data,
        Err(_) => {
            check_cancel(&installer.cancel)?;
            bytes(
                &installer.client,
                &format!("{API}/contents/{}?ref=main", v_json.replace(' ', "%20")),
                "application/vnd.github.raw+json",
                &installer.cancel,
            )
            .await?
        }
    };
    let version: Value = json_bytes(&data)?;
    ensure!(
        value_str(&version, "id") == Some(VERSION_NAME),
        "Unexpected version JSON id"
    );
    if let Some(file) = manifest.files.iter().find(|file| file.path == v_json) {
        let hash = format!("{:x}", Sha1::digest(&data));
        if file.size != data.len() as u64
            || file
                .sha1
                .as_ref()
                .is_some_and(|expected| !hash.eq_ignore_ascii_case(expected))
        {
            emit(&installer.report, "warning", "Маніфест версії застарів: використано актуальний JSON з main (HTTPS, без окремої контрольної суми).", 3.0, 0, 0);
        }
    }
    // Resolve/validate before replacing the previously usable top-level JSON.
    let resolved = resolve_version(&installer, version).await?;
    ensure!(
        value_str(&resolved, "mainClass").is_some(),
        "Version JSON missing mainClass"
    );
    write_json_atomic(&installer.root, &v_json, &data, &installer.cancel).await?;
    finish_install(&installer, &manifest, &release, &resolved).await
}

async fn finish_install(
    installer: &Installer,
    manifest: &Manifest,
    release: &Release,
    version: &Value,
) -> Result<InstallResult> {
    // The launcher is published from this repo too, so "latest" can be a launcher-only
    // release. Fall back to the client JAR named (and hashed) by the current manifest.
    let (client_spec, client_name) = match latest_client(release) {
        Some(asset) => (
            release_spec(asset, format!("mods/{}", asset.name), manifest)?,
            asset.name.clone(),
        ),
        None => {
            let file = manifest_client(manifest).context(
                "Останній реліз не містить JAR клієнта, а в маніфесті немає файлу клієнта. \
                     Опублікуй Lunarix-Client JAR у релізі.",
            )?;
            emit(
                &installer.report,
                "warning",
                "Останній GitHub-реліз не містить JAR клієнта: використано клієнт з маніфесту (перевірка SHA-1).",
                96.0,
                0,
                0,
            );
            (
                FileSpec::from(file),
                file.path.rsplit('/').next().unwrap_or_default().to_owned(),
            )
        }
    };
    let v_json = format!("versions/{VERSION_NAME}/{VERSION_NAME}.json");
    let v_jar = format!("versions/{VERSION_NAME}/{VERSION_NAME}.jar");
    let natives = format!("versions/{VERSION_NAME}/natives");
    // Install every manifest entry except the managed files resolved from newer authoritative metadata.
    let extras: Vec<_> = manifest
        .files
        .iter()
        .filter(|f| {
            f.path != v_json
                && f.path != v_jar
                && f.path != client_spec.path
                && f.path != format!("mods/{FABRIC_API_JAR}")
                && f.path != format!("mods/{SODIUM_JAR}")
                && !(f.path.starts_with("mods/")
                    && f.path.to_ascii_lowercase().ends_with(".jar")
                    && f.path
                        .rsplit('/')
                        .next()
                        .is_some_and(|n| n.to_ascii_lowercase().starts_with("lunarix-client")))
        })
        .collect();
    let count = extras.len().max(1);
    for (i, file) in extras.into_iter().enumerate() {
        installer
            .ensure(
                &file.into(),
                "files",
                5.0 + 8.0 * i as f64 / count as f64,
                5.0 + 8.0 * (i + 1) as f64 / count as f64,
            )
            .await?;
    }
    let jar_spec =
        if let Some(asset) = release.assets.iter().find(|a| {
            a.name == format!("{VERSION_NAME}.jar") || a.name == "Lunarix.Client.1.21.11.jar"
        }) {
            release_spec(asset, v_jar.clone(), manifest)?
        } else if value_str(&version["downloads"]["client"], "url").is_some() {
            download_spec(&version["downloads"]["client"], v_jar.clone())?
        } else {
            manifest
                .files
                .iter()
                .find(|f| f.path == v_jar)
                .map(FileSpec::from)
                .context("No Minecraft client JAR metadata")?
        };
    installer.ensure(&jar_spec, "minecraft", 13.0, 20.0).await?;
    let libs = libraries(version)?;
    let count = libs.len().max(1);
    for (i, library) in libs.iter().enumerate() {
        let path = installer
            .ensure(
                &library.spec,
                "libraries",
                20.0 + 25.0 * i as f64 / count as f64,
                20.0 + 25.0 * (i + 1) as f64 / count as f64,
            )
            .await?;
        if library.native {
            extract_natives(
                &installer.root,
                &path,
                &natives,
                &library.exclude,
                &installer.cancel,
            )?;
        }
    }
    dependency_mod(
        installer,
        manifest,
        release,
        FABRIC_API_JAR,
        None,
        "fabric-api",
        (45.0, 52.0),
    )
    .await?;
    dependency_mod(
        installer,
        manifest,
        release,
        SODIUM_JAR,
        Some("sodium-fabric-0.8.15-beta.1.mc1.21.11.jar"),
        "sodium",
        (52.0, 59.0),
    )
    .await?;
    game_assets(installer, version).await?;
    // Commit the core mod LAST: cancellation/failure in dependency/asset preparation
    // must never leave two Lunarix mod IDs in mods/.
    if manifest
        .files
        .iter()
        .any(|file| file.path == client_spec.path && file.size != client_spec.size)
    {
        emit(
            &installer.report,
            "warning",
            "Маніфест клієнта застарів: використано метадані останнього GitHub-релізу.",
            96.0,
            0,
            0,
        );
    }
    if client_spec.sha1.is_none() && client_spec.sha256.is_none() {
        emit(&installer.report, "warning", "GitHub не надав контрольну суму актуального клієнта: перевіряються HTTPS, розмір і структура JAR.", 96.0, 0, 0);
    }
    installer.ensure(&client_spec, "client", 96.0, 99.5).await?;
    // This short commit tail is deliberately non-cancellable. A late cancellation
    // counts as success, rather than leaving the verified new client beside the old.
    cleanup_stale(&installer.root, &client_name, &AtomicBool::new(false))?;
    emit(
        &installer.report,
        "complete",
        "Останній реліз готовий до запуску!",
        100.0,
        0,
        0,
    );
    Ok(InstallResult {
        version: release.tag_name.clone(),
    })
}

fn merge_version(mut parent: Value, child: Value) -> Result<Value> {
    let parent_object = parent
        .as_object_mut()
        .context("Parent version JSON is not an object")?;
    let child_object = child.as_object().context("Version JSON is not an object")?;
    for (key, value) in child_object {
        if key == "inheritsFrom" {
            continue;
        }
        if key == "libraries" {
            let mut merged = parent_object
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for lib in value.as_array().context("Invalid child libraries")? {
                let coord =
                    Coordinate::parse(value_str(lib, "name").context("Library name missing")?)?;
                merged.retain(|old| {
                    value_str(old, "name")
                        .and_then(|name| Coordinate::parse(name).ok())
                        .is_none_or(|old| {
                            old.group != coord.group
                                || old.artifact != coord.artifact
                                || old.classifier != coord.classifier
                        })
                });
                merged.push(lib.clone());
            }
            parent_object.insert(key.clone(), Value::Array(merged));
        } else if key == "arguments" {
            let mut args = parent_object
                .get(key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (kind, values) in value.as_object().context("Invalid version arguments")? {
                let mut combined = args
                    .get(kind)
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                combined.extend(
                    values
                        .as_array()
                        .context("Invalid argument list")?
                        .iter()
                        .cloned(),
                );
                args.insert(kind.clone(), Value::Array(combined));
            }
            parent_object.insert(key.clone(), Value::Object(args));
        } else {
            parent_object.insert(key.clone(), value.clone());
        }
    }
    parent_object.remove("inheritsFrom");
    Ok(parent)
}

async fn resolve_version(installer: &Installer, child: Value) -> Result<Value> {
    let mut chain = vec![child];
    let mut seen = HashSet::new();
    if let Some(id) = value_str(&chain[0], "id") {
        seen.insert(id.to_owned());
    }
    let mut official: Option<Value> = None;
    while let Some(parent_id) = chain
        .last()
        .and_then(|v| value_str(v, "inheritsFrom"))
        .map(str::to_owned)
    {
        check_cancel(&installer.cancel)?;
        relative(&parent_id)?;
        ensure!(!parent_id.contains('/'), "Unsafe inherited version ID");
        ensure!(
            chain.len() < 16 && seen.insert(parent_id.clone()),
            "Cyclic or too deep version inheritance"
        );
        let rel = format!("versions/{parent_id}/{parent_id}.json");
        let path = target(&installer.root, &rel)?;
        // Prefer an already installed custom parent, as launcher-managed Fabric parents
        // need not exist in Mojang's vanilla version catalogue.
        let cached = tokio::fs::read(&path)
            .await
            .ok()
            .and_then(|data| json_bytes::<Value>(&data).ok())
            .filter(|data| value_str(data, "id") == Some(parent_id.as_str()));
        let parent = if let Some(cached) = cached {
            cached
        } else {
            if official.is_none() {
                let data = bytes(
                    &installer.client,
                    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
                    "application/json",
                    &installer.cancel,
                )
                .await?;
                official = Some(json_bytes(&data)?);
            }
            let meta = official
                .as_ref()
                .and_then(|v| v["versions"].as_array())
                .and_then(|versions| {
                    versions
                        .iter()
                        .find(|v| value_str(v, "id") == Some(parent_id.as_str()))
                })
                .with_context(|| {
                    format!(
                        "Parent version {parent_id} is neither installed nor in Mojang catalogue"
                    )
                })?;
            let spec = download_spec(meta, rel.clone())?;
            let path = installer.ensure(&spec, "version-parent", 3.0, 4.0).await?;
            let parent: Value = json_bytes(&tokio::fs::read(path).await?)?;
            ensure!(
                value_str(&parent, "id") == Some(parent_id.as_str()),
                "Unexpected parent version ID"
            );
            parent
        };
        if value_str(&parent["downloads"]["client"], "url").is_some() {
            let spec = download_spec(
                &parent["downloads"]["client"],
                format!("versions/{parent_id}/{parent_id}.jar"),
            )?;
            installer.ensure(&spec, "version-parent", 4.0, 5.0).await?;
        }
        chain.push(parent);
    }
    let mut resolved = chain.pop().context("Empty version chain")?;
    while let Some(child) = chain.pop() {
        resolved = merge_version(resolved, child)?;
    }
    Ok(resolved)
}

async fn write_json_atomic(
    root: &Path,
    rel: &str,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let _: Value = json_bytes(bytes)?;
    check_cancel(cancel)?;
    let path = target(root, rel)?;
    tokio::fs::create_dir_all(path.parent().context("No JSON parent directory")?).await?;
    target(root, rel)?;
    let part = part_for(&path)?;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part.0)
        .await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    drop(file);
    check_cancel(cancel)?;
    target(root, rel)?;
    tokio::fs::rename(&part.0, &path).await?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("lunarix-downloader-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> Vec<u8> {
        br#"{"client_version":"2.0","minecraft_version":"1.21.11","fabric_loader":"0.20.1",
          "files":[{"path":"mods/Lunarix-Client.jar","size":3,
          "sha1":"a9993e364706816aba3e25717850c26c9cd0d89d",
          "url":"https://github.com/SoSohik/lunarix-client/releases/download/v2.2/client.jar"}],
          "launcher":{"version":"2.2.1","url":"https://github.com/SoSohik/lunarix-client/releases/download/v2.2/Launcher.exe",
          "size":90,"filename":"Lunarix Launcher.exe"},"future_field":true}"#.to_vec()
    }

    #[test]
    fn public_install_future_is_send_for_tauri_commands() {
        fn assert_send<T: Send>(_: T) {}
        let client = Client::new();
        let path = PathBuf::from("unused-game-directory");
        assert_send(install(
            &client,
            &path,
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        ));
    }

    #[test]
    fn manifest_parses_real_shape_and_bom_roundtrips() {
        let mut bytes = vec![0xef, 0xbb, 0xbf];
        bytes.extend(fixture());
        let manifest: Manifest = json_bytes(&bytes).unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.minecraft_version, MC_VERSION);
        assert_eq!(manifest.files[0].path, "mods/Lunarix-Client.jar");
        assert_eq!(manifest.launcher.as_ref().unwrap().version, "2.2.1");
        let round: Manifest =
            serde_json::from_value(serde_json::to_value(manifest).unwrap()).unwrap();
        assert_eq!(round.extra["future_field"], true);
    }

    #[test]
    fn manifest_rejects_duplicate_paths_bad_hash_and_url() {
        let mut manifest: Manifest = json_bytes(&fixture()).unwrap();
        manifest.files.push(manifest.files[0].clone());
        assert!(manifest.validate().is_err());
        manifest.files.pop();
        manifest.files[0].sha1 = Some("wrong".into());
        assert!(manifest.validate().is_err());
        manifest.files[0].sha1 = None;
        manifest.files[0].url = "https://127.0.0.1/foo".into();
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn portable_paths_reject_traversal_ads_and_devices() {
        for path in [
            "",
            "/",
            "../escape",
            "mods/../../escape",
            "mods//a",
            "mods/./a",
            r"C:\escape",
            r"mods\..\evil",
            "mods/a:stream",
            "/etc/passwd",
            "mods/CON.jar",
            "mods/LPT1",
            "mods/a.",
            "mods/a ",
            "mods/\0evil",
        ] {
            assert!(relative(path).is_err(), "accepted {path:?}");
        }
        assert!(relative("versions/Lunarix Client 1.21.11/natives/lwjgl.dll").is_ok());
    }

    #[test]
    fn urls_reject_ssrf_and_spoofed_hosts() {
        for url in [
            "http://github.com/a",
            "file:///etc/passwd",
            "https://localhost/a",
            "https://github.com.evil.test/a",
            "https://github.com@evil.test/a",
            "https://user:secret@github.com/a",
            "https://github.com:444/a",
            "https://github.com/a#bad",
            "https://[::1]/",
            "https://169.254.169.254/latest/meta-data",
        ] {
            assert!(checked_url(url).is_err(), "accepted {url}");
        }
        assert!(checked_url(
            "https://release-assets.githubusercontent.com/a?token=public-signed-url"
        )
        .is_ok());
    }

    #[tokio::test]
    async fn sha1_known_vectors_and_same_size_corruption() {
        let dir = Temp::new();
        let path = dir.0.join("file");
        std::fs::write(&path, b"abc").unwrap();
        let cancel = AtomicBool::new(false);
        let hashes = file_hashes(&path, &cancel).await.unwrap();
        assert_eq!(
            (hashes.0, hashes.1),
            (3, "a9993e364706816aba3e25717850c26c9cd0d89d".into())
        );
        assert_eq!(
            hashes.2,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let spec = FileSpec {
            path: "file".into(),
            size: 3,
            sha1: Some("A9993E364706816ABA3E25717850C26C9CD0D89D".into()),
            ..Default::default()
        };
        assert!(valid_cached(&path, &spec, &cancel).await.unwrap());
        std::fs::write(&path, b"abd").unwrap();
        assert!(!valid_cached(&path, &spec, &cancel).await.unwrap());
        std::fs::write(&path, b"").unwrap();
        assert_eq!(
            file_hashes(&path, &cancel).await.unwrap().1,
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
    }

    #[test]
    fn release_selects_latest_any_lunarix_jar_and_ignores_stale_hash() {
        let manifest: Manifest = json_bytes(&fixture()).unwrap();
        let release: Release = serde_json::from_value(json!({"tag_name":"v2.2","assets":[
            {"name":"Lunarix-Client.jar","size":4,"url":"https://github.com/a","updated_at":"2026-01-01"},
            {"name":"Lunarix-LabyMod.jar","size":5,"url":"https://github.com/b","updated_at":"2026-01-02"},
            {"name":"Launcher.exe","size":6,"url":"https://github.com/c","updated_at":"2026-01-03"}]})).unwrap();
        assert_eq!(latest_client(&release).unwrap().name, "Lunarix-LabyMod.jar");
        let spec = release_spec(
            &release.assets[0],
            "mods/Lunarix-Client.jar".into(),
            &manifest,
        )
        .unwrap();
        assert!(spec.sha1.is_none());
        let mut same = release.assets[0].clone();
        same.size = 3;
        assert!(
            release_spec(&same, "mods/Lunarix-Client.jar".into(), &manifest)
                .unwrap()
                .sha1
                .is_some()
        );
    }

    #[test]
    fn os_rules_are_ordered_and_default_deny_when_present() {
        let rules = json!([{"action":"allow","os":{"name":"windows"}}]);
        assert!(rules_allow_for(Some(&rules), "windows", "x86_64"));
        assert!(!rules_allow_for(Some(&rules), "linux", "x86_64"));
        let rules = json!([{"action":"allow"},{"action":"disallow","os":{"name":"osx"}}]);
        assert!(!rules_allow_for(Some(&rules), "osx", "aarch64"));
        assert!(rules_allow_for(Some(&rules), "linux", "x86_64"));
        assert!(!classifier_allowed(
            "natives-windows-x86",
            "windows",
            "x86_64"
        ));
        assert!(!classifier_allowed("natives-linux", "windows", "x86_64"));
        assert!(classifier_allowed("natives-macos-arm64", "osx", "aarch64"));
    }

    #[test]
    fn library_maven_paths_and_legacy_shims() {
        let libs = libraries(&json!({"libraries":[
            {"name":"net.fabricmc:fabric-loader:0.20.1","url":"https://maven.fabricmc.net/"},
            {"name":"ru.legacylauncher:shim:1","url":"/libraries/"},
            {"name":"ru.tlauncher:shim:1"},
            {"name":"test:artifact:1","downloads":{"artifact":{"path":"test/artifact/1/artifact-1.jar",
            "url":"https://libraries.minecraft.net/test/artifact/1/artifact-1.jar","size":12}}}
        ]})).unwrap();
        assert_eq!(libs.len(), 2);
        assert_eq!(
            libs[0].spec.path,
            "libraries/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar"
        );
        assert_eq!(libs[1].spec.size, 12);
        assert!(Coordinate::parse("a:../../escape:1").is_err());
        assert!(Coordinate::parse("a:b:1:../native").is_err());
    }

    fn jar(path: &Path, name: &str, content: &[u8]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn native_extraction_is_atomic_and_guards_zip_slip() {
        let dir = Temp::new();
        let archive = dir.0.join("native.jar");
        jar(&archive, "nested/lwjgl.dll", b"native");
        extract_natives(&dir.0, &archive, "natives", &[], &AtomicBool::new(false)).unwrap();
        assert_eq!(
            std::fs::read(dir.0.join("natives/nested/lwjgl.dll")).unwrap(),
            b"native"
        );
        jar(&archive, "../escaped.dll", b"bad");
        assert!(
            extract_natives(&dir.0, &archive, "natives", &[], &AtomicBool::new(false)).is_err()
        );
        assert!(!dir.0.join("escaped.dll").exists());
        jar(&archive, "C:/escaped.dll", b"bad");
        assert!(
            extract_natives(&dir.0, &archive, "natives", &[], &AtomicBool::new(false)).is_err()
        );
    }

    #[test]
    fn removes_explicit_incompatible_and_old_client_jars_but_preserves_other_mods() {
        let dir = Temp::new();
        std::fs::create_dir(dir.0.join("mods")).unwrap();
        for name in STALE_MOD_JARS.iter().copied().chain([
            "user-mod.jar",
            "my-custom-jar.jar",
            "Lunarix-Client-current.jar",
            "Lunarix-Client-1.21.11-old.jar",
        ]) {
            std::fs::write(dir.0.join("mods").join(name), b"keep").unwrap();
        }
        cleanup_stale(
            &dir.0,
            "Lunarix-Client-current.jar",
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(dir.0.join("mods/user-mod.jar").exists());
        assert!(dir.0.join("mods/my-custom-jar.jar").exists());
        assert!(dir.0.join("mods/Lunarix-Client-current.jar").exists());
        assert!(!dir.0.join("mods/Lunarix-Client-1.21.11-old.jar").exists());
        for name in STALE_MOD_JARS {
            assert!(!dir.0.join("mods").join(name).exists());
        }
    }

    #[tokio::test]
    async fn cancellation_is_prompt_and_parts_are_raii_cleaned() {
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let task = tokio::spawn(async move { cancellable(&c, std::future::pending::<()>()).await });
        cancel.store(true, Ordering::Release);
        assert!(tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        let dir = Temp::new();
        let path = dir.0.join("working.bin");
        std::fs::write(&path, b"old").unwrap();
        let part = part_for(&path).unwrap();
        let part_path = part.0.clone();
        std::fs::write(&part_path, b"partial").unwrap();
        drop(part);
        assert!(!part_path.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        let result = install(
            &Client::new(),
            &dir.0.join("not-created"),
            Arc::new(AtomicBool::new(true)),
            Arc::new(|_| {}),
        )
        .await;
        assert!(result.is_err());
        assert!(!dir.0.join("not-created").exists());
    }

    #[tokio::test]
    async fn json_atomic_replacement_rejects_invalid_without_losing_old() {
        let dir = Temp::new();
        std::fs::write(dir.0.join("version.json"), br#"{"old":true}"#).unwrap();
        assert!(
            write_json_atomic(&dir.0, "version.json", b"bad", &AtomicBool::new(false))
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read(dir.0.join("version.json")).unwrap(),
            br#"{"old":true}"#
        );
        write_json_atomic(
            &dir.0,
            "version.json",
            br#"{"new":true}"#,
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read(dir.0.join("version.json")).unwrap(),
            br#"{"new":true}"#
        );
    }

    fn test_installer(dir: &Temp, cancel: Arc<AtomicBool>) -> Installer {
        Installer {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            root: dir.0.clone(),
            cancel,
            report: Arc::new(|_| {}),
        }
    }

    fn http(status: &str, body: &[u8], extra_headers: &str) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    struct Mock {
        url: String,
        hits: Arc<std::sync::atomic::AtomicUsize>,
        accepted: Arc<tokio::sync::Notify>,
        task: tokio::task::JoinHandle<()>,
    }
    impl Drop for Mock {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn mock(sequence: Vec<Vec<u8>>, routes: BTreeMap<String, Vec<u8>>, stall: bool) -> Mock {
        use std::collections::VecDeque;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted = Arc::new(tokio::sync::Notify::new());
        let count = hits.clone();
        let notify = accepted.clone();
        let task = tokio::spawn(async move {
            let mut sequence: VecDeque<_> = sequence.into();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                while !request.windows(4).any(|s| s == b"\r\n\r\n") {
                    let n = socket.read(&mut buffer).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..n]);
                }
                count.fetch_add(1, Ordering::AcqRel);
                let text = String::from_utf8_lossy(&request);
                let path = text.split_whitespace().nth(1).unwrap_or("");
                let response = sequence
                    .pop_front()
                    .or_else(|| routes.get(path).cloned())
                    .unwrap_or_else(|| http("404 Not Found", b"missing", ""));
                let _ = socket.write_all(&response).await;
                notify.notify_one();
                if stall {
                    std::future::pending::<()>().await;
                }
            }
        });
        Mock {
            url,
            hits,
            accepted,
            task,
        }
    }

    fn abc_spec(url: String) -> FileSpec {
        FileSpec {
            path: "data/file.bin".into(),
            urls: vec![url],
            size: 3,
            sha1: Some("a9993e364706816aba3e25717850c26c9cd0d89d".into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn transfer_retries_then_verifies_and_skips_valid_cache() {
        let server = mock(
            vec![
                http("500 Server Error", b"retry", ""),
                http("502 Bad Gateway", b"retry", ""),
                http("200 OK", b"abc", ""),
            ],
            BTreeMap::new(),
            false,
        )
        .await;
        let dir = Temp::new();
        let installer = test_installer(&dir, Arc::new(AtomicBool::new(false)));
        let spec = abc_spec(format!("{}/file", server.url));
        let path = installer.ensure(&spec, "test", 0.0, 100.0).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        assert_eq!(server.hits.load(Ordering::Acquire), 3);
        installer.ensure(&spec, "test", 0.0, 100.0).await.unwrap();
        assert_eq!(server.hits.load(Ordering::Acquire), 3);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[tokio::test]
    async fn known_empty_asset_is_verified_and_cached() {
        let server = mock(vec![http("200 OK", b"", "")], BTreeMap::new(), false).await;
        let dir = Temp::new();
        let installer = test_installer(&dir, Arc::new(AtomicBool::new(false)));
        let spec = FileSpec {
            path: "empty-asset".into(),
            urls: vec![format!("{}/empty", server.url)],
            sha1: Some("da39a3ee5e6b4b0d3255bfef95601890afd80709".into()),
            ..Default::default()
        };
        installer.ensure(&spec, "assets", 0.0, 100.0).await.unwrap();
        installer.ensure(&spec, "assets", 0.0, 100.0).await.unwrap();
        assert_eq!(
            std::fs::metadata(dir.0.join("empty-asset")).unwrap().len(),
            0
        );
        assert_eq!(server.hits.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn bad_hash_bad_size_and_unsafe_redirect_never_replace_working_file() {
        for response in [
            http("200 OK", b"abd", ""),
            http("200 OK", b"abcd", ""),
            http(
                "302 Found",
                b"",
                "Location: http://169.254.169.254/latest/meta-data\r\n",
            ),
        ] {
            let server = mock(vec![response.clone(); 3], BTreeMap::new(), false).await;
            let dir = Temp::new();
            std::fs::create_dir(dir.0.join("data")).unwrap();
            std::fs::write(dir.0.join("data/file.bin"), b"working").unwrap();
            let installer = test_installer(&dir, Arc::new(AtomicBool::new(false)));
            let spec = abc_spec(format!("{}/file", server.url));
            assert!(installer.ensure(&spec, "test", 0.0, 100.0).await.is_err());
            assert_eq!(server.hits.load(Ordering::Acquire), 3);
            assert_eq!(
                std::fs::read(dir.0.join("data/file.bin")).unwrap(),
                b"working"
            );
            assert_eq!(std::fs::read_dir(dir.0.join("data")).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn streamed_cancel_and_dropped_future_both_remove_real_parts() {
        for abort in [false, true] {
            let server = mock(
                vec![b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial".to_vec()],
                BTreeMap::new(),
                true,
            )
            .await;
            let dir = Temp::new();
            let cancel = Arc::new(AtomicBool::new(false));
            let installer = test_installer(&dir, cancel.clone());
            let spec = FileSpec {
                path: "file.bin".into(),
                urls: vec![format!("{}/slow", server.url)],
                ..Default::default()
            };
            let task =
                tokio::spawn(async move { installer.ensure(&spec, "test", 0.0, 100.0).await });
            tokio::time::timeout(Duration::from_secs(2), server.accepted.notified())
                .await
                .unwrap();
            if abort {
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
            } else {
                cancel.store(true, Ordering::Release);
                assert!(tokio::time::timeout(Duration::from_secs(1), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_err());
            }
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn github_sha256_supersedes_same_size_stale_manifest_hash() {
        let dir = Temp::new();
        let path = dir.0.join("client.jar");
        jar(&path, "client.txt", b"new-client");
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let server = mock(vec![http("200 OK", &data, ""); 4], BTreeMap::new(), false).await;
        let mut manifest: Manifest = json_bytes(&fixture()).unwrap();
        manifest.files[0].size = data.len() as u64;
        let asset: ReleaseAsset = serde_json::from_value(json!({
            "name":"Lunarix-Client.jar", "size":data.len(),
            "browser_download_url":format!("{}/client", server.url),
            "digest":format!("sha256:{:x}", Sha256::digest(&data))
        }))
        .unwrap();
        let spec = release_spec(&asset, "mods/Lunarix-Client.jar".into(), &manifest).unwrap();
        assert!(spec.sha1.is_none());
        assert!(spec.sha256.is_some());
        let installer = test_installer(&dir, Arc::new(AtomicBool::new(false)));
        installer.ensure(&spec, "test", 0.0, 100.0).await.unwrap();
        let mut bad = spec.clone();
        bad.force = true;
        bad.sha256 = Some("0".repeat(64));
        // Correct size/SHA1 cannot make an incorrect authoritative SHA256 acceptable.
        assert!(
            !valid_cached(&dir.0.join(&bad.path), &bad, &AtomicBool::new(false))
                .await
                .unwrap()
        );
        assert!(installer.ensure(&bad, "test", 0.0, 100.0).await.is_err());
        assert_eq!(std::fs::read(dir.0.join(&bad.path)).unwrap(), data);
        assert_eq!(server.hits.load(Ordering::Acquire), 4);
    }

    #[tokio::test]
    async fn inherited_custom_parent_merges_layers_and_rejects_cycles() {
        let dir = Temp::new();
        let parent = json!({"id":"parent","mainClass":"Main","assetIndex":{"id":"29"},
            "libraries":[{"name":"group:lib:1"},{"name":"group:base:1"}],
            "arguments":{"game":["--parent"],"jvm":["-Xmx1G"]}});
        write_json_atomic(
            &dir.0,
            "versions/parent/parent.json",
            &serde_json::to_vec(&parent).unwrap(),
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        let child = json!({"id":VERSION_NAME,"inheritsFrom":"parent","libraries":[{"name":"group:lib:2"}],
            "arguments":{"game":["--child"]}});
        let installer = test_installer(&dir, Arc::new(AtomicBool::new(false)));
        let resolved = resolve_version(&installer, child).await.unwrap();
        assert_eq!(resolved["id"], VERSION_NAME);
        assert_eq!(resolved["mainClass"], "Main");
        assert_eq!(
            resolved["arguments"]["game"],
            json!(["--parent", "--child"])
        );
        assert_eq!(
            resolved["libraries"],
            json!([{"name":"group:base:1"},{"name":"group:lib:2"}])
        );
        assert!(resolved.get("inheritsFrom").is_none());
        let cycle = json!({"id":"parent","inheritsFrom":VERSION_NAME,"libraries":[]});
        write_json_atomic(
            &dir.0,
            "versions/parent/parent.json",
            &serde_json::to_vec(&cycle).unwrap(),
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        assert!(resolve_version(
            &installer,
            json!({"id":VERSION_NAME,"inheritsFrom":"parent"})
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn assets_download_verify_hash_deduplicate_and_repair_same_size_corruption() {
        let asset = b"texture";
        let hash = format!("{:x}", Sha1::digest(asset));
        let index = serde_json::to_vec(&json!({"objects":{
            "first":{"hash":hash,"size":asset.len()},
            "duplicate":{"hash":hash,"size":asset.len()}}}))
        .unwrap();
        let routes = BTreeMap::from([
            ("/index".into(), http("200 OK", &index, "")),
            (format!("/{}/{hash}", &hash[..2]), http("200 OK", asset, "")),
        ]);
        let server = mock(Vec::new(), routes, false).await;
        let dir = Temp::new();
        let installer = test_installer(&dir, Arc::new(AtomicBool::new(false)));
        let version = json!({"assetIndex":{"id":"test","url":format!("{}/index",server.url),
            "sha1":format!("{:x}",Sha1::digest(&index)),"size":index.len()}});
        game_assets_from(&installer, &version, &server.url)
            .await
            .unwrap();
        let path = dir.0.join(format!("assets/objects/{}/{hash}", &hash[..2]));
        assert_eq!(std::fs::read(&path).unwrap(), asset);
        assert_eq!(server.hits.load(Ordering::Acquire), 2);
        std::fs::write(&path, b"corrupt").unwrap();
        game_assets_from(&installer, &version, &server.url)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), asset);
        assert_eq!(server.hits.load(Ordering::Acquire), 3);
    }

    #[tokio::test]
    async fn metadata_stream_is_cancellable_and_redirects_are_checked() {
        let server = mock(
            vec![b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec()],
            BTreeMap::new(),
            true,
        )
        .await;
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let url = format!("{}/metadata", server.url);
        let task = tokio::spawn(async move {
            let client = Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            bytes(&client, &url, "application/json", &c).await
        });
        tokio::time::timeout(Duration::from_secs(1), server.accepted.notified())
            .await
            .unwrap();
        cancel.store(true, Ordering::Release);
        assert!(tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert_eq!(server.hits.load(Ordering::Acquire), 1);
    }

    #[test]
    fn native_symlink_entries_are_rejected_and_release_ties_keep_first() {
        let dir = Temp::new();
        let path = dir.0.join("native.jar");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.add_symlink(
            "link.dll",
            "/outside.dll",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.finish().unwrap();
        assert!(extract_natives(&dir.0, &path, "natives", &[], &AtomicBool::new(false)).is_err());
        let release: Release = serde_json::from_value(json!({"tag_name":"v1","assets":[
            {"name":"Lunarix-first.jar","url":"https://github.com/a"},
            {"name":"Lunarix-second.jar","url":"https://github.com/b"}]}))
        .unwrap();
        assert_eq!(latest_client(&release).unwrap().name, "Lunarix-first.jar");
    }

    #[test]
    fn launcher_only_release_falls_back_to_the_manifest_client() {
        let release: Release = serde_json::from_value(json!({"tag_name":"v2.3.3","assets":[
            {"name":"Lunarix.Launcher.exe","url":"https://github.com/exe"}]}))
        .unwrap();
        assert!(latest_client(&release).is_none());
        let manifest: Manifest = serde_json::from_value(json!({
            "client_version":"2","minecraft_version":MC_VERSION,"fabric_loader":"0.20.1",
            "files":[
                {"path":"mods/Lunarix-Client-v1.2.1.jar","size":10,"url":"https://github.com/old"},
                {"path":"mods/Lunarix-Client-v1.3.jar","size":20,"url":"https://github.com/new"},
                {"path":"mods/other.jar","size":99,"url":"https://github.com/other"}
            ]
        }))
        .unwrap();
        assert_eq!(
            manifest_client(&manifest).unwrap().path,
            "mods/Lunarix-Client-v1.3.jar"
        );
    }

    #[tokio::test]
    async fn complete_fixture_graph_commits_client_last_and_cancellation_never_leaves_duplicate_ids(
    ) {
        let source = Temp::new();
        jar(&source.0.join("client.jar"), "client", b"lunarix");
        jar(&source.0.join("game.jar"), "minecraft", b"game");
        jar(&source.0.join("mod.jar"), "fabric", b"mod");
        jar(&source.0.join("native.jar"), "nested/test.so", b"native");
        let client = std::fs::read(source.0.join("client.jar")).unwrap();
        let game = std::fs::read(source.0.join("game.jar")).unwrap();
        let dep = std::fs::read(source.0.join("mod.jar")).unwrap();
        let native = std::fs::read(source.0.join("native.jar")).unwrap();
        let asset = b"texture";
        let hash = format!("{:x}", Sha1::digest(asset));
        let index =
            serde_json::to_vec(&json!({"objects":{"texture":{"hash":hash,"size":asset.len()}}}))
                .unwrap();
        // Fill assets cache first: the object CDN is deliberately fixed in production.
        let dir = Temp::new();
        let object = dir.0.join(format!("assets/objects/{}/{hash}", &hash[..2]));
        std::fs::create_dir_all(object.parent().unwrap()).unwrap();
        std::fs::write(&object, asset).unwrap();
        // All referenced fixture URLs use one local server, including a valid redirect.
        let routes = BTreeMap::from([
            ("/client".into(), http("200 OK", &client, "")),
            ("/game".into(), http("200 OK", &game, "")),
            ("/dep".into(), http("200 OK", &dep, "")),
            ("/native".into(), http("200 OK", &native, "")),
            ("/extra".into(), http("200 OK", b"options", "")),
            ("/index".into(), http("200 OK", &index, "")),
        ]);
        let server = mock(Vec::new(), routes, false).await;
        let base = &server.url;
        let manifest: Manifest = serde_json::from_value(json!({
            "client_version":"2","minecraft_version":MC_VERSION,"fabric_loader":"0.20.1",
            "files":[{"path":"config/options.txt","size":7,"url":format!("{base}/extra"),
                "sha1":format!("{:x}",Sha1::digest(b"options"))},
                {"path":format!("mods/{FABRIC_API_JAR}"),"url":format!("{base}/dep"),"size":dep.len(),
                "sha1":format!("{:x}",Sha1::digest(&dep))}]
        })).unwrap();
        let release: Release = serde_json::from_value(json!({"tag_name":"v-test","assets":[
            {"name":"Lunarix-Client.jar","url":format!("{base}/client"),"size":client.len(),
             "digest":format!("sha256:{:x}",Sha256::digest(&client))},
            {"name":SODIUM_JAR,"url":format!("{base}/dep"),"size":dep.len()}]}))
        .unwrap();
        let version = json!({"id":VERSION_NAME,"mainClass":"Main",
            "downloads":{"client":{"url":format!("{base}/game"),"size":game.len(),"sha1":format!("{:x}",Sha1::digest(&game))}},
            "libraries":[{"name":"test:lib:1","downloads":{"artifact":{"url":format!("{base}/dep"),"size":dep.len(),
                "sha1":format!("{:x}",Sha1::digest(&dep))}}},
                {"name":format!("test:native:1:natives-{}",match current_os() {"osx"=>"macos",os=>os}),
                 "downloads":{"artifact":{"url":format!("{base}/native"),"size":native.len(),
                 "sha1":format!("{:x}",Sha1::digest(&native))}}}],
            "assetIndex":{"id":"test","url":format!("{base}/index"),"size":index.len(),
                "sha1":format!("{:x}",Sha1::digest(&index))}});
        let cancel = Arc::new(AtomicBool::new(false));
        let mut installer = test_installer(&dir, cancel.clone());
        std::fs::create_dir_all(dir.0.join("mods")).unwrap();
        std::fs::write(dir.0.join("mods/Lunarix-Client-old.jar"), b"old").unwrap();
        std::fs::write(dir.0.join("mods/user-custom.jar"), b"user").unwrap();
        write_json_atomic(
            &dir.0,
            &format!("versions/{VERSION_NAME}/{VERSION_NAME}.json"),
            &serde_json::to_vec(&version).unwrap(),
            &installer.cancel,
        )
        .await
        .unwrap();
        let mut failed = version.clone();
        failed["assetIndex"]["id"] = "missing".into();
        failed["assetIndex"]["url"] = format!("{base}/missing").into();
        assert!(finish_install(&installer, &manifest, &release, &failed)
            .await
            .is_err());
        assert!(dir.0.join("mods/Lunarix-Client-old.jar").exists());
        assert!(!dir.0.join("mods/Lunarix-Client.jar").exists());
        let c = cancel.clone();
        installer.report = Arc::new(move |progress| {
            if progress.phase == "assets" {
                c.store(true, Ordering::Release);
            }
        });
        assert!(finish_install(&installer, &manifest, &release, &version)
            .await
            .is_err());
        assert!(dir.0.join("mods/Lunarix-Client-old.jar").exists());
        assert!(!dir.0.join("mods/Lunarix-Client.jar").exists());
        cancel.store(false, Ordering::Release);
        let c = cancel.clone();
        installer.report = Arc::new(move |progress| {
            if progress.phase == "client" && progress.message.starts_with("Готово:") {
                c.store(true, Ordering::Release);
            }
        });
        let result = finish_install(&installer, &manifest, &release, &version)
            .await
            .unwrap();
        assert_eq!(result.version, "v-test");
        assert!(
            cancel.load(Ordering::Acquire),
            "fixture must cancel just after final client rename"
        );
        assert!(!dir.0.join("mods/Lunarix-Client-old.jar").exists());
        assert!(dir.0.join("mods/user-custom.jar").exists());
        for path in [
            "config/options.txt",
            "mods/Lunarix-Client.jar",
            &format!("mods/{FABRIC_API_JAR}"),
            &format!("mods/{SODIUM_JAR}"),
            "libraries/test/lib/1/lib-1.jar",
            &format!("versions/{VERSION_NAME}/{VERSION_NAME}.jar"),
            &format!("versions/{VERSION_NAME}/natives/nested/test.so"),
        ] {
            assert!(dir.0.join(path).is_file(), "missing {path}");
        }
        assert_eq!(std::fs::read(object).unwrap(), asset);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_existing_symlink_destinations_and_parent_directories() {
        let dir = Temp::new();
        let outside = Temp::new();
        std::os::unix::fs::symlink(&outside.0, dir.0.join("mods")).unwrap();
        assert!(target(&dir.0, "mods/escape.jar").is_err());
        std::os::unix::fs::symlink(outside.0.join("file"), dir.0.join("linked-file")).unwrap();
        assert!(target(&dir.0, "linked-file").is_err());
    }
}

/// Preserve the two explicit v2.2 standalone installers from Python. This is
/// deliberately not `install`: it never creates a Minecraft runtime or launches.
fn standalone_layout(laby: bool) -> (&'static str, &'static str, &'static str) {
    if laby {
        (
            "labymod-neo/fabric/1.21.11/mods",
            "Lunarix-LabyMod-1.21.11.jar",
            "Lunarix-Client-v1.2.1.jar",
        )
    } else {
        (
            "mods",
            "Lunarix-Client-v1.2.1.jar",
            "Lunarix-LabyMod-1.21.11.jar",
        )
    }
}

pub async fn install_standalone(
    minecraft_dir: &Path,
    laby: bool,
    cancel: Arc<AtomicBool>,
    report: Arc<dyn Fn(Progress) + Send + Sync>,
) -> Result<String> {
    ensure!(
        minecraft_dir.is_absolute(),
        "Укажіть повний шлях до папки Minecraft"
    );
    tokio::fs::create_dir_all(minecraft_dir).await?;
    let installer = Installer {
        client: transport()?,
        root: tokio::fs::canonicalize(minecraft_dir).await?,
        cancel,
        report,
    };
    let (folder, name, obsolete) = standalone_layout(laby);
    let path = format!("{folder}/{name}");
    let mut spec = FileSpec {
        path: path.clone(),
        urls: vec![format!(
            "https://github.com/SoSohik/lunarix-client/releases/download/v2.2/{name}"
        )],
        size: 0,
        sha1: None,
        sha256: None,
        force: true,
    };
    // Prefer GitHub's authoritative digest/size without changing the Python
    // release selection. Public metadata can be unavailable under rate limits.
    if let Ok(data) = bytes(
        &installer.client,
        &format!("{API}/releases/tags/v2.2"),
        "application/json",
        &installer.cancel,
    )
    .await
    {
        if let Ok(release) = json_bytes::<Release>(&data) {
            if let Some(asset) = release.assets.iter().find(|asset| asset.name == name) {
                spec.size = asset.size;
                if let Some(digest) = &asset.digest {
                    let hash = digest
                        .strip_prefix("sha256:")
                        .context("Unsupported GitHub digest")?;
                    ensure!(
                        hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
                        "Invalid GitHub digest"
                    );
                    spec.sha256 = Some(hash.into());
                }
            }
        }
    }
    if spec.sha256.is_none() {
        emit(
            &installer.report,
            "standalone",
            "GitHub не надав незалежний SHA-256: перевіряємо HTTPS, розмір та структуру JAR.",
            0.0,
            0,
            spec.size,
        );
    }
    let output = installer.ensure(&spec, "standalone", 0.0, 98.0).await?;
    // Commit first; only then remove the other known variant in this same
    // destination. `target` rejects symlinks and traversal at every component.
    let old = target(&installer.root, &format!("{folder}/{obsolete}"))?;
    if old.exists() {
        tokio::fs::remove_file(old).await?;
    }
    emit(
        &installer.report,
        "standalone",
        "Lunarix JAR встановлено. Гра не запускалась.",
        100.0,
        spec.size,
        spec.size,
    );
    Ok(output.to_string_lossy().into_owned())
}

#[cfg(test)]
mod standalone_tests {
    use super::*;
    #[test]
    fn variants_match_python_destinations_and_never_mix_filenames() {
        assert_eq!(
            standalone_layout(false),
            (
                "mods",
                "Lunarix-Client-v1.2.1.jar",
                "Lunarix-LabyMod-1.21.11.jar"
            )
        );
        assert_eq!(
            standalone_layout(true),
            (
                "labymod-neo/fabric/1.21.11/mods",
                "Lunarix-LabyMod-1.21.11.jar",
                "Lunarix-Client-v1.2.1.jar"
            )
        );
        for variant in [false, true] {
            let (folder, name, obsolete) = standalone_layout(variant);
            assert!(relative(&format!("{folder}/{name}")).is_ok());
            assert!(relative(&format!("{folder}/{obsolete}")).is_ok());
        }
    }
}

// ── Update checks (Python `check_launcher_update` / `check_client_update`) ──

/// Python `is_newer_version`: numeric dot parts, `v` prefix ignored.
pub fn is_newer_version(remote: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .filter_map(|p| p.parse().ok())
            .collect()
    };
    let (r, c) = (parse(remote), parse(current));
    !r.is_empty() && r > c
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha1: Option<String>,
    pub sha256: Option<String>,
}

fn launcher_from(
    manifest: Option<&Manifest>,
    release: Option<&Release>,
    current: &str,
) -> Option<UpdateInfo> {
    if let Some(l) = manifest.and_then(|m| m.launcher.as_ref()) {
        if is_newer_version(&l.version, current) && checked_url(&l.url).is_ok() {
            return Some(UpdateInfo {
                version: l.version.clone(),
                url: l.url.clone(),
                size: l.size,
                sha1: l.sha1.clone(),
                sha256: None,
            });
        }
    }
    let release = release?;
    if !is_newer_version(&release.tag_name, current) {
        return None;
    }
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == "Lunarix Launcher.exe" || a.name == "Lunarix.Launcher.exe")?;
    Some(UpdateInfo {
        version: release.tag_name.clone(),
        url: if asset.browser_download_url.is_empty() {
            asset.url.clone()
        } else {
            asset.browser_download_url.clone()
        },
        size: asset.size,
        sha1: None,
        sha256: asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::to_owned),
    })
}

pub async fn check_launcher_update(current: &str) -> Result<Option<UpdateInfo>> {
    let client = transport()?;
    let cancel = AtomicBool::new(false);
    let manifest = manifest_with(&client, &cancel).await.ok();
    if let Some(info) = launcher_from(manifest.as_ref(), None, current) {
        return Ok(Some(info));
    }
    let release = latest_release(&client, &cancel).await.ok();
    Ok(launcher_from(None, release.as_ref(), current))
}

/// Download a launcher update fully in memory, verified by SHA-256 or SHA-1.
/// An update without any published hash is refused (no unsigned swaps).
pub async fn download_launcher_update(info: &UpdateInfo) -> Result<Vec<u8>> {
    ensure!(
        info.sha256.is_some() || info.sha1.is_some(),
        "Оновлення без контрольної суми не встановлюється автоматично"
    );
    let data = bytes(
        &transport()?,
        &info.url,
        "application/octet-stream",
        &AtomicBool::new(false),
    )
    .await?;
    ensure!(data.starts_with(b"MZ"), "Файл оновлення не є Windows exe");
    ensure!(
        info.size == 0 || data.len() as u64 == info.size,
        "Розмір оновлення не збігається"
    );
    if let Some(expected) = &info.sha256 {
        ensure!(
            format!("{:x}", Sha256::digest(&data)).eq_ignore_ascii_case(expected),
            "Помилка цілісності файлу оновлення (SHA-256)"
        );
    }
    if let Some(expected) = &info.sha1 {
        ensure!(
            format!("{:x}", Sha1::digest(&data)).eq_ignore_ascii_case(expected),
            "Помилка цілісності файлу оновлення (SHA-1 mismatch)"
        );
    }
    Ok(data)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ClientUpdate {
    pub available: bool,
    pub version: String,
    pub filename: String,
}

fn client_update_from(
    release: &Release,
    manifest: Option<&Manifest>,
    game: &Path,
) -> Option<ClientUpdate> {
    let asset = latest_client(release)?;
    let mods = game.join("mods");
    let exact = mods.join(&asset.name);
    let local = if exact.is_file() {
        Some(exact)
    } else {
        std::fs::read_dir(&mods)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase())
                    .is_some_and(|n| n.starts_with("lunarix-client") && n.ends_with(".jar"))
            })
    };
    let update = |available| ClientUpdate {
        available,
        version: release.tag_name.clone(),
        filename: asset.name.clone(),
    };
    let Some(local) = local else {
        return Some(update(true));
    };
    if !local
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&asset.name))
    {
        return Some(update(true));
    }
    let bytes = std::fs::read(&local).ok()?;
    if let Some(digest) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    {
        return Some(update(
            !format!("{:x}", Sha256::digest(&bytes)).eq_ignore_ascii_case(digest),
        ));
    }
    let sha1 = manifest.and_then(|m| {
        m.files.iter().find_map(|f| {
            let base = f
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            (base == asset.name.to_ascii_lowercase())
                .then(|| f.sha1.clone())
                .flatten()
        })
    });
    if let Some(expected) = sha1 {
        return Some(update(
            !format!("{:x}", Sha1::digest(&bytes)).eq_ignore_ascii_case(&expected),
        ));
    }
    Some(update(asset.size != 0 && bytes.len() as u64 != asset.size))
}

/// Only for an installed client; never authorizes anything.
pub async fn check_client_update(game: &Path) -> Result<Option<ClientUpdate>> {
    if !game.is_dir() {
        return Ok(None);
    }
    let client = transport()?;
    let cancel = AtomicBool::new(false);
    let release = latest_release(&client, &cancel).await?;
    let manifest = manifest_with(&client, &cancel).await.ok();
    let game = game.to_path_buf();
    Ok(
        tokio::task::spawn_blocking(move || client_update_from(&release, manifest.as_ref(), &game))
            .await?,
    )
}

#[cfg(test)]
mod update_tests {
    use super::*;

    fn release(tag: &str, assets: Vec<ReleaseAsset>) -> Release {
        Release {
            tag_name: tag.into(),
            assets,
        }
    }

    fn asset(name: &str, size: u64, digest: Option<String>) -> ReleaseAsset {
        ReleaseAsset {
            name: name.into(),
            size,
            browser_download_url: format!(
                "https://github.com/SoSohik/lunarix-client/releases/download/v9/{name}"
            ),
            url: String::new(),
            updated_at: "2026-01-01".into(),
            created_at: String::new(),
            digest,
        }
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(is_newer_version("v2.3.1", "2.3.0"));
        assert!(is_newer_version("2.10", "2.9.9"));
        assert!(
            is_newer_version("2.3.0", "2.2.1"),
            "Python 2.2.1 must see 2.3.0 as newer"
        );
        assert!(!is_newer_version("v2.3.0", "2.3.0"));
        assert!(!is_newer_version("v2.2.1", "2.3.0"));
        assert!(!is_newer_version("garbage", "2.3.0"));
    }

    #[test]
    fn released_versions_never_downgrade_the_rust_launcher() {
        let current = env!("CARGO_PKG_VERSION");
        let old = release("v2.2.1", vec![asset("Lunarix.Launcher.exe", 10, None)]);
        assert!(launcher_from(None, Some(&old), current).is_none());
        let same = release(
            &format!("v{current}"),
            vec![asset("Lunarix.Launcher.exe", 10, None)],
        );
        assert!(launcher_from(None, Some(&same), current).is_none());
        let new = release(
            "v2.4.0",
            vec![asset(
                "Lunarix.Launcher.exe",
                10,
                Some(format!("sha256:{}", "a".repeat(64))),
            )],
        );
        let info = launcher_from(None, Some(&new), current).unwrap();
        assert_eq!(info.sha256.unwrap().len(), 64);
    }

    #[test]
    fn client_update_compares_name_and_digest() {
        let dir = std::env::temp_dir().join(format!("lunarix-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        let body = b"PKjar".to_vec();
        let digest = format!("sha256:{:x}", Sha256::digest(&body));
        let rel = release(
            "v1.3",
            vec![asset("Lunarix-Client-1.3.jar", 5, Some(digest))],
        );
        assert!(client_update_from(&rel, None, &dir).unwrap().available);
        std::fs::write(dir.join("mods/Lunarix-Client-1.2.jar"), &body).unwrap();
        assert!(client_update_from(&rel, None, &dir).unwrap().available);
        std::fs::remove_file(dir.join("mods/Lunarix-Client-1.2.jar")).unwrap();
        std::fs::write(dir.join("mods/Lunarix-Client-1.3.jar"), &body).unwrap();
        assert!(!client_update_from(&rel, None, &dir).unwrap().available);
        std::fs::write(dir.join("mods/Lunarix-Client-1.3.jar"), b"PKother").unwrap();
        assert!(client_update_from(&rel, None, &dir).unwrap().available);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
