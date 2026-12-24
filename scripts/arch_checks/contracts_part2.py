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

def check_canonical_concepts() -> None:
    """Keep the canonical concept table and the glossary from drifting apart.

    ARCHITECTURE.md and GLOSSARY.md are both authority documents. A concept defined
    twice in the canonical table, a load-bearing distinction declared by AGENTS.md but
    absent from the table, or two documents disagreeing about Runtime identity are
    normative contradictions rather than wording preferences.
    """
    architecture = (ROOT / "ARCHITECTURE.md").read_text(encoding="utf-8")
    heading = re.search(r"^## 3\. Canonical concepts and ownership\s*$", architecture, re.M)
    if not heading:
        fail("ARCHITECTURE.md: canonical concepts section is missing")
        return
    remainder = architecture[heading.end():]
    following = re.search(r"^## ", remainder, re.M)
    section = remainder[: following.start()] if following else remainder
    rows: dict[str, str] = {}
    for line in section.splitlines():
        if not line.startswith("| "):
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) != 2 or not cells[0] or cells[0] == "Concept" or set(cells[0]) <= set("-"):
            continue
        concept, meaning = cells
        if concept in rows:
            fail(f"ARCHITECTURE.md: canonical concept {concept!r} is defined more than once")
        rows[concept] = meaning
    if not rows:
        fail("ARCHITECTURE.md: canonical concepts table defines no concepts")
        return

    names = {part.strip() for concept in rows for part in concept.split("/") if part.strip()}
    required = (
        "Conversation", "Task", "TaskSpecRevision", "PlanRevision", "Step", "Attempt",
        "Agent", "AgentSession", "Runtime", "Environment", "Capability", "Effect",
        "Artifact", "Evidence", "ExecutionLease",
    )
    missing = [concept for concept in required if concept not in names]
    if missing:
        fail(f"ARCHITECTURE.md: canonical concepts omitted AGENTS.md distinction(s): {missing}")

    runtime_meaning = rows.get("Runtime", "")
    if "installation-scoped" not in runtime_meaning.lower():
        fail("ARCHITECTURE.md: Runtime must be defined as installation-scoped identity")
    if "RuntimeIncarnation" not in runtime_meaning:
        fail("ARCHITECTURE.md: Runtime must scope process-bound state to RuntimeIncarnation")
    if re.search(r"Runtime \| A running `litecoworkd` instance", architecture):
        fail("ARCHITECTURE.md: Runtime must not be redefined as a running process")

    glossary = (ROOT / "GLOSSARY.md").read_text(encoding="utf-8")
    glossary_runtime = re.search(r"\*\*Runtime\*\*:\s*\n(.*?)(?:\n_Avoid_|\n\*\*)", glossary, re.S)
    if not glossary_runtime:
        fail("GLOSSARY.md: Runtime entry is missing")
    else:
        body = glossary_runtime.group(1)
        if "installed" not in body or "RuntimeIncarnation" not in body:
            fail("GLOSSARY.md: Runtime must agree that Runtime is installed identity with incarnation-scoped process state")


def check_gateway_and_names() -> None:
    path = DOCS / "CAPABILITY-FABRIC.md"
    text = path.read_text(encoding="utf-8")
    block = re.search(r"Permanent Gateway tool names:\s*```text(.*?)```", text, re.S)
    if not block:
        fail("CAPABILITY-FABRIC.md: missing permanent Gateway tool list")
    else:
        names = [line.strip() for line in block.group(1).splitlines() if line.strip()]
        wrong = [name for name in names if not name.startswith("litecowork.")]
        if wrong:
            fail(f"Gateway tool names outside frozen litecowork.* namespace: {wrong}")
        if len(names) != len(set(names)):
            fail("Gateway tool list contains duplicates")
    excluded_dirs = {
        ".git", ".agent-worktrees", ".worktrees", ".zwork", ".superpowers", ".agents",
        "archive", "archives", "archive_code", "archives_docs", "ARCHIVE",
        "target", "node_modules", "__pycache__", ".venv", "reading",
        "repo_take", "audit", "dist", "build", "coverage", ".next",
        ".cache", "vendor", "out", ".turbo",
    }
    text_suffixes = {".md", ".json", ".yaml", ".yml", ".sql"}
    root_markdown = [path for path in ROOT.glob("*.md") if path.is_file()]
    active_files: list[Path] = []
    for folder, directories, filenames in os.walk(ROOT):
        directories[:] = [name for name in directories if name not in excluded_dirs]
        for filename in filenames:
            candidate = Path(folder) / filename
            if candidate.suffix.lower() not in text_suffixes:
                continue
            if candidate.parent == ROOT and candidate.suffix.lower() == ".md":
                continue
            active_files.append(candidate)
    docs_markdown = [path for path in active_files if path.suffix.lower() == ".md"]
    for md in [*root_markdown, *docs_markdown]:
        if "AgentCowork" in md.read_text(encoding="utf-8"):
            fail(f"{md.relative_to(ROOT)}: stale product name AgentCowork")
    scanned = [
        *root_markdown,
        *(path for path in active_files if path.suffix.lower() in {".md", ".json", ".yaml", ".yml", ".sql"}),
    ]
    stale_protocol = re.compile(r"(?<![A-Za-z0-9_])litecow\.[a-z][a-z0-9_.]*")
    for path in scanned:
        for line_number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
            match = stale_protocol.search(line)
            if match:
                fail(f"{path.relative_to(ROOT)}:{line_number}: stale protocol namespace {match.group(0)}; use litecowork.*")

    catalog_url = "https://lite-spm-nine.vercel.app/#/"
    endpoint_docs = {
        ROOT / "ARCHITECTURE.md",
        DOCS / "CAPABILITY-FABRIC.md",
    }
    for endpoint_doc in endpoint_docs:
        content = endpoint_doc.read_text(encoding="utf-8")
        if catalog_url not in content:
            fail(f"{endpoint_doc.relative_to(ROOT)}: current LiteSPM product-site reference is missing")
    capability_fabric = (DOCS / "CAPABILITY-FABRIC.md").read_text(encoding="utf-8")
    if "No machine HTTP endpoint is selected or assumed here" not in capability_fabric:
        fail("CAPABILITY-FABRIC.md: must explicitly state that no machine HTTP endpoint is selected")

    historical_source_path = "docs/adr/0002-litepsm-independent.md"
    stale_product_name = re.compile(r"(?<![A-Za-z0-9_])(?:LitePSM|litepsm)(?![A-Za-z0-9_])")
    text_suffixes = {".md", ".json", ".yaml", ".yml", ".sql", ".py", ".toml"}
    naming_files = [
        candidate for candidate in active_files
        if candidate.suffix.lower() in text_suffixes
    ]
    for candidate in naming_files:
        if candidate == Path(__file__).resolve():
            continue  # This validator must contain the retired spelling to detect it.
        content = candidate.read_text(encoding="utf-8")
        if candidate == DOCS / "SOURCE-RECONCILIATION.md":
            content = content.replace(historical_source_path, "")
        match = stale_product_name.search(content)
        if match:
            fail(f"{candidate.relative_to(ROOT)}: stale product spelling {match.group(0)}; use LiteSPM/litespm")

    current_adr = DOCS / "adr" / "0003-litespm-is-independent.md"
    if not current_adr.is_file():
        fail("docs/adr: LiteSPM independence ADR must use the canonical litespm filename")


