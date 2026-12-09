"""Offline-only Auth, RPC, persistence and UI guard regression tests."""
import io
import json
import tempfile
import unittest
import urllib.error
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import main as launcher
from core import supabase_auth as auth

SESSION = {"access_token": "fixture-access", "refresh_token": "fixture-refresh",
           "user": {"id": "fixture-id", "email": "player@example.invalid",
                    "user_metadata": {"username": "Nightfox"}}}
ACTIVE = {"active": True, "plan": "30d", "days_left": 12,
          "expires_at": "2099-01-01T00:00:00+00:00"}
LIFETIME = {"active": True, "plan": "lifetime", "days_left": -1, "expires_at": None}
INACTIVE = {"active": False, "plan": None, "days_left": 0, "expires_at": None}


class AccountTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.cache = Path(self.tmp.name, "session.json")
        self.old = Path(self.tmp.name, "old.json")
        self.enterContext(patch.object(auth, "AUTH_CACHE_FILE", str(self.cache)))
        self.enterContext(patch.object(auth, "OLD_AUTH_FILE", str(self.old)))
        # No test may accidentally call the real project.
        self.net = self.enterContext(patch("urllib.request.urlopen", side_effect=AssertionError("network forbidden")))

    def test_legacy_caches_invalidated_without_network(self):
        self.cache.write_text(json.dumps({"username": "old", "password_hash": "old-hash"}))
        self.old.write_text("legacy")
        self.assertIsNone(auth.load_cached_session())
        self.assertFalse(self.cache.exists())
        self.assertFalse(self.old.exists())
        self.net.assert_not_called()

    def test_only_refresh_token_persisted_and_logout_clears(self):
        auth.save_session(dict(SESSION, password="do-not-store", subscription=LIFETIME))
        stored = auth.load_cached_session()
        self.assertEqual(set(stored), {"schema", "refresh_token"})
        self.assertEqual(stored["refresh_token"], SESSION["refresh_token"])
        account = auth.AccountSession(SESSION, remember=True)
        self.assertEqual(account.logout(), SESSION["access_token"])
        self.assertFalse(self.cache.exists())
        self.assertFalse(account.check())
        self.net.assert_not_called()

    def test_cached_session_rotates_before_rpc_and_saves_new_token(self):
        rotated = dict(SESSION, refresh_token="rotated-fixture")
        account = auth.AccountSession({"refresh_token": "old-fixture"}, remember=True)
        with patch.object(auth, "_request", side_effect=[(True, rotated), (True, ACTIVE)]) as request:
            self.assertTrue(account.check(force_refresh=True))
        self.assertIn("grant_type=refresh_token", request.call_args_list[0].args[0])
        self.assertEqual(request.call_args_list[1].args,
                         ("/rest/v1/rpc/my_subscription", {}, SESSION["access_token"]))
        self.assertEqual(auth.load_cached_session()["refresh_token"], "rotated-fixture")
        self.assertEqual(account.user["username"], "Nightfox")

    def test_no_remember_stays_in_memory(self):
        account = auth.AccountSession(SESSION, remember=False)
        with patch.object(auth, "_request", return_value=(True, LIFETIME)):
            self.assertTrue(account.check())
        self.assertFalse(self.cache.exists())

    def test_no_sub_is_not_an_error(self):
        account = auth.AccountSession(SESSION)
        with patch.object(auth, "_request", return_value=(True, INACTIVE)):
            self.assertFalse(account.check())
        self.assertEqual(account.error, "")
        self.assertEqual(account.subscription, INACTIVE)

    def test_errors_and_malformed_rpc_fail_closed_even_after_active(self):
        for response in ((False, "offline"), (True, None), (True, []), (True, {}),
                         (True, dict(ACTIVE, error="rate_limited")),
                         (True, dict(ACTIVE, active="true")),
                         (True, dict(ACTIVE, days_left=True)),
                         (True, dict(ACTIVE, expires_at=123)),
                         (True, dict(ACTIVE, expires_at="2000-01-01T00:00:00Z"))):
            with self.subTest(response=response):
                account = auth.AccountSession(SESSION)
                account.subscription = LIFETIME
                with patch.object(auth, "_request", return_value=response):
                    self.assertFalse(account.check())
                self.assertIsNone(account.subscription)
                self.assertTrue(account.error)

    def test_refresh_after_expired_access_token(self):
        rotated = dict(SESSION, access_token="new-fixture")
        with patch.object(auth, "_request",
                          side_effect=[(False, "expired"), (True, rotated), (True, ACTIVE)]) as request:
            account = auth.AccountSession(SESSION)
            self.assertTrue(account.check())
        self.assertEqual(request.call_args.args[-1], "new-fixture")

    def test_unwritable_session_fails_closed(self):
        account = auth.AccountSession(SESSION, remember=True)
        with patch.object(auth, "_request", return_value=(True, ACTIVE)), \
             patch.object(auth, "save_session", return_value=False):
            self.assertFalse(account.check())
        self.assertIn("не збережено", account.error)

    def test_logout_during_request_cannot_restore_access(self):
        account = auth.AccountSession(SESSION, remember=True)
        def response(*args):
            account.logout()
            return True, ACTIVE
        with patch.object(auth, "_request", side_effect=response):
            self.assertFalse(account.check())
        self.assertIsNone(account.subscription)
        self.assertFalse(self.cache.exists())

    def test_lifetime_days_and_expiry_labels(self):
        self.assertEqual(auth.subscription_label(LIFETIME), "Назавжди")
        self.assertEqual(auth.subscription_label(ACTIVE), "Лишилось 12 дн.")
        for data in (INACTIVE, None, dict(ACTIVE, days_left=0),
                     dict(ACTIVE, expires_at="bad"), dict(LIFETIME, plan="30d")):
            self.assertEqual(auth.subscription_label(data), "Підписки немає")

    def test_login_registration_transport_preserves_password(self):
        for operation, args, suffix in (
            (auth.supabase_sign_in, (" player@example.invalid ", " spaced password "), "grant_type=password"),
            (auth.supabase_sign_up, ("player@example.invalid", "secret-fixture", "Nightfox"), "/signup"),
        ):
            response = io.BytesIO(json.dumps(SESSION).encode())
            self.net.side_effect = None
            self.net.return_value = response
            ok, _ = operation(*args)
            self.assertTrue(ok)
            request = self.net.call_args.args[0]
            self.assertTrue(request.full_url.endswith(suffix))
            payload = json.loads(request.data)
            self.assertEqual(payload["email"], "player@example.invalid")
            self.assertEqual(payload["password"], args[1])
            if operation == auth.supabase_sign_up:
                self.assertEqual(payload["data"]["username"], "Nightfox")

    def test_transport_errors_never_echo_server_body(self):
        self.net.side_effect = urllib.error.HTTPError(
            "https://fixture.invalid", 401, "no", {}, io.BytesIO(b"secret-fixture"))
        ok, message = auth.supabase_sign_in("fixture", "fixture")
        self.assertFalse(ok)
        self.assertNotIn("secret-fixture", message)


