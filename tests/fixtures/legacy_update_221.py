"""Frozen legacy updater functions: PR5 base 3409a918b582d3a7b19de6f1ec7e00f8aa6e5843.
Extracted verbatim from core/downloader.py for offline compatibility tests.
Network and process functions are injected by tests. No credentials included.
"""
import os
import sys
import time
import hashlib
import shutil

LAUNCHER_VERSION = "2.2.1"
fetch_remote_manifest = None
get_latest_github_release = None
download_github_asset = None

def get_sha1(filepath):
    if not os.path.exists(filepath):
        return None
    h = hashlib.sha1()
    with open(filepath, "rb") as f:
        while chunk := f.read(65536):
            h.update(chunk)
    return h.hexdigest().lower()

def is_newer_version(remote, current):
    """Перевіряє, чи віддалена версія новіша за поточну."""
    try:
        def parse(v):
            clean = str(v).lower().lstrip("v").strip()
            return [int(x) for x in clean.split(".") if x.isdigit()]
        r_parts = parse(remote)
        c_parts = parse(current)
        return r_parts > c_parts
    except Exception:
        return False

def check_launcher_update(current_version=LAUNCHER_VERSION):
    """
    Перевіряє наявність новішої версії самого лаунчера через manifest.json або GitHub Releases.
    Повертає (has_update: bool, update_info: dict) ТІЛЬКИ якщо знайдено вищу версію.
    """
    try:
        manifest = fetch_remote_manifest()
        launcher_info = manifest.get("launcher") if manifest else None

        if launcher_info:
            remote_version = launcher_info.get("version", "")
            if remote_version and is_newer_version(remote_version, current_version):
                return True, launcher_info

        rel = get_latest_github_release()
        if rel:
            tag_name = rel.get("tag_name", "")
            if is_newer_version(tag_name, current_version):
                for asset in rel.get("assets", []):
                    if asset.get("name") in ("Lunarix Launcher.exe", "Lunarix.Launcher.exe"):
                        return True, {
                            "version": tag_name,
                            "url": asset.get("url"),
                            "size": asset.get("size", 0),
                            "filename": "Lunarix Launcher.exe"
                        }
    except Exception as e:
        print(f"[Launcher Update Check] Error: {e}")
    return False, None