def check_markdown_links() -> None:
    pattern = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
    excluded_dirs = {
        ".git", ".agent-worktrees", ".worktrees", ".zwork", ".superpowers", ".agents",
        "archive", "archives", "archive_code", "archives_docs", "ARCHIVE",
        "repo_take", "reading", "audit", "node_modules", "target", "__pycache__",
        ".venv", "dist", "build", "coverage", ".next", ".cache", "vendor",
        "out", ".turbo",
    }
    for folder, directories, filenames in os.walk(ROOT):
        directories[:] = [name for name in directories if name not in excluded_dirs]
        for filename in filenames:
            md = Path(folder) / filename
            if md.suffix.lower() != ".md":
                continue
            text = md.read_text(encoding="utf-8")
            fence_char = None
            fence_length = 0
            for line_number, line in enumerate(text.splitlines(), start=1):
                match = re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", line)
                if not match:
                    continue
                marker, suffix = match.groups()
                if fence_char is None:
                    fence_char = marker[0]
                    fence_length = len(marker)
                elif marker[0] == fence_char and len(marker) >= fence_length and not suffix.strip():
                    fence_char = None
                    fence_length = 0
            if fence_char is not None:
                fail(f"{md.relative_to(ROOT)}: unclosed Markdown fence")
            for raw in pattern.findall(text):
                target = raw.strip().split()[0].strip("<>")
                if not target or target.startswith(("https://", "http://", "mailto:", "#")):
                    continue
                target = unquote(target.split("#", 1)[0])
                if not target:
                    continue
                resolved = (md.parent / target).resolve()
                if not resolved.exists():
                    fail(f"{md.relative_to(ROOT)}: broken local link {raw}")


def check_runtime_routine_contract() -> None:
    """Reject known lifecycle, trigger-identity and cross-Workspace regressions."""
    automation = (DOCS / "AUTOMATION.md").read_text(encoding="utf-8")
    vectors = re.search(r"The v2 candidate vectors.*?```json\n(.*?)\n```", automation, re.S)
    if not vectors:
        fail("Automation v2 occurrence encoding lacks candidate vectors")
    else:
        for vector in json.loads(vectors.group(1)):
            encoded = b"LiteCowork/AutomationOccurrence/v2\0"
            for field in vector["fields"]:
                value = field.encode("utf-8")
                encoded += len(value).to_bytes(4, "big") + value
            if hashlib.sha256(encoded).hexdigest() != vector["occurrence_key"]:
                fail("Automation occurrence encoding vector differs from v2 contract")
    path = DOCS / "schemas" / "operator-api.openapi.yaml"
    api = yaml.load(path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
    schemas = api["components"]["schemas"]
    if "get" not in api["paths"].get("/runtime-lifecycle/stop-preview", {}):
        fail("Runtime stop must have a read-only preview route")
    stop = schemas["StopRuntimeRequest"]
    if "expected_incarnation_id" not in stop.get("required", []):
        fail("Runtime stop must require the current incarnation")
    root = {"components": api["components"]}
    def validator(name):
        return jsonschema.Draft202012Validator({**root, "$ref": "#/components/schemas/" + name})
    trigger = validator("TriggerSpec")
    valid = {"trigger_id": "t1", "placement": "SPECIFIC_RUNTIME", "runtime_id": "r1", "trigger": {"kind": "MANUAL"}}
    if list(trigger.iter_errors(valid)):
        fail("TriggerSpec rejects a valid specific-Runtime trigger")
    for candidate in ({k: v for k, v in valid.items() if k != "runtime_id"}, {**valid, "runtime_id": None}, {**valid, "placement": "HUB"}):
        if not list(trigger.iter_errors(candidate)):
            fail("TriggerSpec accepts missing or contradictory trigger placement")
    resource = validator("ResourceEventTrigger")
    base = {"kind": "RESOURCE_EVENT", "event_kinds": ["changed"], "debounce_ms": 100}
    for candidate in (base, {**base, "workspace_root_id": "root1", "resource_id": "res1"}):
        if not list(resource.iter_errors(candidate)):
            fail("ResourceEventTrigger must select exactly one root/resource")
    if list(resource.iter_errors({**base, "resource_id": "res1"})):
        fail("ResourceEventTrigger rejects a valid single resource")
    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    for table in ("routine_revisions", "automation_revisions", "automation_occurrences", "automation_cursors"):
        body = re.search(r"CREATE TABLE " + table + r" \((.*?)\n\);", sql, re.S).group(1)
        if "workspace_id TEXT NOT NULL" not in body:
            fail(f"{table}: missing Workspace integrity key")
    cursor = re.search(r"CREATE TABLE automation_cursors \((.*?)\n\);", sql, re.S).group(1)
    if "PRIMARY KEY(automation_id, trigger_id)" not in cursor:
        fail("Automation cursor identity must survive revision edits")
    if "cursor_digest TEXT NOT NULL" not in cursor or "provider_cursor" in cursor:
        fail("AutomationCursor must replicate only a required digest, never an opaque provider cursor")
    bindings = re.search(r"CREATE TABLE automation_trigger_bindings \((.*?)\n\);", sql, re.S)
    if not bindings or "cursor_ciphertext BLOB NOT NULL" not in bindings.group(1):
        fail("Runtime-local AutomationTriggerBinding must encrypt opaque provider cursors")
    cursor_db = sqlite3.connect(":memory:")
    try:
        cursor_db.executescript(sql)
        cursor_db.execute("PRAGMA foreign_keys = OFF")
        now = "2026-10-04T00:00:00Z"
        first_digest = "sha256:" + "a" * 64
        next_digest = "sha256:" + "b" * 64
        cursor_db.execute(
            "INSERT INTO automation_cursors(workspace_id,automation_id,active_automation_revision,trigger_id,trigger_host_runtime_id,host_epoch,cursor_digest,last_checked_at) VALUES(?,?,?,?,?,?,?,?)",
            ("ws", "automation", 1, "trigger", "runtime", 1, first_digest, now),
        )
        cursor_db.execute(
            "INSERT INTO automation_trigger_bindings(automation_id,trigger_id,trigger_host_runtime_id,host_epoch,cursor_ciphertext,encryption_key_version,cursor_digest,state,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("automation", "trigger", "runtime", 1, b"encrypted-cursor-1", 1, first_digest, "AVAILABLE", now),
        )
        cursor_db.execute(
            "UPDATE automation_cursors SET cursor_digest=? WHERE automation_id='automation' AND trigger_id='trigger'",
            (next_digest,),
        )
        cursor_db.execute(
            "UPDATE automation_trigger_bindings SET cursor_ciphertext=?,cursor_digest=?,version=2 WHERE automation_id='automation' AND trigger_id='trigger' AND host_epoch=1",
            (b"encrypted-cursor-2", next_digest),
        )
        try:
            cursor_db.execute(
                "UPDATE automation_trigger_bindings SET cursor_digest=? WHERE automation_id='automation' AND trigger_id='trigger' AND host_epoch=1",
                (first_digest,),
            )
            fail("sqlite-v1.sql: accepted a stale AutomationTriggerBinding cursor digest")
        except sqlite3.IntegrityError as exc:
            if "AUTOMATION_TRIGGER_BINDING_OWNER_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale automation cursor binding raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: AutomationTriggerBinding lifecycle fixture failed: {exc}")
    finally:
        cursor_db.close()
    event = load_json(DOCS / "schemas" / "domain-event.schema.json")
    payloads = event["$defs"]["payloads"]
    for name in ("automation_occurrence_created", "automation_occurrence_claimed", "automation_occurrence_settled", "automation_occurrence_status_changed"):
        required = set(payloads[name]["required"])
        if not {"routine_id", "routine_revision", "trigger_id", "trigger_host_runtime_id"} <= required:
            fail(f"{name}: missing pinned Routine/trigger provenance")
        if "version" not in required:
            fail(f"{name}: AutomationOccurrence event must record the aggregate version")

    occurrence = schemas.get("AutomationOccurrence", {})
    occurrence_properties = occurrence.get("properties", {})
    if "version" not in occurrence.get("required", []) or occurrence_properties.get("version", {}).get("minimum") != 1:
        fail("OpenAPI AutomationOccurrence must expose its positive aggregate version")
    occurrence_sql_v11 = (DOCS / "schemas" / "sqlite-v11.sql").read_text(encoding="utf-8")
    if "ADD COLUMN version INTEGER NOT NULL DEFAULT 1" not in occurrence_sql_v11 or "NEW.version <> OLD.version + 1" not in occurrence_sql_v11:
        fail("SQLite v11 must add and guard the independent AutomationOccurrence aggregate revision")
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    state_machines = (DOCS / "STATE-MACHINES.md").read_text(encoding="utf-8")
    if "AutomationOccurrence.version" not in model or "claim_epoch` is independent" not in model or "`entity_revision` equal the resulting occurrence `version`" not in state_machines:
        fail("AutomationOccurrence aggregate version and claim fencing must remain distinct across model/state-machine contracts")
    manual_run = api.get("paths", {}).get("/automations/{automationId}/run", {}).get("post", {})
    if manual_run.get("operationId") != "runAutomationNow" or not any(parameter.get("$ref", "").endswith("/IfMatch") for parameter in manual_run.get("parameters", [])):
        fail("Manual Automation run must remain an idempotent owner command guarded by expected Automation version")


