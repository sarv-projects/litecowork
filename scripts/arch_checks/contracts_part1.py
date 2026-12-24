from __future__ import annotations

import hashlib
import json
import os
import re
import sqlite3
import sys
from pathlib import Path
from urllib.parse import unquote

import jsonschema
import yaml

from .common import (
    DOCS,
    ERRORS,
    ROOT,
    SHA256_PATTERN,
    WARNINGS,
    UniqueKeyLoader,
    check_digest_encodings,
    fail,
    load_json,
    openapi_spec_validator,
    resolve_pointer,
)

def check_event_contract() -> None:
    text = (DOCS / "EVENTS.md").read_text(encoding="utf-8")
    registry_match = re.search(
        r"Minimum v1 registry:\s*```\s*(.*?)```", text, re.S
    )
    if not registry_match:
        fail("EVENTS.md: missing minimum v1 registry")
        return
    registry_lines = re.findall(
        r"^([a-z][a-z0-9_.-]+\.v\d+)(?:\s*(?:#|—).*)?$", registry_match.group(1), re.M
    )
    registry = set(registry_lines)
    if len(registry_lines) != len(registry):
        fail("EVENTS.md: duplicate event type in registry")

    family_rows: dict[str, list[str]] = {}
    for family, cell in re.findall(r"^\| `([^`]+)` \| (.*?) \|$", text, re.M):
        fields = re.findall(r"`([^`]+)`", cell)
        if fields:
            family_rows[family] = fields

    schema = load_json(DOCS / "schemas" / "domain-event.schema.json")
    envelope_required = set(schema.get("required", []))
    for required_field in ("entity_revision", "aggregate_state_ref"):
        if required_field not in envelope_required:
            fail(f"domain-event.schema.json: event envelope must require {required_field}")
    payloads = schema.get("$defs", {}).get("payloads", {})
    branches: dict[str, str] = {}
    for branch in schema.get("allOf", []):
        event_type = (
            branch.get("if", {}).get("properties", {}).get("type", {}).get("const")
        )
        payload_ref = (
            branch.get("then", {}).get("properties", {}).get("payload", {}).get("$ref")
        )
        if event_type and payload_ref:
            branches[event_type] = payload_ref.rsplit("/", 1)[-1]

    if set(branches) != registry:
        fail(
            "EVENTS.md/schema registry mismatch: "
            f"missing branches={sorted(registry - set(branches))}, "
            f"extra branches={sorted(set(branches) - registry)}"
        )

    def event_key(name: str) -> str:
        return re.sub(r"[^a-zA-Z0-9]+", "_", re.sub(r"\.v\d+$", "", name)).strip("_")

    def row_for(event: str) -> list[str] | None:
        if event in family_rows:
            return family_rows[event]
        base = re.sub(r"\.v\d+$", "", event)
        if base in family_rows:
            return family_rows[base]
        candidates = [
            (len(family.replace("*", "")), fields)
            for family, fields in family_rows.items()
            if "*" in family and base.startswith(family.split("*", 1)[0])
        ]
        return max(candidates, key=lambda item: item[0])[1] if candidates else None

    for event in sorted(registry):
        key = branches.get(event) or event_key(event)
        payload = payloads.get(key)
        family_fields = row_for(event)
        if not payload:
            fail(f"domain-event.schema.json: missing payload definition for {event}")
            continue
        if not family_fields:
            fail(f"EVENTS.md: no payload field contract for {event}")
            continue
        def field_name(field: str) -> str:
            field = field.split("=", 1)[0].strip()
            if field.endswith("?"):
                field = field[:-1]
            return field[:-2] if field.endswith("[]") else field

        expected_required = {
            field_name(field)
            for field in family_fields
            if not field.endswith("?")
        }
        expected_properties = {field_name(field) for field in family_fields}
        actual_required = set(payload.get("required", []))
        actual_properties = set(payload.get("properties", {}))
        if actual_required != expected_required:
            fail(
                f"{event}: payload required fields differ from EVENTS.md; "
                f"missing={sorted(expected_required-actual_required)}, "
                f"unexpected={sorted(actual_required-expected_required)}"
            )
        if actual_properties != expected_properties:
            fail(
                f"{event}: payload properties differ from EVENTS.md; "
                f"missing={sorted(expected_properties-actual_properties)}, "
                f"unexpected={sorted(actual_properties-expected_properties)}"
            )
        if payload.get("type") != "object" or payload.get("additionalProperties") is not False:
            fail(f"{event}: payload must be a closed object schema")
        for field, field_schema in payload.get("properties", {}).items():
            if not any(key in field_schema for key in ("type", "$ref", "oneOf", "anyOf", "allOf")):
                fail(f"{event}: payload field {field} has no concrete schema")

    validator = jsonschema.Draft202012Validator(
        schema, format_checker=jsonschema.FormatChecker()
    )

    def sample(value_schema, depth=0):
        if depth > 20:
            return "sample"
        if "$ref" in value_schema:
            return sample(resolve_pointer(schema, value_schema["$ref"]), depth + 1)
        if "anyOf" in value_schema:
            return sample(value_schema["anyOf"][0], depth + 1)
        if "const" in value_schema:
            return value_schema["const"]
        if "enum" in value_schema:
            return value_schema["enum"][0]
        if "oneOf" in value_schema and value_schema.get("type") != "object" and "properties" not in value_schema:
            return sample(value_schema["oneOf"][0], depth + 1)
        value_type = value_schema.get("type")
        if isinstance(value_type, list):
            value_type = next((item for item in value_type if item != "null"), "null")
        if value_type == "object" or "properties" in value_schema:
            out = {
                name: sample(value_schema.get("properties", {}).get(name, {}), depth + 1)
                for name in value_schema.get("required", [])
            }
            for branch in value_schema.get("oneOf", []):
                branch_sample = {}
                for name in branch.get("required", []):
                    property_schema = branch.get("properties", {}).get(
                        name, value_schema.get("properties", {}).get(name, {})
                    )
                    branch_sample[name] = sample(property_schema, depth + 1)
                for name, property_schema in branch.get("properties", {}).items():
                    if "const" in property_schema:
                        branch_sample[name] = property_schema["const"]
                out.update(branch_sample)
                break
            for branch in value_schema.get("allOf", []):
                condition_schema = branch.get("if", {})
                condition = condition_schema.get("properties", {})
                required_condition = set(condition_schema.get("required", []))
                matches = required_condition <= set(out) and all(
                    (
                        out.get(name) == condition_schema["const"]
                        if "const" in condition_schema
                        else out.get(name) in condition_schema["enum"]
                        if "enum" in condition_schema
                        else True
                    )
                    for name, condition_schema in condition.items()
                )
                if not matches:
                    continue
                for name, condition_schema in condition.items():
                    if "const" in condition_schema:
                        out[name] = condition_schema["const"]
                for name in branch.get("then", {}).get("required", []):
                    if name not in out:
                        out[name] = sample(
                            value_schema.get("properties", {}).get(name, {}),
                            depth + 1,
                        )
                break
            return out
        if value_type == "array":
            count = value_schema.get("minItems", 0)
            item_schema = value_schema.get("items", {})
            return [sample(item_schema, depth + 1) for _ in range(count)]
        if value_type == "integer":
            return value_schema.get("minimum", 0)
        if value_type == "number":
            return 0
        if value_type == "boolean":
            return False
        if value_type == "string":
            if value_schema.get("format") == "date-time":
                return "2026-01-01T00:00:00Z"
            if value_schema.get("format") == "uri":
                return "https://example.invalid/skill/SKILL.md"
            if value_schema.get("pattern", "").startswith("^[0-9]+\\."):
                return "1.0.0"
            if value_schema.get("pattern", "").startswith("^sha256:"):
                return "sha256:" + "a" * 64
            if value_schema.get("pattern", "").startswith("^[A-Z]"):
                return "SAMPLE"
            return "sample"
        return {}

    for event in sorted(registry):
        payload = payloads.get(branches.get(event) or event_key(event))
        if not payload:
            continue
        payload_value = sample(payload)
        if event == "resource.context_document.purge.acknowledged.v1":
            # The historical v1 contract covers only BLOB/DERIVED_INDEX targets.
            payload_value["replica_kind"] = "BLOB"
            payload_value["target_revision_ids"] = ["revision-sample"]
        if event == "resource.context_document.purge.acknowledged.v2":
            payload_value["replica_kind"] = "BLOB"
            payload_value["runtime_id"] = None
            payload_value["runtime_incarnation_id"] = None
            payload_value["acknowledged_at"] = "2026-01-01T00:00:00.000000000Z"
        if event.startswith("agent.session."):
            if payload_value.get("scope", {}).get("kind") == "CONVERSATION":
                payload_value["scope"]["conversation_turn_id"] = "turn-sample"
                payload_value["task_spec_revision"] = None
            else:
                payload_value["task_spec_revision"] = 1
        resource_input = {
            "resource_ref": {
                "workspace_id": "workspace-input",
                "resource_id": "resource-input",
                "revision_id": "revision-input",
            },
            "observed_digest": "sha256:" + "c" * 64,
        }
        if event in ("verification.started.v1", "verification.completed.v1", "verification.completed.v2"):
            payload_value["inputs"] = [resource_input]
        if event == "verification.completed.v2":
            payload_value["status"] = "FAILED"
            payload_value["failure_code"] = "VERIFIER_UNAVAILABLE"
        elif event == "artifact.version.created.v1":
            payload_value["input_refs"] = [resource_input["resource_ref"]]
        elif event == "resource.created.v1":
            payload_value["provenance"]["source_inputs"] = [resource_input]
            payload_value["provenance"]["transformations"] = [
                {"operation": "sample", "inputs": [resource_input]}
            ]
        envelope = {
            "event_id": "event-sample",
            "workspace_id": "workspace-sample",
            "entity_type": "sample",
            "entity_id": "entity-sample",
            "origin_runtime_id": "runtime-sample",
            "origin_sequence": 1,
            "entity_revision": 1,
            "hlc_timestamp": "2026-01-01T00:00:00Z",
            "correlation_id": "correlation-sample",
            "schema_version": 1,
            "type": event,
            "payload": payload_value,
            "aggregate_state_ref": {
                "blob": {
                    "digest": "sha256:" + "b" * 64,
                    "size_bytes": 1,
                    "media_type": "application/vnd.litecowork.aggregate+json",
                },
                "entity_revision": 1,
                "record_schema_version": 1,
            },
            "recorded_at": "2026-01-01T00:00:00Z",
            "payload_digest": "sha256:" + "a" * 64,
        }
        errors = list(validator.iter_errors(envelope))
        if errors:
            fail(f"{event}: generated valid payload sample is rejected: {errors[0].message}")
            continue
        if event in ("verification.started.v1", "verification.completed.v1", "verification.completed.v2"):
            invalid_digest = json.loads(json.dumps(envelope))
            invalid_digest["payload"]["inputs"][0]["observed_digest"] = "a" * 64
            if not list(validator.iter_errors(invalid_digest)):
                fail(f"{event}: accepts an unprefixed ResourceInput observed digest")
            missing_revision = json.loads(json.dumps(envelope))
            del missing_revision["payload"]["inputs"][0]["resource_ref"]["revision_id"]
            if not list(validator.iter_errors(missing_revision)):
                fail(f"{event}: accepts a ResourceInput without a pinned revision")
        if event == "user.request.created.v1":
            missing_turn = json.loads(json.dumps(envelope))
            del missing_turn["payload"]["conversation_turn_id"]
            if not list(validator.iter_errors(missing_turn)):
                fail("user.request.created.v1: accepts a Conversation request without its exact turn")
            mixed_scope = json.loads(json.dumps(envelope))
            mixed_scope["payload"]["task_id"] = "task-sample"
            if not list(validator.iter_errors(mixed_scope)):
                fail("user.request.created.v1: accepts a mixed Conversation and Task scope")
            task_scope = json.loads(json.dumps(envelope))
            task_scope["payload"].pop("conversation_id")
            task_scope["payload"].pop("conversation_turn_id")
            task_scope["payload"]["task_id"] = "task-sample"
            if list(validator.iter_errors(task_scope)):
                fail("user.request.created.v1: rejects a valid Task-planning request scope")
            external_auth = json.loads(json.dumps(envelope))
            external_auth["payload"]["kind"] = "EXTERNAL_AUTHORIZATION"
            external_auth["payload"]["interaction_mode"] = "EXTERNAL_URL"
            if list(validator.iter_errors(external_auth)):
                fail("user.request.created.v1: rejects a URL-mode external authorization request")
            invalid_external_mode = json.loads(json.dumps(external_auth))
            invalid_external_mode["payload"]["kind"] = "QUESTION"
            if not list(validator.iter_errors(invalid_external_mode)):
                fail("user.request.created.v1: accepts EXTERNAL_URL without EXTERNAL_AUTHORIZATION")
            legacy_parallel = json.loads(json.dumps(envelope))
            legacy_parallel["payload"]["input_refs"] = []
            legacy_parallel["payload"]["input_digests"] = []
            if not list(validator.iter_errors(legacy_parallel)):
                fail(f"{event}: accepts obsolete parallel input reference/digest arrays")
        for required in payload.get("required", []):
            broken = json.loads(json.dumps(envelope))
            broken["payload"].pop(required, None)
            if not list(validator.iter_errors(broken)):
                fail(f"{event}: schema accepts payload missing required field {required}")
                break


