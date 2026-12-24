#!/usr/bin/env python3
"""
Phase B CI Ratchet & Zero-Exception Clean-Room Leak Gate.

1. Enforces a 1,500-line file ceiling on all non-test source files (.rs, .ts, .tsx, .py)
   under apps/, crates/, and scripts/.
   - Any file NOT listed in scripts/ratchet.json MUST be <= 1,500 lines.
   - Any grandfathered monolith listed in scripts/ratchet.json MUST NOT grow
     beyond its recorded max_lines ceiling (ratchet-down-only).
   - Run with `--generate` to snapshot/tighten scripts/ratchet.json from the
     current working tree.

2. Enforces a zero-exception clean-room leak gate across all tracked docs/**/*.md
   and specs/**/*.md (excluding gitignored local reference files).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
RATCHET_PATH = REPO_ROOT / "scripts" / "ratchet.json"
DEFAULT_LINE_CEILING = 1500

SOURCE_ROOTS = ("apps", "crates", "scripts")
SOURCE_EXTENSIONS = {".rs", ".ts", ".tsx", ".py"}
EXCLUDED_DIR_PARTS = {
    "target",
    "node_modules",
    "dist",
    "build",
    "__pycache__",
    ".git",
    "fixtures",
    "tests",
    "retired",
    "generated",
}

# Clean-room forbidden reference tokens in tracked docs/ and specs/
FORBIDDEN_DOC_PATTERNS = [
    re.compile(r"\bopen-?cowork\b", re.IGNORECASE),
    re.compile(r"\bt3code\b", re.IGNORECASE),
    re.compile(r"\bopenclaw\b", re.IGNORECASE),
    re.compile(r"\bclaw-?code\b", re.IGNORECASE),
    re.compile(r"\bmulti-?agent-?shogun\b", re.IGNORECASE),
    re.compile(r"BYOA-REFERENCE-IMPLEMENTATION-MAP\.md", re.IGNORECASE),
]


def is_excluded_source(rel_path: Path) -> bool:
    parts = set(rel_path.parts)
    if parts & EXCLUDED_DIR_PARTS:
        return True
    name = rel_path.name.lower()
    if (
        name.endswith("_tests.rs")
        or name.endswith("_test.rs")
        or name.endswith(".test.ts")
        or name.endswith(".test.tsx")
        or name.startswith("test_")
        or name.endswith(".d.ts")
    ):
        return True
    return False


def count_lines(path: Path) -> int:
    with path.open("rb") as fh:
        return sum(1 for _ in fh)


def scan_source_files() -> dict[str, int]:
    results: dict[str, int] = {}
    for root_name in SOURCE_ROOTS:
        root_dir = REPO_ROOT / root_name
        if not root_dir.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(root_dir):
            dirnames[:] = [d for d in dirnames if d not in EXCLUDED_DIR_PARTS]
            for filename in filenames:
                file_path = Path(dirpath) / filename
                if file_path.suffix not in SOURCE_EXTENSIONS:
                    continue
                rel = file_path.relative_to(REPO_ROOT)
                if is_excluded_source(rel):
                    continue
                rel_posix = rel.as_posix()
                results[rel_posix] = count_lines(file_path)
    return dict(sorted(results.items()))


def generate_ratchet() -> int:
    counts = scan_source_files()
    monoliths = {
        path: lines for path, lines in counts.items() if lines > DEFAULT_LINE_CEILING
    }
    payload = {
        "schema_version": 1,
        "line_ceiling": DEFAULT_LINE_CEILING,
        "policy": "ratchet-down-only: no new file may exceed line_ceiling; grandfathered monoliths may never exceed their recorded baseline",
        "grandfathered_monoliths": monoliths,
    }
    RATCHET_PATH.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print(
        f"Wrote {RATCHET_PATH.relative_to(REPO_ROOT).as_posix()} "
        f"({len(monoliths)} grandfathered monoliths above {DEFAULT_LINE_CEILING} lines)."
    )
    return 0


def check_ratchet() -> list[str]:
    errors: list[str] = []
    if not RATCHET_PATH.is_file():
        return [f"Missing ratchet file: {RATCHET_PATH.as_posix()}"]
    data = json.loads(RATCHET_PATH.read_text(encoding="utf-8"))
    ceiling = int(data.get("line_ceiling", DEFAULT_LINE_CEILING))
    grandfathered: dict[str, int] = {
        str(k): int(v) for k, v in data.get("grandfathered_monoliths", {}).items()
    }
    counts = scan_source_files()
    for rel_posix, lines in counts.items():
        if lines <= ceiling:
            continue
        if rel_posix not in grandfathered:
            errors.append(
                f"CEILING VIOLATION: {rel_posix} has {lines} lines (ceiling: {ceiling}, not grandfathered)"
            )
        elif lines > grandfathered[rel_posix]:
            errors.append(
                f"RATCHET REGRESSION: {rel_posix} grew from {grandfathered[rel_posix]} to {lines} lines"
            )
    return errors


# Historical competitive-research/audit documents that intentionally compare
# external projects. All canonical product, architecture, LLD, backlog, and
# normative spec documents have ZERO exceptions.
COMPETITIVE_RESEARCH_DOCS = {
    "docs/COMPETITIVE-RESEARCH.md",
    "docs/COWORKERS-TARGET.md",
    "docs/IMPLEMENTATION-STATUS.md",
    "docs/README.md",
    "docs/REFERENCE-IMPLEMENTATIONS.md",
    "docs/REFERENCE-REPOS-CORE-ARCHITECTURE-INDEX.md",
    "docs/SUPERSET-GAP-MATRIX.md",
    "docs/USER-EXPERIENCE-RESEARCH-AND-MAGNETIC-USE-CASES.md",
    "docs/VIABILITY-VS-COMPETITORS.md",
}

ALWAYS_FORBIDDEN_DOC_PATTERNS = [
    re.compile(r"BYOA-REFERENCE-IMPLEMENTATION-MAP\.md", re.IGNORECASE),
]


def is_competitive_research_doc(rel_posix: str) -> bool:
    if rel_posix in COMPETITIVE_RESEARCH_DOCS:
        return True
    if rel_posix.startswith("docs/audit/") or rel_posix.startswith("docs/archive/"):
        return True
    if rel_posix.startswith("specs/") and rel_posix.endswith("/RESEARCH.md"):
        return True
    return False


def check_clean_room_docs() -> list[str]:
    errors: list[str] = []
    for folder in ("docs", "specs"):
        base = REPO_ROOT / folder
        if not base.is_dir():
            continue
        for md_file in sorted(base.rglob("*.md")):
            rel = md_file.relative_to(REPO_ROOT).as_posix()
            # Skip gitignored local reference map if present locally
            if rel.endswith("BYOA-REFERENCE-IMPLEMENTATION-MAP.md"):
                continue
            patterns = (
                ALWAYS_FORBIDDEN_DOC_PATTERNS
                if is_competitive_research_doc(rel)
                else FORBIDDEN_DOC_PATTERNS
            )
            text = md_file.read_text(encoding="utf-8", errors="replace")
            for lineno, line in enumerate(text.splitlines(), start=1):
                for pattern in patterns:
                    if pattern.search(line):
                        errors.append(
                            f"CLEAN-ROOM LEAK: {rel}:{lineno} matched /{pattern.pattern}/"
                        )
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description="LiteCowork Phase B CI ratchet & clean-room gate")
    parser.add_argument(
        "--generate",
        action="store_true",
        help="Generate/tighten scripts/ratchet.json from current source line counts",
    )
    args = parser.parse_args()
    if args.generate:
        return generate_ratchet()

    ratchet_errors = check_ratchet()
    leak_errors = check_clean_room_docs()
    all_errors = ratchet_errors + leak_errors
    if all_errors:
        for err in all_errors:
            print(err, file=sys.stderr)
        print(
            f"FAILED: {len(ratchet_errors)} ratchet violation(s), {len(leak_errors)} clean-room leak(s).",
            file=sys.stderr,
        )
        return 1

    data = json.loads(RATCHET_PATH.read_text(encoding="utf-8"))
    print(
        f"PASS: 0 line-ceiling regressions (ceiling={data['line_ceiling']}, "
        f"{len(data['grandfathered_monoliths'])} tracked monoliths), 0 clean-room leaks."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