def check_channel_reply_contract() -> None:
    """Keep channel replies exact-scoped and channel host ownership fenced end to end."""
    schemas_text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    channels = (DOCS / "CHANNELS.md").read_text(encoding="utf-8")
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    services = (DOCS / "SERVICES.md").read_text(encoding="utf-8")
    flows = (DOCS / "FLOWS.md").read_text(encoding="utf-8")
    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    api = yaml.load(
        (DOCS / "schemas" / "operator-api.openapi.yaml").read_text(encoding="utf-8"),
        Loader=UniqueKeyLoader,
    )
    api_schemas = api["components"]["schemas"]
    actions_match = re.search(r"^ChannelAction = ([A-Z_| ]+)$", schemas_text, re.M)
    if not actions_match:
        fail("SCHEMAS.md: missing canonical ChannelAction")
        return
    canonical_actions = set(actions_match.group(1).replace(" ", "").split("|"))
    expected_actions = {"VIEW", "STEER", "RESPOND", "APPROVE_SAFE", "APPROVE_SENSITIVE"}
    if canonical_actions != expected_actions:
        fail(f"ChannelAction mismatch: expected {sorted(expected_actions)}, got {sorted(canonical_actions)}")
    for name in ("ChannelBinding", "UpdateChannelBindingActionsRequest"):
        items = api_schemas.get(name, {}).get("properties", {}).get("allowed_actions", {}).get("items", {})
        if set(items.get("enum", [])) != canonical_actions:
            fail(f"OpenAPI {name}.allowed_actions differs from canonical ChannelAction")

    event_schema = load_json(DOCS / "schemas" / "domain-event.schema.json")
    event_payloads = event_schema.get("$defs", {}).get("payloads", {})
    channel_actions = set(
        event_payloads.get("channel_binding_changed", {})
        .get("properties", {})
        .get("allowed_actions", {})
        .get("items", {})
        .get("enum", [])
    )
    if channel_actions != canonical_actions:
        fail("domain-event channel.binding.changed allowed_actions differs from canonical ChannelAction")

    assignment_schema = api_schemas.get("ChannelHostAssignment", {})
    if not {"runtime_id", "host_epoch", "lease_expires_at", "status"} <= set(assignment_schema.get("properties", {})):
        fail("OpenAPI ChannelHostAssignment must expose current owner, epoch, lease expiry, and status")
    if "post" not in api.get("paths", {}).get("/channel-bindings/{channelBindingId}/host-assignment", {}):
        fail("OpenAPI must expose explicit ChannelHost reassignment")
    assignment_sql_match = re.search(r"CREATE TABLE channel_host_assignments \((.*?)\n\);", sql, re.S)
    lease_sql_match = re.search(r"CREATE TABLE channel_host_lease_records \((.*?)\n\);", sql, re.S)
    if not assignment_sql_match or not lease_sql_match:
        fail("sqlite-v1.sql: missing separate durable ChannelHostAssignment and renewable lease control record")
    else:
        assignment_sql = assignment_sql_match.group(1)
        lease_sql = lease_sql_match.group(1)
        if not {"channel_binding_id", "workspace_id", "runtime_id", "host_epoch", "status", "version"} <= set(re.findall(r"^\s{2}(\w+)\s+", assignment_sql, re.M)):
            fail("sqlite-v1.sql channel_host_assignments lacks canonical ownership fields")
        if "fencing_token_digest TEXT NOT NULL" not in lease_sql or "lease_expires_at TEXT NOT NULL" not in lease_sql:
            fail("sqlite-v1.sql channel_host_lease_records must store only the digest and bounded expiry")
        if "UNIQUE(channel_binding_id, workspace_id, runtime_id, host_epoch)" not in assignment_sql:
            fail("sqlite-v1.sql channel_host_assignments must scope lease records to exact owner epoch")

    target_sql_match = re.search(r"CREATE TABLE channel_reply_targets \((.*?)\n\);", sql, re.S)
    delivery_sql_match = re.search(r"CREATE TABLE notification_deliveries \((.*?)\n\);", sql, re.S)
    if not target_sql_match or "host_epoch INTEGER NOT NULL" not in target_sql_match.group(1):
        fail("sqlite-v1.sql ChannelReplyTarget must pin host_epoch")
    if not delivery_sql_match or not {"attempt_runtime_id", "attempt_host_epoch"} <= set(re.findall(r"^\s{2}(\w+)\s+", delivery_sql_match.group(1), re.M)):
        fail("sqlite-v1.sql NotificationDelivery must pin each channel attempt's Runtime/host epoch")
    if "d.attempt_runtime_id = NEW.runtime_id" not in sql or "d.attempt_host_epoch = NEW.host_epoch" not in sql:
        fail("sqlite-v1.sql reply target guard must bind acknowledged send to the same Runtime/host epoch")
    for payload_name, fields in (
        ("channel_host_assignment_changed", {"runtime_id", "host_epoch"}),
        ("channel_inbound_received", {"origin_runtime_id", "origin_host_epoch"}),
        ("channel_receipt_changed", {"claim_runtime_id", "claim_host_epoch"}),
        ("channel_outbound_settled", {"runtime_id", "host_epoch"}),
    ):
        required = set(event_payloads.get(payload_name, {}).get("required", []))
        if not fields <= required:
            fail(f"domain-event {payload_name} must preserve channel host provenance {sorted(fields)}")
    notification_payload = event_payloads.get("notification_delivery_changed", {})
    if notification_payload.get("dependentRequired", {}).get("attempt_runtime_id") != ["attempt_host_epoch"] or notification_payload.get("dependentRequired", {}).get("attempt_host_epoch") != ["attempt_runtime_id"]:
        fail("notification.delivery.changed must require paired attempt Runtime/host epoch provenance")

    status_match = re.search(r"^NotificationDeliveryStatus = ([A-Z_| ]+)$", schemas_text, re.M)
    if not status_match:
        fail("SCHEMAS.md: missing NotificationDeliveryStatus")
    else:
        expected_status = set(status_match.group(1).replace(" ", "").split("|"))
        if "AMBIGUOUS" not in expected_status:
            fail("NotificationDeliveryStatus must represent uncertain provider acceptance")
        for location, values in (
            ("OpenAPI Notification.status", set(api_schemas.get("Notification", {}).get("properties", {}).get("status", {}).get("enum", []))),
            ("SQLite notification_deliveries.status", set(re.findall(r"'([A-Z_]+)'", re.search(r"CREATE TABLE notification_deliveries \((.*?)\n\);", sql, re.S).group(1)))),
        ):
            if values != expected_status:
                fail(f"{location} differs from NotificationDeliveryStatus: missing={sorted(expected_status-values)}, extra={sorted(values-expected_status)}")

    for source, text in (("CHANNELS.md", channels), ("DATA-MODEL.md", model), ("SERVICES.md", services), ("FLOWS.md", flows)):
        if "ChannelReplyTarget" not in text:
            fail(f"{source}: missing durable exact reply correlation contract")
    for required in (
        "CREATE TABLE channel_reply_targets",
        "channel_reply_target_matches_delivery",
        "user_request_channel_response_authorized",
        "channel_reply_target_terminal",
        "response_channel_binding_id",
        "response_provider_event_id",
    ):
        if required not in sql:
            fail(f"sqlite-v1.sql: missing channel reply integrity rule {required}")
    channel_normalized = " ".join(channels.split())
    if "never answers “the latest” pending request" not in channel_normalized or "Plain text without" not in flows:
        fail("Channels/FLOWS: a plain message must never select an implicit pending UserRequest")
    if "Approval decisions" not in channel_normalized or "EXTERNAL_URL" not in channel_normalized:
        fail("CHANNELS.md: channel replies must exclude Approval and external sign-in paths")
    response_ref = api_schemas.get("UserRequestResponse", {}).get("properties", {}).get("response_channel_ref", {})
    if not response_ref.get("oneOf"):
        fail("OpenAPI UserRequestResponse must expose channel provenance as a paired object")

    validator = jsonschema.Draft202012Validator(event_schema)
    resolved = event_schema.get("$defs", {}).get("payloads", {}).get("user_request_resolved", {})
    if not {"channel_binding_id", "provider_event_id"} <= set(resolved.get("properties", {})):
        fail("user.request.resolved.v1 must expose optional channel response provenance")
    base_payload = {
        "request_id": "request-1", "from": "PENDING", "to": "ANSWERED",
        "resolved_by": {"kind": "USER", "principal_id": "owner-1"},
        "response_digest": "sha256:" + "a" * 64, "aggregate_version": 2,
    }
    envelope = {
        "event_id": "event-1", "workspace_id": "workspace-1", "entity_type": "USER_REQUEST",
        "entity_id": "request-1", "origin_runtime_id": "runtime-1", "origin_sequence": 1,
        "entity_revision": 2, "hlc_timestamp": "2026-10-05T00:00:00Z", "correlation_id": "corr-1",
        "schema_version": 1, "type": "user.request.resolved.v1", "payload": base_payload,
        "aggregate_state_ref": {"blob": {"digest": "sha256:" + "b" * 64, "size_bytes": 1,
          "media_type": "application/vnd.litecowork.aggregate+json"}, "entity_revision": 2,
          "record_schema_version": 1}, "recorded_at": "2026-10-05T00:00:00Z",
        "payload_digest": "sha256:" + "c" * 64,
    }
    if list(validator.iter_errors(envelope)):
        fail("user.request.resolved.v1: rejects a valid Operator response event")
    paired = json.loads(json.dumps(envelope))
    paired["payload"].update({"channel_binding_id": "channel-1", "provider_event_id": "event-42"})
    if list(validator.iter_errors(paired)):
        fail("user.request.resolved.v1: rejects a valid channel response event")
    unpaired = json.loads(json.dumps(envelope))
    unpaired["payload"]["channel_binding_id"] = "channel-1"
    if not list(validator.iter_errors(unpaired)):
        fail("user.request.resolved.v1: accepts incomplete channel response provenance")
    unanswered = json.loads(json.dumps(envelope))
    unanswered["payload"].pop("response_digest")
    if not list(validator.iter_errors(unanswered)):
        fail("user.request.resolved.v1: accepts ANSWERED without response_digest")
    dismissed = json.loads(json.dumps(envelope))
    dismissed["payload"]["to"] = "DISMISSED"
    dismissed["payload"].pop("response_digest")
    if list(validator.iter_errors(dismissed)):
        fail("user.request.resolved.v1: rejects a valid DISMISSED event")
    dismissed_with_answer = json.loads(json.dumps(dismissed))
    dismissed_with_answer["payload"]["response_digest"] = "sha256:" + "a" * 64
    if not list(validator.iter_errors(dismissed_with_answer)):
        fail("user.request.resolved.v1: accepts response provenance on a non-answer resolution")