def check_provider_circuit_counter_contract() -> None:
    """Keep the ProviderCircuit u32 counter aligned across the model, event, and SQL."""
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    if "consecutive_failures: u32" not in model:
        fail("DATA-MODEL.md: ProviderCircuit.consecutive_failures must remain u32")

    event = load_json(DOCS / "schemas" / "domain-event.schema.json")
    counter = (
        event.get("$defs", {})
        .get("payloads", {})
        .get("provider_circuit_changed", {})
        .get("properties", {})
        .get("consecutive_failures", {})
    )
    maximum = (1 << 32) - 1
    if (
        counter.get("type") != "integer"
        or counter.get("minimum") != 0
        or counter.get("maximum") != maximum
    ):
        fail(
            "domain-event.schema.json: provider.circuit.changed.consecutive_failures "
            "must match the unsigned 32-bit ProviderCircuit counter"
        )

    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    sql_counter = "consecutive_failures INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0 AND consecutive_failures <= 4294967295)"
    if sql_counter not in sql:
        fail(
            "sqlite-v1.sql: provider_circuit_states.consecutive_failures must "
            "enforce the unsigned 32-bit ProviderCircuit range"
        )


def check_error_registry() -> None:
    registry = load_json(DOCS / "schemas" / "error-codes.schema.json")
    machine_codes = set(registry.get("enum", []))
    text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    section = re.search(r"## Assurance and errors(.*?)The machine-readable registry", text, re.S)
    if not section:
        fail("SCHEMAS.md: missing documented ErrorCode list")
        return
    blocks = re.findall(r"```(?:text)?\s*(.*?)```", section.group(1), re.S)
    code_block = next((block for block in blocks if "NOT_FOUND" in block), "")
    documented_codes = set(re.findall(r"\b[A-Z][A-Z0-9_]+\b", code_block))
    if documented_codes != machine_codes:
        fail(
            "ErrorCode registry mismatch: "
            f"missing={sorted(machine_codes-documented_codes)}, "
            f"extra={sorted(documented_codes-machine_codes)}"
        )
    # Every error code the daemon can actually return must be in the canonical
    # registry, because the OpenAPI `ApiError.code` field references it.
    emitted = set()
    for source in sorted((ROOT / "apps/litecoworkd/src").rglob("*.rs")):
        text = source.read_text(encoding="utf-8")
        for match in re.finditer(
            r'operator_error(?:_with_details)?\(\s*[^,]+,\s*"([A-Z][A-Z0-9_]+)"', text
        ):
            emitted.add(match.group(1))
    unknown = sorted(emitted - machine_codes)
    if unknown:
        fail(
            "Operator responses use error codes that are missing from the canonical "
            f"ErrorCode registry: {unknown}"
        )
    # AutomationOccurrence blockers are persisted as `code` values and are
    # projected through the `Blocker` schema, so they use the same registry.
    occurrence_blockers = {
        "MISFIRED_SLOT_SKIPPED",
        "ROUTINE_NOT_ACTIVE",
        "ROUTINE_REVISION_DRIFTED",
        "SCHEDULE_PLAN_UNAVAILABLE",
        "CLAIM_WINDOW_UNAVAILABLE",
    }
    missing_blockers = sorted(occurrence_blockers - machine_codes)
    if missing_blockers:
        fail(
            "AutomationOccurrence blockers are missing from the canonical ErrorCode "
            f"registry: {missing_blockers}"
        )
    event_schema = load_json(DOCS / "schemas" / "domain-event.schema.json")
    event_codes = set(event_schema.get("$defs", {}).get("error_code", {}).get("enum", []))
    if event_codes != machine_codes:
        fail(
            "domain-event.schema.json ErrorCode mismatch: "
            f"missing={sorted(machine_codes-event_codes)}, "
            f"extra={sorted(event_codes-machine_codes)}"
        )


def check_task_status_contract() -> None:
    schema_text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    task_enum = re.search(r"TaskStatus\s*=([^\n]*(?:\n  [A-Z_| ]+)+)", schema_text)
    if not task_enum:
        fail("SCHEMAS.md: missing canonical TaskStatus")
        return
    canonical = set(re.findall(r"\b[A-Z][A-Z_]+\b", task_enum.group(1)))
    try:
        api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
        api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
        api_task = api["components"]["schemas"]["Task"]["properties"]["status"]["enum"]
        api_resume = api["components"]["schemas"]["Task"]["properties"]["resume_status"]["enum"]
        event_schema = load_json(DOCS / "schemas" / "domain-event.schema.json")
        event_task = event_schema["$defs"]["task_status"]["enum"]
        event_resume = event_schema["$defs"]["task_pause_resume_status"]["enum"]
        sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
        task_sql = re.search(r"CREATE TABLE tasks \((.*?)\n\);", sql, re.S).group(1)
        sql_status = re.search(r"status TEXT NOT NULL CHECK \(status IN \(([^)]*)\)\)", task_sql).group(1)
        sql_enum = re.findall(r"'([A-Z_]+)'", sql_status)
    except Exception as exc:  # noqa: BLE001
        fail(f"TaskStatus contract comparison failed: {exc}")
        return
    for source, values in (
        ("Operator API Task.status", set(api_task)),
        ("DomainEvent TaskStatus", set(event_task)),
        ("SQLite tasks.status", set(sql_enum)),
    ):
        if values != canonical:
            fail(f"TaskStatus mismatch in {source}: missing={sorted(canonical-values)}, extra={sorted(values-canonical)}")
    nullable_api_resume = set(api_resume) - {None}
    if nullable_api_resume != set(event_resume):
        fail("Task pause resume_status differs between Operator API and DomainEvent schema")


