#!/usr/bin/env python3
"""Validate cross-document LiteCowork architecture contracts."""

from __future__ import annotations

import re
import sys

from arch_checks.common import (  # noqa: F401
    DOCS,
    ERRORS,
    ROOT,
    SHA256_PATTERN,
    WARNINGS,
    UniqueKeyLoader,
    check_digest_encodings,
    check_json_schemas,
    fail,
    load_json,
    resolve_pointer,
)
from arch_checks.contracts_part1 import (
    check_async_capability_contract,
    check_backup_contract,
    check_benchmark_ids,
    check_capability_ref_contract,
    check_error_registry,
    check_event_contract,
    check_provider_circuit_counter_contract,
    check_provider_host_contract,
    check_replication_scope_contract,
    check_resource_contract,
    check_task_lifecycle_contract,
    check_task_status_contract,
)
from arch_checks.contracts_part2 import (
    check_canonical_concepts,
    check_channel_reply_contract,
    check_gateway_and_names,
    check_markdown_links,
    check_rich_presentation_contract,
    check_runtime_routine_contract,
    check_vnext_responsibility_contract,
)
from arch_checks.storage_checks import (
    check_attempt_lease_contract,
    check_openapi,
    check_storage,
    check_storage_constraints,  # noqa: F401
)


def main() -> int:
    check_json_schemas()
    check_event_contract()
    check_provider_circuit_counter_contract()
    check_error_registry()
    check_task_status_contract()
    check_task_lifecycle_contract()
    check_resource_contract()
    check_async_capability_contract()
    check_provider_host_contract()
    check_capability_ref_contract()
    check_benchmark_ids()
    check_replication_scope_contract()
    check_backup_contract()
    check_runtime_routine_contract()
    check_channel_reply_contract()
    check_vnext_responsibility_contract()
    check_rich_presentation_contract()
    check_openapi()
    check_storage()
    check_attempt_lease_contract()
    check_canonical_concepts()
    check_gateway_and_names()
    check_markdown_links()
    for warning in WARNINGS:
        print(f"WARNING: {warning}", file=sys.stderr)
    if ERRORS:
        for error in ERRORS:
            print(f"ERROR: {error}", file=sys.stderr)
        print(f"Architecture validation failed with {len(ERRORS)} finding(s).", file=sys.stderr)
        return 1
    registry_text = (DOCS / "EVENTS.md").read_text(encoding="utf-8")
    registry_block = re.search(
        r"Minimum v1 registry:\s*```\s*(.*?)```", registry_text, re.S
    )
    event_count = len(re.findall(r"^([a-z][a-z0-9_.-]+\.v\d+)(?:\s*(?:#|—).*)?$", registry_block.group(1), re.M))
    print(f"Architecture validation passed: JSON Schemas, {event_count} typed events, error codes, OpenAPI structure, SQLite, Gateway names, canonical concepts, product naming, and active Markdown links.")
    if WARNINGS:
        print(f"Architecture validation completed with {len(WARNINGS)} warning(s).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
