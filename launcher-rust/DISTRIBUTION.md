# Launcher distribution (no automatic publication)

## One contract, two consumers

Both the website and launcher read the `launcher` object from:

`https://raw.githubusercontent.com/SoSohik/lunarix-client/main/manifest.json`

The launcher source repository is **not** the distribution repository.
`lunarix-launcher/releases/latest` still refers to the old 1.3.5 executable.
`lunarix-client/releases/latest` is deliberately the **game JAR** release
(v2.2 when checked on 2026-12-10); launcher releases must use `make_latest=false`.
Never discover a launcher by taking an arbitrary EXE from either latest release.

Required contract:

- `version`: stable numeric `x.y.z`, newer than the installed version;
- `url`: exactly `https://github.com/SoSohik/lunarix-client/releases/download/v${version}/Lunarix.Launcher.exe`;
- `size`: exact positive byte count;
- `sha1`: exact 40-hex SHA-1, **retain for already installed Python clients**;
- `sha256`: optional 64-hex SHA-256; include for new publications;
- `filename`: `Lunarix Launcher.exe` (historic local spelling; the release asset
  is `Lunarix.Launcher.exe`). Neither field changes the actually invoked path.

Invalid/missing launcher metadata now fails closed. The game updater is unchanged.
Transport errors in Rust are reported rather than silently choosing a fallback.
All supplied hashes and size are checked before any executable rename.
Only existing known aliases in the current executable's directory are synchronized;
arbitrary other copies or shortcuts elsewhere cannot be updated by this code.

## Already public: 2.3.0

No new executable publication is necessary for a website to serve the current build.
As read on 2026-12-10, the manifest and public v2.3.0 release agree:

```json
{
  "version": "2.3.0",
  "url": "https://github.com/SoSohik/lunarix-client/releases/download/v2.3.0/Lunarix.Launcher.exe",
  "size": 17006080,
  "sha1": "76b805dd8b211a930213eaa2fffa6c92a493daff",
  "filename": "Lunarix Launcher.exe"
}
```

Downloaded SHA-256:
`21697f999871271f95f4ab1e4b7af25a4a56e80c710bbaa70ee8061890e678e4`.
The original Python 2.2.1 source discovered and downloaded this public artifact,
validated SHA-1, performed actual filesystem replacement and retained `.old`.
Process launch/exit were mocked on Linux: this is **not a native Windows test**.

## Pending proposal: optional hardening release 2.3.1

This branch prepares source version 2.3.1. It does not publish artifacts,
tags, releases or manifest changes. PR5 and this stacked PR need owner review.

Before asking for approval of an exact public item:

1. Build Windows x64 from the reviewed final commit, with
   `--features tauri/custom-protocol`. Never reuse a 2.3.0 executable under the
   new tag. Verify Cargo, Tauri and Windows PE FileVersion agree on 2.3.1.
2. Native Windows smoke: old Python 2.2.1 -> new build, and installed Rust 2.3.0
   -> new build; WebView2 present/missing, Cyrillic paths, both historic EXE names,
   shortcut aliases, locked/readonly directory, restart and rollback.
   Live auth/game smoke remains separate.
3. CurseForge parity needs an owner-approved build secret named
   `LUNARIX_CURSEFORGE_API_KEY`. Do not extract any legacy key from source.
   Without this secret, CurseForge is disabled unless supplied at runtime;
   explicitly approve that limitation before using a keyless public build.
4. Record the final commit, artifact size, SHA-1 and SHA-256, Windows results,
   and obtain approval for that **exact artifact and manifest diff**.

Only after approval, the exact publication action is:

- repository **SoSohik/lunarix-client**;
- new stable tag/release **v2.3.1**, not draft or prerelease, **make_latest=false**;
- one asset **Lunarix.Launcher.exe**, from the approved build;
- verify public download bytes match the approved size/SHA-1/SHA-256;
- atomically replace only `manifest.json.launcher` with version `2.3.1`,
  URL `https://github.com/SoSohik/lunarix-client/releases/download/v2.3.1/Lunarix.Launcher.exe`,
  approved exact size/SHA-1/SHA-256, and filename `Lunarix Launcher.exe`.
  Preserve every game field and do not repoint the game latest release.
- Re-read raw manifest (including CDN/cache behavior), then check both old and
  new launcher discovery and website click/download hashes.

No 2.3.1 binary was built here, so its hashes are deliberately not invented.
The proposal is not an assertion that a new public release is ready.
Rollback: keep `.old` until the new UI loads; never mutate an existing
versioned asset in place. A public code rollback needs a new higher patch version
because clients intentionally refuse downgrades.

## Reproduce offline proof

From the repository root:

```sh
python3 -m unittest discover -s tests -p test_launcher_distribution.py -v
python3 -m unittest discover -s tests -v
python3 -m ruff check core/downloader.py tests/test_launcher_distribution.py --select E9,F63,F7,F82
cd launcher-rust
cargo fmt --check
CARGO_PROFILE_DEV_DEBUG=0 cargo test update_
CARGO_PROFILE_DEV_DEBUG=0 cargo test
CARGO_PROFILE_DEV_DEBUG=0 cargo clippy --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 cargo check
```

The frozen `tests/fixtures/legacy_update_221.py` functions come verbatim from
PR5 base commit `3409a918b582d3a7b19de6f1ec7e00f8aa6e5843`.
They keep old installed-client constraints executable without a network dependency.
No automated test claims Windows execution, process startup or production rollout.