def check_task_lifecycle_contract() -> None:
    """Keep pause/cancel semantics aligned with planner-session ownership and API behavior."""
    schema_text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    task_runtime = (DOCS / "TASK-RUNTIME.md").read_text(encoding="utf-8")
    state_machines = (DOCS / "STATE-MACHINES.md").read_text(encoding="utf-8")
    api_doc = (DOCS / "API.md").read_text(encoding="utf-8")
    flows = (DOCS / "FLOWS.md").read_text(encoding="utf-8")
    data_model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    openapi = yaml.load(
        (DOCS / "schemas" / "operator-api.openapi.yaml").read_text(encoding="utf-8"),
        Loader=UniqueKeyLoader,
    )

    if "PAUSE_REQUESTED | PAUSED -> CANCEL_REQUESTED" not in state_machines:
        fail("STATE-MACHINES.md: cancelling a pending or paused Task must supersede pause")
    if "active TASK_PLANNING session" not in state_machines or "proposals from the old planning session are rejected" not in state_machines:
        fail("STATE-MACHINES.md: pause/cancel must settle planner sessions and fence stale proposals")
    if "PlanningAssignment` is an internal, transient dispatch envelope, not a persisted domain" not in task_runtime:
        fail("TASK-RUNTIME.md: PlanningAssignment must be explicitly classified as transient")
    if "PlanningAssignment` is an internal transient admission envelope, not a durable entity" not in data_model:
        fail("DATA-MODEL.md: transient PlanningAssignment must not be mistaken for a missing entity")
    if "uq_active_task_planning_session" not in sql:
        fail("sqlite-v1.sql: only one active TASK_PLANNING session may exist per Task")
    if "Task becomes `CANCELLED` only after the planning session" not in flows:
        fail("FLOWS.md F10: Task cancellation must await planning-session settlement")
    for route in ("/tasks/{taskId}/cancel", "/tasks/{taskId}/pause", "/tasks/{taskId}/resume"):
        if route not in openapi.get("paths", {}):
            fail(f"Operator API: missing Task lifecycle route {route}")
    if "An expired request returns `USER_REQUEST_EXPIRED`; a dismissed," not in " ".join(api_doc.split()):
        fail("API.md: UserRequest expired and closed-state response errors must be distinguished")
    if "cancel from both `PAUSED` and `PAUSE_REQUESTED`" not in (DOCS / "BENCHMARKS.md").read_text(encoding="utf-8"):
        fail("BENCHMARKS.md: pause/cancel lifecycle coverage must include PAUSED and PAUSE_REQUESTED")


def check_resource_contract() -> None:
    schema_text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    expected = {
        "ResourceFreshness": {"CURRENT", "STALE", "CONFLICTED", "UNKNOWN", "UNAVAILABLE"},
        "ResourceLocationFreshness": {"CURRENT", "STALE", "UNKNOWN", "UNAVAILABLE"},
        "DependencyFreshness": {"CURRENT", "STALE", "CONFLICTED", "UNKNOWN"},
    }
    api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
    try:
        api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
        schemas = api["components"]["schemas"]
        for name, canonical in expected.items():
            match = re.search(rf"^{name} = ([A-Z_| ]+)$", schema_text, re.M)
            if not match:
                fail(f"SCHEMAS.md: missing {name}")
                continue
            documented = set(match.group(1).replace(" ", "").split("|"))
            api_values = set(schemas[name]["enum"])
            if documented != canonical or api_values != canonical:
                fail(f"{name} mismatch: SCHEMAS.md={sorted(documented)}, OpenAPI={sorted(api_values)}")
        paths = api["paths"]
        if "get" not in paths.get("/resources/{resourceId}/revisions", {}):
            fail("OpenAPI: missing Resource revision ancestry endpoint")
        if "ResourceRevisionPage" not in schemas:
            fail("OpenAPI: missing paged Resource revision response schema")
        if schemas.get("ResourceLocationView", {}).get("properties", {}).get("freshness", {}).get("$ref") != "#/components/schemas/ResourceLocationFreshness":
            fail("OpenAPI: ResourceLocationView must use location freshness, not Resource conflict freshness")
        if schemas.get("ResourceSearchResult", {}).get("properties", {}).get("freshness", {}).get("$ref") != "#/components/schemas/ResourceFreshness":
            fail("OpenAPI: ResourceSearchResult must expose logical Resource freshness")
        search_result = schemas.get("ResourceSearchResult", {})
        search_properties = search_result.get("properties", {})
        if not {"resource_ref", "source_content_digest", "source_matches"} <= set(search_result.get("required", [])):
            fail("OpenAPI: ResourceSearchResult must require its pinned source and source-match collection")
        if search_properties.get("resource_ref", {}).get("$ref") != "#/components/schemas/PinnedResourceRef":
            fail("OpenAPI: ResourceSearchResult source must pin its Resource revision")
        if search_properties.get("source_content_digest", {}).get("pattern") != SHA256_PATTERN:
            fail("OpenAPI: ResourceSearchResult must bind source matches to a strict SHA-256 digest")
        source_matches = search_properties.get("source_matches", {})
        if source_matches.get("type") != "array" or source_matches.get("maxItems") != 32 or source_matches.get("items", {}).get("$ref") != "#/components/schemas/ResourceTextMatchSpan":
            fail("OpenAPI: ResourceSearchResult source matches must be bounded typed spans")
        source_match = schemas.get("ResourceTextMatchSpan", {})
        source_match_properties = source_match.get("properties", {})
        if not {"term", "start_utf8_byte", "end_utf8_byte_exclusive"} <= set(source_match.get("required", [])):
            fail("OpenAPI: ResourceSourceMatch must require a term and half-open byte offsets")
        if source_match_properties.get("start_utf8_byte", {}).get("minimum") != 0 or source_match_properties.get("end_utf8_byte_exclusive", {}).get("minimum") != 1:
            fail("OpenAPI: ResourceSourceMatch offsets must be nonnegative zero-based byte positions")
        if source_match_properties.get("start_utf8_byte", {}).get("maximum") != 1_048_576 or source_match_properties.get("end_utf8_byte_exclusive", {}).get("maximum") != 1_048_576:
            fail("OpenAPI: ResourceSourceMatch offsets must stay within the indexed Resource byte bound")
        dependent_route = paths.get("/resources/{resourceId}/dependents", {}).get("get", {})
        dependent_schema = (
            dependent_route.get("responses", {})
            .get("200", {})
            .get("content", {})
            .get("application/json", {})
            .get("schema", {})
            .get("$ref")
        )
        if dependent_schema != "#/components/schemas/ResourceDependencyPage":
            fail("OpenAPI: Resource dependents must return the typed dependency/freshness projection")
        invalidation_route = paths.get("/dependency-edges/{dependencyEdgeId}/invalidations", {}).get("get", {})
        if not invalidation_route:
            fail("OpenAPI: missing paginated DependencyEdge invalidation-history route")
        pinned = schemas.get("PinnedResourceRef", {})
        if "revision_id" not in pinned.get("allOf", [{}, {}])[1].get("required", []):
            fail("OpenAPI: PinnedResourceRef must require revision_id")
        artifact = schemas.get("Artifact", {})
        version = schemas.get("ArtifactVersion", {})
        if "resource_id" not in artifact.get("required", []):
            fail("OpenAPI Artifact must expose its stable Resource identity")
        if "resource_revision_id" not in version.get("required", []):
            fail("OpenAPI ArtifactVersion must expose its mapped Resource revision")
        if version.get("properties", {}).get("input_refs", {}).get("items", {}).get("$ref") != "#/components/schemas/PinnedResourceRef":
            fail("OpenAPI ArtifactVersion inputs must pin exact Resource revisions")
        verification = schemas.get("VerificationRun", {})
        if "inputs" not in verification.get("required", []) or verification.get("properties", {}).get("inputs", {}).get("items", {}).get("$ref") != "#/components/schemas/ResourceInput":
            fail("OpenAPI VerificationRun must require paired ResourceInput records")
        api_resource_input = schemas.get("ResourceInput", {})
        observed_digest = api_resource_input.get("properties", {}).get("observed_digest", {})
        if observed_digest.get("pattern") != "^sha256:[a-f0-9]{64}$" or observed_digest.get("type") != "string":
            fail("OpenAPI ResourceInput must use a strict, non-null SHA-256 digest when present")
        api_resource_ref = schemas.get("ResourceRef", {})
        if "content_digest" in api_resource_ref.get("properties", {}):
            fail("OpenAPI ResourceRef must not duplicate the ResourceInput observed digest")
        resource_revision = schemas.get("ResourceRevision", {})
        resource_revision_digest = resource_revision.get("properties", {}).get("content_digest", {})
        if resource_revision_digest.get("pattern") != SHA256_PATTERN:
            fail("OpenAPI ResourceRevision.content_digest must use Sha256Digest")
    except Exception as exc:  # noqa: BLE001
        fail(f"Resource contract comparison failed: {exc}")

    events = load_json(DOCS / "schemas" / "domain-event.schema.json")
    payloads = events.get("$defs", {}).get("payloads", {})
    created = payloads.get("resource_created", {})
    if "identity_digest" in created.get("required", []):
        fail("resource.created: identity_digest must be optional for weak identities")
    revision = payloads.get("resource_revision_observed", {})
    parents = revision.get("properties", {}).get("parent_revision_ids", {})
    if "parent_revision_ids" not in revision.get("required", []) or parents.get("type") != "array" or not parents.get("uniqueItems"):
        fail("resource.revision.observed: unique parent_revision_ids must be required")
    invalidation = payloads.get("resource_invalidation_created", {})
    if not {"dependency_edge_id", "observed_revision_id"} <= set(invalidation.get("required", [])):
        fail("resource.invalidation.created: must link the exact dependency edge to the newly observed revision")
    artifact_inputs = payloads.get("artifact_version_created", {}).get("properties", {}).get("input_refs", {})
    if artifact_inputs.get("items", {}).get("$ref") != "#/$defs/pinned_resource_ref":
        fail("artifact_version_created: input refs must pin exact Resource revisions")
    for event_name in ("verification_started", "verification_completed"):
        inputs = payloads.get(event_name, {}).get("properties", {}).get("inputs", {})
        if inputs.get("items", {}).get("$ref") != "#/$defs/resource_input":
            fail(f"{event_name}: inputs must pair pinned Resource refs with observed digests")
    event_resource_input = events.get("$defs", {}).get("resource_input", {})
    event_observed_digest = event_resource_input.get("properties", {}).get("observed_digest", {})
    if event_observed_digest.get("pattern") != "^sha256:[a-f0-9]{64}$":
        fail("domain-event ResourceInput must use a strict SHA-256 observed digest")
    for schema_name, field in (("provenance_record", "source_inputs"), ("provenance_transformation", "inputs")):
        provenance = events.get("$defs", {}).get(schema_name, {})
        if provenance.get("properties", {}).get(field, {}).get("items", {}).get("$ref") != "#/$defs/resource_input":
            fail(f"domain-event {schema_name}.{field} must use paired ResourceInput records")
    if "content_digest" in events.get("$defs", {}).get("resource_ref", {}).get("properties", {}):
        fail("domain-event ResourceRef must not duplicate the ResourceInput observed digest")
    check_digest_encodings(events, "domain-event.schema.json")

    artifact_created = payloads.get("artifact_created", {})
    artifact_version_created = payloads.get("artifact_version_created", {})
    if "resource_id" not in artifact_created.get("required", []):
        fail("artifact.created: event must expose the Artifact Resource identity")
    for field in ("resource_id", "resource_revision_id"):
        if field not in artifact_version_created.get("required", []):
            fail(f"artifact.version.created: event must require {field}")

    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    world = (DOCS / "WORLD-RESOURCES.md").read_text(encoding="utf-8")
    artifact_contract = (DOCS / "ARTIFACTS-EVIDENCE.md").read_text(encoding="utf-8")
    services = (DOCS / "SERVICES.md").read_text(encoding="utf-8")
    tests = (DOCS / "TESTING.md").read_text(encoding="utf-8")
    api_doc = (DOCS / "API.md").read_text(encoding="utf-8")
    api_doc_normalized = " ".join(api_doc.split())
    if "ResourceTextMatchSpan = {" not in schema_text or "source_matches: ResourceTextMatchSpan[]" not in schema_text:
        fail("SCHEMAS.md: Resource search must define its canonical source-match span contract")
    if "source_matches" not in api_doc or "half-open UTF-8 byte offsets" not in api_doc:
        fail("API.md: Resource search must document revision-pinned source match offsets")
    if "source_content_digest" not in world or "never be applied to a newer" not in world:
        fail("WORLD-RESOURCES.md: indexed source spans must remain bound to the exact revision/digest")
    if (
        "mounted daemon route serializes the pinned digest and spans" not in api_doc_normalized
        or "does not expose durable citation anchors" not in api_doc_normalized
    ):
        fail("API.md: document the mounted indexed-span path and its preview-only UI use")
    if "acyclic" not in model or "RESOURCE_CONFLICT" not in model or "multiple heads" not in world:
        fail("Resource model must specify acyclic revision ancestry and conflict behavior")
    if "provenance.source_inputs" not in model or "provenance.transformations[].inputs" not in model:
        fail("DATA-MODEL.md must bind ArtifactVersion dependency refs to all provenance inputs")
    if "input_refs` to equal" not in artifact_contract or "INTEGRITY_FAILURE" not in services:
        fail("ArtifactStore must enforce exact provenance dependencies and input digest integrity")
    if "ArtifactVersion input refs exactly match provenance" not in tests:
        fail("TESTING.md must cover ArtifactVersion/provenance dependency-set consistency")
    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    for required in (
        "CREATE TABLE resource_revision_parents",
        "CREATE UNIQUE INDEX uq_resources_identity_digest",
        "FOREIGN KEY(resource_id, current_revision_id)",
        "FOREIGN KEY(resource_id, observed_revision_id)",
    ):
        if required not in sql:
            fail(f"sqlite-v1.sql: missing Resource integrity rule {required}")
    for required in (
        "resource_id TEXT NOT NULL REFERENCES resources(resource_id)",
        "resource_revision_id TEXT NOT NULL",
        "UNIQUE(artifact_id, resource_id)",
        "FOREIGN KEY(resource_id, resource_revision_id) REFERENCES resource_revisions(resource_id, resource_revision_id)",
        "guard_artifact_current_revision",
        "guard_artifact_initial_revision",
    ):
        if required not in sql:
            fail(f"sqlite-v1.sql: missing Artifact-to-Resource integrity rule {required}")
    if "every ArtifactVersion maps to" not in model or "ResourceRevision of that Resource" not in model:
        fail("DATA-MODEL.md: missing ArtifactVersion-to-ResourceRevision rule")
    if "UNIQUE(source_revision_id, dependent_kind, dependent_ref)" not in sql:
        if "UNIQUE(dependency_edge_id, observed_revision_id)" not in sql:
            fail("sqlite-v1.sql: invalidation records must deduplicate per dependency edge and observed revision")
    if "CREATE TABLE dependency_edges" not in sql or "idx_dependency_edges_source" not in sql:
        fail("sqlite-v1.sql: missing indexed DependencyEdge reverse projection")
    if "UNIQUE(dependency_edge_id, observed_revision_id)" not in sql or "invalidation_observation_same_resource" not in sql:
        fail("sqlite-v1.sql: invalidation must be unique per edge/revision and bind to the same logical Resource")


