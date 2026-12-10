"""Offline update contract and legacy migration; no credentials or Windows execution."""
import copy
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from core import downloader as d

PAYLOAD = b"MZnew launcher fixture"
INFO = {
    "version": "2.3.1",
    "url": "https://github.com/SoSohik/lunarix-client/releases/download/v2.3.1/Lunarix.Launcher.exe",
    "filename": "Lunarix Launcher.exe",
    "size": len(PAYLOAD),
    "sha1": hashlib.sha1(PAYLOAD).hexdigest(),
    "sha256": hashlib.sha256(PAYLOAD).hexdigest(),
}


class DistributionTests(unittest.TestCase):
    def discover(self, info):
        with patch.object(d, "fetch_remote_manifest", return_value={"launcher": info}), \
             patch.object(d, "get_latest_github_release", return_value=None):
            return d.check_launcher_update("2.2.1")

    def test_new_version_with_old_url_is_not_an_update(self):
        info = dict(INFO, url=INFO["url"].replace("/v2.3.1/", "/v2.2.1/"))
        self.assertEqual(self.discover(info), (False, None))

    def test_contract_rejects_mutable_foreign_or_unverified_asset(self):
        for changes in (
            {"url": INFO["url"].replace("/v2.3.1/", "/latest/")},
            {"url": INFO["url"].replace("lunarix-client", "lunarix-launcher")},
            {"url": INFO["url"] + "?old=1"},
            {"url": INFO["url"].replace("Lunarix.Launcher.exe", "old.exe")},
            {"version": "2.3.1-beta"}, {"size": 0}, {"sha1": "bad"},
            {"sha1": None, "sha256": None},
        ):
            with self.subTest(changes=changes):
                self.assertEqual(self.discover(dict(INFO, **changes)), (False, None))

    def test_valid_contract_upgrades_legacy_and_never_downgrades(self):
        self.assertEqual(self.discover(INFO), (True, INFO))
        for version in ("2.3.1", "2.4.0"):
            with patch.object(d, "fetch_remote_manifest", return_value={"launcher": INFO}), \
                 patch.object(d, "get_latest_github_release", return_value=None):
                self.assertEqual(d.check_launcher_update(version), (False, None))

    def test_invalid_manifest_must_not_fall_back_to_unrelated_release(self):
        release = {"tag_name": "v9.0.0", "assets": [{
            "name": "Lunarix.Launcher.exe", "url": INFO["url"], "size": len(PAYLOAD)
        }]}
        with patch.object(d, "fetch_remote_manifest", return_value={"launcher": dict(INFO, size=0)}), \
             patch.object(d, "get_latest_github_release", return_value=release):
            self.assertEqual(d.check_launcher_update("2.2.1"), (False, None))

    def install(self, body, info=INFO):
        temp = tempfile.TemporaryDirectory(prefix="lunarix-оновлення-")
        self.addCleanup(temp.cleanup)
        target = Path(temp.name) / "Lunarix.Launcher.exe"
        target.write_bytes(b"MZold")
        def download(url, path, **kwargs):
            self.assertEqual(url, INFO["url"])
            Path(path).write_bytes(body)
        stack = (
            patch.object(sys, "frozen", True, create=True),
            patch.object(sys, "executable", str(target)),
            patch.object(d, "download_github_asset", side_effect=download),
            patch.object(subprocess, "Popen"),
            patch.object(d.os, "_exit"),
            patch.object(d.time, "sleep"),
        )
        from contextlib import ExitStack
        with ExitStack() as ctx:
            mocks = [ctx.enter_context(p) for p in stack]
            try:
                d.apply_launcher_update(copy.deepcopy(info))
            except Exception:
                self.assertEqual(target.read_bytes(), b"MZold")
                mocks[3].assert_not_called()
                raise
        return target, mocks[3], mocks[4]

    def test_migration_swaps_actual_invoked_filename_and_starts_new(self):
        target, spawn, exit_ = self.install(PAYLOAD)
        self.assertEqual(target.read_bytes(), PAYLOAD)
        self.assertEqual(Path(str(target) + ".old").read_bytes(), b"MZold")
        self.assertEqual(spawn.call_args.args[0], [str(target)])
        exit_.assert_called_once_with(0)

    def test_sha256_and_size_mismatch_leave_existing_exe_untouched(self):
        for info in (dict(INFO, sha256="0" * 64), dict(INFO, size=len(PAYLOAD) + 1)):
            with self.subTest(info=info), self.assertRaises(ValueError):
                self.install(PAYLOAD, info)

    def test_wrong_bytes_never_replace_existing_exe(self):
        with self.assertRaises(ValueError):
            self.install(b"MZstale launcher")

    def test_all_release_version_anchors_agree(self):
        import tomllib
        root = Path(__file__).resolve().parents[1] / "launcher-rust"
        cargo = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
        self.assertEqual(cargo, json.loads((root / "tauri.conf.json").read_text())["version"])
        self.assertTrue(d.is_newer_version(cargo, "2.3.0"))



