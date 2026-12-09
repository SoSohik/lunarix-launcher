"""Offline regression tests. Run: python -m unittest discover -s tests -v"""
import io
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import main as launcher


class Value:
    def __init__(self, value=""):
        self.value = value
        self.options = {}

    def get(self):
        return self.value

    def set(self, value):
        self.value = value

    def configure(self, **kwargs):
        self.options.update(kwargs)


class ImmediateThread:
    def __init__(self, target, **kwargs):
        self.target = target

    def start(self):
        self.target()


class DownloadTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.app = SimpleNamespace(
            download_busy=False, download_path_var=Value(self.tmp.name),
            download_laby_btn=Value(), download_normal_btn=Value(),
            download_path_entry=Value(), download_browse_btn=Value(),
            download_status_var=Value(), download_progress=Value(),
            after=lambda _delay, callback: callback()
        )
        self.app._set_mod_download_busy = lambda value: launcher.LunarixLauncherApp._set_mod_download_busy(self.app, value)
        self.payload = b"fixture jar; no network request" * 4000
        self.info = self.enterContext(patch.object(launcher.messagebox, "showinfo"))
        self.error = self.enterContext(patch.object(launcher.messagebox, "showerror"))
        self.enterContext(patch.object(launcher.threading, "Thread", ImmediateThread))
        self.urlopen = self.enterContext(patch("urllib.request.urlopen", side_effect=self.response))

    def response(self, request, timeout):
        response = io.BytesIO(self.payload)
        response.headers = {"Content-Length": str(len(self.payload))}
        return response

    def start(self, laby=False):
        launcher.LunarixLauncherApp._start_mod_download_checked(self.app, laby)

    def assert_unlocked(self):
        self.assertFalse(self.app.download_busy)
        for name in ("download_laby_btn", "download_normal_btn",
                     "download_path_entry", "download_browse_btn"):
            self.assertEqual(getattr(self.app, name).options["state"], "normal")

    def test_regular_destination_and_release_asset(self):
        self.start()
        target = Path(self.tmp.name, "mods", "Lunarix-Client-v1.2.1.jar")
        self.assertEqual(target.read_bytes(), self.payload)
        self.assertTrue(self.urlopen.call_args.args[0].full_url.endswith("/v2.2/Lunarix-Client-v1.2.1.jar"))
        self.assertEqual(self.app.download_progress.get(), 1)
        self.assertFalse(target.with_suffix(".jar.tmp").exists())
        self.assert_unlocked()
        self.info.assert_called_once()

    def test_labymod_destination_and_release_asset(self):
        self.start(True)
        target = Path(self.tmp.name, "labymod-neo", "fabric", "1.21.11",
                      "mods", "Lunarix-LabyMod-1.21.11.jar")
        self.assertEqual(target.read_bytes(), self.payload)
        self.assertTrue(self.urlopen.call_args.args[0].full_url.endswith("/v2.2/Lunarix-LabyMod-1.21.11.jar"))
        self.assert_unlocked()

    def test_success_removes_only_alternate_in_target_folder(self):
        target = Path(self.tmp.name, "mods")
        target.mkdir()
        old = target / "Lunarix-LabyMod-1.21.11.jar"
        old.write_bytes(b"old")
        unrelated = target / "another-mod.jar"
        unrelated.write_bytes(b"keep")
        self.start()
        self.assertFalse(old.exists())
        self.assertEqual(unrelated.read_bytes(), b"keep")

    def test_failed_download_preserves_both_existing_jars_and_allows_retry(self):
        target = Path(self.tmp.name, "mods")
        target.mkdir()
        alternate = target / "Lunarix-LabyMod-1.21.11.jar"
        alternate.write_bytes(b"working alternate")
        current = target / "Lunarix-Client-v1.2.1.jar"
        current.write_bytes(b"working client")
        self.urlopen.side_effect = OSError("offline fixture")
        self.start()
        self.assertEqual(current.read_bytes(), b"working client")
        self.assertEqual(alternate.read_bytes(), b"working alternate")
        self.assertFalse(current.with_suffix(".jar.tmp").exists())
        self.assertIn("offline fixture", self.app.download_status_var.get())
        self.assert_unlocked()
        self.error.assert_called_once()
        self.urlopen.side_effect = self.response
        self.start()
        self.assertEqual(current.read_bytes(), self.payload)

    def test_interrupted_response_cleans_partial_file(self):
        class Broken(io.BytesIO):
            headers = {"Content-Length": "100"}
            def read(self, size):
                raise OSError("interrupted fixture")
        self.urlopen.side_effect = None
        self.urlopen.return_value = Broken(b"")
        self.start()
        self.assertFalse(list(Path(self.tmp.name).rglob("*.tmp")))
        self.assert_unlocked()

    def test_unknown_content_length_still_installs(self):
        def response(*args, **kwargs):
            r = io.BytesIO(self.payload)
            r.headers = {}
            return r
        self.urlopen.side_effect = response
        self.start()
        self.assertEqual(self.app.download_progress.get(), 1)
        self.assert_unlocked()

    def test_empty_path_never_starts_download(self):
        self.app.download_path_var.set("  ")
        self.start()
        self.urlopen.assert_not_called()
        self.error.assert_called_once()
        self.assertFalse(self.app.download_busy)

    def test_busy_guard_blocks_duplicate_click(self):
        self.app.download_busy = True
        self.start()
        self.urlopen.assert_not_called()

    def test_browse_updates_path(self):
        with patch.object(launcher.filedialog, "askdirectory", return_value="/fixture/minecraft"):
            launcher.LunarixLauncherApp._browse_download_dir(self.app)
        self.assertEqual(self.app.download_path_var.get(), "/fixture/minecraft")

    def test_cancel_browse_preserves_path(self):
        old = self.app.download_path_var.get()
        with patch.object(launcher.filedialog, "askdirectory", return_value=""):
            launcher.LunarixLauncherApp._browse_download_dir(self.app)
        self.assertEqual(self.app.download_path_var.get(), old)