def check_async_capability_contract() -> None:
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    canonical_schemas = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    invocation_doc = (DOCS / "CAPABILITY-INVOCATIONS.md").read_text(encoding="utf-8")
    tests = (DOCS / "TESTING.md").read_text(encoding="utf-8")
    api_doc = (DOCS / "API.md").read_text(encoding="utf-8")
    fabric = (DOCS / "CAPABILITY-FABRIC.md").read_text(encoding="utf-8")
    recovery = (DOCS / "FAILURE-RECOVERY.md").read_text(encoding="utf-8")
    events_doc = (DOCS / "EVENTS.md").read_text(encoding="utf-8")
    automation_doc = (DOCS / "AUTOMATION.md").read_text(encoding="utf-8")
    storage_doc = (DOCS / "STORAGE.md").read_text(encoding="utf-8")
    user_model = re.search(r"## UserRequest and response(.*?)(?=\n## )", model, re.S)
    if not user_model or "provider_input_key: string?" in user_model.group(1):
        fail("DATA-MODEL.md: UserRequest must not expose provider input keys")
    if "provider_input_key_ciphertext: EncryptedBytes" not in (user_model.group(1) if user_model else ""):
        fail("DATA-MODEL.md: encrypted Runtime-local ProviderInputBinding is missing")
    if "provider_task_ttl_ms: u64?" not in model or "provider_task_ttl_ms?" not in invocation_doc:
        fail("CapabilityInvocation must persist the provider's latest reported TTL")
    invocation_model = re.search(r"## CapabilityInvocation\s+```text\n(.*?)```", model, re.S)
    if not invocation_model or "provider_task_ref:" in invocation_model.group(1) or "provider_cursor:" in invocation_model.group(1):
        fail("DATA-MODEL.md: shared CapabilityInvocation must omit provider task handles/cursors")
    if "CapabilityInvocationProviderBinding" not in model or "AutomationTriggerBinding" not in model:
        fail("DATA-MODEL.md: encrypted Runtime-local provider continuation bindings are incomplete")
    for name in ("ProviderTaskStatus", "ProviderContinuationBindingStatus", "ProviderInputDeliveryStatus"):
        if not re.search(rf"^{name} = ", canonical_schemas, re.M):
            fail(f"SCHEMAS.md: missing canonical {name} enum")
    if "state: ProviderContinuationBindingStatus" not in model or "delivery_status: ProviderInputDeliveryStatus" not in model:
        fail("DATA-MODEL.md: local provider bindings must use canonical status types")
    if "UNKNOWN`, moves the Invocation to" not in invocation_doc or "`AMBIGUOUS`" not in invocation_doc:
        fail("CAPABILITY-INVOCATIONS.md: unknown provider statuses must fail closed as ambiguous")
    if "provider-native task handles and resume cursors remain runtime-private" not in " ".join(api_doc.lower().split()):
        fail("API.md: provider task handles and resume cursors must remain Runtime-private")
    if "host-managed" not in fabric or "durably recorded as a CapabilityInvocation" not in fabric:
        fail("Direct native-tool attachment must remain broker-observed and durably invoked")
    if "initial MCP task handle response lost after dispatch" not in recovery or "never blindly redispatch" not in recovery:
        fail("FAILURE-RECOVERY.md: lost initial provider task handles must not cause blind redispatch")

    events = load_json(DOCS / "schemas" / "domain-event.schema.json")
    payloads = events.get("$defs", {}).get("payloads", {})
    for event_name in ("capability_invocation_dispatched", "capability_invocation_checkpointed"):
        props = payloads.get(event_name, {}).get("properties", {})
        if props.get("provider_task_ttl_ms", {}).get("minimum") != 0:
            fail(f"domain-event {event_name}: provider_task_ttl_ms must be a nonnegative integer")
        task_status = props.get("provider_task_status", {}).get("enum", [])
        if set(task_status) != {"WORKING", "INPUT_REQUIRED", "COMPLETED", "FAILED", "CANCELLED", "UNKNOWN"}:
            fail(f"domain-event {event_name}: provider task state must be normalized")
    for event_name, forbidden in (
        ("capability_invocation_dispatched", {"provider_task_ref"}),
        ("capability_invocation_checkpointed", {"provider_cursor"}),
        ("user_request_created", {"provider_input_key"}),
    ):
        props = payloads.get(event_name, {}).get("properties", {})
        if forbidden & set(props):
            fail(f"domain-event {event_name}: Runtime-private provider data must not replicate")
    request_payload = payloads.get("user_request_created", {})
    request_kind = request_payload.get("properties", {}).get("kind", {}).get("enum", [])
    if set(request_kind) != {"QUESTION", "DECISION", "RESOURCE_SELECTION", "EXTERNAL_AUTHORIZATION"}:
        fail("user.request.created.v1 must distinguish external authorization from Approval")
    request_modes = request_payload.get("properties", {}).get("interaction_mode", {}).get("enum", [])
    if set(request_modes) != {"FORM", "EXTERNAL_URL"}:
        fail("user.request.created.v1 must identify the input interaction mode")
    request_payload_properties = set(request_payload.get("properties", {}))
    if {"url", "external_url", "provider_input_key"} & request_payload_properties:
        fail("user.request.created.v1 must not replicate provider URLs or input keys")

    api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
    try:
        api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
        schemas = api["components"]["schemas"]
        invocation = schemas["CapabilityInvocation"].get("properties", {})
        if invocation.get("provider_task_ttl_ms", {}).get("minimum") != 0:
            fail("OpenAPI CapabilityInvocation must expose only the sanitized provider TTL observation")
        api_task_status = invocation.get("provider_task_status", {}).get("enum", [])
        if set(api_task_status) != {"WORKING", "INPUT_REQUIRED", "COMPLETED", "FAILED", "CANCELLED", "UNKNOWN", None}:
            fail("OpenAPI CapabilityInvocation provider status must use the normalized nullable enum")
        if "provider_task_ref" in invocation or "provider_cursor" in invocation:
            fail("OpenAPI must not expose Runtime-private provider task handles or resume cursors")
        turn_event = payloads.get("conversation_turn_settled", {}).get("properties", {}).get("to", {}).get("enum", [])
        if set(turn_event) != {"COMPLETED", "FAILED", "CANCELLED"}:
            fail("conversation.turn.settled.v1 must contain only terminal ConversationTurn statuses")
        status_changed = payloads.get("conversation_turn_status_changed", {})
        if "reason_code" not in status_changed.get("required", []):
            fail("conversation.turn.status.changed.v1 must require a reason_code")
        status_changed_to = status_changed.get("properties", {}).get("to", {}).get("enum", [])
        if not status_changed_to or set(status_changed_to) & {"COMPLETED", "FAILED", "CANCELLED"}:
            fail("conversation.turn.status.changed.v1 must be limited to nonterminal target states")
        status_changed_from = status_changed.get("properties", {}).get("from", {}).get("enum", [])
        if set(status_changed_from) != {"OPEN", "RUNNING", "WAITING_USER", "WAITING_DEPENDENCY"}:
            fail("conversation.turn.status.changed.v1 source states must exclude terminal/cancellation/retry states")
        detail = schemas["UserRequestDetail"]
        if "provider_input_key" in detail.get("properties", {}) or "external_url" in detail.get("properties", {}):
            fail("OpenAPI must not expose provider input keys or URLs in ordinary UserRequest projections")
        if "interaction_mode" not in detail.get("properties", {}):
            fail("OpenAPI UserRequestDetail must expose the form/external URL interaction mode")
        summary = schemas["UserRequestSummary"]
        for forbidden in ("prompt", "choices", "response_schema", "agent_session_id", "invocation_id", "provider_url"):
            if forbidden in summary.get("properties", {}):
                fail(f"OpenAPI UserRequestSummary must not expose {forbidden}")
        handoff = api.get("paths", {}).get("/user-requests/{requestId}/external-handoff", {}).get("post", {})
        if not handoff or "no-store" not in str(handoff):
            fail("OpenAPI must define an explicit no-store external-auth handoff route")
        # ConversationTurn is a Core-owned aggregate and is not directly returned by the
        # Operator API. The API exposes an acceptance/settlement receipt instead.
        for turn_schema_name in ("ConversationTurnReceipt",):
            turn_status = schemas[turn_schema_name].get("properties", {}).get("status", {}).get("enum", [])
            if "WAITING_DEPENDENCY" not in turn_status:
                fail(f"OpenAPI {turn_schema_name} must expose WAITING_DEPENDENCY")
        if set(detail.get("properties", {}).get("kind", {}).get("enum", [])) != {
            "QUESTION", "DECISION", "RESOURCE_SELECTION", "EXTERNAL_AUTHORIZATION"
        }:
            fail("OpenAPI UserRequestDetail must distinguish external authorization from Approval")
        request_validator = jsonschema.Draft202012Validator(
            {"components": {"schemas": schemas}, "$ref": "#/components/schemas/UserRequestDetail"}
        )
        conversation_request = {
            "request_id": "request", "workspace_id": "workspace",
            "scope": {"kind": "CONVERSATION", "conversation_id": "conversation", "conversation_turn_id": "turn"},
            "kind": "QUESTION", "interaction_mode": "FORM", "prompt": "Confirm",
            "choices": [], "status": "PENDING", "version": 1,
            "created_at": "2026-01-01T00:00:00Z", "expires_at": None, "resolved_at": None,
        }
        task_request = {
            **conversation_request,
            "scope": {"kind": "TASK_PLANNING", "task_id": "task"},
        }
        attempt_request = {
            **task_request,
            "scope": {"kind": "ATTEMPT_EXECUTION", "task_id": "task", "attempt_id": "attempt"},
        }
        external_auth_request = {
            **conversation_request,
            "kind": "EXTERNAL_AUTHORIZATION",
            "interaction_mode": "EXTERNAL_URL",
            "choices": [],
        }
        mismatched_external_auth_request = {
            **conversation_request,
            "kind": "QUESTION",
            "interaction_mode": "EXTERNAL_URL",
        }
        for candidate, expected in (
            (conversation_request, True),
            ({**conversation_request, "scope": {"kind": "CONVERSATION", "conversation_id": "conversation"}}, False),
            ({**conversation_request, "scope": {"kind": "TASK_PLANNING", "task_id": "task", "attempt_id": "attempt"}}, False),
            (task_request, True),
            (attempt_request, True),
            (external_auth_request, True),
            (mismatched_external_auth_request, False),
            ({**external_auth_request, "response_schema": {"type": "object"}}, False),
            ({**external_auth_request, "choices": [{"choice_id": "x", "label": "x", "value": "x"}]}, False),
        ):
            accepted = not list(request_validator.iter_errors(candidate))
            if accepted != expected:
                fail("OpenAPI UserRequestDetail must require exactly one valid scope tuple including its ConversationTurn")
    except Exception as exc:  # noqa: BLE001
        fail(f"Async invocation/UserRequest OpenAPI comparison failed: {exc}")

    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    invocation_table = re.search(r"CREATE TABLE capability_invocations \((.*?)\n\);", sql, re.S)
    request_table = re.search(r"CREATE TABLE user_requests \((.*?)\n\);", sql, re.S)
    invocation_binding = re.search(r"CREATE TABLE capability_invocation_provider_bindings \((.*?)\n\);", sql, re.S)
    input_binding = re.search(r"CREATE TABLE provider_input_bindings \((.*?)\n\);", sql, re.S)
    automation_binding = re.search(r"CREATE TABLE automation_trigger_bindings \((.*?)\n\);", sql, re.S)
    if not invocation_table or "provider_task_ttl_ms INTEGER" not in invocation_table.group(1):
        fail("sqlite-v1.sql: CapabilityInvocation must store provider_task_ttl_ms")
    elif "scope_kind = 'TASK_PLANNING'" not in invocation_table.group(1) or "attempt_id IS NULL AND effect_id IS NULL" not in invocation_table.group(1):
        fail("sqlite-v1.sql: Conversation and planning Invocations must not carry Effects")
    if not request_table or "provider_input_key" in request_table.group(1):
        fail("sqlite-v1.sql: UserRequest must not store provider input keys")
    if not invocation_table or "provider_task_ref TEXT" in invocation_table.group(1) or "provider_cursor TEXT" in invocation_table.group(1):
        fail("sqlite-v1.sql: shared CapabilityInvocation must omit opaque provider handles/cursors")
    if not invocation_binding or "binding_ciphertext BLOB NOT NULL" not in invocation_binding.group(1):
        fail("sqlite-v1.sql: missing encrypted local CapabilityInvocation provider binding")
    if not input_binding or "provider_input_key_ciphertext BLOB NOT NULL" not in input_binding.group(1) or "provider_input_payload_ciphertext BLOB NOT NULL" not in input_binding.group(1) or "UNIQUE(invocation_id, provider_input_key_tag)" not in input_binding.group(1) or "retry_safety_proof_digest TEXT" not in input_binding.group(1):
        fail("sqlite-v1.sql: encrypted provider input bindings must deduplicate within an Invocation")
    input_identity_guard = re.search(
        r"CREATE TRIGGER provider_input_binding_identity_immutable(.*?)(?=\nCREATE TABLE|\Z)", sql, re.S
    )
    if not input_identity_guard or "OLD.provider_input_payload_ciphertext <> NEW.provider_input_payload_ciphertext" not in input_identity_guard.group(1):
        fail("sqlite-v1.sql: encrypted provider input payload and URL must remain immutable")
    for required_trigger in (
        "provider_input_binding_transition_guard",
        "provider_input_binding_response_immutable",
        "provider_input_binding_dispatch_authority",
        "provider_input_binding_dispatch_proof_guard",
    ):
        if required_trigger not in sql:
            fail(f"sqlite-v1.sql: provider input outbox is missing {required_trigger}")
    for required_trigger in (
        "user_request_status_transition_guard",
        "user_request_answer_matches_response",
        "user_request_response_insert_pending",
        "user_request_external_response_shape",
        "user_request_response_parent_eligible",
        "user_request_response_immutable_update",
        "user_request_response_immutable_delete",
    ):
        if required_trigger not in sql:
            fail(f"sqlite-v1.sql: immutable UserRequest response contract is missing {required_trigger}")
    input_authority = re.search(
        r"CREATE TRIGGER provider_input_binding_dispatch_authority(.*?)(?=\nCREATE TABLE|\Z)",
        sql,
        re.S,
    )
    if not input_authority or any(
        required not in input_authority.group(1)
        for required in (
            "JOIN agent_sessions active_session",
            "ON active_session.agent_session_id = p.agent_session_id",
            "active_session.agent_session_id <> source_session.agent_session_id",
            "active_session.scope_kind = 'ATTEMPT_EXECUTION'",
            "active_session.status = 'ACTIVE'",
            "active_session.runtime_incarnation_id = p.runtime_incarnation_id",
            "source_session.status IN ('CLOSED', 'LOST')",
            "current_planner.agent_session_id <> source_session.agent_session_id",
            "current_planner.workspace_id = t.workspace_id",
            "planner_runtime.current_incarnation_id = current_planner.runtime_incarnation_id",
        )
    ):
        fail("sqlite-v1.sql: Attempt provider-input delivery requires its current fresh active AgentSession")
    cursor_table = re.search(r"CREATE TABLE automation_cursors \((.*?)\n\);", sql, re.S)
    if not cursor_table or "provider_cursor TEXT" in cursor_table.group(1):
        fail("sqlite-v1.sql: shared AutomationCursor must omit opaque provider cursors")
    if not automation_binding or "cursor_ciphertext BLOB NOT NULL" not in automation_binding.group(1):
        fail("sqlite-v1.sql: missing encrypted local AutomationTriggerBinding")
    if not automation_binding or "cursor_digest TEXT NOT NULL" not in automation_binding.group(1):
        fail("sqlite-v1.sql: encrypted AutomationTriggerBinding requires a ciphertext digest")
    schema_enums = {}
    for name in ("ProviderTaskStatus", "ProviderContinuationBindingStatus", "ProviderInputDeliveryStatus"):
        match = re.search(rf"^{name} = ([^\n]*(?:\n  [^\n]*)*)", canonical_schemas, re.M)
        if match:
            schema_enums[name] = set(re.findall(r"[A-Z][A-Z0-9_]+", match.group(1)))
    expected_binding_states = schema_enums.get("ProviderContinuationBindingStatus", set())
    expected_input_states = schema_enums.get("ProviderInputDeliveryStatus", set())
    expected_task_states = schema_enums.get("ProviderTaskStatus", set())
    def checked_values(pattern: str, label: str) -> set[str]:
        match = re.search(pattern, sql, re.S)
        if not match:
            fail(f"sqlite-v1.sql: missing {label} CHECK constraint")
            return set()
        return set(re.findall(r"'([A-Z][A-Z0-9_]+)'", match.group(1)))
    sql_binding_states = checked_values(
        r"CREATE TABLE capability_invocation_provider_bindings \(.*?state TEXT NOT NULL CHECK \(state IN \((.*?)\)\)",
        "CapabilityInvocationProviderBinding state",
    )
    sql_cursor_binding_states = checked_values(
        r"CREATE TABLE automation_trigger_bindings \(.*?state TEXT NOT NULL CHECK \(state IN \((.*?)\)\)",
        "AutomationTriggerBinding state",
    )
    sql_input_states = checked_values(
        r"CREATE TABLE provider_input_bindings \(.*?delivery_status TEXT NOT NULL CHECK \(delivery_status IN \((.*?)\)\)",
        "ProviderInputBinding delivery status",
    )
    sql_task_states = checked_values(
        r"CREATE TABLE capability_invocations \(.*?provider_task_status TEXT CHECK \(provider_task_status IS NULL OR provider_task_status IN \((.*?)\)\)",
        "CapabilityInvocation provider task status",
    )
    for label, actual in (
        ("CapabilityInvocationProviderBinding", sql_binding_states),
        ("AutomationTriggerBinding", sql_cursor_binding_states),
    ):
        if expected_binding_states and actual != expected_binding_states:
            fail(f"sqlite-v1.sql: {label} states differ from SCHEMAS.md")
    if expected_input_states and sql_input_states != expected_input_states:
        fail("sqlite-v1.sql: ProviderInputBinding delivery states differ from SCHEMAS.md")
    if expected_task_states and sql_task_states != expected_task_states:
        fail("sqlite-v1.sql: provider task statuses differ from SCHEMAS.md")
    stale_privacy_text = (
        "raw opaque provider cursors stay in the protected aggregate state",
        "provider cursor, last digest, observation reference",
        "provider task reference and provider input key by invocation",
        "keyed in shared state only by a non-reversible local tag",
        "provider task handles/cursors are indexed only inside",
    )
    privacy_corpus = "\n".join((events_doc.lower(), automation_doc.lower(), storage_doc.lower(), invocation_doc.lower()))
    for stale in stale_privacy_text:
        if stale in privacy_corpus:
            fail(f"Provider continuation privacy docs contain stale shared-state wording: {stale}")
    if "automation_trigger_binding_update_matches_current_owner" not in sql or "automation_trigger_binding_identity_immutable" not in sql:
        fail("sqlite-v1.sql: AutomationTriggerBinding must validate its owner and immutable identity")
    if "capability_invocation_provider_binding_matches_activation" not in sql or "provider_input_binding_scope_matches_request" not in sql:
        fail("sqlite-v1.sql: Runtime-local invocation/input bindings must enforce source ownership")
    for required in (
        "answered during `PAUSE_REQUESTED` is rejected",
        "resolution is one-way from PENDING",
        "originating AgentSession to be `CLOSED` or `LOST`",
        "Task-planning continuation planner on a different Runtime is eligible only when that Runtime incarnation is current",
        "replacement Attempt, Runtime, or Runtime incarnation cannot receive an old provider input key",
        "daemon restart changes RuntimeIncarnation and makes old input/task handles reconciliation-only",
        "ambiguous provider-input retry requires an authenticated observation",
        "cancelling before provider-input dispatch atomically withdraws the outbox",
        "EXTERNAL_URL UserRequests require EXTERNAL_AUTHORIZATION",
        "credential-like MCP form fields and unknown embedded input methods fail closed",
        "external handoff requires an authenticated explicit Operator action",
    ):
        if required not in tests:
            fail(f"TESTING.md: missing provider-input lifecycle conformance case: {required}")