class InstalledPythonCompatibilityTests(unittest.TestCase):
    """Keep the installed algorithm frozen: new source cannot patch old EXEs."""

    def setUp(self):
        import importlib.util
        path = Path(__file__).parent / "fixtures" / "legacy_update_221.py"
        spec = importlib.util.spec_from_file_location("legacy_update", path)
        self.legacy = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.legacy)

    def test_old_client_sees_new_release_without_relying_on_game_latest(self):
        legacy = self.legacy
        with patch.object(legacy, "fetch_remote_manifest", return_value={"launcher": INFO}), \
             patch.object(legacy, "get_latest_github_release", return_value={"tag_name": "v2.2"}):
            self.assertEqual(legacy.check_launcher_update("2.2.1"), (True, INFO))
            self.assertEqual(legacy.check_launcher_update("2.3.1"), (False, None))

    def test_old_client_real_swap_and_backup_with_mocked_process_handoff(self):
        legacy = self.legacy
        with tempfile.TemporaryDirectory(prefix="lunarix-оновлення-") as temp:
            target = Path(temp) / "Lunarix.Launcher.exe"
            canonical = Path(temp) / "Lunarix Launcher.exe"
            target.write_bytes(b"MZold")
            canonical.write_bytes(b"MZstale shortcut")
            def download(url, path, **kwargs):
                self.assertEqual(url, INFO["url"])
                Path(path).write_bytes(PAYLOAD)
            with patch.object(sys, "frozen", True, create=True), \
                 patch.object(sys, "executable", str(target)), \
                 patch.object(legacy, "download_github_asset", side_effect=download), \
                 patch.object(subprocess, "Popen") as spawn, \
                 patch.object(legacy.os, "_exit") as exit_, \
                 patch.object(legacy.time, "sleep"):
                legacy.apply_launcher_update(INFO)
            self.assertEqual(target.read_bytes(), PAYLOAD)
            self.assertEqual(canonical.read_bytes(), PAYLOAD)
            self.assertEqual(Path(str(target) + ".old").read_bytes(), b"MZold")
            self.assertEqual(spawn.call_args.args[0], [str(target)])
            exit_.assert_called_once_with(0)

    def test_sha1_must_be_kept_for_installed_python_clients(self):
        # Legacy ignores sha256. Publication MUST retain a matching sha1.
        legacy = self.legacy
        self.assertTrue(legacy.is_newer_version("2.3.1", "2.2.1"))
        with tempfile.TemporaryDirectory() as temp:
            target = Path(temp) / "Lunarix Launcher.exe"
            target.write_bytes(b"MZold")
            def download(url, path, **kwargs):
                Path(path).write_bytes(b"MZstale")
            with patch.object(sys, "frozen", True, create=True), \
                 patch.object(sys, "executable", str(target)), \
                 patch.object(legacy, "download_github_asset", side_effect=download), \
                 patch.object(subprocess, "Popen") as spawn, \
                 self.assertRaises(ValueError):
                legacy.apply_launcher_update(INFO)
            self.assertEqual(target.read_bytes(), b"MZold")
            spawn.assert_not_called()

if __name__ == "__main__":
    unittest.main()
