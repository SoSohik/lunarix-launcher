//! Minecraft/Fabric launch preparation. No account credentials enter this module.
//!
//! `launch` waits for the game to exit. Cancellation stops preparation only: once
//! Java has been spawned the flag is deliberately ignored, never killing a game.
//! Libraries/assets use the self-contained Rust installer's game directory.
//! Legacy .minecraft version JSON/JARs remain a read-only fallback.
use crate::config::Settings;
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::{stream, StreamExt, TryStreamExt};
use regex::Regex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{mpsc, oneshot},
};

pub const MC_VERSION: &str = "1.21.11";
pub const VERSION_NAME: &str = "Lunarix Client 1.21.11";
pub const MIN_JAVA_MAJOR: u32 = 21;
const MAIN_CLASS: &str = "net.fabricmc.loader.impl.launch.knot.KnotClient";
const ZERO_UUID: &str = "00000000-0000-0000-0000-000000000000";
type Log = Arc<dyn Fn(String) + Send + Sync>;
type Cancel = Arc<AtomicBool>;
pub(crate) type StopGame = mpsc::Sender<oneshot::Sender<Result<(), String>>>;

/// Explicit host information makes metadata/rules tests independent of the test OS.
#[derive(Clone, Debug)]
pub struct Platform {
    pub os: String,
    pub arch: String,
    pub version: String,
}

impl Platform {
    pub fn current() -> Self {
        let os = match env::consts::OS {
            "macos" => "osx",
            other => other,
        };
        let version = if cfg!(windows) {
            let mut cmd = std::process::Command::new("cmd");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            cmd.args(["/C", "ver"])
                .output()
                .ok()
                .and_then(|out| {
                    Regex::new(r"\d+\.\d+\.\d+(?:\.\d+)?")
                        .ok()?
                        .find(&String::from_utf8_lossy(&out.stdout))
                        .map(|m| m.as_str().to_owned())
                })
                .unwrap_or_default()
        } else {
            std::process::Command::new("uname")
                .arg("-r")
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .unwrap_or_default()
        };
        Self {
            os: os.to_owned(),
            arch: env::consts::ARCH.to_owned(),
            version,
        }
    }

    fn separator(&self) -> &str {
        if self.os == "windows" {
            ";"
        } else {
            ":"
        }
    }

    fn bits(&self) -> &str {
        if self.arch.contains("64") {
            "64"
        } else {
            "32"
        }
    }
}

/// Python's %APPDATA%/.minecraft on Windows; ~/.minecraft on Linux.
pub fn minecraft_dir() -> PathBuf {
    if cfg!(windows) {
        dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".minecraft")
    } else if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support/minecraft")
    } else {
        dirs::home_dir().unwrap_or_default().join(".minecraft")
    }
}

/// Convert Windows canonical drive/UNC paths to spellings accepted by Java.
/// Other verbatim/device paths are deliberately retained rather than guessed.
/// Pure string handling keeps Windows canonicalization testable on Linux.
pub fn normalize_windows_java_path(path: &str) -> String {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.to_owned();
    };
    if rest
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
    {
        return format!(r"\\{}", &rest[4..]);
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return rest.to_owned();
    }
    path.to_owned()
}

fn safe_relative(value: &str) -> Result<PathBuf> {
    // Reject Windows traversal even when testing/extracting on Linux.
    ensure!(
        !value.is_empty()
            && !value.starts_with(['/', '\\'])
            && !value.contains([':', '\0', '<', '>', '|', '?', '*', '"']),
        "Unsafe relative path"
    );
    let normalized = value.replace('\\', "/");
    let path = PathBuf::from(normalized);
    ensure!(
        path.components().all(|c| matches!(c, Component::Normal(_))),
        "Unsafe relative path"
    );
    // Path::components normalizes away "."; reject it explicitly too.
    ensure!(
        !value.replace('\\', "/").split('/').any(|s| {
            let base = s.split('.').next().unwrap_or("").to_ascii_uppercase();
            s == "."
                || s == ".."
                || s.ends_with(['.', ' '])
                || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (base.len() == 4
                    && (base.starts_with("COM") || base.starts_with("LPT"))
                    && base.as_bytes()[3].is_ascii_digit())
        }),
        "Unsafe relative path"
    );
    Ok(path)
}

fn version_relative(id: &str, ext: &str) -> Result<PathBuf> {
    ensure!(
        !id.contains(['/', '\\']) && id != "." && id != "..",
        "Invalid version identifier"
    );
    safe_relative(&format!("{id}/{id}.{ext}"))
}

fn read_json(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .with_context(|| format!("Invalid JSON: {}", path.display()))
}

fn coordinate_key(lib: &Value) -> String {
    let name = lib["name"].as_str().unwrap_or("");
    let parts: Vec<_> = name.split(':').collect();
    if parts.len() >= 3 {
        format!("{}:{}:{}", parts[0], parts[1], parts.get(3).unwrap_or(&""))
    } else {
        name.to_owned()
    }
}

fn merge_metadata(mut parent: Value, child: Value) -> Value {
    let Some(child) = child.as_object() else {
        return child;
    };
    if !parent.is_object() {
        parent = json!({});
    }
    let target = parent.as_object_mut().expect("object established");
    for (key, value) in child {
        if key == "inheritsFrom" {
            continue;
        }
        if key == "libraries" {
            let mut libs = target
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for lib in value.as_array().into_iter().flatten() {
                let identity = coordinate_key(lib);
                libs.retain(|old| coordinate_key(old) != identity);
                libs.push(lib.clone());
            }
            target.insert(key.clone(), Value::Array(libs));
        } else if key == "arguments" {
            let mut args = target.get(key).cloned().unwrap_or_else(|| json!({}));
            for kind in ["jvm", "game"] {
                let mut values = args[kind].as_array().cloned().unwrap_or_default();
                values.extend(value[kind].as_array().into_iter().flatten().cloned());
                args[kind] = Value::Array(values);
            }
            target.insert(key.clone(), args);
        } else if value.is_object() {
            let previous = target.remove(key).unwrap_or(Value::Null);
            target.insert(key.clone(), merge_metadata(previous, value.clone()));
        } else {
            target.insert(key.clone(), value.clone());
        }
    }
    parent
}

