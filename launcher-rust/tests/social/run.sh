#!/usr/bin/env bash
# Local disposable database only. Never takes a production URL or real token.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$PWD"
mkdir -p "$root/../evidence"
test -n "${SITE_CHECKOUT:-}" && test -f "$SITE_CHECKOUT/src/lib/api/social.ts" || {
  echo 'FIX: set SITE_CHECKOUT to the reviewed lunarix-site social checkout (source + supabase SQL).'; exit 1;
}
PG_BIN="${PG_BIN:-/usr/lib/postgresql/17/bin}"
for tool in "$PG_BIN/postgres" "$PG_BIN/initdb" psql npm python cargo; do
  command -v "$tool" >/dev/null || { echo "FIX: install $tool before running this local fixture."; exit 1; }
done
"$PG_BIN/postgres" --version | rg -q 'PostgreSQL\) 17\.' || { echo 'FIX: install PostgreSQL17.'; exit 1; }
scratch="$(mktemp -d)"
as_pg=()
if [ "$(id -u)" = 0 ]; then
  chown postgres:postgres "$scratch"
  as_pg=(runuser -u postgres --)
fi
cleanup() {
  if [ -f "$scratch/server.pid" ]; then kill "$(cat "$scratch/server.pid")" 2>/dev/null || true; fi
  "${as_pg[@]}" "$PG_BIN/pg_ctl" -D "$scratch/data" -m immediate stop >/dev/null 2>&1 || true
  rm -rf "$scratch"
}
trap cleanup EXIT
"${as_pg[@]}" "$PG_BIN/initdb" -D "$scratch/data" --username=postgres --no-locale -E UTF8 --auth=trust >/dev/null
mkdir "$scratch/socket"
if [ "$(id -u)" = 0 ]; then chown postgres:postgres "$scratch/socket"; fi
"${as_pg[@]}" "$PG_BIN/pg_ctl" -D "$scratch/data" -l "$scratch/pg.log" -o "-F -k $scratch/socket -c listen_addresses=''" -w start >/dev/null
export PGHOST="$scratch/socket" PGUSER=postgres PGPORT=5432 PGDATABASE=postgres
unset PGHOSTADDR PGSERVICE PGSERVICEFILE PGOPTIONS
psql -X -v ON_ERROR_STOP=1 -f "$SITE_CHECKOUT/supabase/tests/auth_shim.sql" >/dev/null
for migration in 20261208220000_subscriptions.sql 20261209120000_profiles.sql 20261209130000_auth_2fa.sql; do
  psql -X -v ON_ERROR_STOP=1 -f "$SITE_CHECKOUT/supabase/migrations/$migration" >/dev/null
done
psql -X -v ON_ERROR_STOP=1 -f tests/social/seed.sql >/dev/null
psql -X -v ON_ERROR_STOP=1 -f "$SITE_CHECKOUT/supabase/migrations/20261210120000_site_social.sql" >/dev/null
psql -X -v ON_ERROR_STOP=1 -f tests/social/identities.sql >/dev/null
mkdir "$scratch/node"
printf '{"type":"module","private":true}\n' > "$scratch/node/package.json"
npm install --prefix "$scratch/node" --no-package-lock --silent @supabase/supabase-js@2.120.0 tsx@4.21.0
cp tests/social/site-client.ts "$scratch/node/site-client.ts"
export TSX="$scratch/node/node_modules/.bin/tsx" SITE_SCRIPT="$scratch/node/site-client.ts"
export SITE_SOCIAL_SOURCE="$SITE_CHECKOUT/src/lib/api/social.ts"
python tests/social/server.py "$scratch/server.json" > "$root/../evidence/social-shared-server.log" 2>&1 &
echo $! > "$scratch/server.pid"
# A bounded local readiness wait, no external services or credentials.
python - "$scratch/server.json" <<'PY'
import sys, time
from pathlib import Path
p = Path(sys.argv[1])
for _ in range(100):
    if p.exists(): break
    time.sleep(.05)
else: raise SystemExit("FIX: inspect evidence/social-shared-server.log; loopback server did not start")
PY
export LUNARIX_SOCIAL_FIXTURE_URL="$(python -c 'import json,sys; print(json.load(open(sys.argv[1]))["url"])' "$scratch/server.json")"
export LUNARIX_SOCIAL_FIXTURE_TOKEN="$(python -c 'import json,sys; print(json.load(open(sys.argv[1]))["launcher_token"])' "$scratch/server.json")"
CARGO_PROFILE_DEV_DEBUG=0 cargo test social_shared_database_bidirectional -- --ignored --nocapture
echo 'PASS: real launcher AuthManager + real site createSupabaseSocial, same disposable PostgreSQL17 RPC and verified synthetic identity bindings'