def check_provider_host_contract() -> None:
    """Keep LiteCowork's provider-instance view distinct from LiteSPM process ownership."""
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    fabric = (DOCS / "CAPABILITY-FABRIC.md").read_text(encoding="utf-8")
    lifecycle = (DOCS / "RUNTIME-LIFECYCLE.md").read_text(encoding="utf-8")
    services = (DOCS / "SERVICES.md").read_text(encoding="utf-8")
    tests = (DOCS / "TESTING.md").read_text(encoding="utf-8")
    storage_doc = (DOCS / "STORAGE.md").read_text(encoding="utf-8")
    events_doc = (DOCS / "EVENTS.md").read_text(encoding="utf-8")
    implementation = (DOCS / "IMPLEMENTATION.md").read_text(encoding="utf-8")
    observability = (DOCS / "OBSERVABILITY.md").read_text(encoding="utf-8")
    if "CapabilityHostInstance {" not in model or "CapabilityActivationHostBinding {" not in model or "active_activation_count: u32 # derived view value" not in model:
        fail("DATA-MODEL.md: provider host view, local Activation binding, and derived use count are required")
    if "global process reference counting" not in fabric and "global process reference count" not in lifecycle:
        fail("Capability ownership must distinguish LiteCowork use count from LiteSPM global process references")
    if "CapabilityHostSupervisor" not in services or "release_activation" not in services:
        fail("SERVICES.md: CapabilityHostSupervisor readiness/use-reference contract is missing")
    if "active_activation_count" not in tests or "never shared" not in tests:
        fail("TESTING.md: shared provider use-count and isolation conformance is missing")
    if "failover creates a new local Activation" not in tests or "omits" not in storage_doc or "not replicated Task aggregates" not in events_doc:
        fail("Provider host handles must stay Runtime-local across event replication, failover, and Workspace restore")
    if "CapabilityHost activation/binding overhead" not in implementation or "CapabilityHost activation/binding overhead" not in observability or "Freeze numeric Stage 1 targets" not in implementation:
        fail("Stage 1 must benchmark CapabilityHost activation overhead and freeze measured numeric SLOs")

    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    table_match = re.search(r"CREATE TABLE capability_host_instances \((.*?)\n\);", sql, re.S)
    activation_match = re.search(r"CREATE TABLE capability_activations \((.*?)\n\);", sql, re.S)
    binding_match = re.search(r"CREATE TABLE capability_activation_host_bindings \((.*?)\n\);", sql, re.S)
    session_match = re.search(r"CREATE TABLE agent_sessions \((.*?)\n\);", sql, re.S)
    session_binding_match = re.search(r"CREATE TABLE agent_session_host_bindings \((.*?)\n\);", sql, re.S)
    agent_host_match = re.search(r"CREATE TABLE agent_host_instances \((.*?)\n\);", sql, re.S)
    if not table_match or not activation_match or not binding_match or not session_match or not session_binding_match or not agent_host_match:
        fail("sqlite-v1.sql: CapabilityHostInstance, Activation, and Runtime-local host binding storage are required")
        return
    host_table = table_match.group(1)
    activation_table = activation_match.group(1)
    binding_table = binding_match.group(1)
    session_table = session_match.group(1)
    session_binding_table = session_binding_match.group(1)
    agent_host_table = agent_host_match.group(1)
    for field in ("runtime_incarnation_id", "capability_identity_digest", "configuration_digest", "isolation_partition_digest", "sharing_policy", "state", "health", "observed_at", "expires_at"):
        if not re.search(rf"^\s*{field}\s+", host_table, re.M):
            fail(f"sqlite-v1.sql: capability_host_instances missing {field}")
    if "active_activation_count" in host_table:
        fail("sqlite-v1.sql: active LiteCowork Activation count must be derived, not stored")
    if "host_instance_id" in activation_table or "provider_handle_ref" in activation_table:
        fail("sqlite-v1.sql: replicated capability_activations must not embed Runtime-local host handles")
    if not {"workspace_id", "scope_kind", "conversation_id", "task_id", "attempt_id", "runtime_id", "runtime_incarnation_id"} <= set(re.findall(r"^\s*(\w+)\s+", activation_table, re.M)):
        fail("sqlite-v1.sql: durable CapabilityActivation must persist its scope and origin Runtime incarnation")
    if "CHECK ((scope_kind = 'CONVERSATION'" not in activation_table or "FOREIGN KEY(runtime_id, runtime_incarnation_id) REFERENCES runtime_incarnations" not in activation_table:
        fail("sqlite-v1.sql: CapabilityActivation scope variants and matching Runtime/incarnation must be constrained")
    if "host_instance_id TEXT NOT NULL REFERENCES capability_host_instances" not in binding_table or "activation_id TEXT PRIMARY KEY REFERENCES capability_activations" not in binding_table:
        fail("sqlite-v1.sql: local host binding must join a durable Activation to its Runtime host")
    if "capability_activation_host_binding_matches_origin" not in sql:
        fail("sqlite-v1.sql: CapabilityActivationHostBinding origin identity match must be enforced")
    if "capability_activation_identity_immutable" not in sql or "capability_activation_host_binding_delete_requires_settlement" not in sql:
        fail("sqlite-v1.sql: CapabilityActivation identity and host-binding release require durable settlement guards")
    if any(field in session_table for field in ("host_instance_id", "native_session_ref")):
        fail("sqlite-v1.sql: durable AgentSession must not embed Runtime-local host/native handles")
    if "FOREIGN KEY(runtime_id, runtime_incarnation_id) REFERENCES runtime_incarnations" not in session_table:
        fail("sqlite-v1.sql: AgentSession must reference a valid Runtime incarnation")
    if "agent_session_host_binding_matches_origin" not in sql or "agent_session_identity_immutable" not in sql or "agent_session_host_binding_delete_requires_settlement" not in sql:
        fail("sqlite-v1.sql: AgentSession local host-binding identity and settlement guards are required")
    if "host_instance_id TEXT NOT NULL REFERENCES agent_host_instances" not in session_binding_table or "native_session_ref TEXT" not in session_binding_table:
        fail("sqlite-v1.sql: AgentSessionHostBinding must own the Runtime-local host and native handle")
    if "active_session_count" in agent_host_table:
        fail("sqlite-v1.sql: AgentHost session-use count must be derived, not stored")
    invocation_guard = re.search(r"CREATE TRIGGER capability_invocation_admission_matches_scope(.*?)\nEND;", sql, re.S)
    live_authority = re.search(r"CREATE VIEW live_agent_session_invocation_authority AS(.*?)CREATE TABLE capability_invocations", sql, re.S)
    dispatch_guard = re.search(r"CREATE TRIGGER capability_invocation_first_dispatch_revalidates_owner(.*?)\nEND;", sql, re.S)
    if not invocation_guard or any(check not in invocation_guard.group(1) for check in ("a.scope_kind = s.scope_kind", "a.runtime_id = s.runtime_id", "a.runtime_incarnation_id = s.runtime_incarnation_id", "g.expires_at")):
        fail("sqlite-v1.sql: Invocation admission must match Activation scope, unexpired Grant, and Runtime/incarnation to its AgentSession")
    if not live_authority or any(check not in live_authority.group(1) for check in ("ct.agent_session_id = s.agent_session_id", "ct.status = 'RUNNING'", "t.current_spec_revision = s.task_spec_revision", "t.lead_agent_binding_id = s.agent_binding_id", "p.status = 'RUNNING'", "st.current_attempt_id = p.attempt_id", "l.state = 'ACTIVE'", "julianday(l.expires_at) > julianday('now')", "pr.task_spec_revision = s.task_spec_revision")):
        fail("sqlite-v1.sql: Live Invocation authority must bind the current turn, current planning spec/lead, or running Attempt/Step/lease/plan revision")
    if not dispatch_guard or "live_agent_session_invocation_authority" not in dispatch_guard.group(1):
        fail("sqlite-v1.sql: first provider dispatch must revalidate live owner authority after Invocation admission")
    session_table_columns = set(re.findall(r"^\s*(\w+)\s+", session_table, re.M))
    if not {"conversation_turn_id", "task_spec_revision"} <= session_table_columns or "uq_active_conversation_turn_session" not in sql:
        fail("sqlite-v1.sql: AgentSession must pin its ConversationTurn or TaskSpec revision and prevent concurrent sessions for one turn")
    if "runtime_incarnation_local_observations" not in sql:
        fail("sqlite-v1.sql: OS boot identifiers must be separated into local-only RuntimeIncarnation observations")

    api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
    api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
    host_view = api["components"]["schemas"].get("CapabilityHostInstanceView", {})
    properties = host_view.get("properties", {})
    if "provider_instance_ref" in properties or "provider_handle_ref" in properties:
        fail("CapabilityHostInstanceView must keep LiteSPM/provider handles Runtime-private")
    if properties.get("active_activation_count", {}).get("minimum") != 0:
        fail("CapabilityHostInstanceView active_activation_count must be a nonnegative derived count")


