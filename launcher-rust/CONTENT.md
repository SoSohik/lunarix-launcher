# Authenticated startup content queue (review only)

Stack: `feat/content-startup-sync` → `feat/authenticated-social` (PR7) → Rust
launcher PR5. This does not change the Python release, publish an executable,
apply SQL, enable the queue, or migrate accounts. The site/backend change must
be reviewed and enabled separately by the owner; disabled/missing backend is a
no-op for login. No production tokens or records are used in the tests.

## Auth and startup

`AuthManager::content_rpc(ContentAction)` is the only transport interface.
Actions are sealed to `status`, `pending`, `ack` at
`public.content_sync(p_action text, p_payload jsonb)`. It shares the existing
session mutex, sends the current user JWT (never an anon identity), persists
rotated refresh tokens, and retries exactly once only for explicit HTTP401.
It never replays an uncertain ACK on timeout, 5xx, or malformed response.
No token or raw backend error is returned to the webview.

The Rust authenticated-init carrier runs after login, immediate signup, signup
confirmation, restore, refresh and successful login second factor. An unmet
second factor skips it. The existing operation guard prevents simultaneous
logout, game install/play or game-directory changes during the consumer.
Failures do not turn a successful login into a failed login. No unauthenticated
startup fetch or standalone webview command was added. No detached background
consumer can retain a stale account after logout.

The target is the actual compiled launcher target: `launcher::MC_VERSION`
(currently `1.21.11`) and Fabric (the launcher's KnotClient entry point), not a
website-provided or guessed latest version. `pending` is sent that exact pair.
`status.enabled` and then `pending.enabled` must both be true.

## Local installation

Only resolved, pinned Modrinth files from the authenticated queue are accepted:
8-alphanumeric project/version IDs, exact canonical CDN URL, bounded safe ASCII
filename (first ASCII alphanumeric, then ASCII alphanumeric/`-_.+`), matching JAR/ZIP kind, 128-hex SHA512, size 1–200MiB, maximum64 files
per startup response and a checked 2GiB aggregate byte cap per item and startup
response. Over-budget batches stop before any download. Unknown fields, wrong targets, mismatched/duplicate config
pins, unsupported document versions, path traversal, Windows device names and
alternate data streams are rejected. Redirects are disabled.

The website resolver owns authoritative Modrinth metadata verification: project
type, MC/loader compatibility, exact version/file identity and rejection of
required dependencies rather than silently installing an unpinned dependency.
The launcher additionally checks all pinned document-to-resolved-file identities
and the streamed bytes. It does not independently contact the Modrinth metadata
endpoint or infer missing dependencies.

Downloads stream with a byte bound and SHA512 into a unique `create_new` stage
in the destination directory, sync the stage, then publish with an atomic
no-clobber hard link. Unix syncs all parent directory entries before ACK, including
on equal-receipt retry. Windows directory-entry power-loss durability is not
claimed: std has no portable directory-fsync equivalent, although file bytes are
synced and ordinary process-restart receipts remain idempotent. A filesystem without hard-link support fails safely.
The stage is removed on success, error or cancellation. It does not extract ZIPs,
execute JARs, or accept any remote installation path. Parent and final symlinks
are rejected, including Windows junction/reparse metadata checks. The selected
local game directory is the trusted anchor; its ancestors must not be replaced
concurrently by another local process while the consumer runs. This is not a
sandbox against a hostile process with the same user's filesystem permissions.

Destinations inside that trusted game directory:

- `mods/<verified filename>`
- `resourcepacks/<verified filename>`
- `lunarix-configs/<queue UUID>.json` for the schema-v1 pinned selection document

The selection document is a manifest, **not arbitrary Minecraft options or a
client settings import**. Its name is display metadata, never part of a path.
No existing local file is overwritten: an existing equal-size/equal-SHA512 file
is the durable local receipt; a different file produces a failed ACK. Receipt
hashing itself is bounded. Installing several files is intentionally not an
all-or-nothing transaction: completed equal files remain if a later file fails.

ACK includes the queue UUID, server attempt and `installed`/`failed`; failure
uses only `install_rejected`, never paths, tokens or remote response text. It
requires `{ok:true}`. ACK loss stops the batch. On the next authenticated startup,
local receipts allow re-ACK without downloading or overwriting; no server lease
is necessary. An explicit website retry increments the server attempt; neither
the filename nor receipt identity changes with that counter.

## Verification

Linux: `cargo test`, `cargo clippy --all-targets -- -D warnings`,
`cargo fmt --all -- --check` from `launcher-rust`. Content-focused tests:
`cargo test content_` and `cargo test content_sync::tests`.
All network fixtures bind loopback and use synthetic credentials. Stream tests
cross a private download seam with loopback URLs; production selection validation
still exclusively accepts exact HTTPS Modrinth CDN URLs. The ACK-loss fixture
crosses real AuthManager, pending parser, disk installer and ACK transport.

Not proven: native Windows compilation/runtime, actual authenticated webview
startup interaction, production Supabase rollout/RLS, or real Modrinth downloads.
Existing ignored shared-social disposable-DB test requires its separate fixture.