def apply_launcher_update(update_info, progress_cb=None):
    """
    Завантажує новий Lunarix Launcher.exe, замінює поточний файл і перезапускає лаунчер.
    """
    import subprocess
    is_frozen = getattr(sys, 'frozen', False)
    current_exe = sys.executable if is_frozen else os.path.join(os.getcwd(), "Lunarix Launcher.exe")
    exe_dir = os.path.dirname(current_exe)
    new_exe = os.path.join(exe_dir, "Lunarix Launcher.exe.new")

    asset_url = update_info.get("url")
    expected_size = update_info.get("size", 0)

    if not asset_url:
        rel = get_latest_github_release()
        if rel:
            for asset in rel.get("assets", []):
                if asset.get("name") == "Lunarix Launcher.exe":
                    asset_url = asset.get("url")
                    expected_size = asset.get("size", 0)
                    break

    if not asset_url:
        raise ValueError("Не знайдено посилання на оновлення лаунчера.")

    if progress_cb:
        progress_cb(0.1, "Завантаження оновлення лаунчера...")

    download_github_asset(asset_url, new_exe, progress_cb=progress_cb, expected_size=expected_size)

    expected_sha1 = update_info.get("sha1")
    if expected_sha1:
        dl_sha1 = get_sha1(new_exe)
        if dl_sha1 and dl_sha1.lower() != expected_sha1.lower():
            if os.path.exists(new_exe):
                os.remove(new_exe)
            raise ValueError("Помилка цілісності файлу оновлення (SHA-1 mismatch)")

    if progress_cb:
        progress_cb(1.0, "Оновлення встановлено. Перезапуск...")

    target_exe = current_exe
    if not is_frozen:
        target_exe = os.path.join(exe_dir, "Lunarix Launcher.exe")

    # Самооновлення без .bat і без cmd.
    # Windows дозволяє ПЕРЕЙМЕНУВАТИ запущений .exe, але не перезаписувати його.
    # Тому: старий exe -> .old, потім .new -> exe, запуск нового, вихід зі старого.
    # Це прибирає залежність від кодування консолі та кирилиці в шляху.
    old_exe = target_exe + ".old"
    log_path = os.path.join(exe_dir, "lunarix_update.log")

    def _ulog(msg):
        try:
            with open(log_path, "a", encoding="utf-8", errors="replace") as lf:
                lf.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')} {msg}\n")
        except Exception:
            pass

    _ulog("update start")
    _ulog(f"target={target_exe}")
    _ulog(f"new={new_exe}")

    if not os.path.exists(new_exe):
        _ulog("FAILED: downloaded update file is missing")
        raise RuntimeError("Файл оновлення не знайдено після завантаження.")

    # Перевіряємо, що завантажене — справжній exe (MZ), а не JSON/HTML помилка
    try:
        with open(new_exe, "rb") as _f:
            if _f.read(2) != b"MZ":
                _ulog("FAILED: downloaded file is not a valid exe")
                raise RuntimeError("Завантажений файл пошкоджений — оновлення скасовано.")
    except OSError as e:
        _ulog(f"FAILED: cannot verify new exe: {e}")
        raise RuntimeError(f"Не вдалося перевірити файл оновлення: {e}")

    # 1. Відсуваємо старий exe в .old (з повторними спробами)
    if os.path.exists(target_exe):
        try:
            if os.path.exists(old_exe):
                os.remove(old_exe)
        except OSError as e:
            _ulog(f"warn: cannot remove stale .old: {e}")

        moved = False
        last_err = None
        for _ in range(20):
            try:
                os.replace(target_exe, old_exe)
                moved = True
                break
            except OSError as e:
                last_err = e
                time.sleep(0.25)
        if not moved:
            _ulog(f"FAILED: cannot rename old exe: {last_err}")
            raise RuntimeError(f"Не вдалося замінити файл лаунчера: {last_err}")

    # 2. Ставимо новий exe на місце старого
    try:
        os.replace(new_exe, target_exe)
    except OSError as e:
        _ulog(f"FAILED: cannot place new exe: {e}")
        try:
            if os.path.exists(old_exe) and not os.path.exists(target_exe):
                os.replace(old_exe, target_exe)
                _ulog("restored old exe")
        except OSError as re_err:
            _ulog(f"restore failed: {re_err}")
        raise RuntimeError(f"Не вдалося встановити оновлення: {e}")

    _ulog("update applied, launching new exe")

    # Якщо юзер запускав exe з іншою назвою (напр. Lunarix.Launcher.exe),
    # синхронізуємо канонічну назву, щоб ярлики вели на нову версію.
    canonical_exe = os.path.join(exe_dir, "Lunarix Launcher.exe")
    if os.path.normcase(canonical_exe) != os.path.normcase(target_exe):
        try:
            if os.path.exists(canonical_exe):
                shutil.copy2(target_exe, canonical_exe)
                _ulog(f"synced canonical exe <- {target_exe}")
        except Exception as e:
            _ulog(f"warn: canonical sync failed: {e}")

    # 3. Запускаємо оновлений лаунчер і завершуємо поточний процес
    try:
        subprocess.Popen(
            [target_exe],
            cwd=exe_dir,
            creationflags=0x00000008  # DETACHED_PROCESS
        )
    except Exception as e:
        _ulog(f"FAILED: cannot launch new exe: {e}")
        try:
            if os.path.exists(old_exe):
                os.replace(old_exe, target_exe)
                _ulog("restored old exe after launch failure")
                subprocess.Popen([target_exe], cwd=exe_dir, creationflags=0x00000008)
        except Exception:
            pass
        raise RuntimeError(f"Не вдалося запустити оновлений лаунчер: {e}")

    time.sleep(0.3)
    os._exit(0)