def check_vnext_responsibility_contract() -> None:
    """Cross-check the new Coworker, delegation, provenance, and context contracts."""
    schemas_text = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    state_text = (DOCS / "STATE-MACHINES.md").read_text(encoding="utf-8")
    api_text = (DOCS / "API.md").read_text(encoding="utf-8")
    events_text = (DOCS / "EVENTS.md").read_text(encoding="utf-8")
    context_text = (DOCS / "CONTEXT.md").read_text(encoding="utf-8")
    services_text = (DOCS / "SERVICES.md").read_text(encoding="utf-8")
    runtime_text = (DOCS / "RUNTIME-LIFECYCLE.md").read_text(encoding="utf-8")
    responsibility_text = (DOCS / "RESPONSIBILITIES.md").read_text(encoding="utf-8")
    experience_text = (DOCS / "EXPERIENCE.md").read_text(encoding="utf-8")
    api = yaml.safe_load((DOCS / "schemas/operator-api.openapi.yaml").read_text(encoding="utf-8"))
    api_schemas = api.get("components", {}).get("schemas", {})
    paths = api.get("paths", {})
    sql = (DOCS / "schemas/sqlite-v1.sql").read_text(encoding="utf-8")
    event_schema = load_json(DOCS / "schemas/domain-event.schema.json")
    payloads = event_schema.get("$defs", {}).get("payloads", {})
    registry = set(re.findall(r"^[a-z][a-z0-9_.-]+\.v\d+$", events_text, re.M))
    blocks = re.findall(r"```(?:text)?\s*(.*?)```", schemas_text, re.S)
    schema_lines = [line for block in blocks for line in block.splitlines()]

    def doc_enum(name: str) -> set[str]:
        for i, line in enumerate(schema_lines):
            prefix = f"{name} = "
            if line.startswith(prefix):
                value = line[len(prefix):].strip()
                j = i + 1
                while j < len(schema_lines) and schema_lines[j].startswith("  ") and "|" in schema_lines[j]:
                    value += " | " + schema_lines[j].strip()
                    j += 1
                return {part.strip() for part in value.split("|") if re.fullmatch(r"[A-Z][A-Z0-9_]*", part.strip())}
        fail(f"SCHEMAS.md: missing canonical {name}")
        return set()

    def api_enum(schema: str, prop: str, items: bool = False) -> set[str]:
        value = api_schemas.get(schema, {}).get("properties", {}).get(prop, {})
        if items:
            value = value.get("items", {})
        return {item for item in value.get("enum", []) if isinstance(item, str)}

    def table(name: str) -> str:
        match = re.search(rf"CREATE TABLE {re.escape(name)} \((.*?)\n\);", sql, re.S)
        if not match:
            fail(f"sqlite-v1.sql: missing table {name}")
            return ""
        return match.group(1)

    def sql_enum(table_name: str, column: str) -> set[str]:
        body = table(table_name)
        match = re.search(rf"^\s{{2}}{re.escape(column)}\s+TEXT[^,\n]*CHECK\s*\(\s*{re.escape(column)}\s+IN\s*\(([^)]*)\)", body, re.M)
        if not match:
            fail(f"sqlite-v1.sql {table_name}.{column}: missing enum CHECK")
            return set()
        return set(re.findall(r"'([A-Z][A-Z0-9_]*)'", match.group(1)))

    def event_enum(payload: str, prop: str) -> set[str]:
        return set(payloads.get(payload, {}).get("properties", {}).get(prop, {}).get("enum", []))

    def trigger_body(name: str) -> str:
        start = sql.find(f"CREATE TRIGGER {name}")
        end = sql.find("\nEND;", start) if start >= 0 else -1
        if start < 0 or end < 0:
            fail(f"sqlite-v1.sql: missing/invalid trigger {name}")
            return ""
        return sql[start:end]

    api_surfaces = {
        "DelegationProfileStatus": [("DelegationProfile", "status"), ("DelegationProfileStatusRequest", "status")],
        "DelegationStrategy": [("CoworkerRevisionInput", "delegation_strategy")],
        "OptimizationPreference": [("DelegationProfileRevisionInput", "optimization_preference")],
        "ExecutionLatencyClass": [("DelegationProfileRevisionInput", "latency_class"), ("Suggestion", "latency_class_hint")],
        "EnvironmentSharingScope": [("EnvironmentView", "sharing_scope")],
        "CoworkerStatus": [("Coworker", "status"), ("CoworkerStatusRequest", "status")],
        "GoalStatus": [("Goal", "status"), ("GoalStatusRequest", "status")],
        "SuggestionStatus": [("Suggestion", "status")],
        "ContextDocumentStatus": [("ContextDocumentMetadata", "status"), ("ContextDocumentDeletionStatus", "status")],
        "ExecutionMethod": [("CapabilityInvocation", "execution_method"), ("Effect", "execution_method")],
        "LeadFailoverMode": [("LeadFailoverPolicy", "mode")],
        "LeadFailoverTrigger": [("LeadFailoverPolicy", "triggers", True)],
        "InteractionDefault": [("CoworkerInteractionPolicy", field) for field in (
            "read_only_work", "draft_creation", "external_mutation", "destructive_action", "financial_commitment")],
        "DemonstrationSessionStatus": [("DemonstrationSession", "status")],
        "QuotaState": [("QuotaObservation", "state")],
        "WarmTrigger": [("WarmPolicy", "triggers", True)],
    }
    for enum_name, surfaces in api_surfaces.items():
        expected = doc_enum(enum_name)
        for surface in surfaces:
            schema, prop = surface[:2]
            actual = api_enum(schema, prop, len(surface) == 3 and surface[2])
            if actual != expected:
                fail(f"OpenAPI {schema}.{prop} differs from {enum_name}: missing={sorted(expected-actual)}, extra={sorted(actual-expected)}")

    sql_surfaces = {
        "DelegationProfileStatus": ("delegation_profiles", "status"),
        "DelegationStrategy": ("coworker_revisions", "delegation_strategy"),
        "OptimizationPreference": ("delegation_profile_revisions", "optimization_preference"),
        "ExecutionLatencyClass": ("delegation_profile_revisions", "latency_class"),
        "EnvironmentSharingScope": ("environments", "sharing_scope"),
        "CoworkerStatus": ("coworkers", "status"),
        "GoalStatus": ("goals", "status"),
        "SuggestionStatus": ("suggestions", "status"),
        "DemonstrationSessionStatus": ("demonstration_sessions", "status"),
        "ExecutionMethod": ("capability_invocations", "execution_method"),
    }
    for enum_name, location in sql_surfaces.items():
        expected = doc_enum(enum_name)
        actual = sql_enum(*location)
        if actual != expected:
            fail(f"sqlite-v1.sql {location[0]}.{location[1]} differs from {enum_name}: missing={sorted(expected-actual)}, extra={sorted(actual-expected)}")
    if sql_enum("effects", "execution_method") != doc_enum("ExecutionMethod"):
        fail("sqlite-v1.sql effects.execution_method differs from ExecutionMethod")

    event_surfaces = {
        "DelegationProfileStatus": [("delegation_profile_status_changed", "from"), ("delegation_profile_status_changed", "to")],
        "CoworkerStatus": [("coworker_status_changed", "from"), ("coworker_status_changed", "to")],
        "GoalStatus": [("goal_status_changed", "from"), ("goal_status_changed", "to")],
        "ContextDocumentStatus": [("resource_context_document_status_changed", "from"), ("resource_context_document_status_changed", "to")],
        "DemonstrationSessionStatus": [("demonstration_status_changed", "from"), ("demonstration_status_changed", "to")],
        "ExecutionMethod": [("capability_invocation_created", "execution_method"), ("effect_proposed", "execution_method")],
    }
    for enum_name, surfaces in event_surfaces.items():
        expected = doc_enum(enum_name)
        for payload, prop in surfaces:
            actual = event_enum(payload, prop)
            if actual != expected:
                fail(f"domain-event {payload}.{prop} differs from {enum_name}")
    if event_enum("suggestion_resolved", "from") | event_enum("suggestion_resolved", "to") != doc_enum("SuggestionStatus"):
        fail("domain-event suggestion_resolved from/to values do not cover SuggestionStatus")

    # JSON-backed policies still need database shape/value guards.
    failover = doc_enum("LeadFailoverMode") | doc_enum("LeadFailoverTrigger")
    for guard_name in ("task_spec_lead_failover_shape_guard", "coworker_revision_policy_shape_guard"):
        guard = trigger_body(guard_name)
        for value in failover:
            if f"'{value}'" not in guard:
                fail(f"sqlite-v1.sql {guard_name} omits {value}")
        if "trigger_item.value NOT IN" not in guard or "fallback_agent_binding_ids') > 3" not in guard:
            fail(f"sqlite-v1.sql {guard_name} must reject unknown triggers and cap fallback lists")
    interaction_guard = trigger_body("coworker_revision_policy_shape_guard")
    for value in doc_enum("InteractionDefault"):
        if f"'{value}'" not in interaction_guard:
            fail(f"sqlite-v1.sql Coworker interaction policy guard omits {value}")
    warm_guard = sql[sql.find("CREATE TRIGGER delegation_profile_warm_policy_guard"):sql.find("CREATE TABLE coworkers")]
    warm_schema = api_schemas.get("WarmPolicy", {})
    if not warm_guard or warm_schema.get("additionalProperties") is not False:
        fail("WarmPolicy must have a closed API shape and a SQLite value guard")
    for value in doc_enum("WarmTrigger") | {"COLD", "TTL", "PIN_WHILE_ACTIVE", "CLOSE_ON_SETTLE", "REUSE_IF_SAFE", "TASK", "WORKSPACE", "PROVIDER_DEFAULT", "KEEP_RECENT_HINT"}:
        if f"'{value}'" not in warm_guard:
            fail(f"sqlite-v1.sql WarmPolicy guard omits {value}")
    if "max_idle_cost.amount_minor_units" not in warm_guard or "max_idle_cost.currency" not in warm_guard or "COALESCE(json_extract(NEW.warm_policy_json, '$.ttl_ms'), 0) < 0" not in warm_guard:
        fail("sqlite-v1.sql WarmPolicy guard must validate nonnegative limits and the CostLimit shape")

    binding = api_schemas.get("AgentBinding", {})
    if "lead_eligible" not in binding.get("required", []) or "lead_eligible" not in binding.get("properties", {}) or "lead_eligible INTEGER NOT NULL" not in table("agent_bindings"):
        fail("AgentBinding lead_eligible must be explicit in OpenAPI and SQLite")

    attempt = api_schemas.get("Attempt", {})
    pair = {"delegation_profile_id", "delegation_profile_revision"}
    if not pair <= set(attempt.get("required", [])) or not pair <= set(attempt.get("properties", {})):
        fail("OpenAPI Attempt must expose its nullable pinned DelegationProfile ID/revision pair")
    attempt_props = attempt.get("properties", {})
    if "parent_attempt_id" not in attempt.get("required", []) or any(
        "null" not in attempt_props.get(name, {}).get("type", [])
        for name in ("parent_attempt_id", *pair)
    ) or len(attempt.get("allOf", [])) < 4:
        fail("OpenAPI Attempt must constrain the nullable parent/profile/revision tuple")
    attempt_sql = table("attempts")
    if not pair | {"parent_attempt_id"} <= set(re.findall(r"^\s{2}(\w+)\s+", attempt_sql, re.M)) or "parent_attempt_id IS NULL AND delegation_profile_id IS NULL AND delegation_profile_revision IS NULL" not in attempt_sql:
        fail("SQLite Attempt must persist parent/profile/revision as an all-or-none tuple")
    if not {"parent_attempt_id", *pair} <= set(payloads.get("attempt_created", {}).get("required", [])):
        fail("attempt.created.v1 must carry nullable parent and pinned profile provenance")

    origin = {"origin_coworker_id", "origin_coworker_revision"}
    task_schema = api_schemas.get("Task", {})
    if not origin <= set(task_schema.get("required", [])) or not origin <= set(task_schema.get("properties", {})):
        fail("OpenAPI Task must expose nullable Coworker origin ID/revision provenance")
    task_sql = table("tasks")
    if not origin <= set(re.findall(r"^\s{2}(\w+)\s+", task_sql, re.M)) or "origin_coworker_id IS NULL AND origin_coworker_revision IS NULL" not in task_sql:
        fail("SQLite Task must persist Coworker origin as an all-or-none pair")
    if not {"task_id", "coworker_id", "coworker_revision"} <= set(payloads.get("task_coworker_origin_pinned", {}).get("required", [])):
        fail("task.coworker.origin.pinned.v1 must preserve exact Coworker revision provenance")

    automation_props = api_schemas.get("AutomationRevision", {}).get("properties", {})
    automation_sql = table("automation_revisions")
    if "coworker_ref" not in automation_props or not {"coworker_id", "coworker_revision"} <= set(re.findall(r"^\s{2}(\w+)\s+", automation_sql, re.M)):
        fail("AutomationRevision must pin Coworker ID/revision in OpenAPI and SQLite")
    if "FOREIGN KEY(coworker_id, coworker_revision, workspace_id)" not in automation_sql or "task_automation_coworker_origin_guard" not in sql:
        fail("SQLite must scope Automation Coworker provenance and check occurrence Task admission")
    if "coworker_ref" not in payloads.get("automation_revision_created", {}).get("properties", {}):
        fail("automation.revision.created.v1 must expose optional Coworker revision provenance")

    for name in ("goals", "goal_revisions", "goal_task_links", "goal_routine_links"):
        table(name)
    goal_revision_schema = api_schemas.get("GoalRevisionInput", {})
    artifact_refs_schema = goal_revision_schema.get("properties", {}).get("related_artifact_refs", {})
    artifact_refs_items = artifact_refs_schema.get("items", {})
    if artifact_refs_items.get("$ref") != "#/components/schemas/ArtifactVersionRef":
        fail("GoalRevisionInput must expose exact ArtifactVersionRef links")
    sqlite_v10 = (DOCS / "schemas" / "sqlite-v10.sql").read_text(encoding="utf-8")
    if not all(value in sqlite_v10 for value in (
        "CREATE TABLE goal_artifact_links",
        "FOREIGN KEY(goal_id, revision, workspace_id)",
        "FOREIGN KEY(artifact_id, artifact_version)",
        "goal_artifact_link_current_revision_guard",
        "a.workspace_id = NEW.workspace_id",
        "goal_artifact_link_immutable_update",
        "goal_artifact_link_immutable_delete",
    )):
        fail("sqlite-v10.sql must pin exact Goal Artifact versions, enforce Workspace/current revision, and keep historical links immutable")
    if "primary_coworker_archive_guard" not in sql:
        fail("SQLite must prevent archiving the selected primary Coworker")

    suggestion = api_schemas.get("Suggestion", {}).get("properties", {})
    if not {"proposed_by", "latency_class_hint"} <= set(suggestion) or "estimated_duration_class" in suggestion:
        fail("Suggestion must retain producer provenance and use latency_class_hint")
    if "proposed_by" not in payloads.get("suggestion_proposed", {}).get("required", []):
        fail("suggestion.proposed.v1 must preserve producer provenance")
    if "proposed_by_json" not in table("suggestions") or "uq_suggestions_open_dedupe" not in sql or "suggestion_preferences" not in sql:
        fail("SQLite Suggestion must preserve producer, open-item dedupe, and mute preference")
    if "SuggestionProducer" not in services_text or "proposed_by" not in responsibility_text:
        fail("Suggestion producer ownership/provenance must be defined")
    if re.search(r"\bContextProposal\b|\bpropose_memory\b", context_text + schemas_text + api_text + sql + events_text):
        fail("v1 must not expose the deferred ContextProposal/propose_memory contract")
    if re.search(r"CREATE TABLE (?:agent_)?quota_observations\b", sql) or "quota.observation." in events_text:
        fail("QuotaObservation is operational/transient and must not become replicated domain truth")
    if "WarmHold" not in schemas_text or re.search(r"CREATE TABLE warm_holds\b|warm\.hold\..*\.v\d+", sql + events_text):
        fail("WarmHold must remain Runtime-local operational state, not a durable aggregate/event")

    invocation = api_schemas.get("CapabilityInvocation", {}).get("properties", {})
    invocation_sql = table("capability_invocations")
    batch = api_schemas.get("ActionBatchMemberRef", {}).get("properties", {})
    if not {"action_batch_id", "ordinal", "operation_count", "batch_digest"} <= set(batch) or "action_batch" not in invocation:
        fail("ActionBatch membership must pin ID, ordinal, count, digest on each Invocation")
    if not {"action_batch_id", "action_batch_ordinal", "action_batch_operation_count", "action_batch_digest"} <= set(re.findall(r"^\s{2}(\w+)\s+", invocation_sql, re.M)):
        fail("SQLite CapabilityInvocation must persist ActionBatch membership")
    if "action_batch_complete_before_dispatch" not in sql or "action_batch_member_identity_immutable" not in sql or re.search(r"CREATE TABLE action_batches\b", sql):
        fail("ActionBatch must be complete before dispatch, immutable per member, and non-aggregate")
    if "action_batch" not in payloads.get("capability_invocation_created", {}).get("properties", {}):
        fail("capability.invocation.created.v1 must carry optional ActionBatch membership")
    if not {"execution_method"} <= set(invocation) or "execution_method" not in api_schemas.get("Effect", {}).get("properties", {}):
        fail("CapabilityInvocation and Effect must expose execution-method provenance")
    if "capability_invocation_execution_method_guard" not in sql or "effect_identity_immutable" not in sql or "effect_invocation_scope_guard" not in sql:
        fail("SQLite must keep Invocation/Effect execution-method provenance immutable and matched")

    if "post" not in paths.get("/resources/{resourceId}/revision-uploads", {}) or "get" not in paths.get("/resources/{resourceId}/revisions", {}):
        fail("Resource edits must use immutable revision uploads and expose revision ancestry")
    for guard in ("resource_revision_upload_create_version_guard", "resource_revision_upload_parent_guard", "resource_revision_upload_current_head_guard", "resource_revision_upload_version_guard"):
        if guard not in sql:
            fail(f"SQLite Resource revision uploads are missing precondition guard {guard}")
    if "SELECT RAISE(ABORT, 'RESOURCE_REVISION_PARENT_MISMATCH')" not in trigger_body("resource_revision_upload_parent_guard") or "SELECT RAISE(ABORT, 'RESOURCE_CONFLICT')" not in trigger_body("resource_revision_upload_current_head_guard"):
        fail("SQLite must distinguish malformed revision parents from stale head/version conflicts")
    routes = {
        ("/tasks/{taskId}/progress", "get"),
        ("/delegation-profiles/{delegationProfileId}/revisions", "post"),
        ("/coworkers/{coworkerId}/revisions", "post"),
        ("/goals/{goalId}/revisions", "post"),
        ("/resources/{resourceId}/context-document/status", "patch"),
        ("/resources/{resourceId}/context-document/deletion", "get"),
        ("/demonstrations/{demonstrationId}/pause", "post"),
        ("/demonstrations/{demonstrationId}/resume", "post"),
    }
    for path, method in routes:
        if method not in paths.get(path, {}):
            fail(f"OpenAPI missing required vNext route: {method.upper()} {path}")
    for route in (
        "GET /v1/tasks/{id}/progress",
        "GET    /v1/resources/{resource_id}/revisions",
        "POST   /v1/resources/{resource_id}/revision-uploads",
        "PATCH  /v1/resources/{resource_id}/context-document/status",
        "GET    /v1/resources/{resource_id}/context-document/deletion",
    ):
        if route not in api_text:
            fail(f"API.md missing required route inventory entry: {route}")

    metadata = api_schemas.get("ContextDocumentMetadata", {}).get("properties", {})
    purge_tables = set(re.findall(r"CREATE TABLE (\w+)", sql))
    if not {"purge_manifest_digest", "purge_target_count"} <= set(metadata) or not {"context_document_purge_plans", "context_document_purge_receipts"} <= purge_tables:
        fail("ContextDocument deletion must pin a sealed purge manifest and exact-target receipts")
    for guard in ("context_document_purge_plan_immutable", "context_document_purge_receipt_admission_guard", "context_document_deleted_requires_purge_ack"):
        if guard not in sql:
            fail(f"SQLite missing ContextDocument deletion guard {guard}")
    if "context_document_purge_plan_shape_guard" not in sql:
        fail("SQLite ContextDocument purge plans must reject duplicate/malformed targets")
    if (
        "resource_context_document_purge_acknowledged" not in payloads
        or "resource.context_document.purge.acknowledged.v1" not in registry
        or "resource_context_document_purge_acknowledged_v2" not in payloads
        or "resource.context_document.purge.acknowledged.v2" not in registry
    ):
        fail("ContextDocument purge v1 and v2 acknowledgement events must be typed")

    capture_props = api_schemas.get("DemonstrationCapturePolicy", {}).get("properties", {})
    if not {"max_duration_ms", "max_actions", "max_trace_bytes", "allowed_environment_class", "sensitive_region_policy"} <= set(capture_props):
        fail("DemonstrationCapturePolicy must define finite bounds and sensitive-region behavior")
    if "demonstration_capture_bounds_guard" not in sql or "capture_policy_digest" not in payloads.get("demonstration_status_changed", {}).get("required", []):
        fail("DemonstrationSession must persist capture bounds and policy provenance")
    if "DemonstrationSession" not in state_text or "PAUSED" not in state_text or "capture" not in runtime_text.lower():
        fail("Demonstration transitions and capture ownership must be documented")
    if "ContextDocumentPurgePlan" not in context_text or "SuggestionProducer" not in services_text:
        fail("Context deletion and Suggestion producer ownership must be documented")
    if "last verified activity" in experience_text.lower():
        fail("Experience must distinguish observed activity from Evidence-backed verification")
    if "### Lead changes and failover" not in experience_text or "ALLOW_LISTED" not in experience_text:
        fail("Experience must specify ASK/ALLOW_LISTED lead failover timing and visibility")
    if "What should we work on?" not in experience_text:
        fail("Experience must define the Coworker-facing primary composer")


