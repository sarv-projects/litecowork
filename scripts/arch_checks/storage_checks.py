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

def check_openapi() -> None:
    path = DOCS / "schemas" / "operator-api.openapi.yaml"
    try:
        api = yaml.load(path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
    except Exception as exc:  # noqa: BLE001
        fail(f"operator-api.openapi.yaml: invalid/duplicate-key YAML: {exc}")
        return
    check_digest_encodings(api, "operator-api.openapi.yaml")
    if openapi_spec_validator is None:
        WARNINGS.append(
            "operator-api.openapi.yaml: openapi-spec-validator package is not installed; "
            "YAML uniqueness, local refs, JSON Schema and route consistency checks still run"
        )
    else:
        try:
            openapi_spec_validator.validate(api, base_uri=path.resolve().as_uri())
        except Exception as exc:  # noqa: BLE001 - include the schema path and exact failure
            fail(f"operator-api.openapi.yaml: OpenAPI validation failed: {exc}")
    paths = api.get("paths", {})
    components = api.get("components", {})
    api_schemas = components.get("schemas", {})
    endpoint_schema = api_schemas.get("AgentEndpoint", {})
    endpoint_properties = endpoint_schema.get("properties", {})
    if any(field in endpoint_properties for field in ("endpoint_ref", "runtime_id", "observed_at", "expires_at")):
        fail("operator-api.openapi.yaml: AgentEndpoint must not expose Runtime-local locator/readiness fields")
    endpoint_observation = api_schemas.get("AgentProfileObservation", {})
    observation_required = set(endpoint_observation.get("required", []))
    if not {"endpoint_id", "runtime_id", "runtime_incarnation_id", "compatible", "readiness", "observed_at", "offer_expires_at"} <= observation_required:
        fail("operator-api.openapi.yaml: Agent profile availability must be per endpoint and Runtime incarnation")
    secret_ref_schema = api_schemas.get("SecretRef", {})
    provider_ref_description = secret_ref_schema.get("properties", {}).get("provider_ref", {}).get("description", "")
    if "non-secret" not in provider_ref_description or "SecretLease" not in provider_ref_description:
        fail("operator-api.openapi.yaml: SecretRef provider_ref must be documented as a non-secret key requiring a lease")
    for match in re.finditer(r"\$ref:\s*['\"]([^'\"]+)['\"]|\$ref:\s*([^\s,}]+)", path.read_text()):
        ref = next(group for group in match.groups() if group is not None)
        if ref.startswith("#/"):
            try:
                resolve_pointer(api, ref)
            except (KeyError, IndexError, TypeError):
                fail(f"operator-api.openapi.yaml: unresolved local ref {ref}")
        elif ref.startswith("./"):
            ref_path = (path.parent / unquote(ref.split("#", 1)[0])).resolve()
            if not ref_path.exists():
                fail(f"operator-api.openapi.yaml: unresolved file ref {ref}")
    required = {
        ("post", "/conversations/{conversationId}/turns/{turnId}/retry"),
        ("post", "/conversations/{conversationId}/turns/{turnId}/cancel"),
        ("post", "/tasks/{taskId}/pause"),
        ("post", "/tasks/{taskId}/resume"),
        ("post", "/tasks/{taskId}/cancel"),
        ("post", "/tasks/{taskId}/steps/{stepId}/recover"),
        ("get", "/tasks/{taskId}/steps/{stepId}/execution-dependencies"),
        ("get", "/runtimes/{runtimeId}/capability-hosts"),
        ("get", "/resources/uploads/{uploadId}"),
        ("patch", "/workspaces/{workspaceId}/default-agent-binding"),
        ("post", "/workspaces/{workspaceId}/instructions/revisions"),
        ("post", "/workspaces/{workspaceId}/backups"),
        ("post", "/recovery/backups/{backupId}/restore"),
    }
    present = {(method.lower(), route) for route, item in paths.items() for method in item}
    if not required <= present:
        fail(f"operator API missing lifecycle routes: {sorted(required-present)}")
    try:
        plan = components["schemas"]["ExecutionDependencyPlan"]
        plan_required = set(plan.get("required", []))
        if not {"task_id", "step_id", "task_version", "step_version", "task_spec_revision", "plan_revision", "plan_digest", "environment_candidates", "expires_at"} <= plan_required:
            fail("ExecutionDependencyPlan must bind Task/Step/spec/plan versions, candidate set, digest, and expiry")
        digest = plan.get("properties", {}).get("plan_digest", {})
        if digest.get("pattern") != SHA256_PATTERN:
            fail("ExecutionDependencyPlan.plan_digest must use canonical Sha256Digest")
        candidates = plan.get("properties", {}).get("environment_candidates", {}).get("items", {}).get("$ref")
        if candidates != "#/components/schemas/EnvironmentPlacementCandidate":
            fail("ExecutionDependencyPlan must return typed EnvironmentPlacementCandidate values")
        candidate = components["schemas"]["EnvironmentPlacementCandidate"]
        candidate_required = set(candidate.get("required", []))
        if not {"candidate_id", "runtime_id", "runtime_incarnation_id", "environment_id", "environment_version", "eligible", "blockers"} <= candidate_required:
            fail("EnvironmentPlacementCandidate must identify the exact Runtime incarnation/Environment and eligibility")
        recovery = components["schemas"]["RecoverStepRequest"]
        recovery_required = set(recovery.get("required", []))
        if not {"expected_step_version", "recovery_reason"} <= recovery_required:
            fail("RecoverStepRequest must require the Step optimistic-concurrency version")
        override = recovery.get("properties", {}).get("placement_override", {})
        override_branches = override.get("oneOf", [])
        override_object = next((branch for branch in override_branches if branch.get("type") == "object"), {})
        override_required = set(override_object.get("required", []))
        if not {"candidate_id", "plan_digest"} <= override_required:
            fail("placement_override must atomically pair candidate_id and plan_digest")
        override_digest = override_object.get("properties", {}).get("plan_digest", {})
        if override_digest.get("pattern") != SHA256_PATTERN:
            fail("placement_override.plan_digest must use canonical Sha256Digest")
        preview_response = paths["/tasks/{taskId}/steps/{stepId}/execution-dependencies"]["get"].get("responses", {}).get("200", {}).get("content", {}).get("application/json", {}).get("schema", {}).get("$ref")
        if preview_response != "#/components/schemas/ExecutionDependencyPlan":
            fail("execution-dependencies route must return ExecutionDependencyPlan")
        host_route = paths["/runtimes/{runtimeId}/capability-hosts"]["get"]
        host_response = host_route.get("responses", {}).get("200", {}).get("content", {}).get("application/json", {}).get("schema", {}).get("$ref")
        if host_response != "#/components/schemas/CapabilityHostInstancePage":
            fail("capability-hosts route must return CapabilityHostInstancePage")
        host_view = components["schemas"]["CapabilityHostInstanceView"]
        host_required = set(host_view.get("required", []))
        if not {"host_instance_id", "runtime_incarnation_id", "capability_ref", "state", "health", "active_activation_count", "observed_at", "expires_at"} <= host_required:
            fail("CapabilityHostInstanceView must expose fresh normalized state and derived LiteCowork use count")
        if "provider_instance_ref" in host_view.get("properties", {}):
            fail("CapabilityHostInstanceView must not expose Runtime-private LiteSPM references")
    except (KeyError, TypeError) as exc:
        fail(f"Operator API placement/recovery contract comparison failed: {exc}")
    if any(route.endswith("/retry") and "/tasks/" in route for route in paths):
        fail("operator API must not expose terminal Task retry")
    if not components:
        fail("operator-api.openapi.yaml: missing components")


def check_storage() -> None:
    path = DOCS / "schemas" / "sqlite-v1.sql"
    storage_sql = path.read_text(encoding="utf-8")
    for line_number, line in enumerate(storage_sql.splitlines(), start=1):
        if re.match(r"\s*(?:[A-Za-z_][A-Za-z0-9_]*digest|digest|sha256)\s+TEXT\b", line, re.I) and "CHECK" not in line:
            fail(f"sqlite-v1.sql:{line_number}: digest scalar lacks a SHA-256 shape constraint")
    verification_table = re.search(
        r"CREATE TABLE verification_runs \((.*?)\n\);", storage_sql, re.S
    )
    if not verification_table or "inputs_json TEXT NOT NULL" not in verification_table.group(1):
        fail("sqlite-v1.sql: VerificationRun must persist paired ResourceInput values")
    elif "input_refs_json" in verification_table.group(1) or "input_digests_json" in verification_table.group(1):
        fail("sqlite-v1.sql: VerificationRun must not persist parallel input ref/digest arrays")
    try:
        db = sqlite3.connect(":memory:")
        db.executescript(storage_sql)
        migrations = sorted(
            (DOCS / "schemas").glob("sqlite-v[0-9]*.sql"),
            key=lambda item: int(re.search(r"sqlite-v(\d+)\.sql$", item.name).group(1)),
        )
        migration_numbers = [
            int(re.search(r"sqlite-v(\d+)\.sql$", item.name).group(1))
            for item in migrations
        ]
        expected_numbers = list(range(1, len(migration_numbers) + 1))
        if migration_numbers != expected_numbers:
            fail(
                f"SQLite migrations are not consecutive 1..{len(migration_numbers)}: {migration_numbers}"
            )
        for migration in migrations:
            number = int(re.search(r"sqlite-v(\d+)\.sql$", migration.name).group(1))
            if number > 1:
                if number in (4, 6, 37):
                    # v4/v6/v37 rebuild tables while immutable earlier triggers still
                    # reference those names. Match the migration-runner PRAGMAs.
                    db.executescript("PRAGMA foreign_keys = OFF; PRAGMA legacy_alter_table = ON;")
                db.executescript(migration.read_text(encoding="utf-8"))
                if number in (4, 6, 37):
                    db.executescript("PRAGMA legacy_alter_table = OFF;")
        db.execute("PRAGMA foreign_keys = ON")
        problems = db.execute("PRAGMA foreign_key_check").fetchall()
        if problems:
            fail(f"sqlite-v1.sql: foreign_key_check failed: {problems}")
        tables = {
            row[0]
            for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")
        }
        storage_doc = (DOCS / "STORAGE.md").read_text(encoding="utf-8")
        inventory = re.search(r"Minimum tables:\s*```(?:text)?\s*(.*?)```", storage_doc, re.S)
        if not inventory:
            fail("STORAGE.md: missing minimum table inventory")
        else:
            required_tables = set(re.findall(r"^[a-z][a-z0-9_]+$", inventory.group(1), re.M))
            missing = required_tables - tables
            if missing:
                fail(f"SQLite schema missing STORAGE.md tables: {sorted(missing)}")
        db.close()
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: DDL failed: {exc}")

    check_storage_constraints(path)


def check_attempt_lease_contract() -> None:
    """Keep Attempt, AgentSession, Environment and lease ownership relationally aligned."""
    model = (DOCS / "DATA-MODEL.md").read_text(encoding="utf-8")
    storage = (DOCS / "STORAGE.md").read_text(encoding="utf-8")
    mesh = (DOCS / "RUNTIME-MESH.md").read_text(encoding="utf-8")
    security = (DOCS / "NETWORK-SECURITY.md").read_text(encoding="utf-8")
    recovery = (DOCS / "FAILURE-RECOVERY.md").read_text(encoding="utf-8")
    sql = (DOCS / "schemas" / "sqlite-v1.sql").read_text(encoding="utf-8")
    attempts = re.search(r"CREATE TABLE attempts \((.*?)\n\);", sql, re.S)
    sessions = re.search(r"CREATE TABLE agent_sessions \((.*?)\n\);", sql, re.S)
    leases = re.search(r"CREATE TABLE execution_leases \((.*?)\n\);", sql, re.S)
    controls = re.search(r"CREATE TABLE environment_control_leases \((.*?)\n\);", sql, re.S)
    if not all((attempts, sessions, leases, controls)):
        fail("sqlite-v1.sql: Attempt, AgentSession and both lease tables are required")
        return
    attempt_sql = attempts.group(1)
    session_sql = sessions.group(1)
    lease_sql = leases.group(1)
    control_sql = controls.group(1)
    required_attempt_constraints = (
        "FOREIGN KEY(task_id, parent_attempt_id) REFERENCES attempts(task_id, attempt_id)",
        "FOREIGN KEY(task_id, step_id) REFERENCES steps(task_id, step_id)",
        "FOREIGN KEY(task_id, attempt_id, agent_session_id, runtime_id, runtime_incarnation_id, agent_binding_id) REFERENCES agent_sessions(task_id, attempt_id, agent_session_id, runtime_id, runtime_incarnation_id, agent_binding_id)",
        "FOREIGN KEY(environment_id, runtime_id) REFERENCES environments(environment_id, runtime_id)",
        "UNIQUE(task_id, attempt_id, environment_id, runtime_id, runtime_incarnation_id)",
    )
    for constraint in required_attempt_constraints:
        if constraint not in attempt_sql:
            fail(f"sqlite-v1.sql attempts: missing ownership constraint {constraint}")
    if "UNIQUE(task_id, attempt_id, agent_session_id, runtime_id, runtime_incarnation_id, agent_binding_id)" not in session_sql:
        fail("sqlite-v1.sql agent_sessions: missing selected-AgentBinding/incarnation composite key")
    if "attempt_environment_owner_guard" not in sql or "ATTEMPT_ENVIRONMENT_SCOPE_MISMATCH" not in sql:
        fail("sqlite-v1.sql: Attempt admission must bind Environment and AgentBinding to the Task Workspace")
    if "attempt_execution_identity_immutable" not in sql:
        fail("sqlite-v1.sql: Attempt execution identity must be immutable after admission")
    for trigger in (
        "execution_lease_current_incarnation_guard",
        "execution_lease_current_incarnation_update_guard",
        "execution_lease_identity_immutable",
        "execution_lease_no_reactivation",
        "environment_control_lease_current_incarnation_guard",
        "environment_control_lease_current_incarnation_update_guard",
        "environment_control_lease_identity_immutable",
        "environment_control_lease_owner_epoch_guard",
        "environment_control_lease_no_reactivation",
    ):
        if trigger not in sql:
            fail(f"sqlite-v1.sql: missing lease integrity trigger {trigger}")
    if "FOREIGN KEY(task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id) REFERENCES attempts(task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id)" not in lease_sql:
        fail("sqlite-v1.sql execution_leases: lease must reference the exact Step/Attempt/Runtime incarnation")
    if "FOREIGN KEY(task_id, attempt_id, environment_id, runtime_id, runtime_incarnation_id) REFERENCES attempts(task_id, attempt_id, environment_id, runtime_id, runtime_incarnation_id)" not in control_sql:
        fail("sqlite-v1.sql environment_control_leases: control lease must reference the Attempt's exact Environment")
    if "fencing_token_digest TEXT NOT NULL" not in lease_sql or "fencing_token_digest TEXT NOT NULL" not in control_sql:
        fail("sqlite-v1.sql: durable execution/control leases must retain the fencing credential digest")
    if re.search(r"\bfencing_token\s+TEXT\b", sql, re.I):
        fail("sqlite-v1.sql: raw fencing credentials must never be persisted")

    event_schema = load_json(DOCS / "schemas" / "domain-event.schema.json")
    payloads = event_schema.get("$defs", {}).get("payloads", {})
    expected_event_names = (
        "attempt_created",
        "lease_acquired",
        "lease_renewed",
        "lease_released",
        "lease_expired",
        "environment_control_lease_changed",
    )
    for name in expected_event_names:
        payload = payloads.get(name, {})
        required = set(payload.get("required", []))
        if "runtime_incarnation_id" not in required:
            fail(f"domain-event {name}: Runtime incarnation must be pinned")
        if "fencing_token" in payload.get("properties", {}) or "fencing_token_digest" in payload.get("properties", {}):
            fail(f"domain-event {name}: fencing credentials/digests must not be event payload fields")
    if "raw execution/control fencing credentials are runtime-private" not in " ".join((DOCS / "EVENTS.md").read_text(encoding="utf-8").split()).lower():
        fail("EVENTS.md: raw fencing credentials must be excluded from events and state blobs")
    for document, phrase in (
        (storage, "raw FencingCredentials are process-private"),
        (security, "raw value is excluded from event"),
        (recovery, "fresh Attempt with a new AgentSession"),
        (model, "fencing_token_digest: Sha256Digest"),
        (mesh, "ExecutionLeaseGrant"),
    ):
        if phrase.lower() not in " ".join(document.split()).lower():
            fail(f"Architecture docs: missing Attempt/fencing contract phrase {phrase!r}")

    api = yaml.load(
        (DOCS / "schemas" / "operator-api.openapi.yaml").read_text(encoding="utf-8"),
        Loader=UniqueKeyLoader,
    )
    schemas = api.get("components", {}).get("schemas", {})
    attempt_api = schemas.get("Attempt", {})
    if "runtime_incarnation_id" not in attempt_api.get("required", []):
        fail("OpenAPI Attempt: runtime_incarnation_id must be required")
    control_view = schemas.get("EnvironmentControlLeaseView", {})
    control_props = control_view.get("properties", {})
    if "fencing_token" in control_props or "fencing_token_digest" in control_props:
        fail("OpenAPI EnvironmentControlLeaseView must not expose fencing credential or digest")

    # Exercise the most important composite ownership rule: a control lease cannot
    # silently bind a same-Runtime but different Environment than its Attempt.
    db = sqlite3.connect(":memory:")
    try:
        db.executescript(sql)
        db.execute("PRAGMA foreign_keys = OFF")
        now = "2026-01-01T00:00:00Z"
        db.execute(
            "INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?)",
            ("ws", "Test", "principal", "LOCAL_ONLY", "ACTIVE", now, now),
        )
        db.execute(
            "INSERT INTO runtimes(runtime_id,workspace_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,last_seen) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("rt", "ws", "{}", "1", "linux", "x64", "[]", "personal", "ONLINE", "LOGIN_BACKGROUND", "inc", now),
        )
        db.execute(
            "INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state) VALUES(?,?,?,?,?,?)",
            ("inc", "rt", now, "1", 0, "READY"),
        )
        db.execute(
            "INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES(?,?,?,?)",
            ("profile", "fixture", "Fixture", now),
        )
        for binding in ("binding", "other-binding"):
            db.execute(
                "INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,endpoint_selection_policy_json,enabled,created_at) VALUES(?,?,?,?,?,?)",
                (binding, "ws", "profile", "{}", 1, now),
            )
        db.execute(
            "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("task", "ws", 1, "READY", "binding", "NORMAL", "{}", now, now),
        )
        for environment_id, sharing_scope, owner_attempt_id in (
            ("env-attempt", "ATTEMPT_PRIVATE", "attempt"),
            ("env-other", "TASK_SHARED", None),
        ):
            db.execute(
                "INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                (environment_id, "rt", "fixture", "CONTAINER", "ATTEMPT", "ws", "task", owner_attempt_id, sharing_scope, environment_id, "READY", "HEALTHY", "ALLOW_HOST_MONITORED", "HOST_MONITORED", "{}", "{}", "{}", "EXCLUDED", "{}", now, now),
            )
        db.execute(
            "INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,failover_class,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("attempt", "task", "step", "binding", "rt", "inc", "env-attempt", "REPLAYABLE", "CREATED", now),
        )
        db.commit()
        db.execute("PRAGMA foreign_keys = ON")
        try:
            db.execute(
                "INSERT INTO environment_control_leases(control_lease_id,environment_id,task_id,attempt_id,runtime_id,runtime_incarnation_id,owner_kind,owner_ref_json,epoch,issuer_key_version,fencing_token_digest,state,acquired_at,expires_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                ("bad-control", "env-other", "task", "attempt", "rt", "inc", "AGENT", "{}", 1, 1, "sha256:" + "a" * 64, "ACTIVE", now, now),
            )
            db.commit()
            fail("sqlite-v1.sql: admitted an EnvironmentControlLease for a different Environment on the Attempt's Runtime")
        except sqlite3.IntegrityError:
            pass
        db.rollback()
        db.execute("PRAGMA foreign_keys = OFF")
        db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("wrong-session", "ws", "ATTEMPT_EXECUTION", "task", 1, "attempt", "other-binding", "endpoint", "rt", "inc", "ACTIVE", now),
        )
        db.commit()
        db.execute("PRAGMA foreign_keys = ON")
        try:
            db.execute("UPDATE attempts SET agent_session_id='wrong-session' WHERE attempt_id='attempt'")
            db.commit()
            fail("sqlite-v1.sql: admitted an Attempt AgentSession with a different AgentBinding")
        except sqlite3.IntegrityError:
            pass
        db.rollback()
    except Exception as exc:  # noqa: BLE001 - keep the architecture check diagnostic
        fail(f"sqlite-v1.sql: Attempt/lease ownership fixture failed: {exc}")
    finally:
        db.close()