def check_capability_ref_contract() -> None:
    schema_text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    if "identity_kind: PACKAGE_COMPONENT | MCP_SKILL | CORE_BUILTIN" not in schema_text:
        fail("SCHEMAS.md: CapabilityRef must define package, MCP Skill and Core-owned identities")
    if "MCP Skills require" not in schema_text or "exact advertised `SKILL.md` URI" not in schema_text:
        fail("SCHEMAS.md: MCP Skill CapabilityRef must pin origin, URI, and manifest digest")

    api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
    events = load_json(DOCS / "schemas" / "domain-event.schema.json")
    try:
        api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
        api_ref = api["components"]["schemas"]["CapabilityRef"]
        api_branches = api_ref.get("oneOf", [])
        event_ref = events["$defs"]["capability_ref"]
        event_branches = event_ref.get("oneOf", [])
        for name, branches in (("OpenAPI", api_branches), ("DomainEvent", event_branches)):
            by_kind = {
                branch.get("properties", {}).get("identity_kind", {}).get("const"): branch
                for branch in branches
            }
            package = by_kind.get("PACKAGE_COMPONENT", {})
            skill = by_kind.get("MCP_SKILL", {})
            core = by_kind.get("CORE_BUILTIN", {})
            if set(by_kind) != {"PACKAGE_COMPONENT", "MCP_SKILL", "CORE_BUILTIN"}:
                fail(f"{name}: CapabilityRef must define PACKAGE_COMPONENT, MCP_SKILL and CORE_BUILTIN variants")
            if "package_version" not in package.get("required", []):
                fail(f"{name}: PACKAGE_COMPONENT CapabilityRef must require package_version")
            if "package_version" in skill.get("required", []) or "package_version" in skill.get("properties", {}):
                fail(f"{name}: MCP_SKILL CapabilityRef must not invent package_version")
            if "component" not in skill.get("required", []):
                fail(f"{name}: MCP_SKILL CapabilityRef must require exact component URI")
            if set(core.get("required", [])) != {
                "capability_id", "identity_kind", "source", "digest", "component"
            }:
                fail(f"{name}: CORE_BUILTIN CapabilityRef must require its closed exact identity")
            core_properties = core.get("properties", {})
            expected_core = {
                "capability_id": "workspace.file.replace",
                "identity_kind": "CORE_BUILTIN",
                "source": "litecowork.core",
                "digest": "sha256:5600e4897d63fffee5edfcd3c82f0da99e58f3fa3bfad37d07a50b11b37dda99",
                "component": "workspace.file.replace",
            }
            for property_name, expected_value in expected_core.items():
                if core_properties.get(property_name, {}).get("const") != expected_value:
                    fail(f"{name}: CORE_BUILTIN CapabilityRef must pin {property_name} to the approved file operation")
            if "package_version" in core_properties:
                fail(f"{name}: CORE_BUILTIN CapabilityRef must not carry package_version")
        ref_validator = jsonschema.Draft202012Validator(event_ref, format_checker=jsonschema.FormatChecker())
        valid_package = {
            "capability_id": "cap-package",
            "identity_kind": "PACKAGE_COMPONENT",
            "source": "litespm-source-1",
            "package_version": "1.0.0",
            "digest": "sha256:" + "a" * 64,
        }
        valid_skill = {
            "capability_id": "cap-skill",
            "identity_kind": "MCP_SKILL",
            "source": "mcp-server-key-1",
            "digest": "sha256:" + "b" * 64,
            "component": "https://mcp.example/skills/report/SKILL.md",
        }
        valid_core = {
            "capability_id": "workspace.file.replace",
            "identity_kind": "CORE_BUILTIN",
            "source": "litecowork.core",
            "digest": "sha256:5600e4897d63fffee5edfcd3c82f0da99e58f3fa3bfad37d07a50b11b37dda99",
            "component": "workspace.file.replace",
        }
        for label, candidate in (
            ("PACKAGE_COMPONENT", valid_package),
            ("MCP_SKILL", valid_skill),
            ("CORE_BUILTIN", valid_core),
        ):
            if list(ref_validator.iter_errors(candidate)):
                fail(f"DomainEvent: valid {label} CapabilityRef is rejected")
        api_ref_validator = jsonschema.Draft202012Validator(api_ref, format_checker=jsonschema.FormatChecker())
        if list(api_ref_validator.iter_errors(valid_core)):
            fail("OpenAPI: valid CORE_BUILTIN CapabilityRef is rejected")
        read_ref = api["components"]["schemas"].get("ReadCapabilityRef", {})
        read_excludes_core = any(
            block.get("not", {}).get("properties", {}).get("identity_kind", {}).get("const")
            == "CORE_BUILTIN"
            for block in read_ref.get("allOf", [])
        )
        create_grant_ref = (
            api["components"]["schemas"].get("CreateCapabilityGrantRequest", {})
            .get("properties", {}).get("capability_ref", {}).get("$ref")
        )
        if not read_excludes_core or create_grant_ref != "#/components/schemas/ReadCapabilityRef":
            fail("OpenAPI: generic create_read_grant must exclude CORE_BUILTIN identities")
        invalid_refs = (
            {**valid_package, "package_version": None},
            {key: value for key, value in valid_skill.items() if key != "component"},
            {**valid_skill, "package_version": "1.0.0"},
            {**valid_skill, "component": ""},
            {**valid_core, "digest": "sha256:" + "c" * 64},
            {**valid_core, "package_version": "1.0.0"},
            {**valid_core, "component": "workspace.resource.read"},
        )
        for candidate in invalid_refs:
            if not list(ref_validator.iter_errors(candidate)):
                fail("DomainEvent: CapabilityRef accepts an invalid/mis-scoped identity")
    except Exception as exc:  # noqa: BLE001
        fail(f"CapabilityRef schema comparison failed: {exc}")

    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    match = re.search(r"CREATE TABLE capability_locks \((.*?)\n\);", sql, re.S)
    if not match:
        fail("sqlite-v1.sql: missing capability_locks table")
    else:
        table = match.group(1)
        if "identity_kind TEXT NOT NULL" not in table or "package_version TEXT," not in table:
            fail("sqlite-v1.sql: capability lock must support a missing MCP Skill package version")
        if "capability_ref_key_digest" not in table or "PRIMARY KEY(task_id, identity_kind, source, capability_id, component)" not in table:
            fail("sqlite-v1.sql: capability lock must uniquely pin normalized CapabilityRef identity")