class VersionAndNavigationTests(unittest.TestCase):
    def test_versions_match(self):
        self.assertEqual(launcher.LAUNCHER_VERSION, "2.2.1")
        info = Path("version_info.txt").read_text()
        self.assertIn("filevers=(2, 2, 1, 0)", info)
        self.assertIn("prodvers=(2, 2, 1, 0)", info)
        self.assertEqual(info.count("'2.2.1.0'"), 2)

    def test_download_labels_for_supported_languages(self):
        for lang, label in (("uk", "Завантажити"), ("en", "Download"), ("ru", "Скачать")):
            self.assertEqual(launcher.t(lang, "tab_download"), label)

    def test_tabview_callbacks_accept_customtkinter_no_argument_contract(self):
        for name, tab in (("_on_mods_subtab_changed", "mods_tabview"),
                          ("_on_rp_tab_changed", "rp_tabview")):
            calls = []
            app = SimpleNamespace(**{tab: SimpleNamespace(get=lambda: "Modrinth")},
                _load_modrinth_page=lambda: calls.append("mods"),
                _load_rp_modrinth_page=lambda: calls.append("packs"))
            getattr(launcher.LunarixLauncherApp, name)(app)
            self.assertEqual(len(calls), 1)

    def test_home_button_retains_auth_install_update_and_launch_routes(self):
        for authenticated, installed, update, expected in (
            (False, False, False, "auth"),
            (True, False, False, "install"),
            (True, True, True, "update"),
            (True, True, False, "launch"),
        ):
            with self.subTest(expected=expected):
                calls = []
                app = SimpleNamespace(
                    is_authenticated=authenticated, game_proc=None, is_busy=False,
                    has_client_update=update, config_data={"game_dir": "fixture"},
                    _show_auth_modal=lambda: calls.append("auth"),
                    _start_download_flow=lambda: calls.append("install"),
                    _start_client_update_flow=lambda: calls.append("update"),
                    _start_launch_flow=lambda: calls.append("launch"),
                )
                with patch.object(launcher, "is_game_installed", return_value=installed):
                    launcher.LunarixLauncherApp._on_home_main_btn_click(app)
                self.assertEqual(calls, [expected])

    def test_download_tab_uses_persistent_frame_and_shared_navigation(self):
        calls = []
        frame = SimpleNamespace(pack=lambda **kwargs: calls.append("pack"))
        app = SimpleNamespace(
            download_frame=frame, _select_tab=lambda tab: calls.append(tab),
            _hide_all_tabs=lambda: calls.append("hide")
        )
        launcher.LunarixLauncherApp._show_download(app)
        launcher.LunarixLauncherApp._show_download(app)
        self.assertIs(app.download_frame, frame)
        self.assertEqual(calls, ["download", "hide", "pack"] * 2)

    def test_download_frame_participates_in_hide_all_tabs(self):
        calls = []
        app = SimpleNamespace(download_frame=SimpleNamespace(pack_forget=lambda: calls.append("hidden")))
        launcher.LunarixLauncherApp._hide_all_tabs(app)
        self.assertEqual(calls, ["hidden"])

    def test_missing_optional_video_and_gif_use_fallback(self):
        calls = []
        app = SimpleNamespace(_video_running=False,
                              _draw_fallback_gradient=lambda: calls.append("fallback"))
        with patch.object(launcher.os.path, "exists", return_value=False):
            launcher.LunarixLauncherApp._start_video_playback(app)
        self.assertEqual(calls, ["fallback"])
        self.assertFalse(app._video_running)

    def test_deferred_failure_callbacks_keep_their_exception(self):
        for method, operation in (
            ("_execute_launcher_update", "apply_launcher_update"),
            ("_execute_client_update_checked", "install_or_update_game"),
            ("_start_download_flow_checked", "install_or_update_game"),
            ("_start_client_update_flow_checked", "install_or_update_game"),
            ("_start_launch_flow_checked", "launch_minecraft"),
        ):
            with self.subTest(method=method):
                callbacks, messages = [], []
                app = SimpleNamespace(
                    config_data={"game_dir": "fixture"}, home_main_btn=Value(),
                    is_busy=False, alt_switcher=SimpleNamespace(get_username=lambda: "Fixture"),
                    after=lambda delay, callback: callbacks.append(callback),
                    _log=lambda message: None, tr=lambda key: key,
                    _refresh_game_state=lambda: None, _on_game_exit=lambda: None,
                    _update_progress=lambda value, text: messages.append(text),
                )
                with patch.object(launcher.threading, "Thread", ImmediateThread), \
                     patch.object(launcher, operation, side_effect=OSError("deferred fixture")), \
                     patch.object(launcher, "save_config"), \
                     patch.object(launcher.messagebox, "showerror") as error:
                    args = ({}, lambda *a: None) if method.startswith("_execute_") else ()
                    getattr(launcher.LunarixLauncherApp, method)(app, *args)
                    # Run outside the except block, just as Tk's event loop does.
                    for callback in callbacks:
                        callback()
                if method == "_start_launch_flow_checked":
                    self.assertTrue(any("deferred fixture" in text for text in messages))
                else:
                    self.assertIn("deferred fixture", error.call_args.args[1])


if __name__ == "__main__":
    unittest.main()
