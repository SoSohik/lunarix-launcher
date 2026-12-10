"""Loopback-only Auth/PostgREST fixture: real reviewed SQL in a disposable PG.
JWT verification/GoTrue is simulated with two exact synthetic tokens, NOT a
production authentication or RLS substitute. RPC execution uses actual SQL.
"""
import base64
import json
import os
import subprocess
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ORBIT = "10000000-0000-0000-0000-000000000001"
COMET = "10000000-0000-0000-0000-000000000002"


def token(uid):
    def enc(v):
        return base64.urlsafe_b64encode(json.dumps(v).encode()).decode().rstrip("=")
    return ".".join([enc({"alg": "HS256", "typ": "JWT"}), enc({
        "sub": uid, "role": "authenticated", "aud": "authenticated",
        "aal": "aal2", "session_id": "10000000-0000-0000-0000-000000000099",
        "exp": int(time.time()) + 3600,
    }), base64.urlsafe_b64encode(b"fixture-only-signature").decode().rstrip("=")])


TOKENS = {token(ORBIT): ORBIT, token(COMET): COMET}
env = os.environ.copy()
env["FIXTURE_SITE_TOKEN"] = next(k for k, v in TOKENS.items() if v == COMET)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_): pass  # Never log tokens/headers or account bodies.

    def respond(self, value, status=200):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.send_header("access-control-allow-origin", "*")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        uid = TOKENS.get(self.headers.get("authorization", "").removeprefix("Bearer "))
        if self.path != "/auth/v1/user" or uid is None:
            return self.respond({"error": "fixture unauthorized"}, 401)
        self.respond({"id": uid, "aud": "authenticated", "role": "authenticated",
                      "email": "fixture@example.invalid", "user_metadata": {"username": "UNTRUSTED_METADATA"},
                      "app_metadata": {"provider": "email"}})

    def do_POST(self):
        try:
            body = json.loads(self.rfile.read(int(self.headers.get("content-length", "0"))) or "{}")
            if self.path == "/test/site-step":
                step = body.get("step")
                if step not in {"accept", "remove", "send", "friend", "incoming", "empty"}:
                    return self.respond({"error": "invalid step"}, 400)
                run = subprocess.run([env["TSX"], env["SITE_SCRIPT"], step], env=env, text=True, capture_output=True, timeout=30)
                if run.returncode:
                    print("SITE FIXTURE FAILED:", run.stderr, flush=True)
                    return self.respond({"error": "site fixture failed"}, 500)
                print("SITE:", run.stdout.strip(), flush=True)
                return self.respond(json.loads(run.stdout.strip().splitlines()[-1]))
            uid = TOKENS.get(self.headers.get("authorization", "").removeprefix("Bearer "))
            if self.path != "/rest/v1/rpc/site_social" or uid is None:
                return self.respond({"error": "fixture unauthorized"}, 401)
            if set(body) != {"p_action", "p_target", "p_id"}:
                return self.respond({"error": "unexpected actor/argument"}, 400)
            result = subprocess.run([
                "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-v", f"uid={uid}",
                "-v", f"action={body['p_action']}", "-v", f"target={body['p_target'] or ''}",
                "-v", f"row_id={body['p_id'] or ''}",
            ], input="""
set role authenticated;
set request.jwt.claim.sub = :'uid';
set request.jwt.claims = '{"aal":"aal2","session_id":"10000000-0000-0000-0000-000000000099"}';
select public.site_social(:'action', nullif(:'target',''), nullif(:'row_id',''));
""", text=True, capture_output=True, timeout=15)
            if result.returncode:
                print("SQL FIXTURE FAILED:", result.stderr, flush=True)
                return self.respond({"error": "fixture sql failed"}, 500)
            self.respond(json.loads(result.stdout.strip().splitlines()[-1]))
        except Exception as e:
            print("FIXTURE ERROR:", type(e).__name__, flush=True)
            self.respond({"error": "fixture failed"}, 500)


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
env["FIXTURE_URL"] = f"http://127.0.0.1:{server.server_port}"
Path(sys.argv[1]).write_text(json.dumps({
    "url": env["FIXTURE_URL"],
    "launcher_token": next(k for k, v in TOKENS.items() if v == ORBIT),
}))
server.serve_forever()
