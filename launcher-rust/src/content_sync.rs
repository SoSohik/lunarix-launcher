//! Authenticated, bounded startup selection installer. Never extracts or runs archives.
use anyhow::{bail, ensure, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX_FILE: u64 = 200 * 1024 * 1024;
const MAX_FILES: usize = 64;
const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

/// Closed action set: no caller can choose an endpoint, bearer, owner or arbitrary action.
pub enum ContentAction {
    Status,
    Pending(Target),
    Ack {
        id: uuid::Uuid,
        attempt: u32,
        installed: bool,
    },
}

impl ContentAction {
    pub(crate) fn payload(&self) -> Value {
        let (action, payload) = match self {
            Self::Status => ("status", json!({})),
            Self::Pending(target) => ("pending", json!(target)),
            Self::Ack {
                id,
                attempt,
                installed,
            } => (
                "ack",
                json!({
                    "id": id.to_string(), "attempt": attempt,
                    "status": if *installed { "installed" } else { "failed" },
                    "error": if *installed { Value::Null } else { json!("install_rejected") }
                }),
            ),
        };
        json!({"p_action":action, "p_payload":payload})
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub minecraft: String,
    pub loader: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Config,
    Mod,
    Resourcepack,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    project_id: String,
    version_id: String,
    file_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema_version: u32,
    name: String,
    minecraft: String,
    loader: String,
    mods: Vec<Pin>,
    resourcepacks: Vec<Pin>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    kind: Kind,
    project_id: String,
    version_id: String,
    file_id: String,
    url: String,
    sha512: String,
    size: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    attempt: u32,
    kind: Kind,
    target: Target,
    document: Option<Document>,
    files: Vec<File>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    enabled: bool,
    items: Vec<Item>,
}

fn alnum_id(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn filename(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 180
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
        && !s.ends_with('.')
        && !s.contains("..")
        && ![
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ]
        .contains(
            &s.split('.')
                .next()
                .unwrap_or("")
                .to_ascii_uppercase()
                .as_str(),
        )
}

impl Item {
    fn validate(&self, target: &Target) -> Result<uuid::Uuid> {
        let id = uuid::Uuid::parse_str(&self.id)?;
        ensure!(self.attempt > 0 && &self.target == target, "invalid_target");
        ensure!(self.files.len() <= MAX_FILES, "too_many_files");
        ensure!(
            self.files
                .iter()
                .try_fold(0u64, |sum, f| sum.checked_add(f.size))
                .is_some_and(|size| size <= MAX_TOTAL),
            "too_many_bytes"
        );
        let mut paths = std::collections::HashSet::new();
        for f in &self.files {
            ensure!(
                f.kind != Kind::Config && alnum_id(&f.project_id) && alnum_id(&f.version_id),
                "invalid_identity"
            );
            ensure!(
                filename(&f.file_id) && f.size > 0 && f.size <= MAX_FILE,
                "invalid_file"
            );
            ensure!(
                (f.kind == Kind::Mod && f.file_id.ends_with(".jar"))
                    || (f.kind == Kind::Resourcepack && f.file_id.ends_with(".zip")),
                "invalid_extension"
            );
            ensure!(
                f.sha512.len() == 128 && f.sha512.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid_hash"
            );
            ensure!(
                f.url
                    == format!(
                        "https://cdn.modrinth.com/data/{}/versions/{}/{}",
                        f.project_id, f.version_id, f.file_id
                    ),
                "invalid_source"
            );
            ensure!(
                paths.insert(format!("{:?}/{}", f.kind, f.file_id.to_ascii_lowercase())),
                "duplicate_file"
            );
        }
        match (&self.kind, &self.document) {
            (Kind::Config, Some(d)) => {
                ensure!(
                    d.schema_version == 1
                        && d.minecraft == target.minecraft
                        && d.loader == target.loader,
                    "invalid_document"
                );
                ensure!(
                    !d.name.trim().is_empty()
                        && d.name.chars().count() <= 100
                        && !d.name.chars().any(char::is_control),
                    "invalid_name"
                );
                ensure!(
                    d.mods.len() + d.resourcepacks.len() == self.files.len(),
                    "unresolved_document"
                );
                let mut pins = std::collections::HashSet::new();
                for (kind, pin) in d
                    .mods
                    .iter()
                    .map(|p| (Kind::Mod, p))
                    .chain(d.resourcepacks.iter().map(|p| (Kind::Resourcepack, p)))
                {
                    ensure!(
                        pins.insert(format!(
                            "{:?}/{}/{}/{}",
                            kind, pin.project_id, pin.version_id, pin.file_id
                        )),
                        "duplicate_pin"
                    );
                    ensure!(
                        self.files.iter().any(|f| f.kind == kind
                            && f.project_id == pin.project_id
                            && f.version_id == pin.version_id
                            && f.file_id == pin.file_id),
                        "unresolved_document"
                    );
                }
            }
            (Kind::Mod | Kind::Resourcepack, None) => ensure!(
                self.files.len() == 1 && self.files[0].kind == self.kind,
                "invalid_item"
            ),
            _ => bail!("invalid_document"),
        }
        Ok(id)
    }
}

// Refuse links at every ancestor, including Windows junction/reparse points.
fn safe_path(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "relative_root");
    let mut cursor = PathBuf::new();
    for c in path.components() {
        ensure!(
            !matches!(c, Component::ParentDir | Component::CurDir),
            "unsafe_path"
        );
        cursor.push(c);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                ensure!(!meta.file_type().is_symlink(), "symlink");
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(meta.file_attributes() & 0x400 == 0, "reparse_point");
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn equal(path: &Path, hash: &str, size: u64) -> Result<bool> {
    safe_path(path)?;
    if !path.try_exists()? {
        return Ok(false);
    }
    let mut f = fs::File::open(path)?;
    ensure!(
        f.metadata()?.is_file() && f.metadata()?.len() == size,
        "existing_conflict"
    );
    let mut digest = Sha512::new();
    let mut buf = [0u8; 65536];
    let mut bounded = (&mut f).take(size + 1);
    let mut read = 0u64;
    loop {
        let n = bounded.read(&mut buf)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        digest.update(&buf[..n]);
    }
    ensure!(read == size, "existing_conflict");
    ensure!(
        format!("{:x}", digest.finalize()).eq_ignore_ascii_case(hash),
        "existing_conflict"
    );
    // A receipt may follow a prior publication whose directory sync failed.
    // Retry that durability step before acknowledging it.
    #[cfg(unix)]
    f.sync_all()?;
    sync_parents(path)?;
    Ok(true)
}

fn sync_parents(path: &Path) -> Result<()> {
    // Persist the final directory entry and newly created parent directories.
    // Windows has no portable std directory-fsync equivalent; see CONTENT.md.
    #[cfg(unix)]
    for parent in path.ancestors().skip(1) {
        fs::File::open(parent)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stage(path: &Path) -> Result<(Stage, fs::File)> {
    safe_path(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("invalid_path"))?;
    fs::create_dir_all(parent)?;
    safe_path(parent)?;
    let temp = parent.join(format!(".lunarix-{}.part", uuid::Uuid::new_v4()));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    Ok((Stage(temp), file))
}

fn commit(stage: &Stage, path: &Path, hash: &str, size: u64) -> Result<()> {
    safe_path(path)?;
    // hard_link creates the final name atomically and MUST NOT replace an existing name.
    match fs::hard_link(&stage.0, path) {
        Ok(()) => sync_parents(path),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(equal(path, hash, size)?, "existing_conflict");
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

async fn install(root: &Path, item: &Item, client: &reqwest::Client) -> Result<()> {
    for f in &item.files {
        let path = root
            .join(if f.kind == Kind::Mod {
                "mods"
            } else {
                "resourcepacks"
            })
            .join(&f.file_id);
        if equal(&path, &f.sha512, f.size)? {
            continue;
        }
        let (temp, mut out) = stage(&path)?;
        let response = client.get(&f.url).send().await?.error_for_status()?;
        if let Some(len) = response.content_length() {
            ensure!(len == f.size, "size_mismatch");
        }
        let mut stream = response.bytes_stream();
        let mut size = 0u64;
        let mut digest = Sha512::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            size = size
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| anyhow::anyhow!("oversize"))?;
            ensure!(size <= f.size && size <= MAX_FILE, "oversize");
            digest.update(&chunk);
            out.write_all(&chunk)?;
        }
        ensure!(
            size == f.size && format!("{:x}", digest.finalize()).eq_ignore_ascii_case(&f.sha512),
            "integrity"
        );
        out.sync_all()?;
        drop(out);
        commit(&temp, &path, &f.sha512, size)?;
    }
    if let Some(doc) = &item.document {
        let bytes = serde_json::to_vec_pretty(doc)?;
        let hash = format!("{:x}", Sha512::digest(&bytes));
        let path = root
            .join("lunarix-configs")
            .join(format!("{}.json", uuid::Uuid::parse_str(&item.id)?));
        if !equal(&path, &hash, bytes.len() as u64)? {
            let (temp, mut out) = stage(&path)?;
            out.write_all(&bytes)?;
            out.sync_all()?;
            drop(out);
            commit(&temp, &path, &hash, bytes.len() as u64)?;
        }
    }
    Ok(())
}

/// Called only after authenticated init, serialized against install/play/settings.
/// Missing/disabled backend does nothing. Failures must never fail authentication.
pub async fn startup(auth: &crate::auth::AuthManager, root: &Path, target: Target) -> Result<()> {
    safe_path(root)?;
    let status = auth.content_rpc(ContentAction::Status).await?;
    if status.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Ok(());
    }
    let pending: Pending = serde_json::from_value(
        auth.content_rpc(ContentAction::Pending(target.clone()))
            .await?,
    )?;
    if !pending.enabled {
        return Ok(());
    }
    ensure!(
        pending.items.len() <= MAX_FILES
            && pending.items.iter().map(|i| i.files.len()).sum::<usize>() <= MAX_FILES,
        "too_many_items"
    );
    ensure!(
        pending
            .items
            .iter()
            .flat_map(|i| &i.files)
            .try_fold(0u64, |sum, f| sum.checked_add(f.size))
            .is_some_and(|size| size <= MAX_TOTAL),
        "too_many_bytes"
    );
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(300))
        .build()?;
    for item in pending.items {
        let id = uuid::Uuid::parse_str(&item.id)?;
        ensure!(item.attempt > 0, "invalid_attempt");
        let installed = match item.validate(&target) {
            Ok(_) => install(root, &item, &client).await.is_ok(),
            Err(_) => false,
        };
        // Stop on uncertain ACK. Next startup verifies the durable equal-hash receipt.
        auth.content_rpc(ContentAction::Ack {
            id,
            attempt: item.attempt,
            installed,
        })
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("lunarix-content-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn target() -> Target {
        Target {
            minecraft: "1.21.11".into(),
            loader: "fabric".into(),
        }
    }
    fn item() -> Item {
        serde_json::from_value(json!({
            "id": "10000000-0000-0000-0000-000000000001", "attempt": 1,
            "kind":"mod", "target":target(), "files":[{
                "kind":"mod","project_id":"abcdefgh","version_id":"12345678",
                "file_id":"fixture.jar",
                "url":"https://cdn.modrinth.com/data/abcdefgh/versions/12345678/fixture.jar",
                "sha512":format!("{:x}",Sha512::digest(b"fixture")), "size":7
            }]
        }))
        .unwrap()
    }
    #[test]
    fn strict_contract_rejects_untrusted_paths_sources_targets_hashes_counts() {
        assert!(item().validate(&target()).is_ok());
        let mut plus = item();
        plus.files[0].file_id = "fabric-api+mc1.21.jar".into();
        plus.files[0].url =
            "https://cdn.modrinth.com/data/abcdefgh/versions/12345678/fabric-api+mc1.21.jar".into();
        assert!(plus.validate(&target()).is_ok());
        for invalid in ["+fabric.jar", "-fabric.jar", "_fabric.jar", ".fabric.jar"] {
            assert!(!filename(invalid), "{invalid}");
        }
        let mut bad = item();
        bad.attempt = 0;
        assert!(bad.validate(&target()).is_err());
        let mut bad = item();
        bad.target.loader = "forge".into();
        assert!(bad.validate(&target()).is_err());
        let mut bad = item();
        bad.id = "../receipt".into();
        assert!(bad.validate(&target()).is_err());
        for name in [
            "../evil.jar",
            "C:evil.jar",
            "evil.jar:stream",
            "/evil.jar",
            "a\\evil.jar",
            "CON.jar",
            "file..jar",
            "file.jar.",
            "file.zip",
        ] {
            let mut bad = item();
            bad.files[0].file_id = name.into();
            assert!(bad.validate(&target()).is_err(), "{name}");
        }
        for url in [
            "http://cdn.modrinth.com/data/abcdefgh/versions/12345678/fixture.jar",
            "https://evil.invalid/fixture.jar",
            "https://cdn.modrinth.com/data/abcdefgh/versions/87654321/fixture.jar",
            "https://cdn.modrinth.com/data/abcdefgh/versions/12345678/fixture.jar?redirect=1",
        ] {
            let mut bad = item();
            bad.files[0].url = url.into();
            assert!(bad.validate(&target()).is_err());
        }
        let mut bad = item();
        bad.kind = Kind::Config;
        bad.files = (0..11)
            .map(|_| {
                let mut f = item().files.remove(0);
                f.size = MAX_FILE;
                f
            })
            .collect();
        assert!(bad
            .validate(&target())
            .unwrap_err()
            .to_string()
            .contains("too_many_bytes"));
        let mut bad = item();
        bad.files[0].sha512 = "a".repeat(127);
        assert!(bad.validate(&target()).is_err());
        let mut bad = item();
        bad.files[0].size = MAX_FILE + 1;
        assert!(bad.validate(&target()).is_err());
        let mut bad = item();
        bad.files[0].project_id = "bad/id".into();
        assert!(bad.validate(&target()).is_err());
        let mut bad = item();
        bad.files = (0..65).map(|_| item().files.remove(0)).collect();
        assert!(bad.validate(&target()).is_err());
    }
    #[test]
    fn document_requires_exact_resolved_pins_and_target() {
        let mut good = item();
        good.kind = Kind::Config;
        good.document = Some(
            serde_json::from_value(json!({
                "schema_version":1, "name":"Selection", "minecraft":"1.21.11","loader":"fabric",
                "mods":[{"project_id":"abcdefgh","version_id":"12345678","file_id":"fixture.jar"}],
                "resourcepacks":[]
            }))
            .unwrap(),
        );
        assert!(good.validate(&target()).is_ok());
        good.document.as_mut().unwrap().mods[0].version_id = "87654321".into();
        assert!(good.validate(&target()).is_err());
        good.document.as_mut().unwrap().mods.clear();
        assert!(good.validate(&target()).is_err());
    }
    #[test]
    fn atomic_publication_is_no_clobber_and_equal_hash_is_receipt() {
        let root = Root::new();
        let path = root.0.join("mods/f.jar");
        let hash = format!("{:x}", Sha512::digest(b"fixture"));
        let (temp, mut out) = stage(&path).unwrap();
        out.write_all(b"fixture").unwrap();
        out.sync_all().unwrap();
        drop(out);
        commit(&temp, &path, &hash, 7).unwrap();
        commit(&temp, &path, &hash, 7).unwrap();
        assert!(equal(&path, &hash, 7).unwrap());
        fs::write(&path, b"changed").unwrap();
        assert!(commit(&temp, &path, &hash, 7).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"changed");
        drop(temp);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn symlink_ancestors_and_final_links_are_rejected_without_writes() {
        use std::os::unix::fs::symlink;
        let root = Root::new();
        let outside = Root::new();
        symlink(&outside.0, root.0.join("mods")).unwrap();
        assert!(stage(&root.0.join("mods/f.jar")).is_err());
        assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
        fs::write(outside.0.join("file"), b"safe").unwrap();
        symlink(outside.0.join("file"), root.0.join("final")).unwrap();
        assert!(equal(&root.0.join("final"), "x", 4).is_err());
        assert!(safe_path(&root.0.join("mods/../escape")).is_err());
    }
    async fn serve(
        body: &'static [u8],
        code: u16,
        extra: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/fixture", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).await.unwrap();
            let header = format!("HTTP/1.1 {code} Fixture\r\nConnection: close\r\n{extra}\r\n");
            stream.write_all(header.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });
        (url, task)
    }
    #[tokio::test]
    async fn streamed_download_checks_size_hash_and_does_not_extract_or_replay() {
        let root = Root::new();
        let (url, server) = serve(b"fixture", 200, "").await;
        let mut selected = item();
        selected.files[0].url = url;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        // Deliberate private download seam: network fixture doesn't bypass production validation.
        install(&root.0, &selected, &client).await.unwrap();
        server.await.unwrap();
        install(&root.0, &selected, &client).await.unwrap(); // dead server: equal receipt needs no HTTP
        assert_eq!(
            fs::read(root.0.join("mods/fixture.jar")).unwrap(),
            b"fixture"
        );
        assert_eq!(fs::read_dir(root.0.join("mods")).unwrap().count(), 1);
    }
    #[tokio::test]
    async fn download_failure_never_publishes_and_cleans_partial_files() {
        for (body, size, hash, code, extra) in [
            (
                &b"too-long"[..],
                7,
                format!("{:x}", Sha512::digest(b"fixture")),
                200,
                "",
            ),
            (
                &b"short"[..],
                7,
                format!("{:x}", Sha512::digest(b"fixture")),
                200,
                "",
            ),
            (&b"fixture"[..], 7, "0".repeat(128), 200, ""),
            (
                &b""[..],
                7,
                "0".repeat(128),
                302,
                "Location: https://evil.invalid/x\r\n",
            ),
            (
                &b"fixture"[..],
                7,
                "0".repeat(128),
                200,
                "Content-Length: 100\r\n",
            ),
        ] {
            let root = Root::new();
            let (url, server) = serve(body, code, extra).await;
            let mut selected = item();
            selected.files[0].url = url;
            selected.files[0].size = size;
            selected.files[0].sha512 = hash;
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            assert!(install(&root.0, &selected, &client).await.is_err());
            server.await.unwrap();
            assert_eq!(fs::read_dir(root.0.join("mods")).unwrap().count(), 0);
        }
    }
    #[tokio::test]
    async fn config_receipt_is_stable_on_attempt_retry_and_never_overwrites() {
        let root = Root::new();
        let mut selected = item();
        selected.kind = Kind::Config;
        selected.files.clear();
        selected.document=Some(serde_json::from_value(json!({
            "schema_version":1,"name":"Empty","minecraft":"1.21.11","loader":"fabric","mods":[],"resourcepacks":[]
        })).unwrap());
        let client = reqwest::Client::new();
        assert!(selected.validate(&target()).is_ok());
        install(&root.0, &selected, &client).await.unwrap();
        selected.attempt = 2;
        install(&root.0, &selected, &client).await.unwrap();
        selected.document.as_mut().unwrap().name = "Changed".into();
        assert!(install(&root.0, &selected, &client).await.is_err());
        assert_eq!(
            fs::read_dir(root.0.join("lunarix-configs"))
                .unwrap()
                .count(),
            1
        );
    }
}