/// Resolve all inheritsFrom metadata using a caller-provided local JSON loader.
/// Child libraries override the same Maven group/artifact/classifier; argument
/// lists are parent-first. Missing parents and cycles are errors, never ignored.
pub fn resolve_version(id: &str, load: &mut impl FnMut(&str) -> Result<Value>) -> Result<Value> {
    fn visit(
        id: &str,
        load: &mut impl FnMut(&str) -> Result<Value>,
        seen: &mut HashSet<String>,
    ) -> Result<Value> {
        version_relative(id, "json")?;
        ensure!(
            seen.len() < 32 && seen.insert(id.to_owned()),
            "Version inheritance cycle/depth limit"
        );
        let mut value = load(id)?;
        ensure!(value.is_object(), "Version metadata must be an object");
        let parent = value["inheritsFrom"].as_str().map(str::to_owned);
        // Fabric children generally have no own JAR. Preserve the effective
        // base-version JAR identity while merging away inheritsFrom.
        if parent.is_none() && value["jar"].is_null() {
            value["jar"] = Value::String(id.to_owned());
        }
        let result = match parent {
            Some(parent) => merge_metadata(visit(&parent, load, seen)?, value),
            None => value,
        };
        seen.remove(id);
        Ok(result)
    }
    visit(id, load, &mut HashSet::new())
}

/// Mojang rules: no rules allows; a nonempty list starts denied, last matching
/// action wins. Unknown features are false; unknown constraints fail closed.
pub fn rules_allow(
    rules: Option<&Value>,
    platform: &Platform,
    features: &BTreeMap<String, bool>,
) -> bool {
    let Some(rules) = rules else { return true };
    let Some(rules) = rules.as_array() else {
        return false;
    };
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for rule in rules {
        let mut matches = true;
        if let Some(os) = rule.get("os") {
            for (key, expected) in os.as_object().into_iter().flatten() {
                let actual = match key.as_str() {
                    "name" => &platform.os,
                    "arch" => &platform.arch,
                    "version" => &platform.version,
                    _ => {
                        matches = false;
                        continue;
                    }
                };
                let ok = expected.as_str().is_some_and(|pattern| {
                    if key == "name" {
                        pattern == actual
                    } else {
                        // Java os.arch usually reports amd64, not Rust's x86_64.
                        let aliases: &[&str] = match platform.arch.as_str() {
                            "x86_64" | "amd64" => &["x86_64", "amd64"],
                            "aarch64" | "arm64" => &["aarch64", "arm64"],
                            "x86" | "i386" | "i686" => &["x86", "i386", "i686"],
                            _ => &[],
                        };
                        let pattern = if key == "arch" {
                            format!("^(?:{pattern})$")
                        } else {
                            pattern.to_owned()
                        };
                        Regex::new(&pattern).is_ok_and(|re| {
                            re.is_match(actual)
                                || (key == "arch" && aliases.iter().any(|a| re.is_match(a)))
                        })
                    }
                });
                matches &= ok;
            }
        }
        if let Some(constraints) = rule.get("features") {
            matches &= constraints.as_object().is_some_and(|constraints| {
                constraints.iter().all(|(name, expected)| {
                    expected.as_bool() == Some(*features.get(name).unwrap_or(&false))
                })
            });
        }
        if matches {
            allowed = rule["action"] == "allow";
        }
    }
    allowed
}

#[derive(Clone, Debug)]
struct Artifact {
    path: PathBuf,
    urls: Vec<String>,
    sha1: Option<String>,
    size: Option<u64>,
    jar: bool,
}

#[derive(Clone, Debug)]
struct NativeArchive {
    path: PathBuf,
    excludes: Vec<String>,
}

/// A dry launch plan contains no credentials. Building it starts no process and
/// performs no network/Java calls; explicit paths/host allow offline fixtures.
#[derive(Clone, Debug)]
pub struct LaunchPlan {
    pub java_path: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub classpath: Vec<PathBuf>,
    pub natives_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub asset_index: String,
    artifacts: Vec<Artifact>,
    natives: Vec<NativeArchive>,
    asset_metadata: Value,
}

fn maven_path(name: &str, classifier: Option<&str>) -> Result<String> {
    let (name, extension) = name.split_once('@').unwrap_or((name, "jar"));
    let parts: Vec<_> = name.split(':').collect();
    ensure!((3..=5).contains(&parts.len()), "Invalid Maven coordinate");
    let classifier = classifier.or_else(|| parts.get(3).copied());
    let extension = parts.get(4).copied().unwrap_or(extension);
    let suffix = classifier.map(|c| format!("-{c}")).unwrap_or_default();
    let path = format!(
        "{}/{}/{}/{}-{}{}.{}",
        parts[0].replace('.', "/"),
        parts[1],
        parts[2],
        parts[1],
        parts[2],
        suffix,
        extension
    );
    safe_relative(&path)?;
    Ok(path)
}

fn legacy(name: &str) -> bool {
    let group = name.split(':').next().unwrap_or("").to_ascii_lowercase();
    ["ru.legacylauncher", "ru.tlauncher", "ru.tln4"]
        .iter()
        .any(|prefix| group == *prefix || group.starts_with(&format!("{prefix}.")))
}

fn native_matches(classifier: &str, platform: &Platform) -> bool {
    let c = classifier.to_ascii_lowercase();
    let os = if c.contains("windows") {
        "windows"
    } else if c.contains("linux") {
        "linux"
    } else if c.contains("macos") || c.contains("osx") {
        "osx"
    } else {
        &platform.os
    };
    if os != platform.os {
        return false;
    }
    let arm = platform.arch.contains("arm") || platform.arch.contains("aarch");
    if c.contains("arm64") || c.contains("aarch64") || c.contains("aarch_64") {
        return arm && platform.bits() == "64";
    }
    if c.contains("arm32") {
        return arm && platform.bits() == "32";
    }
    if c.ends_with("-x86") || c.ends_with("-32") {
        return !arm && platform.bits() == "32";
    }
    // LWJGL's unsuffixed natives are x64; ARM has explicit classifiers.
    !arm && platform.bits() == "64"
}

