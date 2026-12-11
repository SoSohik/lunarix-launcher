use super::*;
use std::{
    io::{Cursor, Write},
    sync::Mutex,
};

#[test]
fn windows_java_paths_normalize_extended_drive_and_unc_prefixes() {
    assert_eq!(
        normalize_windows_java_path(r"\\?\C:\Users\Гравець\Lunarix Client"),
        r"C:\Users\Гравець\Lunarix Client"
    );
    assert_eq!(
        normalize_windows_java_path(r"\\?\UNC\server\share\Lunarix Client"),
        r"\\server\share\Lunarix Client"
    );
    assert_eq!(
        normalize_windows_java_path(r"\\?\unc\server\share"),
        r"\\server\share"
    );
    for path in [
        r"C:\Games\Lunarix",
        r"\\server\share\game",
        r"\\?\Volume{device}\game",
        "/home/player/game",
    ] {
        assert_eq!(normalize_windows_java_path(path), path);
    }
    let mut cfg = settings(Path::new("/placeholder"));
    cfg.game_dir = r"\\?\C:\Games\Lunarix Client".to_owned();
    let plan = build_launch_plan(
        &cfg,
        &json!({}),
        Path::new("libraries"),
        Path::new("client.jar"),
        &platform("windows"),
    )
    .unwrap();
    assert_eq!(argument(&plan, "--gameDir"), r"C:\Games\Lunarix Client");
    assert!(!plan.args.iter().any(|arg| arg.contains(r"\\?\C:")));
}

#[tokio::test]
async fn download_replacement_overwrites_without_predeleting_destination() {
    let root = temporary();
    let target = root.join("target");
    let replacement = root.join("replacement");
    fs::write(&target, b"previous").unwrap();
    fs::write(&replacement, b"new").unwrap();
    tokio::fs::rename(&replacement, &target).await.unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert!(!replacement.exists());
    assert!(tokio::fs::rename(&replacement, &target).await.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"new");
    fs::remove_dir_all(root).unwrap();
}

fn settings(root: &Path) -> Settings {
    Settings {
        java_path: "java".to_owned(),
        game_dir: root.to_string_lossy().into_owned(),
        ram_gb: 4,
        fullscreen: true,
        username: " TestPlayer ".to_owned(),
        jvm_args: r#"-XX:+UseG1GC "-Dmy.path=C:\Program Files\Java" -Dname="hello world""#
            .to_owned(),
        width: 1280,
        height: 720,
        ..Settings::default()
    }
}

fn platform(os: &str) -> Platform {
    Platform {
        os: os.to_owned(),
        arch: "x86_64".to_owned(),
        version: "10.0.26100".to_owned(),
    }
}

fn fixture() -> Value {
    let fixtures: Value =
        serde_json::from_str(include_str!("../fixtures/launcher-version.json")).unwrap();
    resolve_version(VERSION_NAME, &mut |id| {
        Ok(if id == VERSION_NAME {
            fixtures["child"].clone()
        } else {
            fixtures["parent"].clone()
        })
    })
    .unwrap()
}