def check_benchmark_ids() -> None:
    text = (DOCS / "BENCHMARKS.md").read_text(encoding="utf-8")
    identifiers = re.findall(r"^### (B\d{2})\b", text, re.M)
    expected = [f"B{index:02d}" for index in range(1, len(identifiers) + 1)]
    if identifiers != expected:
        fail(f"BENCHMARKS.md: IDs must be unique and sequential; found {identifiers}")


def check_replication_scope_contract() -> None:
    data_model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    if "replication_scope_root_ids: WorkspaceRootId[]" not in data_model:
        fail("DATA-MODEL.md: selected-folder replication must use stable WorkspaceRoot IDs")
    if "revision-pinned folder ResourceRefs" in data_model:
        fail("DATA-MODEL.md: folder replication scope must follow roots across new revisions")
    api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
    events = load_json(DOCS / "schemas" / "domain-event.schema.json")
    try:
        api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
        schemas = api["components"]["schemas"]
        workspace = schemas["Workspace"]
        policy = schemas["UpdateWorkspacePolicyRequest"]
        create = schemas["CreateWorkspaceRequest"]
        if "replication_scope_root_ids" not in workspace.get("properties", {}):
            fail("OpenAPI Workspace must expose selected WorkspaceRoot IDs")
        if "replication_scope_root_ids" not in policy.get("properties", {}):
            fail("OpenAPI policy update must accept WorkspaceRoot IDs")
        if "SELECTED_FOLDERS" in create.get("properties", {}).get("replication_policy", {}).get("enum", []):
            fail("OpenAPI CreateWorkspaceRequest must not select roots before they exist")
        payloads = events["$defs"]["payloads"]
        for name in ("workspace_created", "workspace_replication_policy_changed"):
            payload = payloads[name]
            if "replication_scope_root_ids" not in payload.get("required", []):
                fail(f"DomainEvent {name} must carry selected WorkspaceRoot IDs")
            items = payload.get("properties", {}).get("replication_scope_root_ids", {}).get("items", {})
            if items.get("type") != "string":
                fail(f"DomainEvent {name} root IDs must be strings, not revision-pinned ResourceRefs")
    except Exception as exc:  # noqa: BLE001
        fail(f"Replication scope schema comparison failed: {exc}")

    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    if "CREATE TABLE workspace_replication_roots" not in sql:
        fail("sqlite-v1.sql: selected WorkspaceRoots must be normalized and FK-bound")
    if "replication_scope_refs_json" in sql:
        fail("sqlite-v1.sql: stale ResourceRef-based replication scope column")
    if "FOREIGN KEY(workspace_id, workspace_root_id)" not in sql:
        fail("sqlite-v1.sql: selected root membership must enforce same-Workspace ownership")