class GuardTests(unittest.TestCase):
    def test_profile_copy_describes_email_login_in_all_existing_languages(self):
        for language in ("uk", "en", "ru"):
            self.assertIn("email", launcher.t(language, "profile_subtitle"))

    def test_ui_only_continues_when_rpc_verifies_active(self):
        from test_launcher_221 import ImmediateThread
        for response in ((True, ACTIVE), (True, INACTIVE), (False, "offline")):
            with self.subTest(response=response):
                account = auth.AccountSession(SESSION)
                action = Mock()
                app = SimpleNamespace(
                    account=account, _subscription_checking=False,
                    is_authenticated=True, auth_user=account.user,
                    _refresh_game_state=Mock(), _refresh_profile_view=Mock(),
                    _apply_authenticated_user=Mock(),
                    after=lambda delay, callback: callback(),
                )
                with patch.object(launcher.threading, "Thread", ImmediateThread), \
                     patch.object(auth, "_request", return_value=response):
                    launcher.LunarixLauncherApp._check_subscription(app, on_active=action)
                self.assertFalse(app._subscription_checking)
                self.assertEqual(action.call_count, 1 if response == (True, ACTIVE) else 0)

    def test_all_protected_entry_points_require_fresh_server_check(self):
        for name, args in (
            ("_start_mod_download", (False,)), ("_start_mod_download", (True,)),
            ("_start_download_flow", ()), ("_start_client_update_flow", ()),
            ("_start_launch_flow", ()), ("_execute_client_update", ({}, lambda *args: None)),
        ):
            with self.subTest(name=name, args=args):
                checked = Mock()
                calls = []
                app = SimpleNamespace(is_busy=False, download_busy=False,
                                      _check_subscription=lambda calls=calls, **kw: calls.append(kw["on_active"]),
                                      **{name + "_checked": checked})
                getattr(launcher.LunarixLauncherApp, name)(app, *args)
                checked.assert_not_called()  # no entitlement, no effect
                self.assertEqual(len(calls), 1)
                calls[0]()  # only the server-check success callback can continue
                checked.assert_called_once_with(*args)

    def test_busy_actions_do_not_start_parallel_checks(self):
        app = SimpleNamespace(is_busy=True, _check_subscription=Mock())
        launcher.LunarixLauncherApp._start_launch_flow(app)
        app._check_subscription.assert_not_called()

    def test_purchase_button_uses_configured_site(self):
        with patch.object(launcher.webbrowser, "open") as browser:
            launcher.LunarixLauncherApp._open_subscription_site(SimpleNamespace())
        browser.assert_called_once_with(launcher.SITE_URL)

    def test_stale_account_check_cannot_log_user_back_in_after_logout(self):
        callbacks = []
        old = SimpleNamespace(subscription=ACTIVE, check=lambda **kwargs: True)
        app = SimpleNamespace(account=old, _subscription_checking=False,
                              _refresh_game_state=lambda: None,
                              after=lambda delay, callback: callbacks.append(callback))
        from test_launcher_221 import ImmediateThread
        with patch.object(launcher.threading, "Thread", ImmediateThread):
            launcher.LunarixLauncherApp._check_subscription(app)
        app.account = None
        for callback in callbacks:
            callback()  # must return without reading old session or touching widgets
        self.assertIsNone(app.account)


if __name__ == "__main__":
    unittest.main()
