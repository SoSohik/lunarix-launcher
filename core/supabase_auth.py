"""Supabase Auth and entitlement checks. No offline entitlement cache."""
import json
import os
import threading
import urllib.error
import urllib.request
from datetime import datetime, timezone

# Public project configuration already shipped with the launcher.
from core.cloud_configs import SUPABASE_KEY, SUPABASE_URL
from core.config import AUTH_FILE, OLD_AUTH_FILE

AUTH_CACHE_FILE = AUTH_FILE
SITE_URL = os.environ.get("SITE_URL", "https://sosohik.github.io/lunarix-site/")
RETRY_MESSAGE = "Не вдалося перевірити підписку. Перевірте інтернет і натисніть «Повторити»."
_CACHE_LOCK = threading.Lock()


def _request(path, payload, access_token=None):
    request = urllib.request.Request(
        f"{SUPABASE_URL}{path}",
        data=json.dumps(payload).encode("utf-8"),
        headers={"apikey": SUPABASE_KEY,
                 "Authorization": f"Bearer {access_token or SUPABASE_KEY}",
                 "Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            return True, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        # Never expose response bodies (may contain credentials/PII).
        if error.code in (400, 401, 403, 422):
            return False, "Перевірте email і пароль або увійдіть знову. Якщо реєструвались — підтвердьте пошту."
        if error.code == 429:
            return False, "Забагато спроб. Спробуйте пізніше."
        return False, RETRY_MESSAGE
    except (OSError, ValueError):
        return False, RETRY_MESSAGE


def clear_session():
    for path in {AUTH_CACHE_FILE, OLD_AUTH_FILE}:
        try:
            os.remove(path)
        except OSError:
            pass


def load_cached_session():
    """Invalidate nickname/password-hash caches, including the old exe directory."""
    if OLD_AUTH_FILE != AUTH_CACHE_FILE:
        try:
            os.remove(OLD_AUTH_FILE)
        except OSError:
            pass
    try:
        with open(AUTH_CACHE_FILE, encoding="utf-8") as file:
            data = json.load(file)
        if (isinstance(data, dict) and data.get("schema") == "supabase-auth-v1"
                and isinstance(data.get("refresh_token"), str) and data["refresh_token"]):
            return data
    except (OSError, ValueError):
        pass
    clear_session()
    return None


def save_session(session_data):
    """Persist only the rotating refresh token, never password or entitlement."""
    directory = os.path.dirname(AUTH_CACHE_FILE) or "."
    temp_path = AUTH_CACHE_FILE + ".tmp"
    try:
        os.makedirs(directory, exist_ok=True)
        fd = os.open(temp_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as file:
            json.dump({"schema": "supabase-auth-v1",
                       "refresh_token": session_data["refresh_token"]}, file)
        os.replace(temp_path, AUTH_CACHE_FILE)
        return True
    except OSError:
        try:
            os.remove(temp_path)
        except OSError:
            pass
        return False


def supabase_sign_in(email, password):
    return _request("/auth/v1/token?grant_type=password",
                    {"email": email.strip(), "password": password})


def supabase_sign_up(email, password, username="Player"):
    return _request("/auth/v1/signup", {"email": email.strip(), "password": password,
                                      "data": {"username": username}})


def _valid_session(data):
    return (isinstance(data, dict) and isinstance(data.get("access_token"), str)
            and bool(data["access_token"]) and isinstance(data.get("refresh_token"), str)
            and bool(data["refresh_token"]) and isinstance(data.get("user"), dict)
            and bool(data["user"].get("id")))


def subscription_active(data):
    """Reject malformed/inconsistent RPC data and expire the display locally too."""
    if not isinstance(data, dict) or data.get("error") or data.get("active") is not True:
        return False
    days = data.get("days_left")
    if type(days) is not int:
        return False
    if days == -1:
        return data.get("plan") == "lifetime" and data.get("expires_at") is None
    if days <= 0 or data.get("plan") not in ("30d", "90d", "180d", "365d"):
        return False
    if not isinstance(data.get("expires_at"), str):
        return False
    try:
        expiry = datetime.fromisoformat(data["expires_at"].replace("Z", "+00:00"))
        return expiry > datetime.now(timezone.utc)
    except (KeyError, TypeError, ValueError):
        return False


def subscription_label(data):
    if not subscription_active(data):
        return "Підписки немає"
    return "Назавжди" if data["days_left"] == -1 else f"Лишилось {data['days_left']} дн."


class AccountSession:
    """Serialize refresh-token rotation; every protected action checks the RPC anew."""
    def __init__(self, session=None, remember=False):
        self.session = session or {}
        self.remember = remember
        self.subscription = None
        self.error = ""
        self.closed = False
        self._lock = threading.Lock()

    @property
    def user(self):
        user = self.session.get("user") or {}
        metadata = user.get("user_metadata") or {}
        return {"username": metadata.get("username") or "Player",
                "email": user.get("email", ""), "id": user.get("id")}

    def check(self, force_refresh=False):
        with self._lock:
            self.subscription = None
            self.error = ""
            if self.closed:
                return False
            if force_refresh or not _valid_session(self.session):
                ok, data = _request("/auth/v1/token?grant_type=refresh_token",
                                    {"refresh_token": self.session.get("refresh_token", "")})
                if not ok or not _valid_session(data):
                    self.error = data if isinstance(data, str) else RETRY_MESSAGE
                    return False
                self.session = data
            ok, data = _request("/rest/v1/rpc/my_subscription", {}, self.session["access_token"])
            # Auth may have expired while the launcher was open. Rotate once and retry.
            if not ok and not force_refresh:
                return self._refresh_and_check()
            return self._finish(ok, data)

    def _refresh_and_check(self):
        ok, data = _request("/auth/v1/token?grant_type=refresh_token",
                            {"refresh_token": self.session["refresh_token"]})
        if not ok or not _valid_session(data):
            self.error = data if isinstance(data, str) else RETRY_MESSAGE
            return False
        self.session = data
        ok, data = _request("/rest/v1/rpc/my_subscription", {}, self.session["access_token"])
        return self._finish(ok, data)

    def _finish(self, ok, data):
        with _CACHE_LOCK:
            if self.closed:
                return False
            # Only a valid inactive response means "no subscription"; other shapes are errors.
            valid_inactive = (isinstance(data, dict) and data.get("active") is False
                              and type(data.get("days_left")) is int and not data.get("error"))
            if not ok or not (valid_inactive or subscription_active(data)):
                self.error = RETRY_MESSAGE
            else:
                self.subscription = data
            # Refresh tokens rotate even when the RPC/database is unavailable.
            if self.remember and not save_session(self.session):
                self.error = "Сесію не збережено. Перевірте права папки лаунчера й повторіть вхід."
                self.subscription = None
            return subscription_active(self.subscription)

    def logout(self):
        with _CACHE_LOCK:
            self.closed = True
            self.subscription = None
            clear_session()
        token = self.session.get("access_token")
        # Caller runs network revocation off the Tk thread; local logout is immediate.
        return token


def revoke_session(token):
    if token:
        _request("/auth/v1/logout?scope=local", {}, token)