def check_backup_contract() -> None:
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    services = (DOCS / "SERVICES.md").read_text(encoding="utf-8")
    storage = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    if "WorkspaceBackupManifest {" not in model or "backup_id: BackupId" not in model:
        fail("DATA-MODEL.md: missing canonical immutable WorkspaceBackupManifest")
    if "### BackupService" not in services or "restore_backup(RestoreWorkspaceBackupRequest)" not in services:
        fail("SERVICES.md: missing backup/restore service contract")
    table_match = re.search(
        r"CREATE TABLE workspace_backup_manifests\s*\((.*?)\n\);",
        storage,
        re.S,
    )
    if not table_match:
        fail("sqlite-v1.sql: missing workspace_backup_manifests table")
    else:
        table = table_match.group(1)
        for fragment in (
            "blob_manifest_ref_json TEXT NOT NULL",
            "database_snapshot_ref_json TEXT NOT NULL",
            "manifest_authentication TEXT NOT NULL",
            "verified_at TEXT NOT NULL",
        ):
            if fragment not in table:
                fail(f"sqlite-v1.sql: backup manifest missing required invariant: {fragment}")

    api_path = DOCS / "schemas" / "operator-api.openapi.yaml"
    try:
        api = yaml.load(api_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
        paths = api["paths"]
        required = {
            ("get", "/workspaces/{workspaceId}/backups"),
            ("post", "/workspaces/{workspaceId}/backups"),
            ("get", "/workspaces/{workspaceId}/backups/{backupId}"),
            ("post", "/recovery/backups/{backupId}/restore"),
        }
        present = {
            (method.lower(), route)
            for route, item in paths.items()
            for method in item
        }
        if not required <= present:
            fail(f"operator-api.openapi.yaml: missing backup routes: {sorted(required - present)}")
        schemas = api["components"]["schemas"]
        for name in ("WorkspaceBackupManifest", "RestoreWorkspaceBackupRequest", "RestoreReceipt"):
            if name not in schemas:
                fail(f"operator-api.openapi.yaml: missing {name} schema")
        manifest_required = set(schemas["WorkspaceBackupManifest"].get("required", []))
        if not {"database_snapshot_ref", "blob_manifest_ref", "manifest_authentication", "verified_at"} <= manifest_required:
            fail("operator-api.openapi.yaml: backup manifest omits snapshot/blob refs, authentication, or verified time")
    except Exception as exc:  # noqa: BLE001
        fail(f"Backup schema comparison failed: {exc}")


