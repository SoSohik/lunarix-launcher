#!/usr/bin/env python3
"""Перевірка файлового формату дошки агентів; лише стандартна бібліотека."""

import json
import re
from datetime import date, datetime
from pathlib import Path


TASK_FIELDS = {
    "id", "title", "type", "status", "priority", "created_at", "updated_at",
    "created_by", "assignee", "description", "log",
}
LOG_FIELDS = {"at", "by", "kind", "text", "files", "commit"}
ENUMS = {
    "type": {"task", "bug", "fix", "idea"},
    "status": {"todo", "in_progress", "done", "unfinished"},
    "priority": {"low", "normal", "high"},
    "kind": {"start", "progress", "fix", "note", "blocked", "done", "unfinished"},
}
TASK_ID = re.compile(r"\d{4}-\d{2}-\d{2}-[a-z0-9]+(?:-[a-z0-9]+)*")
TIMESTAMP = re.compile(
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?"
    r"(?:Z|[+-]\d{2}:\d{2})"
)
ACTOR = re.compile(r"agent:\S+")
COMMIT = re.compile(r"[0-9a-fA-F]{7,40}")


def nonempty(value):
    return isinstance(value, str) and bool(value.strip())


def actor(value, allow_user=True):
    return isinstance(value, str) and (
        (allow_user and value == "user") or ACTOR.fullmatch(value) is not None
    )


def timestamp(value):
    if not isinstance(value, str) or not TIMESTAMP.fullmatch(value):
        return False
    try:
        return datetime.fromisoformat(value.replace("Z", "+00:00")).utcoffset() is not None
    except ValueError:
        return False


def validate_task(task, stem):
    """Повернути всі помилки одного завдання без зміни його даних."""
    errors = []

    def require(condition, field, message):
        if not condition:
            errors.append(f"{field}: {message}")

    if not isinstance(task, dict):
        return ["завдання: очікується JSON-об'єкт"]
    for field in sorted(TASK_FIELDS - task.keys()):
        errors.append(f"{field}: обов'язкове поле відсутнє")

    task_id = task.get("id")
    valid_id = isinstance(task_id, str) and TASK_ID.fullmatch(task_id) is not None
    if valid_id:
        try:
            date.fromisoformat(task_id[:10])
        except ValueError:
            valid_id = False
    require(valid_id, "id", "очікується YYYY-MM-DD-<short-latin-slug> з коректною датою")
    require(task_id == stem, "id", "має збігатися з назвою файлу без .json")
    for field in ("title", "description"):
        require(nonempty(task.get(field)), field, "очікується непорожній текст")
    for field in ("type", "status", "priority"):
        value = task.get(field)
        require(isinstance(value, str) and value in ENUMS[field],
                field, "дозволено: " + ", ".join(sorted(ENUMS[field])))
    for field in ("created_at", "updated_at"):
        require(timestamp(task.get(field)), field, "очікується ISO-8601 із часовим поясом")
    require(actor(task.get("created_by")), "created_by", "очікується user або agent:<name>")
    require(task.get("assignee") is None or actor(task.get("assignee"), False),
            "assignee", "очікується agent:<name> або null")

    log = task.get("log")
    if not isinstance(log, list):
        errors.append("log: очікується масив")
        return errors
    for index, entry in enumerate(log):
        prefix = f"log[{index}]"
        if not isinstance(entry, dict):
            errors.append(f"{prefix}: очікується об'єкт")
            continue
        for field in sorted(LOG_FIELDS - entry.keys()):
            errors.append(f"{prefix}.{field}: обов'язкове поле відсутнє")
        require(timestamp(entry.get("at")), f"{prefix}.at",
                "очікується ISO-8601 із часовим поясом")
        require(actor(entry.get("by")), f"{prefix}.by", "очікується user або agent:<name>")
        kind = entry.get("kind")
        require(isinstance(kind, str) and kind in ENUMS["kind"], f"{prefix}.kind",
                "дозволено: " + ", ".join(sorted(ENUMS["kind"])))
        require(nonempty(entry.get("text")), f"{prefix}.text", "очікується непорожній текст")
        files = entry.get("files")
        require(isinstance(files, list) and all(nonempty(item) for item in files),
                f"{prefix}.files", "очікується масив непорожніх шляхів")
        commit = entry.get("commit")
        require(commit is None or (
            isinstance(commit, str) and COMMIT.fullmatch(commit) is not None
        ), f"{prefix}.commit", "очікується SHA коміту (7–40 hex-символів) або null")

    status = task.get("status")
    if status in ("done", "unfinished"):
        require(bool(log) and isinstance(log[-1], dict) and log[-1].get("kind") == status,
                "log", f"останній запис для статусу {status} повинен мати kind: {status}")
    return errors


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"повторне поле JSON: {key}")
        result[key] = value
    return result


def reject_constant(value):
    raise ValueError(f"неприпустиме значення JSON: {value}")


def main():
    tasks_dir = Path(__file__).resolve().parent / "tasks"
    if not tasks_dir.is_dir():
        print(f"ПОМИЛКА: каталог завдань відсутній: {tasks_dir}")
        return 1
    paths = sorted(tasks_dir.glob("*.json"))
    error_count = 0
    for path in paths:
        try:
            task = json.loads(path.read_text(encoding="utf-8"),
                              object_pairs_hook=unique_object, parse_constant=reject_constant)
            errors = validate_task(task, path.stem)
        except (OSError, UnicodeError, ValueError, RecursionError) as exc:
            errors = [f"не вдалося прочитати JSON: {exc}"]
        for error in errors:
            print(f"ПОМИЛКА {path.name}: {error}")
        error_count += len(errors)
    if error_count:
        print(f"Знайдено помилок: {error_count}; перевірено файлів: {len(paths)}.")
        return 1
    print(f"OK: перевірено файлів завдань: {len(paths)}. Помилок немає.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