def check_rich_presentation_contract() -> None:
    """Keep optional RichPresentation, Host Guidance, API, event, and storage aligned."""
    rich_schema = load_json(DOCS / "schemas" / "rich-presentation.schema.json")
    intent_schema = load_json(DOCS / "schemas" / "presentation-intent.schema.json")
    stream_schema = load_json(DOCS / "schemas" / "operator-stream.schema.json")
    event_schema = load_json(DOCS / "schemas" / "domain-event.schema.json")
    api = yaml.safe_load((DOCS / "schemas" / "operator-api.openapi.yaml").read_text(encoding="utf-8"))
    api_schemas = api.get("components", {}).get("schemas", {})
    paths = api.get("paths", {})
    data_model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    schema_doc = (DOCS / "SCHEMAS.md").read_text(encoding="utf-8")
    runtime_doc = (DOCS / "PRESENTATION-RUNTIME.md").read_text(encoding="utf-8")
    rich_doc = (DOCS / "RICH-RESPONSE.md").read_text(encoding="utf-8")
    host_doc = (DOCS / "HOST-GUIDANCE.md").read_text(encoding="utf-8")
    storage_doc = (DOCS / "STORAGE.md").read_text(encoding="utf-8")
    events_doc = (DOCS / "EVENTS.md").read_text(encoding="utf-8")
    api_doc = (DOCS / "API.md").read_text(encoding="utf-8")
    migration = (DOCS / "schemas" / "sqlite-v12.sql").read_text(encoding="utf-8")
    payloads = event_schema.get("$defs", {}).get("payloads", {})

    for name, schema in (("RichPresentation", rich_schema), ("PresentationIntent", intent_schema), ("OperatorStream", stream_schema)):
        try:
            jsonschema.Draft202012Validator.check_schema(schema)
        except Exception as exc:  # noqa: BLE001
            fail(f"{name}: invalid Draft 2020-12 schema: {exc}")

    rich_required = set(rich_schema.get("required", []))
    if not {"semantic_content_digest", "root_blocks", "block_provenance"} <= rich_required:
        fail("RichPresentation schema must bind semantic content and host-generated block provenance")
    block_variants = rich_schema.get("$defs", {}).get("block", {}).get("oneOf", [])
    if not block_variants or any(branch.get("additionalProperties") is not False for branch in block_variants):
        fail("RichPresentation block variants must be closed schemas")
    if any("HOST_PROJECTION" in json.dumps(branch) for branch in intent_schema.get("$defs", {}).values()):
        fail("PresentationIntent must not let an Agent submit host-trusted projection blocks")
    try:
        validator = jsonschema.Draft202012Validator(rich_schema)
        digest = "sha256:" + "a" * 64
        valid_document = {
            "schema_version": 1,
            "renderer_contract_version": 1,
            "presentation_id": "presentation-test",
            "message_id": "message-test",
            "semantic_content_digest": digest,
            "root_blocks": [{"kind": "TEXT_SLICE", "source": {"start_utf8_byte": 0, "end_utf8_byte_exclusive": 2, "slice_digest": digest}}],
            "block_provenance": [{"block_path": "/0", "origin": "SEMANTIC_MESSAGE", "resource_refs": [], "artifact_refs": [], "evidence_refs": [], "verification_refs": []}],
        }
        if list(validator.iter_errors(valid_document)):
            fail("RichPresentation schema rejects its minimum valid semantic document")
        forged = json.loads(json.dumps(valid_document))
        forged["root_blocks"][0]["html"] = "<script>alert(1)</script>"
        if not list(validator.iter_errors(forged)):
            fail("RichPresentation schema accepts executable/arbitrary HTML properties")
    except Exception as exc:  # noqa: BLE001
        fail(f"RichPresentation schema examples could not be checked: {exc}")

    for route, method in (("/conversations/{conversationId}/presentation", "get"), ("/rich-presentations/{presentationId}", "get")):
        if method not in paths.get(route, {}):
            fail(f"OpenAPI missing RichPresentation read route: {method.upper()} {route}")
    snapshot = api_schemas.get("ConversationPresentationSnapshot", {})
    active_turn = snapshot.get("properties", {}).get("active_turn", {})
    if "ConversationTurnPresentation" not in json.dumps(active_turn):
        fail("ConversationPresentationSnapshot active_turn must be a state projection, not an admission receipt")
    preference = api_schemas.get("SubmitConversationTurnRequest", {}).get("properties", {}).get("presentation_preference", {})
    if set(preference.get("enum", [])) != {"AUTO", "SIMPLE", "RICH"}:
        fail("Conversation turn creation must expose the pinned AUTO/SIMPLE/RICH presentation preference")

    if not {"conversation_turn_created_v2", "rich_presentation_published"} <= set(payloads):
        fail("domain-event schema must define v2 turn preference and RichPresentation publication")
    published = payloads.get("rich_presentation_published", {})
    if not {"semantic_content_digest", "document_digest", "document_size_bytes", "host_skill_refs"} <= set(published.get("required", [])):
        fail("rich.presentation.published.v1 must bind bounded document and host-guidance provenance")
    if "rich.presentation.published.v1" not in events_doc or "conversation.turn.created.v2" not in events_doc:
        fail("EVENTS.md must register both presentation preference and optional publication events")
    if "message-event v2" in runtime_doc.lower() or "conversation.message.added.v2" in events_doc:
        fail("RichPresentation must not evolve semantic ConversationMessage event solely for UI")

    for required in (
        "presentation_preference",
        "CREATE TABLE rich_presentations",
        "message_id TEXT NOT NULL UNIQUE",
        "rich_presentation_no_update",
        "rich_presentation_no_delete",
        "CONVERSATION_TURN_PRESENTATION_PREFERENCE_IMMUTABLE",
    ):
        if required not in migration:
            fail(f"sqlite-v12.sql is missing RichPresentation immutability/turn preference guard: {required}")
    if "migration 12" not in storage_doc.lower() or "## RichPresentation" not in data_model:
        fail("STORAGE.md and DATA-MODEL.md must describe migration 12 and the independent rich aggregate")
    if "GET  /v1/conversations/{id}/presentation" not in api_doc or "GET  /v1/rich-presentations/{presentation_id}" not in api_doc:
        fail("API.md route inventory must match the RichPresentation OpenAPI routes")
    if "GUIDANCE_ONLY" not in host_doc or "not a CapabilityRef" not in host_doc:
        fail("Host Guidance must remain explicit zero-authority context, separate from capabilities")
    if "semantic answer is committed and exposed first" not in runtime_doc:
        fail("Presentation Runtime must preserve semantic-first publication")
    delivery_plan = (DOCS / "IMPLEMENTATION-MASTER-PLAN.md").read_text(encoding="utf-8")
    if "P10 — Intelligent UI and media" not in delivery_plan:
        fail("implementation master plan must include the semantic-first Intelligent UI delivery gate")


