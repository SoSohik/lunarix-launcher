# Authenticated friends: review-only launcher cutover

This branch implements the launcher half of the website's `public.site_social`
contract. It is stacked on Rust launcher PR #5, not the updater PR #6. It does
not apply SQL, publish a binary, merge either PR, or change production data.
The website Friends frontend is published; shared production friendship
operations are **not enabled** by this patch.

## One account, one authoritative graph

`AuthManager::social_rpc(Action)` in `src/auth.rs` uses the existing account
session. It holds the session mutex through request / optional token rotation /
retry. UI code never receives a token or arbitrary RPC/URL helper.

| Launcher command | RPC arguments |
| --- | --- |
| `friends_data` | `overview`, null, null |
| `friends_search(query)` | `search`, query, null |
| `friend_request_send(target)` | `send`, target, null |
| `friend_request_accept(id)` | `accept`, null, edge ID |
| `friend_request_delete(id)` | `delete`, null, edge ID |
| `friend_remove(id)` | `delete`, null, **accepted edge ID**, not nickname |

All go to `/rest/v1/rpc/site_social` with **the signed-in user's bearer JWT** and
the existing public `apikey`. Payloads contain only `p_action`, `p_target`,
`p_id`: never a claimed sender, account email, password, or identity metadata.

The reviewed website SQL from `SoSohik/lunarix-site` commit
`3d21404028158b99a2da6287fad3cc521b178d70` supplies:

- `friend_requests(id,sender,receiver,status,created_at)` as the shared graph.
- Private `lunarix_private.community_identities(user_id,nickname)` as an
  **owner-proven** binding. A matching mutable username, nickname, or user
  metadata is **never ownership evidence**. No automatic backfill is supplied.
- Participant-only overview/delete, receiver-only pending accept, bounded
  prefix public-profile search, account/second-factor gates, pair locking.
- Public search projection: username, display name, bio, avatar path. No
  account-directory query, emails, account secrets, or invented presence.

Only an explicit **HTTP 401** triggers one rotation and one retry. The existing
auth manager persists the rotated refresh token according to the session's
remember setting; it does not persist the access JWT. Disconnects, timeouts,
5xx, 403, RPC logical errors, and malformed 2xx are not replayed. Raw server
errors are replaced by allowlisted `social:*` codes.

The JS extension distinguishes missing RPC (`backend_pending`), unlinked
identity, unauthenticated, empty graph and safe failure. It refreshes after
actions/errors, blocks duplicate clicks, and discards stale results on account
switch/logout. Public bio is text, not HTML. Cloud changes never silently
modify Minecraft `friends.json`; its local tab remains independent, including
when cloud access is pending.

The legacy anonymous friendship methods are removed from Rust `SocialClient`.
Other legacy chat/config/pack/presence transports are unchanged by this focused
patch; this does **not** claim they have been secured by the friends adapter.

## Reproduce without production access

Rust prerequisites are the existing Tauri/WebKit development dependencies,
Rust with rustfmt/clippy; the shared DB fixture additionally requires
PostgreSQL **17**, `psql`, `rg`, Node/npm and Python. Browser tests require
Playwright + Chromium (`uv run --with playwright python -m playwright install
--with-deps chromium`).

```sh
cd launcher-rust
cargo fmt --check
CARGO_PROFILE_DEV_DEBUG=0 cargo clippy --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 cargo test
uv run --with playwright python tests/social/ui.py

# A local checkout of the exact reviewed website source/SQL above, not a URL.
SITE_CHECKOUT=/path/to/lunarix-site \
  bash tests/social/run.sh
```

The ignored Rust test `social_shared_database_bidirectional` is run by the last
command, not silently counted as normal unit coverage. The runner starts its
own socket-only temporary PG17 cluster, loads the reviewed SQL and synthetic
verified bindings, and destroys the cluster on exit. It installs pinned
fixture-only Node dependencies in a temporary directory. No production URL,
key or real account is accepted or needed.

That test calls **real `AuthManager::social_rpc`** and the website's **real
`createSupabaseSocial` adapter** against the same SQL database:

1. Launcher sends → website accepts → launcher refreshes accepted edge.
2. Website removes → launcher refreshes empty.
3. Website sends → launcher accepts → website reads accepted edge.
4. Launcher removes, declines and cancels → website reads corresponding state.

The loopback HTTP fixture simulates GoTrue/PostgREST transport and verifies
two exact synthetic token values; actual SQL executes as the authenticated
role with `auth.uid()`. This is **not** a production JWT-signature, deployed
PostgREST, native Windows, packaged-binary or live-account test.
Separate AuthManager transport tests cover the 401-only rotation/retry,
refresh persistence, non-replay failure matrix and logout serialization.
`tests/social/ui.py` uses the real existing DOM extension with a synthetic
command boundary for pending/unlinked, mutations, XSS and account-switch tests;
those screenshots are UI fixture evidence, not production sync evidence.

## Production gates: separate owner-reviewed work

Do not run the site's review-only migration or revoke legacy grants merely
because this PR is merged. It intentionally disables direct anonymous graph
access; currently installed legacy clients still use that old contract.

1. Owner reviews actual legacy DDL, grants, consumers and data consistency;
   establish a backup/rollback plan. Do not query private accounts just for
   research.
2. Owner chooses and supplies a trustworthy Auth UID ↔ legacy identity proof
   process (account recovery/admin-reviewed ownership), including collisions
   and renames. Never infer a binding from nickname equality.
3. Agree a compatibility/minimum-version/upgrade policy for installed legacy
   binaries. This secure Rust adapter contains **no anonymous fallback**.
   Releasing a compatible client and tightening access must be coordinated;
   retaining anonymous writes is not a safe final-state workaround.
4. On an isolated staging backend, run the reviewed migration/security suite,
   then test real GoTrue sessions, rotating refresh tokens, 2FA, two consenting
   test accounts, nonfriend/private access, logout and both client directions.
5. Obtain explicit approval for the exact identity bindings, production SQL/
   grants cutover and launcher release separately. Apply no production identity
   or friendship mutations as an automated test. Verify and monitor afterward.

Until those gates are satisfied, pending/unlinked UI is intentional, not a
completed production friends rollout.