fn temporary() -> PathBuf {
    let path = env::temp_dir().join(format!("lunarix-jvm-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn argument<'a>(plan: &'a LaunchPlan, flag: &str) -> &'a str {
    let index = plan.args.iter().position(|a| a == flag).unwrap();
    &plan.args[index + 1]
}

#[test]
fn inheritance_child_overrides_library_preserves_parent_arguments_and_asset_index() {
    let resolved = fixture();
    let names: Vec<_> = resolved["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["name"].as_str())
        .collect();
    assert!(names.contains(&"org.example:common:2.0"));
    assert!(!names.contains(&"org.example:common:1.0"));
    assert_eq!(resolved["assetIndex"]["id"], "29");
    assert_eq!(resolved["jar"], "1.21.11");
    assert_eq!(resolved["arguments"]["game"][0], "--username");
    assert_eq!(
        resolved["arguments"]["game"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "with spaces"
    );
}

#[test]
fn inheritance_detects_cycle_missing_parent_and_unsafe_id() {
    let error = resolve_version("a", &mut |id| {
        Ok(json!({"inheritsFrom":if id == "a" {"b"}else{"a"}}))
    })
    .unwrap_err();
    assert!(error.to_string().contains("cycle"));
    assert!(resolve_version("a", &mut |id| {
        if id == "a" {
            Ok(json!({"inheritsFrom":"missing"}))
        } else {
            bail!("Missing parent")
        }
    })
    .is_err());
    assert!(resolve_version("../evil", &mut |_| Ok(json!({}))).is_err());
}

#[test]
fn rules_default_deny_last_match_arch_version_and_features() {
    let host = platform("windows");
    let f = BTreeMap::new();
    assert!(rules_allow(None, &host, &f));
    assert!(rules_allow(Some(&json!([])), &host, &f));
    assert!(!rules_allow(
        Some(&json!([{"action":"allow","os":{"name":"linux"}}])),
        &host,
        &f
    ));
    assert!(!rules_allow(
        Some(&json!([{"action":"allow"},{"action":"disallow","os":{"name":"windows"}}])),
        &host,
        &f
    ));
    assert!(rules_allow(
        Some(
            &json!([{"action":"allow","os":{"name":"windows","arch":"^amd64$","version":"^10\\."}}])
        ),
        &host,
        &f
    ));
    assert!(!rules_allow(
        Some(&json!([{"action":"allow","os":{"arch":"^x86$"}}])),
        &host,
        &f
    ));
    assert!(!rules_allow(
        Some(&json!([{"action":"allow","os":{"arch":"x86"}}])),
        &host,
        &f
    ));
    assert!(rules_allow(
        Some(&json!([{"action":"allow","features":{"is_demo_user":false}}])),
        &host,
        &f
    ));
    assert!(!rules_allow(
        Some(&json!([{"action":"allow","features":{"is_demo_user":true}}])),
        &host,
        &f
    ));
    assert!(!rules_allow(
        Some(&json!([{"action":"allow","os":{"version":"["}}])),
        &host,
        &f
    ));
}

#[test]
fn windows_plan_classpath_rules_natives_and_knot_arguments() {
    let root = PathBuf::from("/game with spaces/Клієнт");
    let cfg = settings(&root);
    let plan = build_launch_plan(
        &cfg,
        &fixture(),
        &root,
        &root.join("client.jar"),
        &platform("windows"),
    )
    .unwrap();
    let cp = argument(&plan, "-cp");
    assert!(cp.contains(';'));
    assert!(cp.contains("common-2.0.jar"));
    assert!(!cp.contains("common-1.0.jar"));
    assert!(cp.contains("windows-only"));
    assert!(!cp.contains("linux-only"));
    assert!(!cp.contains("blocked"));
    assert!(!cp.contains("natives-"));
    assert!(!cp.contains("shim"));
    assert!(cp.contains("fabric-loader-0.18.4.jar"));
    assert!(plan
        .natives
        .iter()
        .all(|n| n.path.to_string_lossy().contains("windows")));
    assert_eq!(plan.natives.len(), 2);
    assert_eq!(plan.args.iter().filter(|a| *a == "-cp").count(), 1);
    assert_eq!(plan.args.iter().filter(|a| *a == "--username").count(), 1);
    assert!(plan.args.contains(&MAIN_CLASS.to_owned()));
    assert_eq!(argument(&plan, "--username"), "TestPlayer");
    assert_eq!(argument(&plan, "--gameDir"), root.to_str().unwrap());
    assert_eq!(argument(&plan, "--assetIndex"), "29");
    assert_eq!(argument(&plan, "--accessToken"), "0");
    assert!(plan.args.contains(&"-Xmx4G".to_owned()));
    assert!(plan.args.contains(&"-Xms2G".to_owned()));
    assert!(plan.args.contains(&"--fullscreen".to_owned()));
    assert!(!plan.args.contains(&"--demo".to_owned()));
    assert!(plan
        .args
        .contains(&r"-Dmy.path=C:\Program Files\Java".to_owned()));
    assert!(plan.args.contains(&"-Dname=hello world".to_owned()));
    assert!(plan.args.contains(&"with spaces".to_owned()));
    assert!(!plan.args.iter().any(|a| a.contains("${")));
    assert_eq!(plan.assets_dir, root.join("assets"));
}

#[test]
fn linux_plan_uses_colon_classpath_and_linux_only_natives() {
    let root = PathBuf::from("/game");
    let plan = build_launch_plan(
        &settings(&root),
        &fixture(),
        &root,
        &root.join("client.jar"),
        &platform("linux"),
    )
    .unwrap();
    let cp = argument(&plan, "-cp");
    assert!(cp.contains(':') && !cp.contains(';'));
    assert!(cp.contains("linux-only"));
    assert!(!cp.contains("windows-only"));
    assert!(cp.contains("blocked"));
    assert_eq!(plan.natives.len(), 2);
    assert!(plan
        .natives
        .iter()
        .all(|n| n.path.to_string_lossy().contains("linux")));
    assert!(!plan.args.contains(&"-Dos.windows=true".to_owned()));
}

#[test]
fn old_arguments_asset_index_string_fallback_and_ram_minimum() {
    let root = PathBuf::from("/game");
    let mut cfg = settings(&root);
    cfg.ram_gb = 0;
    cfg.username.clear();
    cfg.fullscreen = false;
    let plan = build_launch_plan(&cfg, &json!({"assetIndex":"custom","minecraftArguments":"--username ${auth_player_name} --server localhost"}), &root, &root.join("client.jar"), &platform("linux")).unwrap();
    assert_eq!(argument(&plan, "--assetIndex"), "custom");
    assert_eq!(argument(&plan, "--username"), "Player");
    assert_eq!(argument(&plan, "--server"), "localhost");
    assert!(plan.args.contains(&"-Xmx1G".to_owned()));
    assert!(!plan.args.contains(&"--fullscreen".to_owned()));
    let fallback = build_launch_plan(
        &cfg,
        &json!({"assets":"legacy"}),
        &root,
        &root.join("c.jar"),
        &platform("linux"),
    )
    .unwrap();
    assert_eq!(fallback.asset_index, "legacy");
}

#[test]
fn arguments_quotes_windows_backslashes_and_invalid_placeholder() {
    assert_eq!(
        split_arguments(r#"-Da="hello world" "-Db=C:\Users\Joe\Java" ''"#).unwrap(),
        vec!["-Da=hello world", r"-Db=C:\Users\Joe\Java", ""]
    );
    assert!(split_arguments("\"missing").is_err());
    let root = PathBuf::from("/game");
    assert!(build_launch_plan(
        &settings(&root),
        &json!({"arguments":{"jvm":["-Dbad=${unknown}"]}}),
        &root,
        &root.join("c.jar"),
        &platform("linux")
    )
    .is_err());
    assert!(build_launch_plan(
        &settings(&root),
        &json!({"assetIndex":{"id":"../escape"}}),
        &root,
        &root.join("c.jar"),
        &platform("linux")
    )
    .is_err());
    assert!(build_launch_plan(
        &settings(&root),
        &json!({"libraries":[{"name":"a:b:1","downloads":{"artifact":{"path":"../escape.jar"}}}]}),
        &root,
        &root.join("c.jar"),
        &platform("linux")
    )
    .is_err());
}

fn zip_file(path: &Path, entries: &[(&str, &[u8])]) {
    let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn native_extraction_flattens_dll_so_and_honors_exclusions() {
    let root = temporary();
    let archive = root.join("native.jar");
    zip_file(
        &archive,
        &[
            ("nested/a.dll", b"DLL"),
            ("linux/liba.so", b"SO"),
            ("META-INF/signature", b"skip"),
            ("exclude/x", b"skip"),
        ],
    );
    let out = root.join("out");
    extract_natives(&archive, &out, &["exclude/".to_owned()]).unwrap();
    assert_eq!(fs::read(out.join("a.dll")).unwrap(), b"DLL");
    assert_eq!(fs::read(out.join("liba.so")).unwrap(), b"SO");
    assert!(!out.join("META-INF").exists());
    assert!(!out.join("exclude").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_extraction_rejects_traversal_absolute_and_windows_paths() {
    let root = temporary();
    for name in [
        "../escape",
        "/absolute.dll",
        "C:/absolute.dll",
        r"..\escape.dll",
        ".. /escape.dll",
        "NUL.dll",
        "a:ads.dll",
    ] {
        let archive = root.join("native.jar");
        zip_file(&archive, &[(name, b"bad")]);
        assert!(
            extract_natives(&archive, &root.join("out"), &[]).is_err(),
            "{name}"
        );
    }
    assert!(!root.join("escape").exists());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn native_extraction_rejects_existing_and_archived_symlinks() {
    let root = temporary();
    let archive = root.join("native.jar");
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let out = root.join("out");
    fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(&outside, out.join("nested")).unwrap();
    zip_file(&archive, &[("nested/escape.dll", b"bad")]);
    assert!(extract_natives(&archive, &out, &[]).is_err());
    assert!(!outside.join("escape.dll").exists());
    let mut writer = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    writer
        .add_symlink(
            "link",
            "../outside",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    writer.finish().unwrap();
    assert!(extract_natives(&archive, &out, &[]).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn java_version_requires_modern_64_bit_runtime() {
    let good =
        "java.specification.version = 21\nsun.arch.data.model = 64\nopenjdk version \"21.0.7\"";
    assert_eq!(parse_java(good).unwrap(), (21, "21.0.7".to_owned()));
    assert!(parse_java(&good.replace("= 21", "= 17")).is_err());
    assert!(parse_java(&good.replace("= 64", "= 32")).is_err());
    assert!(parse_java("not java").is_err());
    assert_eq!(
        parse_java("openjdk version \"25.0.1\"\nOpenJDK 64-Bit Server VM")
            .unwrap()
            .0,
        25
    );
}

#[test]
fn integrity_validation_checks_existing_size_sha1_and_jar_header() {
    let root = temporary();
    let file = root.join("a.jar");
    fs::write(&file, b"PK123").unwrap();
    let mut artifact = Artifact {
        path: file.clone(),
        urls: vec![],
        size: Some(5),
        sha1: Some(sha1_file(&file).unwrap()),
        jar: true,
    };
    assert!(valid_artifact(&artifact));
    fs::write(&file, b"PK124").unwrap();
    assert!(!valid_artifact(&artifact));
    artifact.sha1 = None;
    assert!(valid_artifact(&artifact));
    fs::write(&file, b"HTML!").unwrap();
    assert!(!valid_artifact(&artifact));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn cancelled_preparation_does_not_download_or_spawn() {
    let cancel = AtomicBool::new(true);
    let root = temporary();
    let artifact = Artifact {
        path: root.join("should-not-exist"),
        urls: vec!["https://example.invalid".to_owned()],
        sha1: None,
        size: None,
        jar: false,
    };
    assert!(ensure_artifact(&reqwest::Client::new(), &artifact, &cancel)
        .await
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    assert!(!artifact.path.exists());
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn piped_logs_replace_invalid_utf8_and_redact_secrets() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let output = lines.clone();
    let log: Log = Arc::new(move |line| output.lock().unwrap().push(line));
    let input = b"hello\xff\n--accessToken topsecret\n{\"refresh_token\":\"secret2\"}\nAuthorization: Bearer abc.def\n";
    pipe_log(Cursor::new(input), "", log).await.unwrap();
    let text = lines.lock().unwrap().join("\n");
    assert!(text.contains("hello"));
    for secret in ["topsecret", "secret2", "abc.def"] {
        assert!(!text.contains(secret), "{text}");
    }
    assert!(text.contains("[REDACTED]"));
}

#[cfg(unix)]
#[tokio::test]
async fn fake_java_probes_streams_and_cancel_does_not_kill_running_game() {
    use std::os::unix::fs::PermissionsExt;
    let root = temporary();
    let java = root.join("java");
    fs::write(&java, "#!/bin/sh\nif [ \"$1\" = '-XshowSettings:properties' ]; then\n echo 'java.specification.version = 21' >&2\n echo 'sun.arch.data.model = 64' >&2\n echo 'openjdk version \"21.0.7\"' >&2\n exit 0\nfi\necho 'game stdout'\necho 'game stderr' >&2\necho finished > marker\n").unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(check_java(java.to_str().unwrap()).await.unwrap(), "21.0.7");
    let mut cfg = settings(&root);
    cfg.java_path = java.to_string_lossy().into_owned();
    let plan = build_launch_plan(
        &cfg,
        &json!({}),
        &root,
        &root.join("c.jar"),
        &platform("linux"),
    )
    .unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let output = lines.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let flip = cancel.clone();
    let log: Log = Arc::new(move |line| {
        if line.contains("PID:") {
            flip.store(true, Ordering::Relaxed);
        }
        output.lock().unwrap().push(line);
    });
    run_plan(&plan, log, &cancel, |_| {}).await.unwrap();
    let text = lines.lock().unwrap().join("\n");
    assert!(text.contains("game stdout") && text.contains("game stderr"));
    assert!(root.join("marker").exists());
    assert!(cancel.load(Ordering::Relaxed));
    let log: Log = Arc::new(|_| {});
    assert!(run_plan(&plan, log, &cancel, |_| {}).await.is_err());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn full_launch_uses_self_contained_paths_without_network_and_reports_exit_failure() {
    use std::os::unix::fs::PermissionsExt;
    let root = temporary();
    let java = root.join("java");
    fs::write(&java, "#!/bin/sh\nif [ \"$1\" = '-XshowSettings:properties' ]; then\n echo 'java.specification.version = 21' >&2\n echo 'sun.arch.data.model = 64' >&2\n exit 0\nfi\nprintf '%s\\n' \"$@\" > launched-args\nexit 0\n").unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    let dir = root.join("versions").join(VERSION_NAME);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{VERSION_NAME}.json")),
        r#"{"id":"Lunarix Client 1.21.11","assetIndex":{"id":"29"},"libraries":[]}"#,
    )
    .unwrap();
    fs::write(dir.join(format!("{VERSION_NAME}.jar")), b"PKfake-client").unwrap();
    fs::create_dir_all(root.join("assets/indexes")).unwrap();
    fs::write(root.join("assets/indexes/29.json"), r#"{"objects":{}}"#).unwrap();
    let mut cfg = settings(&root);
    cfg.java_path = java.to_string_lossy().into_owned();
    launch(
        cfg.clone(),
        Arc::new(|_| {}),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    let args = fs::read_to_string(root.join("launched-args")).unwrap();
    assert!(args.contains(&root.join("assets").to_string_lossy().into_owned()));
    assert!(args.contains(MAIN_CLASS));
    let mut plan = build_launch_plan(
        &cfg,
        &json!({}),
        &root,
        &root.join("client.jar"),
        &platform("linux"),
    )
    .unwrap();
    plan.java_path = "/bin/sh".to_owned();
    plan.args = vec!["-c".to_owned(), "echo crash >&2; exit 7".to_owned()];
    let error = run_plan(&plan, Arc::new(|_| {}), &AtomicBool::new(false), |_| {})
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unsuccessfully"));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn stop_request_closes_the_running_game_and_reports_success() {
    use std::os::unix::fs::PermissionsExt;
    let root = temporary();
    let java = root.join("java");
    fs::write(
        &java,
        "#!/bin/sh\nif [ \"$1\" = '-XshowSettings:properties' ]; then\n echo 'java.specification.version = 21' >&2\n echo 'sun.arch.data.model = 64' >&2\n exit 0\nfi\nexec sleep 30\n",
    )
    .unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    let mut plan = build_launch_plan(
        &settings(&root),
        &json!({}),
        &root,
        &root.join("c.jar"),
        &platform("linux"),
    )
    .unwrap();
    plan.java_path = java.to_string_lossy().into_owned();
    let stop = Arc::new(Mutex::new(None));
    let captured = stop.clone();
    let running = tokio::spawn(async move {
        run_plan(&plan, Arc::new(|_| {}), &AtomicBool::new(false), |sender| {
            if let Some(sender) = sender {
                *captured.lock().unwrap() = Some(sender);
            }
        })
        .await
    });
    // The sender appears as soon as the game process is alive.
    while stop.lock().unwrap().is_none() {
        tokio::task::yield_now().await;
    }
    let (reply, answer) = tokio::sync::oneshot::channel();
    stop.lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .send(reply)
        .await
        .unwrap();
    assert!(answer.await.unwrap().is_ok());
    running.await.unwrap().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn platform_specific_netty_jars_remain_in_classpath_but_wrong_arch_is_excluded() {
    let root = PathBuf::from("/game");
    let version = json!({"libraries":[
        {"name":"io.netty:epoll:1:linux-x86_64"},
        {"name":"io.netty:epoll:1:linux-aarch_64"},
        {"name":"io.netty:kqueue:1:osx-x86_64"}
    ]});
    let plan = build_launch_plan(
        &settings(&root),
        &version,
        &root,
        &root.join("c.jar"),
        &platform("linux"),
    )
    .unwrap();
    let cp = argument(&plan, "-cp");
    assert!(cp.contains("linux-x86_64"));
    assert!(!cp.contains("linux-aarch_64"));
    assert!(!cp.contains("osx-x86_64"));
}

#[cfg(unix)]
#[tokio::test]
async fn inherited_version_without_own_jar_uses_base_version_jar() {
    use std::os::unix::fs::PermissionsExt;
    let root = temporary();
    let java = root.join("fake-java");
    fs::write(&java, "#!/bin/sh\nif [ \"$1\" = '-XshowSettings:properties' ]; then\n echo 'java.specification.version = 21' >&2\n echo 'sun.arch.data.model = 64' >&2\n exit 0\nfi\nprintf '%s\\n' \"$@\" > launched-args\n").unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    for id in [VERSION_NAME, MC_VERSION] {
        fs::create_dir_all(root.join("versions").join(id)).unwrap();
    }
    let child_json = root
        .join("versions")
        .join(VERSION_NAME)
        .join(format!("{VERSION_NAME}.json"));
    let base = root.join("versions").join(MC_VERSION);
    fs::write(
        child_json,
        format!(r#"{{"id":"{VERSION_NAME}","inheritsFrom":"{MC_VERSION}"}}"#),
    )
    .unwrap();
    fs::write(
        base.join(format!("{MC_VERSION}.json")),
        r#"{"assetIndex":{"id":"29"}}"#,
    )
    .unwrap();
    let jar = base.join(format!("{MC_VERSION}.jar"));
    fs::write(&jar, b"PKfake-client").unwrap();
    fs::create_dir_all(root.join("assets/indexes")).unwrap();
    fs::write(root.join("assets/indexes/29.json"), r#"{"objects":{}}"#).unwrap();
    let mut cfg = settings(&root);
    cfg.java_path = java.to_string_lossy().into_owned();
    let future = launch(
        cfg,
        Arc::new(|_| {}),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    );
    fn assert_send<T: Send>(value: T) -> T {
        value
    }
    assert_send(future).await.unwrap();
    assert!(fs::read_to_string(root.join("launched-args"))
        .unwrap()
        .contains(&jar.to_string_lossy().into_owned()));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn cached_asset_index_objects_and_legacy_mappings_are_prepared_offline() {
    let root = temporary();
    let cfg = settings(&root);
    let plan = build_launch_plan(
        &cfg,
        &json!({"assetIndex":{"id":"29"}}),
        &root,
        &root.join("c.jar"),
        &platform("linux"),
    )
    .unwrap();
    let hash = format!("{:x}", Sha1::digest(b"asset"));
    let object = root.join("assets/objects").join(&hash[..2]).join(&hash);
    fs::create_dir_all(object.parent().unwrap()).unwrap();
    fs::write(&object, b"asset").unwrap();
    let index = json!({"virtual":true,"map_to_resources":true,"objects":{
        "minecraft/sounds/test.ogg":{"hash":hash,"size":5}
    }});
    fs::create_dir_all(root.join("assets/indexes")).unwrap();
    fs::write(root.join("assets/indexes/29.json"), index.to_string()).unwrap();
    ensure_assets(
        &reqwest::Client::new(),
        &plan,
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read(root.join("assets/virtual/29/minecraft/sounds/test.ogg")).unwrap(),
        b"asset"
    );
    assert_eq!(
        fs::read(root.join("resources/minecraft/sounds/test.ogg")).unwrap(),
        b"asset"
    );
    let invalid = json!({"objects":{"invalid":{"hash":"../unsafe","size":0}}});
    fs::write(root.join("assets/indexes/29.json"), invalid.to_string()).unwrap();
    assert!(ensure_assets(
        &reqwest::Client::new(),
        &plan,
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {})
    )
    .await
    .is_err());
    fs::remove_dir_all(root).unwrap();
}