fn library_artifact(
    lib: &Value,
    info: &Value,
    classifier: Option<&str>,
    libraries: &Path,
) -> Result<Artifact> {
    let fallback = maven_path(
        lib["name"].as_str().context("Missing library name")?,
        classifier,
    )?;
    let relative = info["path"].as_str().unwrap_or(&fallback);
    let mut urls = Vec::new();
    if let Some(url) = info["url"].as_str().filter(|u| !u.is_empty()) {
        urls.push(url.to_owned());
    }
    let repos = [
        lib["url"].as_str().unwrap_or(""),
        "https://maven.fabricmc.net/",
        "https://repo.spongepowered.org/maven/",
        "https://libraries.minecraft.net/",
        "https://repo1.maven.org/maven2/",
    ];
    for repo in repos.into_iter().filter(|u| !u.is_empty()) {
        urls.push(format!("{}/{}", repo.trim_end_matches('/'), relative));
    }
    Ok(Artifact {
        path: libraries.join(safe_relative(relative)?),
        urls,
        sha1: info["sha1"].as_str().map(str::to_owned),
        size: info["size"].as_u64().filter(|n| *n > 0),
        jar: true,
    })
}

/// Shell-like argument splitting without invoking a shell. Backslashes in
/// Windows paths survive (including inside quoted -Dproperty values).
pub fn split_arguments(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && chars.peek().is_some_and(|next| {
                Some(*next) == quote || (quote.is_none() && (*next == '"' || *next == '\''))
            })
        {
            current.push(chars.next().expect("peeked"));
            started = true;
        } else if c == '"' || c == '\'' {
            if quote == Some(c) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(c);
            } else {
                current.push(c);
            }
            started = true;
        } else if c.is_whitespace() && quote.is_none() {
            if started {
                args.push(std::mem::take(&mut current));
                started = false;
            }
        } else {
            current.push(c);
            started = true;
        }
    }
    ensure!(quote.is_none(), "Unclosed quote in JVM arguments");
    if started {
        args.push(current);
    }
    Ok(args)
}

fn metadata_arguments(
    values: &Value,
    platform: &Platform,
    features: &BTreeMap<String, bool>,
) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for item in values.as_array().into_iter().flatten() {
        if let Some(value) = item.as_str() {
            result.push(value.to_owned());
        } else if rules_allow(item.get("rules"), platform, features) {
            match &item["value"] {
                Value::String(s) => result.push(s.clone()),
                Value::Array(a) => {
                    for value in a {
                        result.push(
                            value
                                .as_str()
                                .context("Argument must be a string")?
                                .to_owned(),
                        );
                    }
                }
                _ => bail!("Invalid conditional argument"),
            }
        }
    }
    Ok(result)
}

