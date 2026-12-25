#!/usr/bin/env python3
"""Wave 8B (`V1-SUP-14`): CI `spawn_audit` & additive-only SQLite v46 schema gate."""
from __future__ import annotations

import pathlib
import re
import sqlite3
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parents[1]
SQLITE_V46_PATH = REPO_ROOT / "docs" / "schemas" / "drafts" / "sqlite-v46-byoa-next-gen.sql"
FORBIDDEN_DESTRUCTIVE_SQL = re.compile(r"\bDROP\s+(?:TABLE|COLUMN|INDEX)\b", re.IGNORECASE)
EXPECTED_V46_MIN_TABLES = 53


def audit_additive_schema() -> tuple[bool, str]:
    sql = SQLITE_V46_PATH.read_text(encoding="utf-8")
    if FORBIDDEN_DESTRUCTIVE_SQL.search(sql):
        return False, f"Destructive DROP statement detected in {SQLITE_V46_PATH.name}"
    conn = sqlite3.connect(":memory:")
    try:
        conn.executescript(sql)
        cur = conn.execute("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        table_count = cur.fetchone()[0]
    finally:
        conn.close()
    if table_count < EXPECTED_V46_MIN_TABLES:
        return False, f"Expected >= {EXPECTED_V46_MIN_TABLES} tables in v46 draft, found {table_count}"
    return True, f"SQLITE_V46_ADDITIVE_OK tables={table_count}"


def audit_spawn_env_hygiene() -> tuple[bool, str]:
    """Ensures no Wave 8 Rust source passes raw control secrets to child processes."""
    wave8_files = sorted((REPO_ROOT / "apps" / "litecoworkd" / "src").glob("wave8_*.rs"))
    leaks: list[str] = []
    for path in wave8_files:
        text = path.read_text(encoding="utf-8")
        if "Command::new(" in text and "env_clear()" not in text and "env_remove(" not in text:
            leaks.append(str(path.relative_to(REPO_ROOT)))
    if leaks:
        return False, f"Unsanitized child spawn in: {', '.join(leaks)}"
    return True, f"SPAWN_AUDIT_OK checked={len(wave8_files)}"


def main() -> int:
    ok_schema, msg_schema = audit_additive_schema()
    ok_spawn, msg_spawn = audit_spawn_env_hygiene()
    print(f"{msg_schema} | {msg_spawn}")
    return 0 if (ok_schema and ok_spawn) else 1


if __name__ == "__main__":
    sys.exit(main())