def check_storage_constraints(path: Path) -> None:
    sql = path.read_text(encoding="utf-8")
    now = "2026-01-01T00:00:00Z"

    environment_table = re.search(r"CREATE TABLE environments \((.*?)\n\);", sql, re.S)
    checkpoint_table = re.search(r"CREATE TABLE environment_checkpoints \((.*?)\n\);", sql, re.S)
    environment_binding = re.search(r"CREATE TABLE environment_provider_bindings \((.*?)\n\);", sql, re.S)
    checkpoint_binding = re.search(r"CREATE TABLE environment_checkpoint_provider_bindings \((.*?)\n\);", sql, re.S)
    location_table = re.search(r"CREATE TABLE resource_locations \((.*?)\n\);", sql, re.S)
    location_binding = re.search(r"CREATE TABLE resource_location_bindings \((.*?)\n\);", sql, re.S)
    file_identity_binding = re.search(r"CREATE TABLE file_identity_bindings \((.*?)\n\);", sql, re.S)
    agent_endpoint_table = re.search(r"CREATE TABLE agent_endpoints \((.*?)\n\);", sql, re.S)
    agent_endpoint_binding = re.search(r"CREATE TABLE agent_endpoint_bindings \((.*?)\n\);", sql, re.S)
    if not all((environment_table, checkpoint_table, environment_binding, checkpoint_binding, location_table, location_binding, file_identity_binding, agent_endpoint_table, agent_endpoint_binding)):
        fail("sqlite-v1.sql: Environment, checkpoint, ResourceLocation, FileIdentity, and AgentEndpoint local-binding tables are required")
    else:
        if "locator_json" in environment_table.group(1) or "provider_ref" in checkpoint_table.group(1):
            fail("sqlite-v1.sql: durable Environment/checkpoint rows must not contain provider handles")
        if "opaque_locator_ref" in location_table.group(1) or "locator_ref_id" not in location_table.group(1):
            fail("sqlite-v1.sql: durable ResourceLocation must store only a non-secret locator key")
        if "private_locator" not in location_binding.group(1):
            fail("sqlite-v1.sql: raw ResourceLocation locators must be held in a Runtime-local binding")
        if "raw_file_id" not in file_identity_binding.group(1) or "runtime_incarnation_id" not in file_identity_binding.group(1):
            fail("sqlite-v1.sql: raw FileIdentity tuples must be Runtime/incarnation-local")
        if any(field in agent_endpoint_table.group(1) for field in ("endpoint_ref", "runtime_id", "observed_at", "expires_at")):
            fail("sqlite-v1.sql: stable AgentEndpoint identity must not store Runtime-local locators or readiness")
        if "endpoint_ref" not in agent_endpoint_binding.group(1) or "runtime_incarnation_id" not in agent_endpoint_binding.group(1):
            fail("sqlite-v1.sql: AgentEndpoint locators must be stored in a local incarnation binding")
        if not {"opaque_locator_ref", "runtime_incarnation_id"} <= set(re.findall(r"^\s*(\w+)\s+", environment_binding.group(1), re.M)):
            fail("sqlite-v1.sql: EnvironmentProviderBinding must carry a local locator and Runtime incarnation")
        if not {"provider_ref", "runtime_incarnation_id"} <= set(re.findall(r"^\s*(\w+)\s+", checkpoint_binding.group(1), re.M)):
            fail("sqlite-v1.sql: checkpoint provider handles must be incarnation-local")
        if "portable_snapshot_ref_json" not in checkpoint_table.group(1):
            fail("sqlite-v1.sql: portable checkpoint bytes need an explicit content-addressed BlobRef")
        if any(name not in sql for name in (
            "environment_provider_binding_matches_current_incarnation",
            "environment_checkpoint_binding_matches_current_incarnation",
            "resource_location_binding_matches_current_incarnation",
            "file_identity_binding_matches_current_incarnation",
            "agent_endpoint_binding_matches_current_incarnation",
            "agent_endpoint_binding_identity_immutable",
            "agent_endpoint_binding_delete_requires_drained_host",
        )):
            fail("sqlite-v1.sql: Runtime-local bindings must validate the current Runtime incarnation")

    def base_database():
        connection = sqlite3.connect(":memory:")
        connection.executescript(sql)
        connection.execute("PRAGMA foreign_keys = ON")
        connection.execute(
            "INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?)",
            ("ws", "Test", "principal", "LOCAL_ONLY", "ACTIVE", now, now),
        )
        connection.execute(
            "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,identity_digest,display_name,sensitivity,provenance_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("res", "ws", "ARTIFACT", '{"provider":"artifact-store"}', None, "Report", "PERSONAL", "{}", now, now),
        )
        connection.commit()
        return connection

    def add_revision(connection, revision_id, digest):
        connection.execute(
            "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,observed_at,created_by_json) VALUES(?,?,?,?,?)",
            (revision_id, "res", digest, now, "{}"),
        )

    def add_artifact(connection):
        connection.execute(
            "INSERT INTO artifacts(artifact_id,workspace_id,resource_id,kind,display_name,current_version,library_status,created_at) VALUES(?,?,?,?,?,?,?,?)",
            ("artifact", "ws", "res", "REPORT", "Report", 1, "TRANSIENT", now),
        )

    def add_artifact_version(connection, version, revision_id, input_refs_json="[]"):
        connection.execute(
            "INSERT INTO artifact_versions(artifact_id,resource_id,version,resource_revision_id,input_refs_json,content_kind,content_digest,storage_ref_json,content_media_type,content_size_bytes,provenance_json,verification_refs_json,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("artifact", "res", version, revision_id, input_refs_json, "MANAGED_BLOB", "sha256:" + str(version) * 64, "{}", "application/octet-stream", 1, "{}", "[]", now),
        )

    digest_checks = base_database()
    try:
        try:
            add_revision(digest_checks, "invalid-digest-revision", "f" * 64)
            fail("sqlite-v1.sql: accepted a ResourceRevision digest without canonical sha256: encoding")
        except sqlite3.IntegrityError:
            pass
        try:
            digest_checks.execute(
                "INSERT INTO resource_upload_sessions(upload_id,workspace_id,display_name,media_type,expected_size_bytes,expected_digest,chunk_size_bytes,state,expires_at,created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
                ("upload-invalid-digest", "ws", "file.bin", "application/octet-stream", 1, "f" * 64, 1024, "OPEN", now, now),
            )
            fail("sqlite-v1.sql: accepted an upload digest without canonical sha256: encoding")
        except sqlite3.IntegrityError:
            pass
    finally:
        digest_checks.close()

    environment_bindings = sqlite3.connect(":memory:")
    try:
        environment_bindings.executescript(sql)
        environment_bindings.execute("PRAGMA foreign_keys = OFF")
        environment_bindings.execute(
            "INSERT INTO runtimes(runtime_id,workspace_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,last_seen) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("runtime", "ws", "{}", "1", "linux", "x64", "[]", "personal", "ONLINE", "LOGIN_BACKGROUND", "incarnation", now),
        )
        environment_bindings.execute(
            "INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state) VALUES(?,?,?,?,?,?)",
            ("incarnation", "runtime", now, "1", 0, "READY"),
        )
        environment_bindings.execute(
            "INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES(?,?,?,?)",
            ("profile", "test-agent", "Test Agent", now),
        )
        environment_bindings.execute(
            "INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,capabilities_json) VALUES(?,?,?,?,?)",
            ("endpoint", "profile", "ACP", "LOCAL_INTERACTIVE", "{}"),
        )
        environment_bindings.execute(
            "INSERT INTO agent_endpoint_bindings(endpoint_id,runtime_id,runtime_incarnation_id,endpoint_ref,observed_at) VALUES(?,?,?,?,?)",
            ("endpoint", "runtime", "incarnation", "/usr/bin/agent-adapter", now),
        )
        environment_bindings.execute(
            "INSERT INTO agent_host_instances(host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,hosting_mode,state,ownership,started_at,last_used_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("agent-host", "runtime", "incarnation", "profile", "endpoint", "LOCAL_PER_SESSION", "READY", "LITECOWORK", now, now),
        )
        environment_bindings.execute(
            "INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,sharing_scope,name,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("environment", "runtime", "container-provider", "CONTAINER", "ATTEMPT", "ws", "task", "TASK_SHARED", "Test", "READY", "HEALTHY", "ALLOW_HOST_MONITORED", "HOST_MONITORED", "{}", "{}", "{}", "INCLUDE_CHECKPOINTS", "{}", now, now),
        )
        environment_bindings.execute(
            "INSERT INTO environment_provider_bindings(environment_id,runtime_id,runtime_incarnation_id,provider_kind,opaque_locator_ref,observed_at) VALUES(?,?,?,?,?,?)",
            ("environment", "runtime", "incarnation", "container-provider", "opaque-local-locator", now),
        )
        environment_bindings.execute(
            "INSERT INTO environment_checkpoints(checkpoint_id,environment_id,digest,portable_snapshot_ref_json,created_at) VALUES(?,?,?,?,?)",
            ("checkpoint", "environment", "sha256:" + "a" * 64, '{"digest":"sha256:' + "a" * 64 + '","size_bytes":42,"media_type":"application/octet-stream"}', now),
        )
        environment_bindings.execute(
            "INSERT INTO environment_checkpoint_provider_bindings(checkpoint_id,runtime_id,runtime_incarnation_id,provider_ref,observed_at) VALUES(?,?,?,?,?)",
            ("checkpoint", "runtime", "incarnation", "opaque-checkpoint-handle", now),
        )
        environment_bindings.execute(
            "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,sensitivity,provenance_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("resource", "ws", "FILE", "{}", "Input", "PERSONAL", "{}", now, now),
        )
        environment_bindings.execute(
            "INSERT INTO resource_locations(location_id,resource_id,runtime_id,locator_ref_id,availability,writable,observed_at) VALUES(?,?,?,?,?,?,?)",
            ("location", "resource", "runtime", "locator-key", "AVAILABLE", 0, now),
        )
        environment_bindings.execute(
            "INSERT INTO resource_location_bindings(location_id,locator_ref_id,runtime_id,runtime_incarnation_id,private_locator,observed_at) VALUES(?,?,?,?,?,?)",
            ("location", "locator-key", "runtime", "incarnation", "/private/root/file.txt", now),
        )
        environment_bindings.execute(
            "INSERT INTO file_identity_bindings(location_id,runtime_id,runtime_incarnation_id,raw_filesystem_instance_id,raw_volume_id,raw_file_id,raw_generation,platform_kind,observed_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("location", "runtime", "incarnation", "raw-filesystem", "raw-volume", "raw-file-id", "generation-1", "linux", now),
        )
        try:
            environment_bindings.execute(
                "INSERT INTO environment_provider_bindings(environment_id,runtime_id,runtime_incarnation_id,provider_kind,opaque_locator_ref,observed_at) VALUES(?,?,?,?,?,?)",
                ("environment", "runtime", "stale-incarnation", "container-provider", "stale-locator", now),
            )
            fail("sqlite-v1.sql: accepted an Environment binding from a stale Runtime incarnation")
        except sqlite3.IntegrityError as exc:
            if "ENVIRONMENT_PROVIDER_BINDING_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale Environment binding raised unexpected error: {exc}")
        try:
            environment_bindings.execute(
                "INSERT INTO environment_checkpoint_provider_bindings(checkpoint_id,runtime_id,runtime_incarnation_id,provider_ref,observed_at) VALUES(?,?,?,?,?)",
                ("checkpoint", "other-runtime", "incarnation", "foreign-checkpoint", now),
            )
            fail("sqlite-v1.sql: accepted a checkpoint handle from a Runtime other than its Environment owner")
        except sqlite3.IntegrityError as exc:
            if "ENVIRONMENT_CHECKPOINT_BINDING_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: foreign checkpoint binding raised unexpected error: {exc}")
        try:
            environment_bindings.execute(
                "INSERT INTO resource_location_bindings(location_id,locator_ref_id,runtime_id,runtime_incarnation_id,private_locator,observed_at) VALUES(?,?,?,?,?,?)",
                ("location", "locator-key", "runtime", "stale-incarnation", "/stale/path", now),
            )
            fail("sqlite-v1.sql: accepted a ResourceLocation binding from a stale Runtime incarnation")
        except sqlite3.IntegrityError as exc:
            if "RESOURCE_LOCATION_BINDING_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale ResourceLocation binding raised unexpected error: {exc}")
        try:
            environment_bindings.execute(
                "INSERT INTO file_identity_bindings(location_id,runtime_id,runtime_incarnation_id,raw_filesystem_instance_id,raw_volume_id,raw_file_id,raw_generation,platform_kind,observed_at) VALUES(?,?,?,?,?,?,?,?,?)",
                ("location", "runtime", "stale-incarnation", "raw-filesystem", "raw-volume", "raw-file-id-2", "generation-1", "linux", now),
            )
            fail("sqlite-v1.sql: accepted raw FileIdentity data from a stale Runtime incarnation")
        except sqlite3.IntegrityError as exc:
            if "FILE_IDENTITY_BINDING_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale FileIdentity binding raised unexpected error: {exc}")
        try:
            environment_bindings.execute(
                "INSERT INTO agent_endpoint_bindings(endpoint_id,runtime_id,runtime_incarnation_id,endpoint_ref,observed_at) VALUES(?,?,?,?,?)",
                ("endpoint", "runtime", "stale-incarnation", "/stale/adapter", now),
            )
            fail("sqlite-v1.sql: accepted an AgentEndpoint locator from a stale Runtime incarnation")
        except sqlite3.IntegrityError as exc:
            if "AGENT_ENDPOINT_BINDING_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale AgentEndpoint binding raised unexpected error: {exc}")
        try:
            environment_bindings.execute(
                "DELETE FROM agent_endpoint_bindings WHERE endpoint_id='endpoint' AND runtime_incarnation_id='incarnation'"
            )
            fail("sqlite-v1.sql: removed an AgentEndpoint binding while its host was still ready")
        except sqlite3.IntegrityError as exc:
            if "AGENT_ENDPOINT_HOST_NOT_DRAINED" not in str(exc):
                fail(f"sqlite-v1.sql: live AgentEndpoint binding deletion raised unexpected error: {exc}")
        environment_bindings.execute("UPDATE agent_host_instances SET state='STOPPED' WHERE host_instance_id='agent-host'")
        environment_bindings.execute(
            "DELETE FROM agent_endpoint_bindings WHERE endpoint_id='endpoint' AND runtime_incarnation_id='incarnation'"
        )
        try:
            environment_bindings.execute(
                "INSERT INTO environment_checkpoints(checkpoint_id,environment_id,digest,portable_snapshot_ref_json,created_at) VALUES(?,?,?,?,?)",
                ("bad-checkpoint", "environment", "sha256:" + "b" * 64, '{"digest":"sha256:' + "a" * 64 + '","size_bytes":42,"media_type":"application/octet-stream"}', now),
            )
            fail("sqlite-v1.sql: accepted a portable checkpoint BlobRef whose digest differs from the checkpoint digest")
        except sqlite3.IntegrityError:
            pass
        try:
            environment_bindings.execute(
                "UPDATE environment_checkpoint_provider_bindings SET provider_ref='rewritten' WHERE checkpoint_id='checkpoint'"
            )
            fail("sqlite-v1.sql: accepted mutation of a checkpoint provider handle")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_ENVIRONMENT_CHECKPOINT_BINDING" not in str(exc):
                fail(f"sqlite-v1.sql: checkpoint binding mutation raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: Environment provider binding fixture failed: {exc}")
    finally:
        environment_bindings.close()

    invalid = base_database()
    try:
        invalid.execute("BEGIN")
        add_revision(invalid, "rev-1", "sha256:" + "1" * 64)
        add_revision(invalid, "rev-2", "sha256:" + "2" * 64)
        invalid.execute("UPDATE resources SET current_revision_id=? WHERE resource_id='res'", ("rev-1",))
        add_artifact(invalid)
        try:
            add_artifact_version(invalid, 1, "rev-2")
            fail("sqlite-v1.sql: accepted an initial ArtifactVersion that disagrees with its Resource head")
        except sqlite3.IntegrityError as exc:
            if "ARTIFACT_RESOURCE_REVISION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: initial Artifact mismatch raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: initial Artifact constraint fixture failed: {exc}")
    finally:
        invalid.rollback()
        invalid.close()

    valid = base_database()
    try:
        valid.execute("BEGIN")
        add_revision(valid, "rev-1", "sha256:" + "1" * 64)
        valid.execute("UPDATE resources SET current_revision_id=? WHERE resource_id='res'", ("rev-1",))
        add_artifact(valid)
        add_artifact_version(valid, 1, "rev-1")
        valid.commit()

        valid.execute("BEGIN")
        add_revision(valid, "rev-2", "sha256:" + "2" * 64)
        valid.execute("UPDATE resources SET current_revision_id=? WHERE resource_id='res'", ("rev-2",))
        add_artifact_version(valid, 2, "rev-2")
        valid.execute("UPDATE artifacts SET current_version=2, version=2 WHERE artifact_id='artifact'")
        valid.commit()

        valid.execute("BEGIN")
        add_revision(valid, "rev-3", "sha256:" + "3" * 64)
        add_artifact_version(valid, 3, "rev-3")
        try:
            valid.execute("UPDATE artifacts SET current_version=3, version=3 WHERE artifact_id='artifact'")
            fail("sqlite-v1.sql: accepted an Artifact current-version change that disagrees with its Resource head")
        except sqlite3.IntegrityError as exc:
            if "ARTIFACT_RESOURCE_REVISION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: Artifact pointer mismatch raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: Artifact version constraint fixture failed: {exc}")
    finally:
        valid.rollback()
        valid.close()

    dependencies = base_database()
    try:
        dependencies.execute("BEGIN")
        dependencies.execute(
            "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,sensitivity,provenance_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("source", "ws", "FILE", '{"provider":"local"}', "Input", "PERSONAL", "{}", now, now),
        )
        add_revision(dependencies, "output-r1", "sha256:" + "1" * 64)
        dependencies.execute("UPDATE resources SET current_revision_id=? WHERE resource_id='res'", ("output-r1",))
        dependencies.execute(
            "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,observed_at,created_by_json) VALUES(?,?,?,?,?)",
            ("source-r1", "source", "sha256:" + "2" * 64, now, "{}"),
        )
        dependencies.execute(
            "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,observed_at,created_by_json) VALUES(?,?,?,?,?)",
            ("source-r2", "source", "sha256:" + "3" * 64, now, "{}"),
        )
        add_artifact(dependencies)
        input_refs = json.dumps([{"workspace_id": "ws", "resource_id": "source", "revision_id": "source-r1"}])
        add_artifact_version(dependencies, 1, "output-r1", input_refs)
        dependencies.execute(
            "INSERT INTO dependency_edges(dependency_edge_id,workspace_id,source_resource_id,source_revision_id,dependent_kind,dependent_ref,artifact_id,artifact_version,created_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("dep-1", "ws", "source", "source-r1", "ARTIFACT_VERSION", "artifact://ws/artifact@v1", "artifact", 1, now),
        )
        dependencies.execute(
            "INSERT INTO invalidation_records(invalidation_record_id,dependency_edge_id,observed_revision_id,reason_code,created_at) VALUES(?,?,?,?,?)",
            ("inv-1", "dep-1", "source-r2", "SOURCE_REVISION_CHANGED", now),
        )
        try:
            dependencies.execute(
                "INSERT INTO invalidation_records(invalidation_record_id,dependency_edge_id,observed_revision_id,reason_code,created_at) VALUES(?,?,?,?,?)",
                ("inv-duplicate", "dep-1", "source-r2", "SOURCE_REVISION_CHANGED", now),
            )
            fail("sqlite-v1.sql: accepted duplicate invalidation for a DependencyEdge and observed revision")
        except sqlite3.IntegrityError:
            pass
        try:
            dependencies.execute(
                "INSERT INTO invalidation_records(invalidation_record_id,dependency_edge_id,observed_revision_id,reason_code,created_at) VALUES(?,?,?,?,?)",
                ("inv-wrong-source", "dep-1", "output-r1", "SOURCE_REVISION_CHANGED", now),
            )
            fail("sqlite-v1.sql: accepted invalidation from a different logical Resource")
        except sqlite3.IntegrityError as exc:
            if "INVALID_INVALIDATION_SOURCE" not in str(exc):
                fail(f"sqlite-v1.sql: wrong-source invalidation raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: dependency/invalidation constraint fixture failed: {exc}")
    finally:
        dependencies.rollback()
        dependencies.close()

    refs = sqlite3.connect(":memory:")
    try:
        refs.executescript(sql)
        refs.execute("PRAGMA foreign_keys = OFF")
        refs.execute(
            "INSERT INTO capability_locks(task_id,identity_kind,source,capability_id,package_version,digest,component,capability_ref_key_digest,locked_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("task", "MCP_SKILL", "server", "skill-id", None, "sha256:" + "a" * 64, "https://mcp.example/skill/SKILL.md", "sha256:" + "b" * 64, now),
        )
        try:
            refs.execute(
                "INSERT INTO capability_locks(task_id,identity_kind,source,capability_id,package_version,digest,component,capability_ref_key_digest,locked_at) VALUES(?,?,?,?,?,?,?,?,?)",
                ("task", "PACKAGE_COMPONENT", "package", "package-id", None, "sha256:" + "c" * 64, "", "sha256:" + "d" * 64, now),
            )
            fail("sqlite-v1.sql: accepted package CapabilityRef without package_version")
        except sqlite3.IntegrityError:
            pass
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: CapabilityRef constraint fixture failed: {exc}")
    finally:
        refs.close()

    invocation_db = sqlite3.connect(":memory:")
    try:
        invocation_db.executescript(sql)
        invocation_db.execute("PRAGMA foreign_keys = OFF")
        invocation_db.execute(
            "INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,endpoint_selection_policy_json,enabled,created_at) VALUES(?,?,?,?,?,?)",
            ("binding", "ws", "profile", "{}", 1, now),
        )
        invocation_db.execute(
            "INSERT INTO runtimes(runtime_id,workspace_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,last_seen) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("runtime", "ws", "{}", "1", "linux", "x64", "[]", "personal", "ONLINE", "LOGIN_BACKGROUND", "incarnation", now),
        )
        invocation_db.execute(
            "INSERT INTO agent_host_instances(host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,hosting_mode,state,ownership,started_at,last_used_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("agent-host", "runtime", "incarnation", "profile", "endpoint", "LOCAL_PER_SESSION", "READY", "LITECOWORK", now, now),
        )
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,conversation_id,conversation_turn_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            ("session", "ws", "CONVERSATION", "conversation", "turn", "binding", "endpoint", "runtime", "incarnation", "ACTIVE", now),
        )
        invocation_db.execute(
            "INSERT INTO conversation_turns(turn_id,conversation_id,user_message_id,agent_session_id,status,created_at) VALUES(?,?,?,?,?,?)",
            ("turn", "conversation", "message", "session", "RUNNING", now),
        )
        try:
            invocation_db.execute(
                "INSERT INTO conversation_turns(turn_id,conversation_id,user_message_id,agent_session_id,status,created_at) VALUES(?,?,?,?,?,?)",
                ("wrong-session-turn", "conversation", "message", "session", "RUNNING", now),
            )
            fail("sqlite-v1.sql: bound one Conversation AgentSession to a different turn")
        except sqlite3.IntegrityError as exc:
            if "CONVERSATION_TURN_AGENT_SESSION_SCOPE_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: wrong-turn session binding raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO agent_session_host_bindings(agent_session_id,host_instance_id,native_session_ref,bound_at) VALUES(?,?,?,?)",
            ("session", "agent-host", "opaque-native-handle", now),
        )
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,conversation_id,conversation_turn_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            ("mismatched-session", "ws", "CONVERSATION", "conversation", "other-turn", "binding", "endpoint", "other-runtime", "other-incarnation", "ACTIVE", now),
        )
        invocation_db.execute(
            "INSERT INTO conversation_turns(turn_id,conversation_id,user_message_id,agent_session_id,status,created_at) VALUES(?,?,?,?,?,?)",
            ("other-turn", "conversation", "message", "mismatched-session", "WAITING_USER", now),
        )
        try:
            invocation_db.execute(
                "INSERT INTO agent_session_host_bindings(agent_session_id,host_instance_id,native_session_ref,bound_at) VALUES(?,?,?,?)",
                ("mismatched-session", "agent-host", "wrong-native-handle", now),
            )
            fail("sqlite-v1.sql: accepted an AgentSession host binding from another Runtime incarnation")
        except sqlite3.IntegrityError as exc:
            if "AGENT_SESSION_HOST_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: AgentSession host mismatch raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "DELETE FROM agent_session_host_bindings WHERE agent_session_id='session'"
            )
            fail("sqlite-v1.sql: released an AgentHost reference before AgentSession settlement")
        except sqlite3.IntegrityError as exc:
            if "AGENT_SESSION_HOST_STILL_ACTIVE" not in str(exc):
                fail(f"sqlite-v1.sql: active AgentSession binding release raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,conversation_id,conversation_turn_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            ("settled-session", "ws", "CONVERSATION", "conversation", "settled-turn", "binding", "endpoint", "runtime", "incarnation", "ACTIVE", now),
        )
        invocation_db.execute(
            "INSERT INTO agent_session_host_bindings(agent_session_id,host_instance_id,native_session_ref,bound_at) VALUES(?,?,?,?)",
            ("settled-session", "agent-host", "another-native-handle", now),
        )
        session_uses = invocation_db.execute(
            "SELECT COUNT(*) FROM agent_session_host_bindings b JOIN agent_sessions s USING(agent_session_id) WHERE b.host_instance_id=? AND s.status IN ('STARTING','ACTIVE','INTERRUPTING','CLOSING')",
            ("agent-host",),
        ).fetchone()[0]
        if session_uses != 2:
            fail("sqlite-v1.sql: AgentHost session-use count is not derived from live local bindings")
        invocation_db.execute("UPDATE agent_sessions SET status='CLOSED' WHERE agent_session_id='settled-session'")
        invocation_db.execute("DELETE FROM agent_session_host_bindings WHERE agent_session_id='settled-session'")
        remaining_session_uses = invocation_db.execute(
            "SELECT COUNT(*) FROM agent_session_host_bindings b JOIN agent_sessions s USING(agent_session_id) WHERE b.host_instance_id=? AND s.status IN ('STARTING','ACTIVE','INTERRUPTING','CLOSING')",
            ("agent-host",),
        ).fetchone()[0]
        if remaining_session_uses != 1:
            fail("sqlite-v1.sql: settled AgentSession did not release exactly one derived AgentHost use")
        invocation_db.execute(
            "INSERT INTO capability_grants(capability_grant_id,scope_kind,conversation_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("grant", "CONVERSATION", "conversation", "{}", '["read"]', "{}", "[]", "{}", "ACTIVE", now),
        )
        invocation_db.execute(
            "INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,conversation_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("activation", "ws", "CONVERSATION", "conversation", "{}", "runtime", "incarnation", "NATIVE_AGENT", "ACTIVE", "HEALTHY", now, now),
        )
        host_digests = ("sha256:" + "a" * 64, "sha256:" + "b" * 64, "sha256:" + "c" * 64)
        invocation_db.execute(
            "INSERT INTO capability_host_instances(host_instance_id,runtime_id,runtime_incarnation_id,capability_ref_json,capability_identity_digest,configuration_digest,isolation_partition_digest,sharing_policy,hosting_mode,provider_instance_ref,state,health,observed_at,expires_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("provider-host", "runtime", "incarnation", "{}", *host_digests, "TRUST_PARTITION_SHARED", "LOCAL_MANAGED", "opaque-provider-ref", "READY", "HEALTHY", now, "2026-01-02T00:00:00Z"),
        )
        for activation_id in ("host-activation-1", "host-activation-2"):
            invocation_db.execute(
                "INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,conversation_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                (activation_id, "ws", "CONVERSATION", "conversation", "{}", "runtime", "incarnation", "GATEWAY_PROXY", "ACTIVE", "HEALTHY", now, now),
            )
            invocation_db.execute(
                "INSERT INTO capability_activation_host_bindings(activation_id,host_instance_id,provider_handle_ref,bound_at) VALUES(?,?,?,?)",
                (activation_id, "provider-host", "opaque-activation-handle", now),
            )
        try:
            invocation_db.execute(
                "DELETE FROM capability_activation_host_bindings WHERE activation_id='host-activation-1'"
            )
            fail("sqlite-v1.sql: released a provider-host reference before Activation settlement")
        except sqlite3.IntegrityError as exc:
            if "CAPABILITY_ACTIVATION_HOST_STILL_ACTIVE" not in str(exc):
                fail(f"sqlite-v1.sql: active Activation binding release raised unexpected error: {exc}")
        active_host_uses = invocation_db.execute(
            "SELECT COUNT(*) FROM capability_activation_host_bindings b JOIN capability_activations a USING(activation_id) WHERE b.host_instance_id=? AND a.status IN ('STARTING','ACTIVE','STOPPING')",
            ("provider-host",),
        ).fetchone()[0]
        if active_host_uses != 2:
            fail("sqlite-v1.sql: shared provider host use count is not derived from live Activations")
        invocation_db.execute(
            "UPDATE capability_activations SET status='STOPPED' WHERE activation_id='host-activation-1'"
        )
        invocation_db.execute(
            "DELETE FROM capability_activation_host_bindings WHERE activation_id='host-activation-1'"
        )
        remaining_host_uses = invocation_db.execute(
            "SELECT COUNT(*) FROM capability_activation_host_bindings b JOIN capability_activations a USING(activation_id) WHERE b.host_instance_id=? AND a.status IN ('STARTING','ACTIVE','STOPPING')",
            ("provider-host",),
        ).fetchone()[0]
        if remaining_host_uses != 1:
            fail("sqlite-v1.sql: settled Activation did not release exactly one derived provider-host use")
        try:
            invocation_db.execute(
                "UPDATE capability_activation_host_bindings SET provider_handle_ref='changed' WHERE activation_id='host-activation-2'"
            )
            fail("sqlite-v1.sql: accepted mutation of a Runtime-local provider binding")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_CAPABILITY_ACTIVATION_HOST_BINDING" not in str(exc):
                fail(f"sqlite-v1.sql: provider binding mutation raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "UPDATE capability_activations SET runtime_id='other-runtime' WHERE activation_id='host-activation-2'"
            )
            fail("sqlite-v1.sql: changed a durable Activation's origin Runtime while locally bound")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_CAPABILITY_ACTIVATION_IDENTITY" not in str(exc):
                fail(f"sqlite-v1.sql: bound Activation identity mutation raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "UPDATE capability_host_instances SET capability_identity_digest=? WHERE host_instance_id='provider-host'",
                ("sha256:" + "d" * 64,),
            )
            fail("sqlite-v1.sql: accepted mutation of immutable provider-host identity")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_CAPABILITY_HOST_IDENTITY" not in str(exc):
                fail(f"sqlite-v1.sql: provider-host identity mutation raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,conversation_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                ("bad-host-activation", "ws", "CONVERSATION", "conversation", "{}", "other-runtime", "incarnation", "GATEWAY_PROXY", "ACTIVE", "HEALTHY", now, now),
            )
            invocation_db.execute(
                "INSERT INTO capability_activation_host_bindings(activation_id,host_instance_id,bound_at) VALUES(?,?,?)",
                ("bad-host-activation", "provider-host", now),
            )
            fail("sqlite-v1.sql: accepted a local host binding from another Runtime")
        except sqlite3.IntegrityError as exc:
            if "CAPABILITY_ACTIVATION_HOST_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: provider-host mismatch raised unexpected error: {exc}")
        invocation_values = (
            "invocation", "ws", "CONVERSATION", "conversation", None, None, "session", "activation", "{}", "read",
            "sha256:" + "a" * 64, "grant", "CREATED", now, now,
        )
        invocation_db.execute(
            "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,capability_grant_id,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            invocation_values,
        )
        operation_values = list(invocation_values)
        operation_values[0] = "unauthorized-operation-invocation"
        operation_values[9] = "write"
        try:
            invocation_db.execute(
                "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,capability_grant_id,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                operation_values,
            )
            fail("sqlite-v1.sql: admitted an Invocation operation absent from its grant")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: ungranted Invocation operation raised unexpected error: {exc}")
        invocation_db.execute("UPDATE capability_grants SET expires_at='2000-01-01T00:00:00Z' WHERE capability_grant_id='grant'")
        expired_grant_values = list(invocation_values)
        expired_grant_values[0] = "expired-grant-invocation"
        try:
            invocation_db.execute(
                "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,capability_grant_id,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                expired_grant_values,
            )
            fail("sqlite-v1.sql: admitted an Invocation under an expired CapabilityGrant")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: expired Grant Invocation raised unexpected error: {exc}")
        invocation_db.execute("UPDATE capability_grants SET expires_at=NULL WHERE capability_grant_id='grant'")
        invocation_db.execute("UPDATE conversation_turns SET status='WAITING_USER' WHERE turn_id='turn'")
        try:
            invocation_db.execute("UPDATE capability_invocations SET status='DISPATCHED' WHERE invocation_id='invocation'")
            fail("sqlite-v1.sql: dispatched an Invocation after its ConversationTurn stopped running")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_OWNER_NOT_LIVE_AT_DISPATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale-owner dispatch raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,task_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("wrong-scope-activation", "ws", "TASK_PLANNING", "task", "{}", "runtime", "incarnation", "GATEWAY_PROXY", "ACTIVE", "HEALTHY", now, now),
        )
        mismatched_invocation = list(invocation_values)
        mismatched_invocation[0] = "wrong-scope-invocation"
        mismatched_invocation[7] = "wrong-scope-activation"
        try:
            invocation_db.execute(
                "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,capability_grant_id,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                mismatched_invocation,
            )
            fail("sqlite-v1.sql: admitted an Invocation whose Activation scope disagrees with the AgentSession")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: Activation scope mismatch raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,capability_grant_id,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                ("bad-invocation", "ws", "CONVERSATION", "other-conversation", None, None, "session", "activation", "{}", "read", "sha256:" + "b" * 64, "grant", "CREATED", now, now),
            )
            fail("sqlite-v1.sql: admitted a CapabilityInvocation whose scope differs from its AgentSession")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: invocation scope mismatch raised unexpected error: {exc}")

        invocation_db.execute(
            "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            ("planning-task", "ws", 1, "RUNNING", "binding", "NORMAL", "{}", now, now),
        )
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            ("planning-session", "ws", "TASK_PLANNING", "planning-task", 1, "binding", "endpoint", "runtime", "incarnation", "ACTIVE", now),
        )
        try:
            invocation_db.execute("UPDATE agent_sessions SET task_spec_revision=2 WHERE agent_session_id='planning-session'")
            fail("sqlite-v1.sql: mutated an AgentSession's pinned TaskSpecRevision")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_AGENT_SESSION_IDENTITY" not in str(exc):
                fail(f"sqlite-v1.sql: AgentSession context mutation raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO capability_grants(capability_grant_id,scope_kind,task_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("planning-grant", "TASK_PLANNING", "planning-task", "{}", '["read"]', "{}", "[]", "{}", "ACTIVE", now),
        )
        invocation_db.execute(
            "INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,task_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("planning-activation", "ws", "TASK_PLANNING", "planning-task", "{}", "runtime", "incarnation", "GATEWAY_PROXY", "ACTIVE", "HEALTHY", now, now),
        )
        planning_invocation_values = (
            "planning-invocation", "ws", "TASK_PLANNING", None, "planning-task", None,
            "planning-session", "planning-activation", "{}", "read", "sha256:" + "a" * 64,
            "planning-grant", "CREATED", now, now,
        )
        invocation_insert = "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,capability_grant_id,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)"
        invocation_db.execute(invocation_insert, planning_invocation_values)
        invocation_db.execute("UPDATE tasks SET current_spec_revision=2 WHERE task_id='planning-task'")
        stale_planning_values = list(planning_invocation_values)
        stale_planning_values[0] = "stale-planning-invocation"
        try:
            invocation_db.execute(invocation_insert, stale_planning_values)
            fail("sqlite-v1.sql: admitted a planning Invocation from a stale TaskSpecRevision")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale planning Invocation raised unexpected error: {exc}")
        invocation_db.execute("UPDATE tasks SET current_spec_revision=1,status='PAUSE_REQUESTED' WHERE task_id='planning-task'")
        invocation_db.execute(
            "INSERT INTO user_requests(request_id,workspace_id,task_id,agent_session_id,kind,prompt,status,created_at) VALUES(?,?,?,?,?,?,?,?)",
            ("task-pause-request", "ws", "planning-task", "planning-session", "QUESTION", "Confirm", "PENDING", now),
        )
        paused_response_digest = "sha256:" + "7" * 64
        try:
            invocation_db.execute(
                "INSERT INTO user_request_responses(response_id,request_id,response_json,response_digest,responded_by_json,responded_at) VALUES(?,?,?,?,?,?)",
                ("early-task-response", "task-pause-request", '{"answer":"yes"}', paused_response_digest, '{"kind":"workspace_user"}', now),
            )
            fail("sqlite-v1.sql: accepted a Task-scoped response during PAUSE_REQUESTED")
        except sqlite3.IntegrityError as exc:
            if "USER_REQUEST_PARENT_NOT_RESPONDABLE" not in str(exc):
                fail(f"sqlite-v1.sql: PAUSE_REQUESTED response raised unexpected error: {exc}")
        invocation_db.execute("UPDATE tasks SET status='PAUSED' WHERE task_id='planning-task'")
        invocation_db.execute(
            "INSERT INTO user_request_responses(response_id,request_id,response_json,response_digest,responded_by_json,responded_at) VALUES(?,?,?,?,?,?)",
            ("paused-task-response", "task-pause-request", '{"answer":"yes"}', paused_response_digest, '{"kind":"workspace_user"}', now),
        )
        invocation_db.execute(
            "UPDATE user_requests SET status='ANSWERED',resolved_at=?,resolved_by_json=?,response_digest=? WHERE request_id='task-pause-request'",
            (now, '{"kind":"workspace_user"}', paused_response_digest),
        )
        paused_planning_values = list(planning_invocation_values)
        paused_planning_values[0] = "paused-planning-invocation"
        try:
            invocation_db.execute(invocation_insert, paused_planning_values)
            fail("sqlite-v1.sql: admitted a planning Invocation after Task pause was requested")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: paused planning Invocation raised unexpected error: {exc}")
        invocation_db.execute("UPDATE tasks SET status='RUNNING',lead_agent_binding_id='other-binding' WHERE task_id='planning-task'")
        wrong_lead_values = list(planning_invocation_values)
        wrong_lead_values[0] = "wrong-lead-planning-invocation"
        try:
            invocation_db.execute(invocation_insert, wrong_lead_values)
            fail("sqlite-v1.sql: admitted a planning Invocation after lead AgentBinding changed")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: stale lead planning Invocation raised unexpected error: {exc}")

        invocation_db.execute(
            "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("execution-task", "ws", 1, 1, "RUNNING", "binding", "NORMAL", "{}", now, now),
        )
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-plan-session", "ws", "TASK_PLANNING", "execution-task", 1, "binding", "endpoint", "runtime", "incarnation", "CLOSED", now),
        )
        invocation_db.execute(
            "INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,steps_json,created_at) VALUES(?,?,?,?,?,?)",
            ("execution-task", 1, 1, "execution-plan-session", "{}", now),
        )
        try:
            invocation_db.execute(
                "INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,steps_json,created_at) VALUES(?,?,?,?,?,?)",
                ("execution-task", 2, 2, "execution-plan-session", "{}", now),
            )
            fail("sqlite-v1.sql: accepted a PlanRevision whose AgentSession was pinned to another TaskSpecRevision")
        except sqlite3.IntegrityError as exc:
            if "PLAN_REVISION_SESSION_CONTEXT_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: mismatched PlanRevision context raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO steps(step_id,task_id,plan_revision,title,objective,status,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?)",
            ("execution-step", "execution-task", 1, "Execute", "Execute", "READY", now, now),
        )
        invocation_db.execute(
            "INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-environment", "runtime", "fixture", "CONTAINER", "ATTEMPT", "ws", "execution-task", "execution-attempt", "ATTEMPT_PRIVATE", "Execution", "READY", "HEALTHY", "ALLOW_HOST_MONITORED", "HOST_MONITORED", "{}", "{}", "{}", "EXCLUDED", "{}", now, now),
        )
        invocation_db.execute(
            "INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,execution_lease_id,failover_class,status,started_at,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-attempt", "execution-task", "execution-step", "binding", "runtime", "incarnation", "execution-environment", "execution-lease", "REPLAYABLE", "RUNNING", now, now),
        )
        invocation_db.execute(
            "UPDATE steps SET current_attempt_id='execution-attempt',status='RUNNING' WHERE step_id='execution-step'"
        )
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-session", "ws", "ATTEMPT_EXECUTION", "execution-task", 1, "execution-attempt", "binding", "endpoint", "runtime", "incarnation", "ACTIVE", now),
        )
        invocation_db.execute(
            "UPDATE attempts SET agent_session_id='execution-session' WHERE attempt_id='execution-attempt'"
        )
        invocation_db.execute(
            "INSERT INTO execution_leases(lease_id,task_id,step_id,attempt_id,runtime_id,runtime_incarnation_id,epoch,issuer_key_version,fencing_token_digest,state,acquired_at,renew_by,expires_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-lease", "execution-task", "execution-step", "execution-attempt", "runtime", "incarnation", 1, 1, "sha256:" + "f" * 64, "ACTIVE", now, "2099-01-01T00:00:00Z", "2099-01-01T00:00:00Z"),
        )
        invocation_db.execute(
            "INSERT INTO capability_grants(capability_grant_id,scope_kind,task_id,attempt_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-grant", "ATTEMPT_EXECUTION", "execution-task", "execution-attempt", "{}", '["read"]', "{}", "[]", "{}", "ACTIVE", now),
        )
        invocation_db.execute(
            "INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,task_id,attempt_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-activation", "ws", "ATTEMPT_EXECUTION", "execution-task", "execution-attempt", "{}", "runtime", "incarnation", "GATEWAY_PROXY", "ACTIVE", "HEALTHY", now, now),
        )
        execution_invocation_values = (
            "execution-invocation", "ws", "ATTEMPT_EXECUTION", None, "execution-task", "execution-attempt",
            "execution-session", "execution-activation", "{}", "read", "sha256:" + "a" * 64,
            "execution-grant", "CREATED", now, now,
        )
        invocation_db.execute(invocation_insert, execution_invocation_values)
        invocation_db.execute("UPDATE execution_leases SET expires_at='2000-01-01T00:00:00Z' WHERE lease_id='execution-lease'")
        expired_lease_values = list(execution_invocation_values)
        expired_lease_values[0] = "expired-lease-invocation"
        try:
            invocation_db.execute(invocation_insert, expired_lease_values)
            fail("sqlite-v1.sql: admitted an execution Invocation after its lease expired")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_SCOPE_OR_AUTHORIZATION_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: expired-lease Invocation raised unexpected error: {exc}")
        invocation_db.execute("UPDATE execution_leases SET expires_at='2099-01-01T00:00:00Z' WHERE lease_id='execution-lease'")
        invocation_db.execute(
            "UPDATE capability_invocations SET status='DISPATCHED',provider_task_status='WORKING' WHERE invocation_id='execution-invocation'"
        )
        invocation_db.execute(
            "UPDATE capability_invocations SET status='INPUT_REQUIRED',provider_task_status='INPUT_REQUIRED' WHERE invocation_id='execution-invocation'"
        )
        invocation_db.execute(
            "INSERT INTO capability_invocation_provider_bindings(invocation_id,runtime_id,last_runtime_incarnation_id,binding_ciphertext,encryption_key_version,binding_digest,state,observed_at) VALUES(?,?,?,?,?,?,?,?)",
            ("execution-invocation", "runtime", "incarnation", b"encrypted-execution-provider-handle", 1, "sha256:" + "e" * 64, "AVAILABLE", now),
        )
        invocation_db.execute(
            "INSERT INTO user_requests(request_id,workspace_id,task_id,attempt_id,invocation_id,agent_session_id,kind,prompt,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
            ("execution-input-request", "ws", "execution-task", "execution-attempt", "execution-invocation", "execution-session", "QUESTION", "Confirm", "PENDING", now),
        )
        invocation_db.execute(
                "INSERT INTO provider_input_bindings(request_id,invocation_id,runtime_id,provider_input_key_ciphertext,provider_input_payload_ciphertext,encryption_key_version,provider_input_key_tag,input_request_digest,delivery_status,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
                ("execution-input-request", "execution-invocation", "runtime", b"encrypted-execution-input-key", b"encrypted-execution-input-payload", 1, "sha256:" + "9" * 64, "sha256:" + "8" * 64, "AWAITING_RESPONSE", now),
        )
        execution_response_digest = "sha256:" + "7" * 64
        invocation_db.execute(
            "INSERT INTO user_request_responses(response_id,request_id,response_json,response_digest,responded_by_json,responded_at) VALUES(?,?,?,?,?,?)",
            ("execution-input-response", "execution-input-request", '{"answer":"yes"}', execution_response_digest, '{"kind":"workspace_user"}', now),
        )
        invocation_db.execute(
            "UPDATE user_requests SET status='ANSWERED',resolved_at=?,resolved_by_json=?,response_digest=? WHERE request_id='execution-input-request'",
            (now, '{"kind":"workspace_user"}', execution_response_digest),
        )
        invocation_db.execute(
            "UPDATE provider_input_bindings SET response_id='execution-input-response',response_digest=?,delivery_status='PENDING',version=version+1,updated_at=? WHERE request_id='execution-input-request'",
            (execution_response_digest, now),
        )
        invocation_db.execute("UPDATE agent_sessions SET status='CLOSED',closed_at=? WHERE agent_session_id='execution-session'", (now,))
        try:
            invocation_db.execute(
                "UPDATE provider_input_bindings SET delivery_status='DISPATCHED',dispatch_count=1,last_dispatch_at=?,version=version+1,updated_at=? WHERE request_id='execution-input-request'",
                (now, now),
            )
            fail("sqlite-v1.sql: delivered Attempt provider input without a fresh current AgentSession")
        except sqlite3.IntegrityError as exc:
            if "PROVIDER_INPUT_OWNER_NOT_LIVE" not in str(exc):
                fail(f"sqlite-v1.sql: provider input without a fresh session raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("execution-session-2", "ws", "ATTEMPT_EXECUTION", "execution-task", 1, "execution-attempt", "binding", "endpoint", "runtime", "incarnation", "ACTIVE", now),
        )
        invocation_db.execute(
            "UPDATE attempts SET agent_session_id='execution-session-2' WHERE attempt_id='execution-attempt'"
        )
        invocation_db.execute(
            "UPDATE provider_input_bindings SET delivery_status='DISPATCHED',dispatch_count=1,last_dispatch_at=?,version=version+1,updated_at=? WHERE request_id='execution-input-request'",
            (now, now),
        )
        try:
            invocation_db.execute("UPDATE capability_invocations SET operation='write' WHERE invocation_id='invocation'")
            fail("sqlite-v1.sql: allowed CapabilityInvocation identity mutation")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_IDENTITY_IMMUTABLE" not in str(exc):
                fail(f"sqlite-v1.sql: invocation identity mutation raised unexpected error: {exc}")
        request_values = (
            "user-request", "ws", "conversation", "turn", None, None, "invocation", "session", "QUESTION", "Confirm", "PENDING", now,
        )
        invocation_db.execute(
            "INSERT INTO user_requests(request_id,workspace_id,conversation_id,conversation_turn_id,task_id,attempt_id,invocation_id,agent_session_id,kind,prompt,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            request_values,
        )
        invocation_db.execute(
            "INSERT INTO capability_invocation_provider_bindings(invocation_id,runtime_id,last_runtime_incarnation_id,binding_ciphertext,encryption_key_version,binding_digest,state,observed_at) VALUES(?,?,?,?,?,?,?,?)",
            ("invocation", "runtime", "incarnation", b"encrypted-provider-handle", 1, "sha256:" + "e" * 64, "AVAILABLE", now),
        )
        try:
            invocation_db.execute(
                "INSERT INTO capability_invocation_provider_bindings(invocation_id,runtime_id,last_runtime_incarnation_id,binding_ciphertext,encryption_key_version,binding_digest,state,observed_at) VALUES(?,?,?,?,?,?,?,?)",
                ("invocation", "other-runtime", "other-incarnation", b"wrong-handle", 1, "sha256:" + "f" * 64, "AVAILABLE", now),
            )
            fail("sqlite-v1.sql: accepted a provider continuation binding on another Runtime")
        except sqlite3.IntegrityError as exc:
            if "INVOCATION_PROVIDER_BINDING_RUNTIME_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: provider binding Runtime mismatch raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "INSERT INTO user_requests(request_id,workspace_id,conversation_id,conversation_turn_id,task_id,attempt_id,invocation_id,agent_session_id,kind,prompt,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                ("wrong-turn-request", "ws", "conversation", "other-turn", None, None, "invocation", "session", "QUESTION", "Confirm", "PENDING", now),
            )
            fail("sqlite-v1.sql: admitted a Conversation UserRequest linked to another turn in the same Conversation")
        except sqlite3.IntegrityError as exc:
            if "USER_REQUEST_SCOPE_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: wrong ConversationTurn linkage raised unexpected error: {exc}")
        invocation_db.execute(
            "INSERT INTO user_requests(request_id,workspace_id,conversation_id,conversation_turn_id,task_id,attempt_id,invocation_id,agent_session_id,kind,prompt,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            ("duplicate-request", "ws", "conversation", "turn", None, None, "invocation", "session", "QUESTION", "Confirm", "PENDING", now),
        )
        invocation_db.execute(
            "INSERT INTO user_requests(request_id,workspace_id,conversation_id,conversation_turn_id,task_id,attempt_id,invocation_id,agent_session_id,kind,interaction_mode,prompt,response_schema_json,choices_json,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            ("external-auth-request", "ws", "conversation", "turn", None, None, "invocation", "session", "EXTERNAL_AUTHORIZATION", "EXTERNAL_URL", "Connect to provider", None, "[]", "PENDING", now),
        )
        try:
            invocation_db.execute(
                "INSERT INTO user_request_responses(response_id,request_id,response_json,response_digest,responded_by_json,responded_at) VALUES(?,?,?,?,?,?)",
                ("external-auth-invalid-response", "external-auth-request", '{"action":"accept","content":{"token":"must-not-pass"}}', "sha256:" + "5" * 64, '{"kind":"workspace_user"}', now),
            )
            fail("sqlite-v1.sql: accepted credential/form content in an EXTERNAL_URL response")
        except sqlite3.IntegrityError as exc:
            if "INVALID_EXTERNAL_AUTH_RESPONSE" not in str(exc):
                fail(f"sqlite-v1.sql: invalid external-auth response raised unexpected error: {exc}")
        external_auth_digest = "sha256:" + "6" * 64
        invocation_db.execute(
            "INSERT INTO user_request_responses(response_id,request_id,response_json,response_digest,responded_by_json,responded_at) VALUES(?,?,?,?,?,?)",
            ("external-auth-response", "external-auth-request", '{"action":"accept"}', external_auth_digest, '{"kind":"workspace_user"}', now),
        )
        invocation_db.execute(
            "UPDATE user_requests SET status='ANSWERED',resolved_at=?,resolved_by_json=?,response_digest=? WHERE request_id='external-auth-request'",
            (now, '{"kind":"workspace_user"}', external_auth_digest),
        )
        try:
            invocation_db.execute(
                "INSERT INTO provider_input_bindings(request_id,invocation_id,runtime_id,provider_input_key_ciphertext,provider_input_payload_ciphertext,encryption_key_version,provider_input_key_tag,input_request_digest,delivery_status,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
                ("user-request", "invocation", "runtime", b"encrypted-provider-input-key", b"encrypted-provider-input-payload", 1, "sha256:" + "d" * 64, "sha256:" + "c" * 64, "AWAITING_RESPONSE", now),
            )
            invocation_db.execute(
                "INSERT INTO provider_input_bindings(request_id,invocation_id,runtime_id,provider_input_key_ciphertext,provider_input_payload_ciphertext,encryption_key_version,provider_input_key_tag,input_request_digest,delivery_status,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
                ("duplicate-request", "invocation", "runtime", b"duplicate-encrypted-key", b"duplicate-encrypted-payload", 1, "sha256:" + "d" * 64, "sha256:" + "c" * 64, "AWAITING_RESPONSE", now),
            )
            fail("sqlite-v1.sql: accepted a duplicate Runtime-local provider input key for one Invocation")
        except sqlite3.IntegrityError:
            pass
        # A response can be committed to the local outbox, then withdrawn only before
        # dispatch. The local state must never claim cancellation after dispatch or
        # allow a cancelled response to become deliverable again.
        response_digest = "sha256:" + "9" * 64
        invocation_db.execute(
            "INSERT INTO user_request_responses(response_id,request_id,response_json,response_digest,responded_by_json,responded_at) VALUES(?,?,?,?,?,?)",
            ("user-response", "user-request", '{"answer":"yes"}', response_digest, '{"kind":"workspace_user"}', now),
        )
        invocation_db.execute(
            "UPDATE user_requests SET status='ANSWERED',resolved_at=?,resolved_by_json=?,response_digest=? WHERE request_id='user-request'",
            (now, '{"kind":"workspace_user"}', response_digest),
        )
        try:
            invocation_db.execute(
                "UPDATE user_request_responses SET response_json='{}' WHERE response_id='user-response'"
            )
            fail("sqlite-v1.sql: accepted mutation of an immutable UserRequest response")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_USER_REQUEST_RESPONSE" not in str(exc):
                fail(f"sqlite-v1.sql: UserRequest response update raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "DELETE FROM user_request_responses WHERE response_id='user-response'"
            )
            fail("sqlite-v1.sql: accepted deletion of an immutable UserRequest response")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_USER_REQUEST_RESPONSE" not in str(exc):
                fail(f"sqlite-v1.sql: UserRequest response deletion raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "UPDATE user_requests SET response_digest=? WHERE request_id='user-request'",
                ("sha256:" + "8" * 64,),
            )
            fail("sqlite-v1.sql: allowed an answered UserRequest digest to diverge from its response")
        except sqlite3.IntegrityError as exc:
            if "USER_REQUEST_RESPONSE_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: mismatched UserRequest digest raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "UPDATE user_requests SET status='PENDING' WHERE request_id='user-request'"
            )
            fail("sqlite-v1.sql: allowed an answered UserRequest to reopen")
        except sqlite3.IntegrityError as exc:
            if "INVALID_USER_REQUEST_TRANSITION" not in str(exc):
                fail(f"sqlite-v1.sql: UserRequest reverse transition raised unexpected error: {exc}")
        invocation_db.execute(
            "UPDATE provider_input_bindings SET response_id='user-response',response_digest=?,delivery_status='PENDING',version=version+1,updated_at=? WHERE request_id='user-request'",
            (response_digest, now),
        )
        invocation_db.execute(
            "UPDATE provider_input_bindings SET delivery_status='CANCELLED',version=version+1,updated_at=? WHERE request_id='user-request'",
            (now,),
        )
        try:
            invocation_db.execute(
                "UPDATE provider_input_bindings SET delivery_status='PENDING' WHERE request_id='user-request'"
            )
            fail("sqlite-v1.sql: allowed a cancelled provider input response to become deliverable again")
        except sqlite3.IntegrityError as exc:
            if "INVALID_PROVIDER_INPUT_BINDING_TRANSITION" not in str(exc):
                fail(f"sqlite-v1.sql: cancelled provider input transition raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "UPDATE provider_input_bindings SET delivery_status='DISPATCHED' WHERE request_id='user-request'"
            )
            fail("sqlite-v1.sql: allowed a cancelled provider input response to dispatch")
        except sqlite3.IntegrityError as exc:
            if not any(code in str(exc) for code in (
                "INVALID_PROVIDER_INPUT_BINDING_TRANSITION",
                "PROVIDER_INPUT_DISPATCH_PROOF_OR_COUNT_INVALID",
            )):
                fail(f"sqlite-v1.sql: cancelled provider input dispatch raised unexpected error: {exc}")
        try:
            invocation_db.execute(
                "INSERT INTO user_requests(request_id,workspace_id,conversation_id,conversation_turn_id,task_id,attempt_id,invocation_id,agent_session_id,kind,prompt,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                ("bad-request", "ws", "other-conversation", "wrong-turn", None, None, "invocation", "session", "QUESTION", "Confirm", "PENDING", now),
            )
            fail("sqlite-v1.sql: admitted a UserRequest whose scope differs from its Invocation/AgentSession")
        except sqlite3.IntegrityError as exc:
            if "USER_REQUEST_SCOPE_MISMATCH" not in str(exc):
                fail(f"sqlite-v1.sql: UserRequest scope mismatch raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: Invocation/UserRequest integrity fixture failed: {exc}")
    finally:
        invocation_db.close()

    backups = base_database()
    try:
        backup_values = (
            "backup", "ws", 1, "[]", '{"digest":"sha256:' + "a" * 64 + '","size_bytes":1,"media_type":"application/octet-stream"}',
            '{"digest":"sha256:' + "b" * 64 + '","size_bytes":1,"media_type":"application/octet-stream"}',
            "sha256:" + "c" * 64, "key-ref", "sha256:" + "d" * 64, "auth-tag", now, now,
        )
        backups.execute(
            "INSERT INTO workspace_backup_manifests(backup_id,workspace_id,schema_version,event_cursors_json,database_snapshot_ref_json,blob_manifest_ref_json,blob_manifest_digest,encryption_key_ref,integrity_digest,manifest_authentication,created_at,verified_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            backup_values,
        )
        try:
            backups.execute(
                "UPDATE workspace_backup_manifests SET integrity_digest=? WHERE backup_id='backup'",
                ("sha256:" + "e" * 64,),
            )
            fail("sqlite-v1.sql: accepted mutation of an immutable verified backup manifest")
        except sqlite3.IntegrityError as exc:
            if "IMMUTABLE_WORKSPACE_BACKUP_MANIFEST" not in str(exc):
                fail(f"sqlite-v1.sql: backup immutability raised unexpected error: {exc}")
    except Exception as exc:  # noqa: BLE001
        fail(f"sqlite-v1.sql: backup manifest constraint fixture failed: {exc}")
    finally:
        backups.close()