/// Build the command independently of Java/network/processes. `client_jar` is
/// the installer's vanilla client JAR (normally VERSION_NAME.jar).
pub fn build_launch_plan(
    settings: &Settings,
    version: &Value,
    minecraft_root: &Path,
    client_jar: &Path,
    platform: &Platform,
) -> Result<LaunchPlan> {
    ensure!(
        !settings.game_dir.trim().is_empty(),
        "Game directory is empty"
    );
    let game = PathBuf::from(if platform.os == "windows" {
        normalize_windows_java_path(settings.game_dir.trim())
    } else {
        settings.game_dir.trim().to_owned()
    });
    let natives_dir = game.join("versions").join(VERSION_NAME).join("natives");
    let libraries = minecraft_root.join("libraries");
    let assets_dir = minecraft_root.join("assets");
    let features = BTreeMap::from([
        ("has_custom_resolution".to_owned(), true),
        ("is_demo_user".to_owned(), false),
        ("has_quick_plays_support".to_owned(), false),
    ]);
    let mut classpath = Vec::new();
    let mut artifacts = Vec::new();
    let mut natives = Vec::new();
    for lib in version["libraries"].as_array().into_iter().flatten() {
        let name = lib["name"].as_str().context("Library is missing name")?;
        if legacy(name) || !rules_allow(lib.get("rules"), platform, &features) {
            continue;
        }
        let classifier = name.split(':').nth(3);
        // Netty platform JARs stay on the classpath (they self-extract), but
        // need the same architecture filtering as explicit LWJGL natives.
        if classifier.is_some_and(|c| {
            (c.starts_with("linux-") || c.starts_with("osx-") || c.starts_with("windows-"))
                && !native_matches(c, platform)
        }) {
            continue;
        }
        let explicit_native = classifier.is_some_and(|s| s.starts_with("natives-"));
        let excludes: Vec<String> = lib["extract"]["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if !explicit_native || native_matches(classifier.unwrap_or(""), platform) {
            // A legacy native-only entry has no regular artifact.
            if !lib["downloads"].is_object()
                || lib["downloads"]["artifact"].is_object()
                || lib["natives"].is_null()
            {
                let artifact =
                    library_artifact(lib, &lib["downloads"]["artifact"], None, &libraries)?;
                if explicit_native {
                    natives.push(NativeArchive {
                        path: artifact.path.clone(),
                        excludes: excludes.clone(),
                    });
                } else if !classpath.contains(&artifact.path) {
                    classpath.push(artifact.path.clone());
                }
                artifacts.push(artifact);
            }
        }
        if let Some(classifier) = lib["natives"][&platform.os].as_str() {
            let classifier = classifier.replace("${arch}", platform.bits());
            let info = &lib["downloads"]["classifiers"][&classifier];
            ensure!(
                info.is_object(),
                "Missing native classifier metadata: {classifier}"
            );
            let artifact = library_artifact(lib, info, Some(&classifier), &libraries)?;
            natives.push(NativeArchive {
                path: artifact.path.clone(),
                excludes,
            });
            artifacts.push(artifact);
        }
    }
    classpath.push(client_jar.to_path_buf());
    let cp = classpath
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join(platform.separator());
    let native_path = [
        natives_dir.clone(),
        natives_dir.join("lwjgl"),
        natives_dir.join("jna"),
    ]
    .iter()
    .map(|p| p.to_string_lossy())
    .collect::<Vec<_>>()
    .join(platform.separator());
    let asset_index = version["assetIndex"]["id"]
        .as_str()
        .or_else(|| version["assetIndex"].as_str())
        .or_else(|| version["assets"].as_str())
        .unwrap_or("29")
        .to_owned();
    safe_relative(&asset_index)?;
    ensure!(
        !asset_index.contains(['/', '\\']),
        "Invalid asset index identifier"
    );
    let username = if settings.username.trim().is_empty() {
        "Player"
    } else {
        settings.username.trim()
    };
    let replacements = BTreeMap::from([
        ("auth_player_name", username.to_owned()),
        ("version_name", VERSION_NAME.to_owned()),
        ("game_directory", game.to_string_lossy().into_owned()),
        ("assets_root", assets_dir.to_string_lossy().into_owned()),
        (
            "game_assets",
            assets_dir
                .join("virtual")
                .join(&asset_index)
                .to_string_lossy()
                .into_owned(),
        ),
        ("assets_index_name", asset_index.clone()),
        ("auth_uuid", ZERO_UUID.to_owned()),
        ("auth_access_token", "0".to_owned()),
        ("auth_session", "0".to_owned()),
        ("auth_xuid", String::new()),
        ("clientid", String::new()),
        ("user_type", "legacy".to_owned()),
        ("user_properties", "{}".to_owned()),
        ("version_type", "release".to_owned()),
        ("resolution_width", settings.width.max(1).to_string()),
        ("resolution_height", settings.height.max(1).to_string()),
        (
            "natives_directory",
            natives_dir.to_string_lossy().into_owned(),
        ),
        ("launcher_name", "lunarix".to_owned()),
        ("launcher_version", "1.0.0".to_owned()),
        ("classpath", cp.clone()),
        ("classpath_separator", platform.separator().to_owned()),
        (
            "library_directory",
            libraries.to_string_lossy().into_owned(),
        ),
    ]);
    // Kept a map to make substitution deterministic and cover inherited values.
    let placeholder = Regex::new(r"\$\{([^}]+)\}")?;
    let expand = |s: String| -> Result<String> {
        let mut missing = false;
        let result = placeholder
            .replace_all(&s, |caps: &regex::Captures<'_>| {
                replacements.get(&caps[1]).cloned().unwrap_or_else(|| {
                    missing = true;
                    String::new()
                })
            })
            .into_owned();
        ensure!(!missing, "Unsupported version argument placeholder");
        Ok(result)
    };
    let raw_jvm = metadata_arguments(&version["arguments"]["jvm"], platform, &features)?;
    let mut args = Vec::new();
    let mut skip_next = false;
    for argument in raw_jvm {
        if skip_next {
            skip_next = false;
            continue;
        }
        if argument == "-cp" || argument == "-classpath" || argument == "--class-path" {
            skip_next = true;
            continue;
        }
        if argument == "${classpath}" {
            continue;
        }
        args.push(expand(argument)?);
    }
    let ram = settings.ram_gb.max(1);
    args.extend([
        format!("-Xmx{ram}G"),
        format!("-Xms{}G", ram.min(2)),
        "-Xss1M".to_owned(),
        "--enable-native-access=ALL-UNNAMED".to_owned(),
        format!("-Djava.library.path={native_path}"),
        format!("-Dorg.lwjgl.librarypath={native_path}"),
        format!("-Djna.tmpdir={}", natives_dir.join("jna").display()),
        format!(
            "-Dorg.lwjgl.system.SharedLibraryExtractPath={}",
            natives_dir.join("lwjgl").display()
        ),
        format!(
            "-Dio.netty.native.workdir={}",
            natives_dir.join("netty").display()
        ),
        "-Dminecraft.launcher.brand=lunarix".to_owned(),
        "-Dminecraft.launcher.version=1.0.0".to_owned(),
        format!("-Dlunarix.username={username}"),
        format!(
            "-Dlunarix.displayName={}",
            crate::profile::display_name(settings)
        ),
        format!(
            "-Dlunarix.avatar={}",
            if settings.avatar_path.is_empty() {
                String::new()
            } else {
                game.join("lunarix/profile/avatar.png")
                    .display()
                    .to_string()
            }
        ),
        format!(
            "-Dlunarix.profile={}",
            game.join("lunarix/profile").display()
        ),
        format!("-Dlunarix.shareCosmetics={}", settings.share_cosmetics),
        format!(
            "-Dlunarix.seeOtherCosmetics={}",
            settings.see_other_cosmetics
        ),
        "-DFabricMcEmu= net.minecraft.client.main.Main ".to_owned(),
        "-Dfile.encoding=UTF-8".to_owned(),
        "-Dstdout.encoding=UTF-8".to_owned(),
        "-Dstderr.encoding=UTF-8".to_owned(),
    ]);
    let log4j = game.join("log4j2-client.xml");
    if log4j.is_file() {
        args.push(format!("-Dlog4j.configurationFile={}", log4j.display()));
    }
    args.extend(split_arguments(&settings.jvm_args)?);
    args.extend(["-cp".to_owned(), cp, MAIN_CLASS.to_owned()]);
    let mut game_args = metadata_arguments(&version["arguments"]["game"], platform, &features)?;
    if game_args.is_empty() {
        if let Some(old) = version["minecraftArguments"].as_str() {
            game_args = split_arguments(old)?;
        }
    }
    let managed = [
        "--username",
        "--version",
        "--gameDir",
        "--assetsDir",
        "--assetIndex",
        "--uuid",
        "--accessToken",
        "--versionType",
        "--width",
        "--height",
    ];
    let mut iter = game_args.into_iter();
    while let Some(argument) = iter.next() {
        if managed.contains(&argument.as_str()) {
            iter.next();
        } else if argument != "--fullscreen" {
            args.push(expand(argument)?);
        }
    }
    args.extend([
        "--username".to_owned(),
        username.to_owned(),
        "--version".to_owned(),
        VERSION_NAME.to_owned(),
        "--gameDir".to_owned(),
        game.to_string_lossy().into_owned(),
        "--assetsDir".to_owned(),
        assets_dir.to_string_lossy().into_owned(),
        "--assetIndex".to_owned(),
        asset_index.clone(),
        "--uuid".to_owned(),
        ZERO_UUID.to_owned(),
        "--accessToken".to_owned(),
        "0".to_owned(),
        "--versionType".to_owned(),
        "release".to_owned(),
        "--width".to_owned(),
        settings.width.max(1).to_string(),
        "--height".to_owned(),
        settings.height.max(1).to_string(),
    ]);
    if settings.fullscreen {
        args.push("--fullscreen".to_owned());
    }
    Ok(LaunchPlan {
        java_path: settings.java_path.clone(),
        args,
        cwd: game,
        classpath,
        natives_dir,
        assets_dir,
        asset_index,
        artifacts,
        natives,
        asset_metadata: version["assetIndex"].clone(),
    })
}

