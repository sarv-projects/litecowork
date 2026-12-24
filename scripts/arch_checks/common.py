#!/usr/bin/env python3
"""Validate cross-document LiteCowork architecture contracts."""

from __future__ import annotations

import json
import hashlib
import os
import re
import sqlite3
import sys
from pathlib import Path
from urllib.parse import unquote

import jsonschema
try:
    import openapi_spec_validator
except ImportError:  # optional full OpenAPI meta-schema validator
    openapi_spec_validator = None
import yaml


ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "docs"
ERRORS: list[str] = []
WARNINGS: list[str] = []
SHA256_PATTERN = r"^sha256:[a-f0-9]{64}$"


def fail(message: str) -> None:
    ERRORS.append(message)


def load_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001 - report malformed architecture inputs
        fail(f"{path.relative_to(ROOT)}: invalid JSON: {exc}")
        return {}


class UniqueKeyLoader(yaml.SafeLoader):
    pass


def unique_mapping(loader, node, deep=False):
    mapping = {}
    for key_node, value_node in node.value:
        key = loader.construct_object(key_node, deep=deep)
        if key in mapping:
            raise ValueError(f"duplicate YAML key: {key}")
        mapping[key] = loader.construct_object(value_node, deep=deep)
    return mapping


UniqueKeyLoader.add_constructor(
    yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, unique_mapping
)


def resolve_pointer(document, pointer: str):
    current = document
    for part in pointer.lstrip("#/").split("/"):
        part = part.replace("~1", "/").replace("~0", "~")
        current = current[part]
    return current


def check_digest_encodings(document, source: str) -> None:
    """Require the documented sha256: prefix on every typed digest property."""
    def walk(node, path=""):
        if isinstance(node, dict):
            for name, schema in node.get("properties", {}).items():
                if name in {"digest", "sha256"} or name.endswith("_digest"):
                    value_type = schema.get("type") if isinstance(schema, dict) else None
                    is_string = value_type == "string" or (
                        isinstance(value_type, list) and "string" in value_type
                    )
                    if is_string and schema.get("pattern") != SHA256_PATTERN:
                        fail(f"{source}{path}/{name}: digest must use the canonical Sha256Digest pattern")
            for name, value in node.items():
                # JSON Schema `if` branches commonly test only a discriminant's type;
                # the corresponding actual value constraints live in the main property
                # or the `then` branch. Do not treat the predicate as a data schema.
                if name == "if":
                    continue
                walk(value, f"{path}/{name}")
        elif isinstance(node, list):
            for index, value in enumerate(node):
                walk(value, f"{path}[{index}]")
    walk(document)


def check_json_schemas() -> None:
    for path in sorted((DOCS / "schemas").glob("*.json")):
        schema = load_json(path)
        check_digest_encodings(schema, path.relative_to(ROOT).as_posix())
        try:
            jsonschema.Draft202012Validator.check_schema(schema)
        except Exception as exc:  # noqa: BLE001
            fail(f"{path.relative_to(ROOT)}: invalid JSON Schema: {exc}")