fn cancelled(cancel: &AtomicBool) -> Result<()> {
    ensure!(
        !cancel.load(Ordering::Relaxed),
        "Launch preparation cancelled"
    );
    Ok(())
}

fn portable_java_dir() -> PathBuf {
    dirs::data_local_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default()
        .join("LunarixLauncher/runtime/jre21")
}

fn java_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["javaw.exe", "java.exe"]
    } else {
        &["java"]
    }
}

fn scan_java(root: &Path, depth: usize, candidates: &mut Vec<PathBuf>) {
    if depth == 0 || fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink()) {
        return;
    }
    for name in java_names() {
        let path = root.join("bin").join(name);
        if path.is_file() {
            candidates.push(path);
        }
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                scan_java(&entry.path(), depth - 1, candidates);
            }
        }
    }
}

fn java_candidates(requested: &str, game: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if !requested.trim().is_empty() {
        paths.push(PathBuf::from(requested.trim().trim_matches('"')));
    }
    if let Some(home) = env::var_os("JAVA_HOME") {
        for name in java_names() {
            paths.push(PathBuf::from(&home).join("bin").join(name));
        }
    }
    scan_java(&portable_java_dir(), 1, &mut paths);
    if let Some(game) = game {
        for name in ["runtime", "jre", "java"] {
            scan_java(&game.join(name), 6, &mut paths);
        }
    }
    if cfg!(windows) {
        for key in [
            r"HKLM\SOFTWARE\JavaSoft\JDK",
            r"HKLM\SOFTWARE\JavaSoft\JRE",
            r"HKLM\SOFTWARE\Eclipse Adoptium\JDK",
            r"HKLM\SOFTWARE\Eclipse Foundation\JDK",
        ] {
            let mut command = std::process::Command::new("reg");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            if let Ok(out) = command
                .args(["query", key, "/s", "/v", "JavaHome"])
                .output()
            {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    if let Some((_, home)) = line.split_once("REG_SZ") {
                        scan_java(Path::new(home.trim()), 1, &mut paths);
                    }
                }
            }
        }
        for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(root) = env::var_os(variable) {
                for vendor in [
                    "Java",
                    "Eclipse Adoptium",
                    "Eclipse Foundation",
                    "Zulu",
                    "Microsoft",
                    "Amazon Corretto",
                    "BellSoft",
                    "Semeru",
                    "GraalVM",
                    "JetBrains",
                ] {
                    scan_java(&PathBuf::from(&root).join(vendor), 4, &mut paths);
                }
            }
        }
        scan_java(&minecraft_dir().join("runtime"), 7, &mut paths);
    } else {
        scan_java(Path::new("/usr/lib/jvm"), 3, &mut paths);
        scan_java(
            Path::new("/Library/Java/JavaVirtualMachines"),
            5,
            &mut paths,
        );
    }
    if let Some(path) = env::var_os("PATH") {
        for directory in env::split_paths(&path) {
            for name in java_names() {
                let path = directory.join(name);
                if path.is_file() {
                    paths.push(path);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.clone()));
    paths
}

/// Fast path discovery, not version validation; `check_java` performs that.
pub fn detect_java() -> String {
    java_candidates("", None)
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| java_names()[0].to_owned())
}

fn parse_java(output: &str) -> Result<(u32, String)> {
    let property = Regex::new(r"java\.specification\.version\s*=\s*(?:1\.)?(\d+)")?;
    let version = Regex::new(r#"(?:openjdk|java) version "([^"]+)""#)?;
    let reported = version.captures(output).map(|c| c[1].to_owned());
    let major = property
        .captures(output)
        .and_then(|c| c[1].parse::<u32>().ok())
        .or_else(|| {
            reported
                .as_ref()?
                .trim_start_matches("1.")
                .split(['.', '-', '+'])
                .next()?
                .parse()
                .ok()
        })
        .context("Java did not report a version")?;
    let bits = Regex::new(r"sun\.arch\.data\.model\s*=\s*64")?.is_match(output)
        || output.contains("64-Bit")
        || output.contains("64-bit");
    ensure!(
        major >= MIN_JAVA_MAJOR,
        "Java {major} is too old; install Java 21 or newer"
    );
    ensure!(bits, "A 64-bit Java 21 or newer is required");
    Ok((major, reported.unwrap_or_else(|| major.to_string())))
}

async fn probe_java(path: &str) -> Result<(u32, String)> {
    let original = Path::new(path.trim().trim_matches('"'));
    let sibling = original.with_file_name("java.exe");
    let probe = if original
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("javaw.exe"))
        && sibling.is_file()
    {
        sibling.as_path()
    } else {
        original
    };
    let mut command = Command::new(probe);
    command
        .args(["-XshowSettings:properties", "-version"])
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .context("Java version check timed out")?
        .context("Cannot execute Java; check its configured path")?;
    ensure!(output.status.success(), "Java version check failed");
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    parse_java(&output)
}

/// Returns the runtime version, requiring a working 64-bit Java >= 21.
pub async fn check_java(java_path: &str) -> Result<String> {
    Ok(probe_java(java_path).await?.1)
}

fn sha1_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha1::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        hash.update(&buffer[..length]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn valid_artifact(artifact: &Artifact) -> bool {
    let Ok(meta) = fs::metadata(&artifact.path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || artifact.size.is_some_and(|size| meta.len() != size) {
        return false;
    }
    if let Some(sha1) = &artifact.sha1 {
        if !sha1_file(&artifact.path).is_ok_and(|hash| hash.eq_ignore_ascii_case(sha1)) {
            return false;
        }
    }
    if artifact.jar {
        let mut magic = [0_u8; 2];
        return fs::File::open(&artifact.path)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok()
            && magic == *b"PK";
    }
    true
}

async fn ensure_artifact(
    client: &reqwest::Client,
    artifact: &Artifact,
    cancel: &AtomicBool,
) -> Result<()> {
    cancelled(cancel)?;
    if valid_artifact(artifact) {
        return Ok(());
    }
    let parent = artifact.path.parent().context("Missing parent directory")?;
    tokio::fs::create_dir_all(parent).await?;
    let temporary = parent.join(format!(".lunarix-{}.download", uuid::Uuid::new_v4()));
    for url in &artifact.urls {
        cancelled(cancel)?;
        let parsed = reqwest::Url::parse(url).context("Invalid download URL")?;
        ensure!(parsed.scheme() == "https", "Downloads require HTTPS");
        let attempt: Result<()> = async {
            let response = client.get(parsed).send().await?.error_for_status()?;
            let mut stream = response.bytes_stream();
            let mut file = tokio::fs::File::create(&temporary).await?;
            let mut size = 0_u64;
            while let Some(chunk) = stream.next().await {
                cancelled(cancel)?;
                let chunk = chunk?;
                size += chunk.len() as u64;
                ensure!(
                    size <= artifact.size.unwrap_or(2 * 1024 * 1024 * 1024),
                    "Download exceeds expected size/limit"
                );
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            drop(file);
            let mut check = artifact.clone();
            check.path = temporary.clone();
            ensure!(
                valid_artifact(&check),
                "Downloaded file failed integrity validation"
            );
            // Rust replaces existing files on Unix and Windows (MoveFileExW
            // REPLACE_EXISTING). Keep the previous file intact until this
            // same-directory atomic replacement has succeeded.
            tokio::fs::rename(&temporary, &artifact.path).await?;
            Ok(())
        }
        .await;
        if attempt.is_ok() {
            return Ok(());
        }
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    cancelled(cancel)?;
    bail!(
        "Could not download/validate {}",
        artifact
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    )
}

fn no_symlink_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    ensure!(
        !fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()),
        "Native destination is a symlink"
    );
    for component in relative.components() {
        path.push(component);
        ensure!(
            !fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()),
            "Native path contains a symlink"
        );
    }
    Ok(path)
}

/// Zip-slip and symlink-safe native extraction. Files are kept in their archive
/// paths, with native binaries also copied to the root for LWJGL/JNA discovery.
pub fn extract_natives(archive: &Path, target: &Path, excludes: &[String]) -> Result<()> {
    fs::create_dir_all(target)?;
    let root = fs::canonicalize(target)?;
    ensure!(
        !fs::symlink_metadata(target)?.file_type().is_symlink(),
        "Native destination is a symlink"
    );
    let mut archive = zip::ZipArchive::new(fs::File::open(archive)?)?;
    let mut total = 0_u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name().replace('\\', "/");
        let relative = safe_relative(name.trim_end_matches('/'))?;
        ensure!(
            entry
                .unix_mode()
                .is_none_or(|mode| mode & 0o170000 != 0o120000),
            "Symlink in native archive"
        );
        if entry.is_dir()
            || name.starts_with("META-INF/")
            || excludes.iter().any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        total = total
            .checked_add(entry.size())
            .context("Native archive too large")?;
        ensure!(
            entry.size() <= 256 * 1024 * 1024 && total <= 1024 * 1024 * 1024,
            "Native archive too large"
        );
        let destination = no_symlink_path(&root, &relative)?;
        fs::create_dir_all(destination.parent().context("Missing native parent")?)?;
        let mut output = fs::File::create(&destination)?;
        let copied = std::io::copy(&mut entry, &mut output)?;
        ensure!(copied == entry.size(), "Truncated native archive");
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".dll")
            || lower.ends_with(".so")
            || lower.contains(".so.")
            || lower.ends_with(".dylib")
        {
            let flat = Path::new(relative.file_name().context("Missing native filename")?);
            if relative != flat {
                fs::copy(&destination, no_symlink_path(&root, flat)?)?;
            }
        }
    }
    Ok(())
}

async fn ensure_assets(
    client: &reqwest::Client,
    plan: &LaunchPlan,
    cancel: Cancel,
    log: Log,
) -> Result<()> {
    let metadata = &plan.asset_metadata;
    let index_path = plan
        .assets_dir
        .join("indexes")
        .join(format!("{}.json", plan.asset_index));
    let index = Artifact {
        path: index_path.clone(),
        urls: metadata["url"]
            .as_str()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        sha1: metadata["sha1"].as_str().map(str::to_owned),
        size: metadata["size"].as_u64().filter(|s| *s > 0),
        jar: false,
    };
    ensure_artifact(client, &index, &cancel).await?;
    let index_data = read_json(&index_path)?;
    let objects = index_data["objects"]
        .as_object()
        .context("Asset index has no objects map")?;
    log(format!("[*] Перевірка assets: {} файлів", objects.len()));
    let mut downloads = Vec::new();
    let mut mappings = Vec::new();
    for (name, item) in objects {
        let hash = item["hash"]
            .as_str()
            .context("Asset has no hash")?
            .to_ascii_lowercase();
        ensure!(
            hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid asset SHA1"
        );
        let path = plan.assets_dir.join("objects").join(&hash[..2]).join(&hash);
        if index_data["virtual"] == true {
            mappings.push((
                path.clone(),
                plan.assets_dir
                    .join("virtual")
                    .join(&plan.asset_index)
                    .join(safe_relative(name)?),
            ));
        }
        if index_data["map_to_resources"] == true {
            mappings.push((
                path.clone(),
                plan.cwd.join("resources").join(safe_relative(name)?),
            ));
        }
        downloads.push(Artifact {
            path,
            urls: vec![format!(
                "https://resources.download.minecraft.net/{}/{}",
                &hash[..2],
                hash
            )],
            sha1: Some(hash),
            size: item["size"].as_u64(),
            jar: false,
        });
    }
    stream::iter(downloads.into_iter().map(|artifact| {
        let client = client.clone();
        let cancel = cancel.clone();
        async move { ensure_artifact(&client, &artifact, &cancel).await }
    }))
    .buffer_unordered(8)
    .try_collect::<Vec<_>>()
    .await?;
    for (source, destination) in mappings {
        cancelled(&cancel)?;
        let base = if destination.starts_with(&plan.cwd) {
            &plan.cwd
        } else {
            &plan.assets_dir
        };
        let relative = destination
            .strip_prefix(base)
            .context("Invalid asset mapping root")?;
        fs::create_dir_all(base)?;
        let destination = no_symlink_path(&fs::canonicalize(base)?, relative)?;
        fs::create_dir_all(destination.parent().context("Invalid asset mapping")?)?;
        // A game directory is user-controlled, but never follow an existing
        // symlink file when writing mapped legacy assets.
        ensure!(
            !fs::symlink_metadata(&destination).is_ok_and(|m| m.file_type().is_symlink()),
            "Asset mapping is a symlink"
        );
        fs::copy(source, destination)?;
    }
    Ok(())
}

async fn install_portable_java(
    client: &reqwest::Client,
    cancel: &Cancel,
    log: &Log,
) -> Result<String> {
    ensure!(
        cfg!(windows) && env::consts::ARCH == "x86_64",
        "Install a 64-bit Java 21 runtime: https://adoptium.net/temurin/releases/"
    );
    cancelled(cancel)?;
    log("[*] Завантаження портативної Java 21 (Temurin)…".to_owned());
    let target = portable_java_dir();
    let parent = target.parent().context("Invalid Java runtime path")?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".jre-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temporary)?;
    let result: Result<String> = async {
        let package = temporary.join("runtime.zip");
        ensure_artifact(client, &Artifact {
            path: package.clone(),
            urls: vec!["https://api.adoptium.net/v3/binary/latest/21/ga/windows/x64/jre/hotspot/normal/eclipse".to_owned()],
            sha1: None, size: None, jar: true,
        }, cancel).await?;
        cancelled(cancel)?;
        let extract = temporary.join("extract");
        // JRE archives use the same traversal protections, but don't flatten
        // binaries: lib/bin tree layout is needed by the runtime.
        fs::create_dir_all(&extract)?;
        let mut zip = zip::ZipArchive::new(fs::File::open(package)?)?;
        let mut total = 0_u64;
        for i in 0..zip.len() {
            cancelled(cancel)?;
            let mut entry = zip.by_index(i)?;
            let relative = safe_relative(entry.name().trim_end_matches('/'))?;
            ensure!(entry.unix_mode().is_none_or(|m| m & 0o170000 != 0o120000), "JRE archive contains symlink");
            if entry.is_dir() { continue; }
            total += entry.size();
            ensure!(entry.size() <= 512 * 1024 * 1024 && total <= 2 * 1024 * 1024 * 1024, "JRE archive too large");
            let path = no_symlink_path(&extract, &relative)?;
            fs::create_dir_all(path.parent().context("Invalid JRE entry")?)?;
            std::io::copy(&mut entry, &mut fs::File::create(path)?)?;
        }
        let mut found = Vec::new();
        scan_java(&extract, 4, &mut found);
        let java = found.into_iter().find(|p| p.file_name().is_some_and(|n| n == "javaw.exe"))
            .context("JRE archive has no javaw.exe")?;
        check_java(&java.to_string_lossy()).await?;
        let home = java.parent().and_then(Path::parent).context("Invalid extracted JRE")?;
        cancelled(cancel)?;
        if target.exists() { fs::remove_dir_all(&target)?; }
        fs::rename(home, &target)?;
        Ok(target.join("bin/javaw.exe").to_string_lossy().into_owned())
    }.await;
    let _ = fs::remove_dir_all(temporary);
    result
}

fn version_file(game: &Path, minecraft: &Path, id: &str, extension: &str) -> Result<PathBuf> {
    let relative = version_relative(id, extension)?;
    for root in [game, minecraft] {
        let path = root.join("versions").join(&relative);
        if path.is_file() {
            return Ok(path);
        }
    }
    bail!("Missing version {id}.{extension}; install or repair the client")
}

// Redact named credentials even when Java/mods echo an argument/environment
// value. This module never prints a command line or passes an account token.
fn redact_log(input: &str) -> String {
    let secrets = Regex::new(r#"(?i)((?:--)?(?:access[_-]?token|refresh[_-]?token|authorization|id[_-]?token|client[_-]?secret)\s*["']?\s*(?:[=:]\s*|\s+)(?:Bearer\s+)?)(?:"[^"]*"|'[^']*'|[^\s,}\]]+)"#)
        .expect("constant credential regex");
    let bearer = Regex::new(r"(?i)Bearer\s+[A-Za-z0-9._~+/-]+=*").expect("constant bearer regex");
    let jwt = Regex::new(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b")
        .expect("constant JWT regex");
    let value = secrets.replace_all(input, "${1}[REDACTED]");
    let value = bearer.replace_all(&value, "Bearer [REDACTED]");
    jwt.replace_all(&value, "[REDACTED]").into_owned()
}

async fn pipe_log(mut pipe: impl AsyncRead + Unpin, prefix: &str, log: Log) -> Result<()> {
    let mut buffer = [0_u8; 8192];
    let mut line = Vec::new();
    let mut discarding = false;
    loop {
        let count = pipe.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        for byte in &buffer[..count] {
            if *byte == b'\n' {
                log(format!(
                    "{prefix}{}",
                    redact_log(String::from_utf8_lossy(&line).trim_end_matches('\r'))
                ));
                line.clear();
                discarding = false;
            } else if !discarding {
                if line.len() < 65536 {
                    line.push(*byte);
                } else {
                    // Never split an overlong credential across log events.
                    line.clear();
                    line.extend_from_slice(b"[overlong game log line omitted]");
                    discarding = true;
                }
            }
        }
    }
    if !line.is_empty() {
        log(format!(
            "{prefix}{}",
            redact_log(&String::from_utf8_lossy(&line))
        ));
    }
    Ok(())
}

async fn run_plan(
    plan: &LaunchPlan,
    log: Log,
    cancel: &AtomicBool,
    mut game_changed: impl FnMut(Option<StopGame>),
) -> Result<()> {
    cancelled(cancel)?;
    let mut command = Command::new(&plan.java_path);
    command
        .args(&plan.args)
        .current_dir(&plan.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .spawn()
        .context("Cannot start Minecraft Java process")?;
    log(format!(
        "[✓] Процес запущено (PID: {})",
        child.id().unwrap_or(0)
    ));
    let pid = child.id();
    let stdout = child.stdout.take().context("Missing game stdout")?;
    let stderr = child.stderr.take().context("Missing game stderr")?;
    let (stop, mut requests) = mpsc::channel::<oneshot::Sender<Result<(), String>>>(1);
    game_changed(Some(stop));
    // Dropping the launcher or cancelling preparation must not kill the game.
    let wait = async {
        let mut stopped = false;
        let status = loop {
            tokio::select! {
                biased;
                status = child.wait() => break status,
                Some(reply) = requests.recv(), if !stopped => {
                    let result = match pid {
                        Some(pid) => request_close(pid),
                        None => Err("Невідомий PID гри".to_owned()),
                    };
                    stopped = result.is_ok();
                    let _ = reply.send(result);
                }
            }
        };
        drop(requests);
        game_changed(None);
        status.map(|status| (status, stopped))
    };
    let (status, out, err) = tokio::join!(
        wait,
        pipe_log(stdout, "[Гра] ", log.clone()),
        pipe_log(stderr, "[Гра:stderr] ", log.clone())
    );
    let (status, stopped) = status.context("Cannot wait for Minecraft")?;
    if stopped {
        log("[*] Гру закрито з лаунчера".into());
        return Ok(());
    }
    out?;
    err?;
    log(format!(
        "[*] Гра завершилась з кодом {}",
        status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_owned())
    ));
    ensure!(
        status.success(),
        "Minecraft exited unsuccessfully ({status})"
    );
    Ok(())
}

/// Post WM_CLOSE to the game's own top-level window. Minecraft then saves the
/// world and runs shutdown hooks; forcing the process would risk the save.
#[cfg(windows)]
fn request_close(pid: u32) -> Result<(), String> {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    static FOUND: AtomicBool = AtomicBool::new(false);
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(callback: extern "system" fn(Handle, isize) -> i32, param: isize) -> i32;
        fn GetWindowThreadProcessId(window: Handle, pid: *mut u32) -> u32;
        fn IsWindowVisible(window: Handle) -> i32;
        fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    }
    const WM_CLOSE: u32 = 0x0010;
    extern "system" fn find(window: Handle, param: isize) -> i32 {
        let mut owner = 0;
        // SAFETY: EnumWindows passes a valid HWND; owner is a live local.
        unsafe { GetWindowThreadProcessId(window, &mut owner) };
        if owner != param as u32 {
            return 1;
        }
        // Skip hidden helper windows (tooltips, message-only) and only close the real game window.
        if unsafe { IsWindowVisible(window) } == 0 {
            return 1;
        }
        // SAFETY: valid HWND from the enumeration callback.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
        FOUND.store(true, Ordering::Relaxed);
        0
    }
    FOUND.store(false, Ordering::Relaxed);
    // SAFETY: callback matches the WNDENUMPROC signature and posts only WM_CLOSE.
    unsafe { EnumWindows(find, pid as isize) };
    if !FOUND.load(Ordering::Relaxed) {
        return Err("Не знайдено вікно гри для закриття".to_owned());
    }
    Ok(())
}

#[cfg(not(windows))]
fn request_close(pid: u32) -> Result<(), String> {
    let status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| "Не вдалося надіслати запит на закриття".to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err("Гра не прийняла запит на закриття".to_owned())
    }
}

/// Prepare dependencies and launch Fabric/KnotClient, waiting for game exit.
/// Caller enforces subscription; this module performs no live auth/presence.
/// Cancellation is preparation-only and is checked again immediately at spawn.
pub(crate) async fn launch(
    mut settings: Settings,
    log: Log,
    cancel: Cancel,
    game_changed: impl FnMut(Option<StopGame>),
) -> Result<()> {
    cancelled(&cancel)?;
    ensure!(
        !settings.game_dir.trim().is_empty(),
        "Choose a game directory in settings"
    );
    fs::create_dir_all(settings.game_dir.trim())?;
    settings.game_dir = fs::canonicalize(settings.game_dir.trim())?
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        settings.game_dir = normalize_windows_java_path(&settings.game_dir);
    }
    let game = PathBuf::from(&settings.game_dir);
    let minecraft = minecraft_dir();
    let root = if version_file(&game, &minecraft, VERSION_NAME, "json").is_ok() {
        VERSION_NAME.to_owned()
    } else {
        format!("Fabric {MC_VERSION}")
    };
    let version = resolve_version(&root, &mut |id| {
        read_json(&version_file(&game, &minecraft, id, "json")?)
    })?;
    let client_jar = version_file(&game, &minecraft, VERSION_NAME, "jar")
        .or_else(|_| version_file(&game, &minecraft, &root, "jar"))
        .or_else(|_| {
            version["jar"]
                .as_str()
                .map(|id| version_file(&game, &minecraft, id, "jar"))
                .unwrap_or_else(|| Err(anyhow!("Missing client JAR")))
        })?;
    ensure!(
        fs::metadata(&client_jar)?.len() > 0,
        "Client JAR is empty; repair the installation"
    );
    let client = reqwest::Client::builder()
        .user_agent("LunarixLauncher/1.0")
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 || attempt.url().scheme() != "https" {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    let mut best: Option<(u32, String, String)> = None;
    for candidate in java_candidates(&settings.java_path, Some(&game))
        .into_iter()
        .take(64)
    {
        cancelled(&cancel)?;
        let path = candidate.to_string_lossy().into_owned();
        if let Ok((major, version)) = probe_java(&path).await {
            if best.as_ref().is_none_or(|old| major < old.0) {
                best = Some((major, path, version));
            }
            if major == MIN_JAVA_MAJOR {
                break;
            }
        }
    }
    settings.java_path = if let Some((_, path, version)) = best {
        log(format!("[*] Java {version} (64-bit)"));
        path
    } else {
        install_portable_java(&client, &cancel, &log).await?
    };
    let plan = build_launch_plan(
        &settings,
        &version,
        &game,
        &client_jar,
        &Platform::current(),
    )?;
    log(format!("[*] Перевірка бібліотек: {}", plan.artifacts.len()));
    for artifact in &plan.artifacts {
        ensure_artifact(&client, artifact, &cancel).await?;
    }
    for sub in ["", "lwjgl", "jna", "netty"] {
        fs::create_dir_all(plan.natives_dir.join(sub))?;
    }
    for native in &plan.natives {
        cancelled(&cancel)?;
        extract_natives(&native.path, &plan.natives_dir, &native.excludes)?;
    }
    ensure_assets(&client, &plan, cancel.clone(), log.clone()).await?;
    log(format!(
        "[*] Запуск гри (RAM: {} GB)",
        settings.ram_gb.max(1)
    ));
    run_plan(&plan, log, &cancel, game_changed).await
}

#[cfg(test)]
#[path = "../tests/launcher/unit.rs"]
mod tests;
