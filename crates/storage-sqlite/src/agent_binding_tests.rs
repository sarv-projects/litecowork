use super::*;
use domain_workspace::{
    CreateWorkspace, EventContext, SetWorkspaceDefaultAgentBinding, WorkspaceService,
};
use rusqlite::{Connection, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Barrier, Mutex, mpsc},
    time::Duration,
};
use storage_core::{
    ActivateTaskPlanningSession, AgentBindingCreateRequest, AgentBindingDisableRequest,
    AgentBindingEnableRequest, AgentBindingRecord, AgentCatalogStore, AgentEndpointRecord,
    AgentProfileRecord, AgentSessionRecord, AgentSessionStore, AggregateStateRef, BlobPurpose,
    BlobRef, BlobStore, ConsumePendingPlanProposal, ConversationAgentSessionStart,
    DeviceIdentityRecord, EventDraft, LocalAgentEndpointBindingInput,
    LocalRuntimeWorkspaceEnrollmentRequest, MarkStartingConversationAgentSessionLost,
    PendingPlanProposalRecord, PlanAcceptanceCommit, PlanRevisionRecord,
    PlannedStepRecord, RuntimeIncarnationLocalObservationRecord, RuntimeIncarnationRecord,
    RuntimeIncarnationStateUpdate, RuntimeLifecycleStore, RuntimeOfferRecord, RuntimeRecord,
    RuntimeWorkspaceBindingStore, StepRecord, WorkspaceCreateRequest,
};

const WORKSPACE_ID: &str = "workspace-agent-binding-tests";
const OWNER_ID: &str = "owner-local";
const RUNTIME_ID: &str = "runtime-agent-binding-tests";
const INCARNATION_ID: &str = "incarnation-agent-binding-tests";
const PROFILE_ID: &str = "profile-agent-binding-tests";
const ENDPOINT_ID: &str = "endpoint-agent-binding-tests";
const BINDING_ID: &str = "binding-agent-binding-tests";
const NOW: &str = "2026-10-15T10:02:00Z";
const FUTURE: &str = "2099-10-15T10:02:00Z";

struct Fixture {
    directory: tempfile::TempDir,
    store: SqliteWorkspaceStore,
    binding: AgentBindingRecord,
}

#[derive(Clone)]
struct TestKeys([u8; 32]);

impl WorkspaceBlobKeyProvider for TestKeys {
    fn current_key(
        &self,
        _workspace_id: &str,
        _purpose: BlobPurpose,
    ) -> Result<WorkspaceBlobKey, StoreError> {
        Ok(WorkspaceBlobKey {
            version: 1,
            bytes: zeroize::Zeroizing::new(self.0),
        })
    }

    fn key_by_version(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        version: u32,
    ) -> Result<WorkspaceBlobKey, StoreError> {
        if version != 1 {
            return Err(StoreError::Blob("unknown test key version".to_owned()));
        }
        self.current_key(workspace_id, purpose)
    }
}

struct PausingAgentBindingBlobStore {
    inner: FileBlobStore<TestKeys>,
    published: mpsc::Sender<()>,
    resume_put: Mutex<mpsc::Receiver<()>>,
}

impl BlobStore for PausingAgentBindingBlobStore {
    fn put(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<BlobRef, StoreError> {
        let blob = self.inner.put(workspace_id, purpose, bytes, media_type)?;
        self.published
            .send(())
            .map_err(|error| StoreError::Io(error.to_string()))?;
        self.resume_put
            .lock()
            .map_err(|_| StoreError::Io("AgentBinding test gate is unavailable".to_owned()))?
            .recv()
            .map_err(|error| StoreError::Io(error.to_string()))?;
        Ok(blob)
    }

    fn get(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, StoreError> {
        self.inner.get(workspace_id, purpose, blob)
    }
}

fn database_path(directory: &tempfile::TempDir) -> PathBuf {
    directory.path().join("state").join("state.sqlite3")
}

fn event_context(event_id: &str, minute: u8) -> EventContext {
    let timestamp = format!("2026-10-15T10:{minute:02}:00Z");
    EventContext {
        event_id: event_id.to_owned(),
        origin_runtime_id: "runtime-local".to_owned(),
        hlc_timestamp: timestamp.clone(),
        correlation_id: format!("correlation-{event_id}"),
        causation_id: None,
        recorded_at: timestamp,
    }
}

fn draft(
    event_id: &str,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
    revision: u64,
    event_type: &str,
    payload: Value,
) -> EventDraft {
    EventDraft {
        event_id: event_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        entity_type: entity_type.to_owned(),
        entity_id: entity_id.to_owned(),
        origin_runtime_id: RUNTIME_ID.to_owned(),
        entity_revision: revision,
        hlc_timestamp: NOW.to_owned(),
        correlation_id: format!("correlation-{event_id}"),
        causation_id: None,
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        recorded_at: NOW.to_owned(),
    }
}

fn setup() -> Fixture {
    let directory = tempfile::tempdir().expect("temporary storage directory");
    let store = SqliteWorkspaceStore::open(
        database_path(&directory),
        Arc::new(FileBlobStore::new(
            directory.path().join("blobs"),
            TestKeys([19_u8; 32]),
        )),
        SqliteConfig {
            writer_queue_capacity: 8,
            busy_timeout: Duration::from_secs(1),
        },
    )
    .expect("SQLite store opens");

    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: WORKSPACE_ID.to_owned(),
            name: "Agent Binding Test Workspace".to_owned(),
            owner_principal_id: OWNER_ID.to_owned(),
            event: event_context("event-workspace-create", 0),
        })
        .expect("Workspace is created");

    let public_key = [7_u8; 32];
    store
        .register_local_incarnation(
            RuntimeRecord {
                runtime_id: RUNTIME_ID.to_owned(),
                device_identity: DeviceIdentityRecord {
                    device_id: format!(
                        "ed25519-sha256:{}",
                        hex::encode(Sha256::digest(public_key))
                    ),
                    public_key: format!("ed25519:{}", hex::encode(public_key)),
                    key_version: 1,
                    issued_at: "2026-10-15T10:00:00Z".to_owned(),
                    display_name: None,
                },
                runtime_version: "0.1.0-test".to_owned(),
                platform: "linux".to_owned(),
                architecture: "x86_64".to_owned(),
                roles: vec!["OPERATOR_ENDPOINT".to_owned()],
                trust_zone: "PERSONAL_DEVICE".to_owned(),
                availability: "RECOVERING".to_owned(),
                startup_policy: "MANUAL".to_owned(),
                current_incarnation_id: INCARNATION_ID.to_owned(),
                resource_capacity: serde_json::json!({"sampled_at":"2026-10-15T10:00:00Z"}),
                last_seen: "2026-10-15T10:00:00Z".to_owned(),
            },
            RuntimeIncarnationRecord {
                runtime_incarnation_id: INCARNATION_ID.to_owned(),
                runtime_id: RUNTIME_ID.to_owned(),
                process_started_at: "2026-10-15T10:00:00Z".to_owned(),
                litecowork_version: "0.1.0-test".to_owned(),
                recovered_from_unclean_shutdown: false,
                recovery_state: "RECOVERING".to_owned(),
                ready_at: None,
                stopped_at: None,
                version: 1,
            },
            RuntimeIncarnationLocalObservationRecord {
                runtime_incarnation_id: INCARNATION_ID.to_owned(),
                os_boot_id: Some("boot-agent-binding-tests".to_owned()),
                observed_at: "2026-10-15T10:00:00Z".to_owned(),
            },
        )
        .expect("Runtime incarnation registers");
    store
        .transition_local_incarnation(RuntimeIncarnationStateUpdate {
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            expected_version: 1,
            recovery_state: "DEGRADED".to_owned(),
            availability: "DEGRADED".to_owned(),
            observed_at: "2026-10-15T10:01:00Z".to_owned(),
            stopped_at: None,
        })
        .expect("Runtime is available for endpoint setup");
    let workspace = store
        .get_workspace(WORKSPACE_ID)
        .expect("Workspace read")
        .expect("Workspace exists");
    store
        .enroll_local_runtime(LocalRuntimeWorkspaceEnrollmentRequest {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-enroll-agent-binding-tests".to_owned(),
                request_payload: serde_json::json!({"workspace_id": WORKSPACE_ID}),
            },
            expected_workspace_version: workspace.version,
            runtime_workspace_binding_id: "runtime-workspace-binding-agent-tests".to_owned(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            now: "2026-10-15T10:01:00Z".to_owned(),
            correlation_id: "correlation-enroll-agent-tests".to_owned(),
        })
        .expect("Runtime enrolls in the Workspace");

    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: PROFILE_ID.to_owned(),
                provider_key: "test-provider".to_owned(),
                display_name: "Test Agent".to_owned(),
                discovered_at: "2026-10-15T10:00:00Z".to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: ENDPOINT_ID.to_owned(),
                agent_profile_id: PROFILE_ID.to_owned(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: serde_json::json!({"streaming":true}),
            }],
        )
        .expect("Agent profile and endpoint are stored");
    store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: ENDPOINT_ID.to_owned(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            endpoint_ref: "ipc:///private/agent-binding-test".to_owned(),
            observed_at: NOW.to_owned(),
            expires_at: Some(FUTURE.to_owned()),
        })
        .expect("Runtime-local endpoint binding is stored");
    store
        .publish_runtime_offer(RuntimeOfferRecord {
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            offer_kind: "AGENT_ENDPOINT".to_owned(),
            offer_ref: ENDPOINT_ID.to_owned(),
            compatible: true,
            readiness: "AVAILABLE".to_owned(),
            constraints: serde_json::json!({"test":true}),
            observed_at: NOW.to_owned(),
            expires_at: FUTURE.to_owned(),
        })
        .expect("Runtime endpoint offer is stored");

    let binding = AgentBindingRecord {
        agent_binding_id: BINDING_ID.to_owned(),
        workspace_id: WORKSPACE_ID.to_owned(),
        agent_profile_id: PROFILE_ID.to_owned(),
        runtime_id: None,
        endpoint_selection_policy: serde_json::json!({
            "mode":"AUTO_COMPATIBLE",
            "required_features":[],
            "preferred_topologies":["PROCESS_ADAPTER"]
        }),
        auth_ref: None,
        configuration: serde_json::json!({}),
        enabled: false,
        lead_eligible: true,
        created_at: NOW.to_owned(),
        version: 1,
    };
    store
        .create_agent_binding(AgentBindingCreateRequest {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-agent-binding-create".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"agent.binding.create.v1",
                    "workspace_id":WORKSPACE_ID,
                    "agent_profile_id":PROFILE_ID
                }),
            },
            binding: binding.clone(),
            now: NOW.to_owned(),
            event: draft(
                "event-agent-binding-create",
                WORKSPACE_ID,
                "AgentBinding",
                BINDING_ID,
                1,
                "agent.binding.created.v1",
                serde_json::json!({
                    "agent_binding_id":BINDING_ID,
                    "workspace_id":WORKSPACE_ID,
                    "agent_profile_id":PROFILE_ID,
                    "from_enabled":false,
                    "to_enabled":false,
                    "aggregate_version":1,
                    "requested_by":{"principal_id":OWNER_ID,"kind":"USER"}
                }),
            ),
        })
        .expect("disabled AgentBinding is created");

    let enabled = AgentBindingRecord {
        enabled: true,
        version: 2,
        ..binding.clone()
    };
    store
        .enable_agent_binding(AgentBindingEnableRequest {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-agent-binding-enable".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"agent.binding.enable.v1",
                    "workspace_id":WORKSPACE_ID,
                    "agent_binding_id":BINDING_ID,
                    "expected_version":1
                }),
            },
            workspace_id: WORKSPACE_ID.to_owned(),
            agent_binding_id: BINDING_ID.to_owned(),
            expected_version: 1,
            now: NOW.to_owned(),
            require_descriptor: None,
            descriptor_revision: None,
            event: draft(
                "event-agent-binding-enable",
                WORKSPACE_ID,
                "AgentBinding",
                BINDING_ID,
                2,
                "agent.binding.changed.v1",
                serde_json::json!({
                    "agent_binding_id":BINDING_ID,
                    "workspace_id":WORKSPACE_ID,
                    "agent_profile_id":PROFILE_ID,
                    "from_enabled":false,
                    "to_enabled":true,
                    "aggregate_version":2,
                    "requested_by":{"principal_id":OWNER_ID,"kind":"USER"}
                }),
            ),
        })
        .expect("AgentBinding is enabled");

    Fixture {
        directory,
        store,
        binding: enabled,
    }
}

fn set_default(fixture: &Fixture, binding_id: Option<&str>, request_id: &str, minute: u8) {
    let workspace = fixture
        .store
        .get_workspace(WORKSPACE_ID)
        .expect("Workspace read")
        .expect("Workspace exists");
    let event = event_context(&format!("event-default-{request_id}"), minute);
    WorkspaceService::new(fixture.store.clone())
        .set_default_agent_binding_idempotent(SetWorkspaceDefaultAgentBinding {
            workspace_id: WORKSPACE_ID.to_owned(),
            expected_version: workspace.version,
            agent_binding_id: binding_id.map(str::to_owned),
            principal_id: OWNER_ID.to_owned(),
            request_id: request_id.to_owned(),
            request_payload: serde_json::json!({
                "operation":"workspace.default_agent_binding.change.v1",
                "workspace_id":WORKSPACE_ID,
                "agent_binding_id":binding_id,
                "expected_version":workspace.version
            }),
            event,
        })
        .expect("Workspace default binding transition commits");
}

fn disable_request(
    binding: &AgentBindingRecord,
    expected_version: u64,
    request_id: &str,
) -> AgentBindingDisableRequest {
    let next_version = expected_version + 1;
    let mut payload = serde_json::json!({
        "agent_binding_id":binding.agent_binding_id,
        "workspace_id":binding.workspace_id,
        "agent_profile_id":binding.agent_profile_id,
        "from_enabled":true,
        "to_enabled":false,
        "aggregate_version":next_version,
        "requested_by":{"principal_id":OWNER_ID,"kind":"USER"}
    });
    if let Some(runtime_id) = binding.runtime_id.as_deref() {
        payload["runtime_id"] = Value::String(runtime_id.to_owned());
    }
    AgentBindingDisableRequest {
        request: WorkspaceCreateRequest {
            principal_id: OWNER_ID.to_owned(),
            request_id: request_id.to_owned(),
            request_payload: serde_json::json!({
                "operation":"agent.binding.disable.v1",
                "workspace_id":binding.workspace_id,
                "agent_binding_id":binding.agent_binding_id,
                "expected_version":expected_version
            }),
        },
        workspace_id: binding.workspace_id.clone(),
        agent_binding_id: binding.agent_binding_id.clone(),
        expected_version,
        now: NOW.to_owned(),
        event: draft(
            &format!("event-{request_id}"),
            &binding.workspace_id,
            "AgentBinding",
            &binding.agent_binding_id,
            next_version,
            "agent.binding.changed.v1",
            payload,
        ),
    }
}

fn count_files(path: &Path) -> usize {
    if !path.exists() {
        return 0;
    }
    fs::read_dir(path)
        .expect("read generated directory")
        .map(|entry| {
            let entry = entry.expect("read generated entry");
            if entry.path().is_dir() {
                count_files(&entry.path())
            } else {
                1
            }
        })
        .sum()
}

fn durable_counts(directory: &tempfile::TempDir) -> (i64, i64, usize) {
    let connection = Connection::open(database_path(directory)).expect("inspect SQLite DB");
    let events = connection
        .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
        .expect("count events");
    let receipts = connection
        .query_row("SELECT COUNT(*) FROM request_dedup", [], |row| row.get(0))
        .expect("count receipts");
    (
        events,
        receipts,
        count_files(&directory.path().join("blobs")),
    )
}

fn agent_binding_audit_count(directory: &tempfile::TempDir, action: &str) -> i64 {
    Connection::open(database_path(directory))
        .expect("open audit DB")
        .query_row(
            "SELECT COUNT(*) FROM audit_records WHERE workspace_id = ?1 AND action = ?2",
            params![WORKSPACE_ID, action],
            |row| row.get(0),
        )
        .expect("count AgentBinding AuditRecords")
}

fn publish_test_offer(fixture: &Fixture, endpoint_id: &str, readiness: &str) {
    fixture
        .store
        .publish_runtime_offer(RuntimeOfferRecord {
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            offer_kind: "AGENT_ENDPOINT".to_owned(),
            offer_ref: endpoint_id.to_owned(),
            compatible: true,
            readiness: readiness.to_owned(),
            constraints: serde_json::json!({"test":true}),
            observed_at: NOW.to_owned(),
            expires_at: FUTURE.to_owned(),
        })
        .expect("Runtime endpoint offer is stored");
}

fn enable_request(
    binding: &AgentBindingRecord,
    expected_version: u64,
    request_id: &str,
) -> AgentBindingEnableRequest {
    let next_version = expected_version + 1;
    AgentBindingEnableRequest {
        request: WorkspaceCreateRequest {
            principal_id: OWNER_ID.to_owned(),
            request_id: request_id.to_owned(),
            request_payload: serde_json::json!({
                "operation":"agent.binding.enable.v1",
                "workspace_id":binding.workspace_id,
                "agent_binding_id":binding.agent_binding_id,
                "expected_version":expected_version
            }),
        },
        workspace_id: binding.workspace_id.clone(),
        agent_binding_id: binding.agent_binding_id.clone(),
        expected_version,
        now: NOW.to_owned(),
        require_descriptor: None,
        descriptor_revision: None,
        event: draft(
            &format!("event-{request_id}"),
            &binding.workspace_id,
            "AgentBinding",
            &binding.agent_binding_id,
            next_version,
            "agent.binding.changed.v1",
            serde_json::json!({
                "agent_binding_id":binding.agent_binding_id,
                "workspace_id":binding.workspace_id,
                "agent_profile_id":binding.agent_profile_id,
                "from_enabled":false,
                "to_enabled":true,
                "aggregate_version":next_version,
                "requested_by":{"principal_id":OWNER_ID,"kind":"USER"}
            }),
        ),
    }
}

fn register_candidate_endpoint(fixture: &Fixture, suffix: &str) -> (String, String) {
    let profile_id = format!("profile-agent-binding-{suffix}");
    let endpoint_id = format!("endpoint-agent-binding-{suffix}");
    fixture
        .store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: profile_id.clone(),
                provider_key: "test-provider".to_owned(),
                display_name: "Test Agent Candidate".to_owned(),
                discovered_at: NOW.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: endpoint_id.clone(),
                agent_profile_id: profile_id.clone(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: serde_json::json!({"streaming":true}),
            }],
        )
        .expect("candidate AgentProfile and endpoint are stored");
    fixture
        .store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: endpoint_id.clone(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            endpoint_ref: format!("ipc:///private/{endpoint_id}"),
            observed_at: NOW.to_owned(),
            expires_at: Some(FUTURE.to_owned()),
        })
        .expect("candidate Runtime-local endpoint binding is stored");
    (profile_id, endpoint_id)
}

#[test]
fn enable_transition_records_an_append_only_owner_audit() {
    let fixture = setup();
    let connection = Connection::open(database_path(&fixture.directory)).expect("open audit DB");
    let (principal, resource, decision, reason, correlation_id, occurred_at, payload_digest): (
        String, String, String, String, String, String, String,
    ) = connection
        .query_row(
            "SELECT principal_json, resource_ref_json, decision, reason_code, correlation_id, occurred_at, payload_digest FROM audit_records WHERE workspace_id = ?1 AND action = 'agent.binding.enable'",
            [WORKSPACE_ID],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .expect("successful enable has a durable AuditRecord");

    assert_eq!(
        serde_json::from_str::<Value>(&principal).expect("principal JSON"),
        serde_json::json!({"principal_id":OWNER_ID,"kind":"USER"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&resource).expect("resource JSON"),
        serde_json::json!({"kind":"AGENT_BINDING","workspace_id":WORKSPACE_ID,"agent_binding_id":BINDING_ID,"agent_profile_id":PROFILE_ID})
    );
    assert_eq!(decision, "ALLOW");
    assert_eq!(reason, "OWNER_REQUESTED_AGENT_BINDING_ENABLE");
    assert_eq!(correlation_id, "correlation-event-agent-binding-enable");
    assert_eq!(occurred_at, NOW);
    assert!(payload_digest.starts_with("sha256:"));
}

#[test]
fn disabling_current_default_returns_stable_conflict_without_writes() {
    let fixture = setup();
    set_default(&fixture, Some(BINDING_ID), "request-default-set", 3);
    let before_counts = durable_counts(&fixture.directory);
    let before_binding = fixture
        .store
        .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
        .expect("binding read")
        .expect("binding exists");

    let error = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            2,
            "request-disable-default",
        ))
        .expect_err("current Workspace default cannot be disabled");

    assert_eq!(
        error,
        StoreError::Conflict {
            expected: None,
            actual: None
        }
    );
    assert_eq!(durable_counts(&fixture.directory), before_counts);
    assert_eq!(
        fixture
            .store
            .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
            .expect("binding read")
            .expect("binding exists"),
        before_binding,
    );
    assert_eq!(
        agent_binding_audit_count(&fixture.directory, "agent.binding.disable"),
        0
    );
}

#[test]
fn disable_receipt_replays_exactly_rejects_payload_reuse_and_checks_stale_version() {
    let fixture = setup();
    let before = durable_counts(&fixture.directory);
    let stale = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            1,
            "request-disable-stale",
        ))
        .expect_err("stale binding version must fail");
    assert_eq!(
        stale,
        StoreError::Conflict {
            expected: Some(1),
            actual: Some(2)
        }
    );
    assert_eq!(durable_counts(&fixture.directory), before);

    let request = disable_request(&fixture.binding, 2, "request-disable-replay");
    let committed = fixture
        .store
        .disable_agent_binding(request.clone())
        .expect("disable commits");
    let after_commit = durable_counts(&fixture.directory);
    let audit_record: (String, String, String, String, String, String, String) = Connection::open(database_path(&fixture.directory))
        .expect("open audit database")
        .query_row(
            "SELECT principal_json, resource_ref_json, action, decision, reason_code, correlation_id, occurred_at FROM audit_records WHERE workspace_id = ?1 AND action = 'agent.binding.disable'",
            [WORKSPACE_ID],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .expect("successful disable commits a security AuditRecord");
    assert_eq!(
        serde_json::from_str::<Value>(&audit_record.0).expect("principal JSON"),
        serde_json::json!({"principal_id":OWNER_ID,"kind":"USER"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&audit_record.1).expect("resource JSON"),
        serde_json::json!({"kind":"AGENT_BINDING","workspace_id":WORKSPACE_ID,"agent_binding_id":BINDING_ID,"agent_profile_id":PROFILE_ID})
    );
    assert_eq!(audit_record.2, "agent.binding.disable");
    assert_eq!(audit_record.3, "ALLOW");
    assert_eq!(audit_record.4, "OWNER_REQUESTED_AGENT_BINDING_DISABLE");
    assert_eq!(audit_record.5, request.event.correlation_id);
    assert_eq!(audit_record.6, NOW);
    assert_eq!(
        agent_binding_audit_count(&fixture.directory, "agent.binding.disable"),
        1
    );
    let replay = fixture
        .store
        .disable_agent_binding(request.clone())
        .expect("exact request replays before state checks");
    assert_eq!(replay, committed);
    assert_eq!(durable_counts(&fixture.directory), after_commit);
    let audit_count = agent_binding_audit_count(&fixture.directory, "agent.binding.disable");
    assert_eq!(
        audit_count, 1,
        "an exact idempotent replay does not duplicate audit"
    );

    let mut altered = request;
    altered.request.request_payload["reason"] = Value::String("changed payload".to_owned());
    let conflict = fixture
        .store
        .disable_agent_binding(altered)
        .expect_err("same key with changed payload must conflict");
    assert_eq!(
        conflict,
        StoreError::Conflict {
            expected: None,
            actual: None
        }
    );

    let stored = fixture
        .store
        .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
        .expect("binding read")
        .expect("binding remains in history");
    assert!(!stored.enabled);
    assert!(stored.lead_eligible);
    assert_eq!(stored.configuration, fixture.binding.configuration);
    assert_eq!(stored.version, 3);
    assert_eq!(after_commit.0, before.0 + 1, "one domain event commits");
    assert_eq!(after_commit.1, before.1 + 1, "one receipt commits");
}

#[test]
fn failed_event_insert_rolls_back_the_binding_change_audit_and_receipt() {
    let fixture = setup();
    let request_id = "request-disable-event-conflict";
    let mut request = disable_request(&fixture.binding, 2, request_id);
    request.event.event_id = "event-agent-binding-create".to_owned();
    let before = durable_counts(&fixture.directory);

    assert!(fixture.store.disable_agent_binding(request).is_err());
    assert_eq!(
        durable_counts(&fixture.directory),
        before,
        "a rejected AgentBinding transition must not leave an unreferenced state blob"
    );
    let stored = fixture
        .store
        .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
        .expect("binding read after rollback")
        .expect("binding remains stored");
    assert!(
        stored.enabled,
        "the failed event insert rolls back the binding update"
    );
    assert_eq!(stored.version, 2);
    assert_eq!(
        agent_binding_audit_count(&fixture.directory, "agent.binding.disable"),
        0
    );
    assert_eq!(
        agent_binding_audit_count(&fixture.directory, "agent.binding.enable"),
        1
    );
    let connection = Connection::open(database_path(&fixture.directory)).expect("open receipt DB");
    let receipts: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![OWNER_ID, request_id],
            |row| row.get(0),
        )
        .expect("count failed-transition receipts");
    assert_eq!(
        receipts, 0,
        "the failed event insert also rolls back the receipt"
    );
}

#[test]
fn duplicate_agent_binding_id_rejection_does_not_write_aggregate_state() {
    let fixture = setup();
    let mut binding = AgentBindingRecord {
        enabled: false,
        version: 1,
        lead_eligible: false,
        ..fixture.binding.clone()
    };
    binding.created_at = "2026-10-15T10:03:00Z".to_owned();
    let request_id = "request-duplicate-agent-binding-id";
    let request = AgentBindingCreateRequest {
        request: WorkspaceCreateRequest {
            principal_id: OWNER_ID.to_owned(),
            request_id: request_id.to_owned(),
            request_payload: serde_json::json!({
                "operation":"agent.binding.create.v1",
                "workspace_id":WORKSPACE_ID,
                "agent_profile_id":PROFILE_ID,
                "lead_eligible":false
            }),
        },
        binding: binding.clone(),
        now: NOW.to_owned(),
        event: draft(
            "event-duplicate-agent-binding-id",
            WORKSPACE_ID,
            "AgentBinding",
            BINDING_ID,
            1,
            "agent.binding.created.v1",
            agent_binding_created_payload(&binding, OWNER_ID),
        ),
    };
    let before = durable_counts(&fixture.directory);

    assert!(fixture.store.create_agent_binding(request).is_err());

    assert_eq!(
        durable_counts(&fixture.directory),
        before,
        "a duplicate binding identity must fail before publishing aggregate state"
    );
}

#[test]
fn agent_binding_create_rejects_auth_refs_without_writing_any_state() {
    let fixture = setup();
    assert_eq!(fixture.binding.auth_ref, None);
    assert_eq!(
        fixture
            .store
            .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
            .expect("read existing auth-free binding")
            .expect("None auth_ref creation remains supported")
            .auth_ref,
        None
    );

    let rejected_refs = [
        (
            "well-shaped",
            serde_json::json!({
                "secret_ref_id":"secret-ref-foreign-caller",
                "provider_ref":"opaque-foreign-store-key",
                "placement":"LOCAL_ONLY"
            }),
        ),
        ("malformed", serde_json::json!({"provider_ref":"unowned"})),
    ];

    for (suffix, auth_ref) in rejected_refs {
        let mut binding = AgentBindingRecord {
            agent_binding_id: format!("binding-auth-ref-{suffix}"),
            auth_ref: Some(auth_ref),
            enabled: false,
            version: 1,
            ..fixture.binding.clone()
        };
        binding.created_at = NOW.to_owned();
        let request_id = format!("request-auth-ref-{suffix}");
        let event_id = format!("event-auth-ref-{suffix}");
        let request = AgentBindingCreateRequest {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: request_id.clone(),
                request_payload: serde_json::json!({
                    "operation":"agent.binding.create.v1",
                    "workspace_id":WORKSPACE_ID,
                    "agent_profile_id":PROFILE_ID,
                    "agent_binding_id":binding.agent_binding_id
                }),
            },
            binding: binding.clone(),
            now: NOW.to_owned(),
            event: draft(
                &event_id,
                WORKSPACE_ID,
                "AgentBinding",
                &binding.agent_binding_id,
                1,
                "agent.binding.created.v1",
                serde_json::json!({
                    "agent_binding_id":binding.agent_binding_id,
                    "workspace_id":WORKSPACE_ID,
                    "agent_profile_id":PROFILE_ID,
                    "from_enabled":false,
                    "to_enabled":false,
                    "aggregate_version":1,
                    "requested_by":{"principal_id":OWNER_ID,"kind":"USER"}
                }),
            ),
        };
        let before_counts = durable_counts(&fixture.directory);
        let before_audit = agent_binding_audit_count(&fixture.directory, "agent.binding.create");

        assert!(matches!(
            fixture.store.create_agent_binding(request),
            Err(StoreError::Invalid(_))
        ));

        assert_eq!(durable_counts(&fixture.directory), before_counts);
        assert_eq!(
            agent_binding_audit_count(&fixture.directory, "agent.binding.create"),
            before_audit
        );
        assert_eq!(
            fixture
                .store
                .get_agent_binding(OWNER_ID, WORKSPACE_ID, &binding.agent_binding_id)
                .expect("read rejected binding"),
            None
        );
        let connection = Connection::open(database_path(&fixture.directory))
            .expect("open SQLite DB to inspect rejected request");
        let receipt_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2)",
                params![OWNER_ID, request_id],
                |row| row.get(0),
            )
            .expect("inspect rejected request receipt");
        let event_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM domain_events WHERE event_id = ?1)",
                [&event_id],
                |row| row.get(0),
            )
            .expect("inspect rejected event");
        assert!(!receipt_exists, "rejected create must not leave a receipt");
        assert!(!event_exists, "rejected create must not append an event");
    }
}

#[test]
fn invalid_agent_binding_event_schema_does_not_write_aggregate_state() {
    let fixture = setup();
    let mut request = disable_request(
        &fixture.binding,
        fixture.binding.version,
        "request-disable-invalid-event-schema",
    );
    request.event.schema_version = 2;
    let before = durable_counts(&fixture.directory);

    assert!(matches!(
        fixture.store.disable_agent_binding(request),
        Err(StoreError::Invalid(_))
    ));

    assert_eq!(
        durable_counts(&fixture.directory),
        before,
        "an unsupported event schema must be rejected before publishing aggregate state"
    );
}

fn seed_running_task_and_planner(fixture: &Fixture, session_status: &str) {
    let mut connection = Connection::open(database_path(&fixture.directory)).expect("open DB");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");
    let tx = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .expect("begin fixture transaction");
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")
        .expect("defer cyclic Task/spec references");
    tx.execute(
        "UPDATE runtimes SET availability='ONLINE' WHERE runtime_id=?1",
        [RUNTIME_ID],
    )
    .expect("Runtime is online for the admitted session");
    tx.execute(
        "UPDATE runtime_incarnations SET recovery_state='READY' WHERE runtime_id=?1 AND runtime_incarnation_id=?2",
        params![RUNTIME_ID, INCARNATION_ID],
    )
    .expect("Runtime incarnation is ready for the admitted session");
    tx.execute(
        "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
         VALUES('task-pinned-planner',?1,1,NULL,'RUNNING',?2,'[]','NORMAL',?3,?4,?4,1)",
        params![
            WORKSPACE_ID,
            BINDING_ID,
            serde_json::to_string(&serde_json::json!({"kind":"USER","principal_id":OWNER_ID}))
                .expect("Task actor JSON"),
            NOW,
        ],
    )
    .expect("Task with the admitted lead is present");
    tx.execute(
        "INSERT INTO task_spec_revisions(task_id,workspace_id,revision,objective,lead_failover_policy_json,placement_preference,preferred_lead_agent_binding_id,authored_by_json,created_at,delegation_policy_snapshot_json)
         VALUES('task-pinned-planner',?1,1,'Keep planning session pinned',?2,'{}',?3,?4,?5,'{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"2026-11-20T12:00:00Z\"}')",
        params![
            WORKSPACE_ID,
            r#"{"mode":"DISABLED","triggers":[],"fallback_agent_binding_ids":[],"max_lead_changes":0}"#,
            BINDING_ID,
            serde_json::to_string(&serde_json::json!({"kind":"USER","principal_id":OWNER_ID}))
                .expect("TaskSpec actor JSON"),
            NOW,
        ],
    )
    .expect("TaskSpec revision is present");
    tx.execute(
        "INSERT INTO agent_host_instances(host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,hosting_mode,state,ownership,started_at,last_used_at)
         VALUES('host-pinned-planner',?1,?2,?3,?4,'LOCAL_PER_SESSION','READY','LITECOWORK',?5,?5)",
        params![RUNTIME_ID, INCARNATION_ID, PROFILE_ID, ENDPOINT_ID, NOW],
    )
    .expect("native host is present");
    tx.execute(
        "INSERT INTO environments(
             environment_id, runtime_id, provider_kind, class, lifetime,
             owner_workspace_id, owner_task_id, sharing_scope, name,
             created_by_incarnation_id, status, health, budget_enforcement_policy,
             budget_enforcement, resource_limits_json, network_policy_json,
             budget_ceiling_json, backup_policy, created_at, updated_at
         ) VALUES (
             'environment-pinned-planner', ?1, 'LOCAL_BUBBLEWRAP', 'LOCAL_WORKSPACE',
             'TASK_RETAINED', ?2, 'task-pinned-planner', 'TASK_SHARED',
             'Pinned planner fixture', ?3, 'READY', 'HEALTHY',
             'REQUIRE_PROVIDER_ENFORCED', 'PROVIDER_ENFORCED', '{}', '{}', '{}',
             'EXCLUDED', ?4, ?4
         )",
        params![RUNTIME_ID, WORKSPACE_ID, INCARNATION_ID, NOW],
    )
    .expect("Task-owned read-only planning Environment is ready");
    tx.execute(
        "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id)
         VALUES('session-pinned-planner',?1,'TASK_PLANNING','task-pinned-planner',1,?2,?3,?4,?5,?6,?7,?7,1,'environment-pinned-planner')",
        params![WORKSPACE_ID, BINDING_ID, ENDPOINT_ID, RUNTIME_ID, INCARNATION_ID, session_status, NOW],
    )
    .expect("Task-planning session is pinned");
    if session_status == "ACTIVE" {
        tx.execute(
            "INSERT INTO agent_session_host_bindings(agent_session_id,host_instance_id,bound_at)
             VALUES('session-pinned-planner','host-pinned-planner',?1)",
            [NOW],
        )
        .expect("active session remains attached to its host");
    }
    tx.commit().expect("persist active planner fixture");
}

#[test]
fn v33_upgrade_preserves_legacy_unbound_planner_and_requires_environment_for_restart() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "CLOSED");
    let Fixture {
        directory, store, ..
    } = fixture;
    drop(store);

    let mut connection = Connection::open(database_path(&directory)).expect("open test DB");
    connection
        .execute(
            "DELETE FROM agent_sessions WHERE agent_session_id = 'session-pinned-planner'",
            [],
        )
        .expect("remove the closed v33 seed session before reconstructing v32");
    crate::tests::downgrade_v33_to_v32_for_test(&connection);
    let v32_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read reconstructed v32 schema version");
    assert_eq!(v32_version, V32_SCHEMA_VERSION);

    connection
        .execute(
            "INSERT INTO agent_sessions(
                 agent_session_id, workspace_id, scope_kind, task_id, task_spec_revision,
                 agent_binding_id, endpoint_id, runtime_id, runtime_incarnation_id,
                 status, started_at, last_event_at, version
             ) VALUES (
                 'legacy-active-task-session', ?1, 'TASK_PLANNING', 'task-pinned-planner', 1,
                 ?2, ?3, ?4, ?5, 'ACTIVE', ?6, ?6, 1
             )",
            params![
                WORKSPACE_ID,
                BINDING_ID,
                ENDPOINT_ID,
                RUNTIME_ID,
                INCARNATION_ID,
                NOW
            ],
        )
        .expect("seed a valid legacy active planner under the v32 schema");

    super::migrate(&mut connection).expect("upgrade the v32 database to v33");
    let (status, environment_id): (String, Option<String>) = connection
        .query_row(
            "SELECT status, environment_id FROM agent_sessions
             WHERE agent_session_id = 'legacy-active-task-session'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read legacy planner after v33 migration");
    assert_eq!(status, "ACTIVE");
    assert_eq!(environment_id, None);
    assert!(
        connection
            .execute(
                "UPDATE agent_sessions SET status = 'STARTING'
             WHERE agent_session_id = 'legacy-active-task-session'",
                [],
            )
            .is_err()
    );
    let status: String = connection
        .query_row(
            "SELECT status FROM agent_sessions
             WHERE agent_session_id = 'legacy-active-task-session'",
            [],
            |row| row.get(0),
        )
        .expect("read planner after rejected restart");
    assert_eq!(status, "ACTIVE");
}

fn plan_commit() -> (
    PlanAcceptanceCommit,
    AggregateStateRef,
    Vec<AggregateStateRef>,
) {
    let timestamp = NOW.to_owned();
    let plan = PlanRevisionRecord {
        task_id: "task-pinned-planner".to_owned(),
        revision: 1,
        task_spec_revision: 1,
        produced_by_agent_session_id: "session-pinned-planner".to_owned(),
        produced_by_attempt_id: None,
        steps: vec![PlannedStepRecord {
            logical_key: "first".to_owned(),
            title: "First step".to_owned(),
            objective: "A focused initial step".to_owned(),
            depends_on_logical_keys: Vec::new(),
            required_capabilities: Vec::new(),
            acceptance_criteria: Vec::new(),
        }],
        reason_for_revision: None,
        created_at: timestamp.clone(),
    };
    let step = StepRecord {
        step_id: "step-pinned-planner".to_owned(),
        task_id: "task-pinned-planner".to_owned(),
        plan_revision: 1,
        logical_key: Some("first".to_owned()),
        title: "First step".to_owned(),
        objective: "A focused initial step".to_owned(),
        dependencies: Vec::new(),
        required_capabilities: Vec::new(),
        acceptance_criteria: Vec::new(),
        status: "READY".to_owned(),
        current_attempt_id: None,
        created_at: timestamp.clone(),
        updated_at: timestamp.clone(),
        version: 1,
    };
    let mut step_event = draft(
        "event-step-after-binding-change",
        WORKSPACE_ID,
        "Step",
        "step-pinned-planner",
        1,
        "step.created.v1",
        serde_json::json!({
            "step_id":"step-pinned-planner",
            "task_id":"task-pinned-planner",
            "plan_revision":1,
            "logical_key":"first",
            "dependencies":[]
        }),
    );
    step_event.correlation_id = "correlation-event-plan-after-binding-change".to_owned();
    let commit = PlanAcceptanceCommit {
        principal_id: OWNER_ID.to_owned(),
        request_id: "request-plan-after-binding-change".to_owned(),
        request_payload: serde_json::json!({"plan":{"logical_key":"first"}}),
        workspace_id: WORKSPACE_ID.to_owned(),
        task_id: "task-pinned-planner".to_owned(),
        expected_task_version: 1,
        expected_task_spec_revision: 1,
        plan_revision: plan,
        materialized_steps: vec![step],
        plan_event: draft(
            "event-plan-after-binding-change",
            WORKSPACE_ID,
            "Task",
            "task-pinned-planner",
            2,
            "task.plan.revised.v1",
            serde_json::json!({
                "task_id":"task-pinned-planner",
                "revision":1,
                "task_spec_revision":1,
                "produced_by_agent_session_id":"session-pinned-planner",
                "step_ids":["step-pinned-planner"],
                "aggregate_version":2
            }),
        ),
        step_events: vec![step_event],
    };
    let task_state_ref = AggregateStateRef {
        blob: BlobRef {
            digest: format!("sha256:{}", "a".repeat(64)),
            size_bytes: 1,
            media_type: "application/vnd.litecow.task+json".to_owned(),
        },
        entity_revision: 2,
        record_schema_version: 1,
    };
    let step_state_refs = vec![AggregateStateRef {
        blob: BlobRef {
            digest: format!("sha256:{}", "b".repeat(64)),
            size_bytes: 1,
            media_type: "application/vnd.litecow.step+json".to_owned(),
        },
        entity_revision: 1,
        record_schema_version: 1,
    }];
    (commit, task_state_ref, step_state_refs)
}

type PlanAcceptanceSnapshot = (i64, Option<i64>, i64, i64, i64, i64, i64);

fn plan_acceptance_snapshot(connection: &Connection, request_id: &str) -> PlanAcceptanceSnapshot {
    let task: (i64, Option<i64>) = connection
        .query_row(
            "SELECT version, current_plan_revision FROM tasks
             WHERE workspace_id = ?1 AND task_id = ?2",
            params![WORKSPACE_ID, "task-pinned-planner"],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read Task plan-acceptance state");
    let plans = connection
        .query_row(
            "SELECT COUNT(*) FROM plan_revisions WHERE task_id = ?1",
            ["task-pinned-planner"],
            |row| row.get(0),
        )
        .expect("count PlanRevisions");
    let steps = connection
        .query_row(
            "SELECT COUNT(*) FROM steps WHERE task_id = ?1",
            ["task-pinned-planner"],
            |row| row.get(0),
        )
        .expect("count Steps");
    let attempts = connection
        .query_row(
            "SELECT COUNT(*) FROM attempts WHERE task_id = ?1",
            ["task-pinned-planner"],
            |row| row.get(0),
        )
        .expect("count Attempts");
    let events = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events
             WHERE workspace_id = ?1 AND (
                 (entity_type = 'Task' AND entity_id = ?2 AND type = 'task.plan.revised.v1')
                 OR (entity_type = 'Step' AND entity_id = ?3 AND type = 'step.created.v1')
             )",
            params![WORKSPACE_ID, "task-pinned-planner", "step-pinned-planner"],
            |row| row.get(0),
        )
        .expect("count plan acceptance events");
    let receipts = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![OWNER_ID, request_id],
            |row| row.get(0),
        )
        .expect("count plan acceptance receipt");
    (task.0, task.1, plans, steps, attempts, events, receipts)
}

fn open_planner_connection(fixture: &Fixture) -> Connection {
    let connection = Connection::open(database_path(&fixture.directory)).expect("open SQLite");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");
    connection
        .busy_timeout(Duration::from_secs(10))
        .expect("allow concurrent immediate transaction to settle");
    connection
}

#[test]
fn plan_acceptance_commits_plan_steps_events_and_receipt_without_attempt() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    validate_plan_acceptance_commit(&commit).expect("plan commit fixture matches the contract");
    let mut connection = open_planner_connection(&fixture);
    let accepted = accept_initial_plan_transaction(
        &mut connection,
        commit.clone(),
        task_state_ref,
        step_state_refs,
    )
    .expect("initial plan acceptance commits");

    assert_eq!(accepted.task_version, 2);
    assert_eq!(accepted.plan_revision.revision, 1);
    assert_eq!(accepted.materialized_steps.len(), 1);
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        (2, Some(1), 1, 1, 0, 2, 1),
        "plan, Step, both events and receipt commit together, without admitting an Attempt"
    );
}

fn staged_proposal_for(commit: &PlanAcceptanceCommit) -> PendingPlanProposalRecord {
    PendingPlanProposalRecord {
        workspace_id: WORKSPACE_ID.to_owned(),
        task_id: commit.task_id.clone(),
        runtime_id: RUNTIME_ID.to_owned(),
        runtime_incarnation_id: INCARNATION_ID.to_owned(),
        agent_session_id: commit.plan_revision.produced_by_agent_session_id.clone(),
        task_spec_revision: 1,
        proposal_digest: format!("sha256:{}", "a".repeat(64)),
        steps: commit.plan_revision.steps.clone(),
        observed_at_ms: 0,
        expires_at_ms: 9_000_000_000_000,
        recorded_at: NOW.to_owned(),
    }
}

fn consume_for(commit: &PlanAcceptanceCommit) -> ConsumePendingPlanProposal {
    ConsumePendingPlanProposal {
        proposal_digest: format!("sha256:{}", "a".repeat(64)),
        task_spec_revision: 1,
        agent_session_id: commit.plan_revision.produced_by_agent_session_id.clone(),
        runtime_id: RUNTIME_ID.to_owned(),
        runtime_incarnation_id: INCARNATION_ID.to_owned(),
        now_ms: 1_000,
        request_id: commit.request_id.clone(),
    }
}

fn stage_fixture_proposal(connection: &mut Connection, commit: &PlanAcceptanceCommit) {
    let tx = connection.transaction().expect("stage tx");
    super::pending_plan_proposals::stage_pending_plan_proposal_tx(
        &tx,
        &staged_proposal_for(commit),
    )
    .expect("stage pending proposal");
    tx.commit().expect("commit staging");
}

#[test]
fn plan_acceptance_consuming_proposal_commits_plan_and_replays_receipt() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    stage_fixture_proposal(&mut connection, &commit);

    let accepted = accept_initial_plan_consuming_proposal_transaction(
        &mut connection,
        commit.clone(),
        task_state_ref.clone(),
        step_state_refs.clone(),
        &consume_for(&commit),
    )
    .expect("consuming acceptance commits");
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        (2, Some(1), 1, 1, 0, 2, 1)
    );
    let (status, consumed_request): (String, Option<String>) = connection
        .query_row(
            "SELECT status, consumed_request_id FROM pending_plan_proposals WHERE workspace_id=?1 AND task_id=?2",
            params![WORKSPACE_ID, "task-pinned-planner"],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read consumed proposal");
    assert_eq!(status, "CONSUMED");
    assert_eq!(
        consumed_request.as_deref(),
        Some(commit.request_id.as_str())
    );

    // Receipt replay resolves before consume checks: the already-consumed
    // proposal must not turn an exact replay into a conflict.
    let replayed = accept_initial_plan_consuming_proposal_transaction(
        &mut connection,
        commit.clone(),
        task_state_ref,
        step_state_refs,
        &consume_for(&commit),
    )
    .expect("exact replay returns the committed acceptance");
    assert_eq!(replayed, accepted);
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        (2, Some(1), 1, 1, 0, 2, 1),
        "replay writes no second plan"
    );
}

#[test]
fn plan_acceptance_consuming_wrong_digest_writes_nothing() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    stage_fixture_proposal(&mut connection, &commit);
    let before = plan_acceptance_snapshot(&connection, &commit.request_id);

    let mut wrong = consume_for(&commit);
    wrong.proposal_digest = format!("sha256:{}", "b".repeat(64));
    assert!(
        accept_initial_plan_consuming_proposal_transaction(
            &mut connection,
            commit.clone(),
            task_state_ref,
            step_state_refs,
            &wrong,
        )
        .is_err(),
        "foreign digest must not accept"
    );
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        before
    );
    let status: String = connection
        .query_row(
            "SELECT status FROM pending_plan_proposals WHERE workspace_id=?1 AND task_id=?2",
            params![WORKSPACE_ID, "task-pinned-planner"],
            |row| row.get(0),
        )
        .expect("read proposal status");
    assert_eq!(status, "STAGED", "failed accept leaves the proposal staged");
}

#[test]
fn settle_task_planning_session_closes_active_planner_exactly_once() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    // Wrapper canonicalizes occurred_at to fractional RFC3339; payload must
    // carry the canonical form.
    const SETTLE_NOW: &str = "2026-10-15T10:02:00.000000000Z";
    let settle = storage_core::SettleTaskPlanningSession {
        workspace_id: WORKSPACE_ID.to_owned(),
        agent_session_id: "session-pinned-planner".to_owned(),
        expected_version: 1,
        occurred_at: NOW.to_owned(),
        outcome: "CLOSED".to_owned(),
        event: draft(
            "event-session-settle-closed",
            WORKSPACE_ID,
            "AgentSession",
            "session-pinned-planner",
            2,
            "agent.session.closed.v1",
            serde_json::json!({
                "agent_session_id": "session-pinned-planner",
                "scope": {"kind":"TASK_PLANNING", "task_id":"task-pinned-planner"},
                "agent_binding_id": BINDING_ID,
                "endpoint_id": ENDPOINT_ID,
                "runtime_id": RUNTIME_ID,
                "runtime_incarnation_id": INCARNATION_ID,
                "task_spec_revision": 1,
                "session_state": "CLOSED",
                "reported_at": SETTLE_NOW,
            }),
        ),
    };
    let committed = fixture
        .store
        .settle_task_planning_session(settle.clone())
        .expect("ACTIVE planner settles CLOSED");
    assert_eq!(committed.session.status, "CLOSED");
    assert_eq!(committed.session.version, 2);
    assert_eq!(committed.session.closed_at.as_deref(), Some(SETTLE_NOW));
    // Second settle conflicts (already terminal).
    assert!(fixture.store.settle_task_planning_session(settle).is_err());
    // Host binding released in the same transaction.
    let connection = open_planner_connection(&fixture);
    let bindings: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM agent_session_host_bindings WHERE agent_session_id='session-pinned-planner'",
            [],
            |row| row.get(0),
        )
        .expect("count host bindings");
    assert_eq!(bindings, 0, "settle releases the host binding");
}

#[test]
fn settle_task_planning_session_rejects_starting_planner() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "STARTING");
    let settle = storage_core::SettleTaskPlanningSession {
        workspace_id: WORKSPACE_ID.to_owned(),
        agent_session_id: "session-pinned-planner".to_owned(),
        expected_version: 1,
        occurred_at: NOW.to_owned(),
        outcome: "LOST".to_owned(),
        event: draft(
            "event-session-settle-lost-starting",
            WORKSPACE_ID,
            "AgentSession",
            "session-pinned-planner",
            2,
            "agent.session.lost.v1",
            serde_json::json!({
                "agent_session_id": "session-pinned-planner",
                "scope": {"kind":"TASK_PLANNING", "task_id":"task-pinned-planner"},
                "agent_binding_id": BINDING_ID,
                "endpoint_id": ENDPOINT_ID,
                "runtime_id": RUNTIME_ID,
                "runtime_incarnation_id": INCARNATION_ID,
                "task_spec_revision": 1,
                "session_state": "LOST",
                "reported_at": NOW,
            }),
        ),
    };
    assert!(
        fixture.store.settle_task_planning_session(settle).is_err(),
        "STARTING planners settle via mark_starting..._lost, not settle"
    );
}

#[test]
fn plan_acceptance_rejects_stale_task_version_without_writes() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    connection
        .execute(
            "UPDATE tasks SET version = version + 1
             WHERE workspace_id = ?1 AND task_id = ?2",
            params![WORKSPACE_ID, "task-pinned-planner"],
        )
        .expect("advance the Task after the proposal captured its version");
    let before = plan_acceptance_snapshot(&connection, &commit.request_id);

    assert!(matches!(
        accept_initial_plan_transaction(&mut connection, commit, task_state_ref, step_state_refs),
        Err(StoreError::Conflict {
            expected: Some(1),
            actual: Some(2),
        })
    ));
    assert_eq!(
        plan_acceptance_snapshot(&connection, "request-plan-after-binding-change"),
        before,
        "a stale Task version leaves no plan, Step, event or receipt"
    );
}

#[test]
fn plan_acceptance_rejects_stale_task_spec_head_with_typed_code_without_writes() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (mut commit, mut task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    connection
        .execute(
            "INSERT INTO task_spec_revisions(
                 task_id, workspace_id, revision, objective, lead_failover_policy_json,
                 placement_preference, preferred_lead_agent_binding_id, authored_by_json,
                 created_at, delegation_policy_snapshot_json
             ) VALUES (
                 'task-pinned-planner', ?1, 2, 'New current objective', ?2, '{}', ?3, ?4, ?5, ?6
             )",
            params![
                WORKSPACE_ID,
                r#"{"mode":"DISABLED","triggers":[],"fallback_agent_binding_ids":[],"max_lead_changes":0}"#,
                BINDING_ID,
                serde_json::to_string(&serde_json::json!({"kind":"USER","principal_id":OWNER_ID}))
                    .expect("TaskSpec actor JSON"),
                NOW,
                r#"{"source":"WORKSPACE_DEFAULT","workspace_settings_revision":1,"coworker_id":null,"coworker_revision":null,"strategy":"NATIVE_DEFAULT","native_child_model_policy":"AGENT_DEFAULT","worker_profiles":[],"resolved_at":"2026-10-20T10:00:00Z"}"#,
            ],
        )
        .expect("append the newer TaskSpec revision");
    connection
        .execute(
            "UPDATE tasks SET current_spec_revision = 2, version = 2
             WHERE workspace_id = ?1 AND task_id = ?2",
            params![WORKSPACE_ID, "task-pinned-planner"],
        )
        .expect("advance current TaskSpec head and Task version");
    commit.expected_task_version = 2;
    task_state_ref.entity_revision = 3;
    commit.plan_event.entity_revision = 3;
    commit.plan_event.payload["aggregate_version"] = Value::from(3);
    validate_plan_acceptance_commit(&commit).expect("stale proposal is structurally valid");
    let before = plan_acceptance_snapshot(&connection, &commit.request_id);

    assert!(matches!(
        accept_initial_plan_transaction(&mut connection, commit.clone(), task_state_ref, step_state_refs),
        Err(StoreError::Invalid(code)) if code == "STALE_SPEC_REVISION"
    ));
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        before,
        "a stale TaskSpec head leaves no plan, Step, event or receipt"
    );
}

#[test]
fn plan_acceptance_rejects_inactive_planner_without_writes() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "CLOSED");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    let before = plan_acceptance_snapshot(&connection, &commit.request_id);

    assert!(matches!(
        accept_initial_plan_transaction(&mut connection, commit.clone(), task_state_ref, step_state_refs),
        Err(StoreError::Invalid(message)) if message.contains("active lead planning session")
    ));
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        before,
        "an inactive producer leaves no plan, Step, event or receipt"
    );
}

#[test]
fn plan_acceptance_exact_replay_returns_original_receipt_without_duplicate_writes() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    let accepted = accept_initial_plan_transaction(
        &mut connection,
        commit.clone(),
        task_state_ref.clone(),
        step_state_refs.clone(),
    )
    .expect("initial plan acceptance commits");
    let after_commit = plan_acceptance_snapshot(&connection, &commit.request_id);
    let replay = accept_initial_plan_transaction(
        &mut connection,
        commit.clone(),
        task_state_ref,
        step_state_refs,
    )
    .expect("exact replay resolves the durable receipt before mutable admission checks");

    assert_eq!(replay, accepted);
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        after_commit,
        "exact replay creates no duplicate plan, Step, event or receipt"
    );
}

#[test]
fn plan_acceptance_conflicting_replay_payload_returns_conflict_without_writes() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    accept_initial_plan_transaction(
        &mut connection,
        commit.clone(),
        task_state_ref.clone(),
        step_state_refs.clone(),
    )
    .expect("initial plan acceptance commits");
    let after_commit = plan_acceptance_snapshot(&connection, &commit.request_id);
    let mut conflicting = commit.clone();
    conflicting.request_payload["plan"]["logical_key"] = Value::from("different");

    assert!(matches!(
        accept_initial_plan_transaction(
            &mut connection,
            conflicting,
            task_state_ref,
            step_state_refs
        ),
        Err(StoreError::Conflict {
            expected: None,
            actual: None,
        })
    ));
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        after_commit,
        "conflicting replay changes no durable state"
    );
}

#[test]
fn concurrent_plan_acceptances_commit_exactly_once_and_fence_the_loser() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let database = database_path(&fixture.directory);
    let barrier = Arc::new(Barrier::new(3));
    let workers = (0..2)
        .map(|worker| {
            let database = database.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut connection = Connection::open(database).expect("open concurrent SQLite");
                connection
                    .pragma_update(None, "foreign_keys", true)
                    .expect("enable foreign keys");
                connection
                    .busy_timeout(Duration::from_secs(10))
                    .expect("wait for the serialized acceptance transaction");
                let (mut commit, task_state_ref, step_state_refs) = plan_commit();
                commit.request_id = format!("request-plan-race-{worker}");
                commit.plan_event.event_id = format!("event-plan-race-{worker}");
                commit.step_events[0].event_id = format!("event-step-race-{worker}");
                barrier.wait();
                accept_initial_plan_transaction(
                    &mut connection,
                    commit,
                    task_state_ref,
                    step_state_refs,
                )
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    let results = workers
        .into_iter()
        .map(|worker| worker.join().expect("acceptance worker completes"))
        .collect::<Vec<_>>();
    let committed = results.iter().filter(|result| result.is_ok()).count();
    let fenced = results
        .iter()
        .filter(|result| matches!(result, Err(StoreError::Conflict { .. })))
        .count();
    assert_eq!(
        committed, 1,
        "exactly one proposal owns the initial plan slot"
    );
    assert_eq!(fenced, 1, "the stale concurrent proposal is fenced");
    let connection = open_planner_connection(&fixture);
    assert_eq!(
        plan_acceptance_snapshot(&connection, "request-plan-race-0").5,
        2,
        "only the winning plan and Step events commit"
    );
    let receipts: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id IN (?2, ?3)",
            params![OWNER_ID, "request-plan-race-0", "request-plan-race-1"],
            |row| row.get(0),
        )
        .expect("count concurrent plan receipts");
    assert_eq!(receipts, 1, "only the winning request has a receipt");
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM plan_revisions WHERE task_id = ?1",
                ["task-pinned-planner"],
                |row| row.get::<_, i64>(0),
            )
            .expect("count concurrent PlanRevisions"),
        1
    );
}

#[test]
fn plan_acceptance_failure_after_step_insert_rolls_back_plan_and_receipt() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "ACTIVE");
    let (commit, task_state_ref, step_state_refs) = plan_commit();
    let mut connection = open_planner_connection(&fixture);
    connection
        .execute_batch(
            "CREATE TRIGGER fail_plan_acceptance_after_step_insert
             BEFORE UPDATE OF current_plan_revision ON tasks
             WHEN NEW.task_id = 'task-pinned-planner'
              AND NEW.current_plan_revision = 1
              AND EXISTS (
                  SELECT 1 FROM steps
                  WHERE task_id = NEW.task_id AND step_id = 'step-pinned-planner'
              )
             BEGIN
                 SELECT RAISE(ABORT, 'injected failure after Step insert');
             END;",
        )
        .expect("inject failure after Step insertion but before Task plan update");
    let before = plan_acceptance_snapshot(&connection, &commit.request_id);

    assert!(
        accept_initial_plan_transaction(
            &mut connection,
            commit.clone(),
            task_state_ref,
            step_state_refs,
        )
        .is_err()
    );
    assert_eq!(
        plan_acceptance_snapshot(&connection, &commit.request_id),
        before,
        "failure after Step insertion rolls back PlanRevision, Step and every later write"
    );
}

#[test]
fn admitted_planner_can_commit_after_binding_is_disabled_and_lead_eligibility_changes() {
    let fixture = setup();
    set_default(
        &fixture,
        Some(BINDING_ID),
        "request-default-set-for-plan",
        3,
    );
    seed_running_task_and_planner(&fixture, "ACTIVE");
    set_default(&fixture, None, "request-default-clear-for-plan", 4);
    let disabled = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            2,
            "request-disable-for-plan",
        ))
        .expect("cleared default binding can be disabled");
    assert!(!disabled.binding.enabled);
    assert!(disabled.binding.lead_eligible);

    let connection = Connection::open(database_path(&fixture.directory)).expect("open SQLite");
    connection
        .execute(
            "UPDATE agent_bindings SET lead_eligible=0,version=version+1 WHERE workspace_id=?1 AND agent_binding_id=?2",
            params![WORKSPACE_ID, BINDING_ID],
        )
        .expect("future lead eligibility can change independently");
    drop(connection);

    let (commit, task_state_ref, step_state_refs) = plan_commit();
    validate_plan_acceptance_commit(&commit).expect("plan commit fixture matches the contract");
    let mut connection = Connection::open(database_path(&fixture.directory)).expect("open SQLite");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");
    let accepted =
        accept_initial_plan_transaction(&mut connection, commit, task_state_ref, step_state_refs)
            .expect("an already-active planner remains pinned and may settle");

    assert_eq!(
        accepted.plan_revision.produced_by_agent_session_id,
        "session-pinned-planner"
    );
    assert_eq!(accepted.task_version, 2);
    let (session_state, session_binding): (String, String) = connection
        .query_row(
            "SELECT status,agent_binding_id FROM agent_sessions WHERE agent_session_id='session-pinned-planner'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read pinned session");
    assert_eq!(session_state, "ACTIVE");
    assert_eq!(session_binding, BINDING_ID);
}

#[test]
fn durable_starting_planner_can_activate_after_its_binding_is_disabled() {
    let fixture = setup();
    seed_running_task_and_planner(&fixture, "STARTING");

    let disabled = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            2,
            "request-disable-during-planner-startup",
        ))
        .expect("disable commits after the durable planner reservation");
    assert!(!disabled.binding.enabled);

    let mut connection = Connection::open(database_path(&fixture.directory)).expect("open DB");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");
    connection
        .execute(
            "UPDATE agent_bindings SET lead_eligible=0, version=version+1 WHERE workspace_id=?1 AND agent_binding_id=?2",
            params![WORKSPACE_ID, BINDING_ID],
        )
        .expect("future lead eligibility can change after reservation");
    let mut session = load_agent_session(&connection, WORKSPACE_ID, "session-pinned-planner")
        .expect("read reserved planner")
        .expect("reserved planner exists");
    session.status = "ACTIVE".to_owned();
    session.last_event_at = Some(NOW.to_owned());
    session.version = 2;
    let task = load_task_view(&connection, WORKSPACE_ID, "task-pinned-planner")
        .expect("read pinned Task")
        .expect("Task exists");
    let state_ref = AggregateStateRef {
        blob: BlobRef {
            digest: format!("sha256:{}", "c".repeat(64)),
            size_bytes: 1,
            media_type: "application/vnd.litecow.agent-session+json".to_owned(),
        },
        entity_revision: 2,
        record_schema_version: 1,
    };
    let session_event = draft(
        "event-start-pinned-planner-after-disable",
        WORKSPACE_ID,
        "AgentSession",
        "session-pinned-planner",
        2,
        "agent.session.started.v1",
        serde_json::json!({
            "agent_session_id":"session-pinned-planner",
            "scope":{"kind":"TASK_PLANNING","task_id":"task-pinned-planner"},
            "agent_binding_id":BINDING_ID,
            "endpoint_id":ENDPOINT_ID,
            "runtime_id":RUNTIME_ID,
            "runtime_incarnation_id":INCARNATION_ID,
            "task_spec_revision":1,
            "session_state":"ACTIVE",
            "reported_at":NOW,
        }),
    );
    let activated = activate_task_planning_session_transaction(
        &mut connection,
        ActivateTaskPlanningSession {
            workspace_id: WORKSPACE_ID.to_owned(),
            agent_session_id: "session-pinned-planner".to_owned(),
            expected_session_version: 1,
            expected_task_version: 1,
            occurred_at: NOW.to_owned(),
            host_instance_id: "host-pinned-planner".to_owned(),
            native_session_ref: None,
            session_event,
            task_status_event: None,
            isolation_admission: None,
        },
        session,
        task,
        state_ref,
        None,
    )
    .expect("a committed STARTING reservation remains pinned through activation");

    assert_eq!(activated.session.status, "ACTIVE");
    assert_eq!(activated.session.agent_binding_id, BINDING_ID);
    let current_binding = fixture
        .store
        .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
        .expect("read binding after activation")
        .expect("binding remains available in active Workspace");
    assert!(
        !current_binding.enabled,
        "activation does not re-enable the binding"
    );
}

#[test]
fn nonusable_compatible_offer_cannot_create_an_agent_binding() {
    let fixture = setup();

    for readiness in ["NEEDS_AUTH", "UNAVAILABLE"] {
        let suffix = readiness.to_ascii_lowercase();
        let (profile_id, endpoint_id) = register_candidate_endpoint(&fixture, &suffix);
        publish_test_offer(&fixture, &endpoint_id, readiness);

        let binding = AgentBindingRecord {
            agent_binding_id: format!("binding-agent-binding-{suffix}"),
            workspace_id: WORKSPACE_ID.to_owned(),
            agent_profile_id: profile_id.clone(),
            runtime_id: None,
            endpoint_selection_policy: serde_json::json!({
                "mode":"AUTO_COMPATIBLE",
                "required_features":[],
                "preferred_topologies":["PROCESS_ADAPTER"]
            }),
            auth_ref: None,
            configuration: serde_json::json!({}),
            enabled: false,
            lead_eligible: true,
            created_at: NOW.to_owned(),
            version: 1,
        };
        let before = durable_counts(&fixture.directory);
        let audit_before = agent_binding_audit_count(&fixture.directory, "agent.binding.create");
        let request_id = format!("request-create-nonusable-{suffix}");

        let result = fixture
            .store
            .create_agent_binding(AgentBindingCreateRequest {
                request: WorkspaceCreateRequest {
                    principal_id: OWNER_ID.to_owned(),
                    request_id: request_id.clone(),
                    request_payload: serde_json::json!({
                        "operation":"agent.binding.create.v1",
                        "workspace_id":WORKSPACE_ID,
                        "agent_profile_id":profile_id
                    }),
                },
                binding: binding.clone(),
                now: NOW.to_owned(),
                event: draft(
                    &format!("event-{request_id}"),
                    WORKSPACE_ID,
                    "AgentBinding",
                    &binding.agent_binding_id,
                    1,
                    "agent.binding.created.v1",
                    serde_json::json!({
                        "agent_binding_id":binding.agent_binding_id,
                        "workspace_id":WORKSPACE_ID,
                        "agent_profile_id":binding.agent_profile_id,
                        "from_enabled":false,
                        "to_enabled":false,
                        "aggregate_version":1,
                        "requested_by":{"principal_id":OWNER_ID,"kind":"USER"}
                    }),
                ),
            });

        assert!(matches!(
            result,
            Err(StoreError::Invalid(message))
                if message.contains("no fresh compatible endpoint offer")
        ));
        assert_eq!(durable_counts(&fixture.directory), before);
        assert_eq!(
            agent_binding_audit_count(&fixture.directory, "agent.binding.create"),
            audit_before
        );
        assert_eq!(
            fixture
                .store
                .get_agent_binding(OWNER_ID, WORKSPACE_ID, &binding.agent_binding_id)
                .expect("check rejected binding"),
            None
        );
    }
}

#[test]
fn nonusable_compatible_offer_cannot_enable_an_agent_binding() {
    let fixture = setup();
    let disabled = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            fixture.binding.version,
            "request-disable-before-nonusable-offer",
        ))
        .expect("clear the current enablement state")
        .binding;

    for readiness in ["NEEDS_AUTH", "UNAVAILABLE"] {
        publish_test_offer(&fixture, ENDPOINT_ID, readiness);
        let before = durable_counts(&fixture.directory);
        let audit_before = agent_binding_audit_count(&fixture.directory, "agent.binding.enable");
        let request_id = format!(
            "request-enable-nonusable-{}",
            readiness.to_ascii_lowercase()
        );

        let result = fixture.store.enable_agent_binding(enable_request(
            &disabled,
            disabled.version,
            &request_id,
        ));

        assert!(matches!(
            result,
            Err(StoreError::Invalid(message))
                if message.contains("no fresh compatible endpoint offer")
        ));
        assert_eq!(durable_counts(&fixture.directory), before);
        assert_eq!(
            agent_binding_audit_count(&fixture.directory, "agent.binding.enable"),
            audit_before
        );
        assert_eq!(
            fixture
                .store
                .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
                .expect("read unchanged binding"),
            Some(disabled.clone())
        );
    }
}

#[test]
fn enable_rechecks_offer_after_blob_publication_before_sql_commit() {
    let fixture = setup();
    let disabled = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            fixture.binding.version,
            "request-disable-before-offer-race",
        ))
        .expect("binding is disabled before the race")
        .binding;
    let before = durable_counts(&fixture.directory);
    let audit_before = agent_binding_audit_count(&fixture.directory, "agent.binding.enable");
    let (published_tx, published_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let gated_store = SqliteWorkspaceStore::open(
        database_path(&fixture.directory),
        Arc::new(PausingAgentBindingBlobStore {
            inner: FileBlobStore::new(
                fixture.directory.path().join("blobs"),
                TestKeys([19_u8; 32]),
            ),
            published: published_tx,
            resume_put: Mutex::new(resume_rx),
        }),
        SqliteConfig {
            writer_queue_capacity: 8,
            busy_timeout: Duration::from_secs(2),
        },
    )
    .expect("gated SQLite store opens");

    let request = enable_request(&disabled, disabled.version, "request-enable-offer-race");
    let writer = gated_store.clone();
    let result = std::thread::spawn(move || writer.enable_agent_binding(request));

    published_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("state blob is published before the SQL transaction starts");
    let readiness_update = Connection::open(database_path(&fixture.directory))
        .map_err(|error| error.to_string())
        .and_then(|concurrent| {
            concurrent
                .busy_timeout(Duration::from_secs(2))
                .map_err(|error| error.to_string())?;
            concurrent
                .execute(
                    "UPDATE runtime_offers SET readiness = 'NEEDS_AUTH' WHERE runtime_id = ?1 AND runtime_incarnation_id = ?2 AND offer_kind = 'AGENT_ENDPOINT' AND offer_ref = ?3",
                    params![RUNTIME_ID, INCARNATION_ID, ENDPOINT_ID],
                )
                .map_err(|error| error.to_string())
        });
    let release_result = resume_tx.send(());
    assert!(release_result.is_ok(), "release the BlobStore writer");
    let operation_result = result.join().expect("AgentBinding writer thread exits");
    assert_eq!(
        readiness_update.expect("offer update commits without a SQL writer lock"),
        1
    );

    assert!(matches!(
        operation_result,
        Err(StoreError::Invalid(message))
            if message.contains("no fresh compatible endpoint offer")
    ));

    let after = durable_counts(&fixture.directory);
    assert_eq!(after.0, before.0, "the rejected enable emits no event");
    assert_eq!(after.1, before.1, "the rejected enable stores no receipt");
    assert_eq!(
        after.2,
        before.2 + 1,
        "the already-published immutable candidate may await delayed garbage collection"
    );
    assert_eq!(
        agent_binding_audit_count(&fixture.directory, "agent.binding.enable"),
        audit_before,
        "the rejected enable adds no security audit record"
    );
    assert_eq!(
        fixture
            .store
            .get_agent_binding(OWNER_ID, WORKSPACE_ID, BINDING_ID)
            .expect("read unchanged binding"),
        Some(disabled),
        "the authoritative transaction recheck preserves the disabled binding"
    );
}

#[test]
fn conversation_starting_session_recovery_uses_exclusive_keyset_pages() {
    let connection = Connection::open_in_memory().expect("open recovery-page test database");
    connection
        .execute_batch(
            "CREATE TABLE agent_sessions(
                agent_session_id TEXT, workspace_id TEXT, scope_kind TEXT,
                conversation_id TEXT, conversation_turn_id TEXT, task_id TEXT,
                task_spec_revision INTEGER, attempt_id TEXT, agent_binding_id TEXT,
                endpoint_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT,
                configuration_digest TEXT, harness_descriptor_digest TEXT, status TEXT,
                started_at TEXT, last_event_at TEXT, closed_at TEXT, version INTEGER
            );",
        )
        .expect("create the projected AgentSession table");
    for (session_id, workspace_id, scope_kind, status) in [
        ("session-c", "workspace-a", "CONVERSATION", "STARTING"),
        ("session-a", "workspace-a", "CONVERSATION", "STARTING"),
        ("session-b", "workspace-a", "CONVERSATION", "STARTING"),
        ("other-workspace", "workspace-b", "CONVERSATION", "STARTING"),
        ("settled", "workspace-a", "CONVERSATION", "LOST"),
        ("task-session", "workspace-a", "TASK_PLANNING", "STARTING"),
    ] {
        connection
            .execute(
                "INSERT INTO agent_sessions(
                    agent_session_id,workspace_id,scope_kind,conversation_id,
                    conversation_turn_id,task_id,task_spec_revision,attempt_id,
                    agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,
                    configuration_digest,harness_descriptor_digest,status,started_at,
                    last_event_at,closed_at,version
                ) VALUES (?1,?2,?3,'conversation','turn',NULL,NULL,NULL,
                    'binding','endpoint','runtime','incarnation',NULL,NULL,?4,
                    '2026-10-15T10:02:00Z','2026-10-15T10:02:00Z',NULL,1)",
                params![session_id, workspace_id, scope_kind, status],
            )
            .expect("insert a recovery-page fixture row");
    }

    let first_page = list_starting_conversation_agent_sessions(&connection, "workspace-a", None, 2)
        .expect("read the first bounded recovery page");
    assert_eq!(
        first_page
            .iter()
            .map(|session| session.agent_session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["session-a", "session-b"]
    );

    let second_page = list_starting_conversation_agent_sessions(
        &connection,
        "workspace-a",
        Some(first_page[1].agent_session_id.as_str()),
        2,
    )
    .expect("continue strictly after the last session ID");
    assert_eq!(
        second_page
            .iter()
            .map(|session| session.agent_session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["session-c"]
    );
    assert!(list_starting_conversation_agent_sessions(
        &connection,
        "workspace-a",
        Some("session-c"),
        2,
    )
    .expect("an exhausted keyset page is empty")
    .is_empty());
}

fn conversation_activation_fixture() -> (
    Fixture,
    storage_core::CommittedAgentSession,
    String,
    String,
    String,
    String,
) {
    use storage_core::conversation::{
        ConversationMessageRecord, ConversationRecord, ConversationStore, ConversationTurn,
        ConversationTurnStatus, ConversationTurnStore, CreateConversationCommit,
        CreateConversationTurnCommit, PresentationPreference, RuntimeExecutionFence,
    };
    use storage_core::{AgentHostInstanceRecord, AgentHostStore};

    let fixture = setup();
    let conversation_id = "conversation-activation";
    let turn_id = "turn-activation";
    let message_id = "message-activation";
    let session_id = "session-activation";
    let host_id = "host-activation";
    let conversation_store = crate::SqliteConversationStore::new(fixture.store.clone());

    let current = fixture
        .store
        .read_local_lifecycle_snapshot(RUNTIME_ID, INCARNATION_ID)
        .expect("read the registered Runtime lifecycle")
        .expect("the current local Runtime incarnation exists");
    fixture
        .store
        .transition_local_incarnation(RuntimeIncarnationStateUpdate {
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            expected_version: current.incarnation.version,
            recovery_state: "READY".to_owned(),
            availability: "ONLINE".to_owned(),
            observed_at: NOW.to_owned(),
            stopped_at: None,
        })
        .expect("Runtime lifecycle owner marks its incarnation ready");

    set_default(&fixture, Some(BINDING_ID), "request-activation-default", 2);
    let conversation = ConversationRecord {
        conversation_id: conversation_id.to_owned(),
        workspace_id: WORKSPACE_ID.to_owned(),
        title: None,
        active_agent_binding_id: None,
        version: 1,
        created_at: NOW.to_owned(),
    };
    conversation_store
        .create_conversation(CreateConversationCommit {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-create-activation-conversation".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"conversation.create.v1",
                    "workspace_id":WORKSPACE_ID,
                    "title":null
                }),
            },
            conversation: conversation.clone(),
            event: draft(
                "event-create-activation-conversation",
                WORKSPACE_ID,
                "Conversation",
                conversation_id,
                1,
                "conversation.created.v1",
                serde_json::json!({
                    "conversation_id":conversation_id,
                    "created_by":{"kind":"USER","principal_id":OWNER_ID}
                }),
            ),
        })
        .expect("Conversation is created");

    let author = serde_json::json!({"kind":"USER","principal_id":OWNER_ID});
    let content = serde_json::json!([{"kind":"TEXT","text":"Run the activation test"}]);
    let resource_refs = serde_json::json!([]);
    let message = ConversationMessageRecord {
        message_id: message_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        author: author.clone(),
        role: "USER".to_owned(),
        agent_session_id: None,
        agent_binding_id: None,
        turn_id: Some(turn_id.to_owned()),
        content: content.clone(),
        resource_refs: resource_refs.clone(),
        source_channel_ref: None,
        created_at: NOW.to_owned(),
    };
    let turn = ConversationTurn {
        turn_id: turn_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        user_message_id: message_id.to_owned(),
        agent_session_id: None,
        status: ConversationTurnStatus::Open,
        retry_ordinal: 0,
        presentation_preference: PresentationPreference::Auto,
        created_at: NOW.to_owned(),
        settled_at: None,
        version: 1,
    };
    let content_digest = digest(&canonical_json(&content).expect("canonical message content"));
    conversation_store
        .create_conversation_turn(CreateConversationTurnCommit {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-create-activation-turn".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"conversation.turn.create.v1",
                    "workspace_id":WORKSPACE_ID,
                    "conversation_id":conversation_id,
                    "turn_id":turn_id,
                    "message_id":message_id,
                    "author":author,
                    "content":content,
                    "resource_refs":resource_refs,
                    "presentation_preference":"AUTO"
                }),
            },
            principal_id: OWNER_ID.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            runtime_fence: RuntimeExecutionFence {
                runtime_id: RUNTIME_ID.to_owned(),
                runtime_incarnation_id: INCARNATION_ID.to_owned(),
            },
            message,
            turn,
            message_event: draft(
                "event-message-activation",
                WORKSPACE_ID,
                "Conversation",
                conversation_id,
                2,
                "conversation.message.added.v1",
                serde_json::json!({
                    "message_id":message_id,
                    "conversation_id":conversation_id,
                    "author":{"kind":"USER","principal_id":OWNER_ID},
                    "content_digest":content_digest,
                    "resource_refs":[]
                }),
            ),
            turn_event: draft(
                "event-turn-created-activation",
                WORKSPACE_ID,
                "ConversationTurn",
                turn_id,
                1,
                "conversation.turn.created.v2",
                serde_json::json!({
                    "turn_id":turn_id,
                    "conversation_id":conversation_id,
                    "user_message_id":message_id,
                    "agent_binding_id":BINDING_ID,
                    "aggregate_version":1,
                    "presentation_preference":"AUTO"
                }),
            ),
        })
        .expect("OPEN turn is committed");

    let start = ConversationAgentSessionStart {
        request: WorkspaceCreateRequest {
            principal_id: OWNER_ID.to_owned(),
            request_id: "request-start-activation-session".to_owned(),
            request_payload: serde_json::json!({
                "operation":"agent-session.start-conversation.v1",
                "workspace_id":WORKSPACE_ID,
                "conversation_id":conversation_id,
                "conversation_turn_id":turn_id,
                "agent_session_id":session_id
            }),
        },
        session: AgentSessionRecord {
            agent_session_id: session_id.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            scope_kind: "CONVERSATION".to_owned(),
            conversation_id: Some(conversation_id.to_owned()),
            conversation_turn_id: Some(turn_id.to_owned()),
            task_id: None,
            task_spec_revision: None,
            attempt_id: None,
            agent_binding_id: BINDING_ID.to_owned(),
            endpoint_id: ENDPOINT_ID.to_owned(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            configuration_digest: None,
            harness_descriptor_digest: None,
            status: "STARTING".to_owned(),
            started_at: NOW.to_owned(),
            last_event_at: Some(NOW.to_owned()),
            closed_at: None,
            version: 1,
        },
        event: draft(
            "event-session-starting-activation",
            WORKSPACE_ID,
            "AgentSession",
            session_id,
            1,
            "agent.session.starting.v1",
            serde_json::json!({
                "agent_session_id":session_id,
                "task_spec_revision":null,
                "scope":{
                    "kind":"CONVERSATION",
                    "conversation_id":conversation_id,
                    "conversation_turn_id":turn_id
                },
                "agent_binding_id":BINDING_ID,
                "endpoint_id":ENDPOINT_ID,
                "runtime_id":RUNTIME_ID,
                "runtime_incarnation_id":INCARNATION_ID,
                "session_state":"STARTING",
                "reported_at":NOW
            }),
        ),
    };
    let reserved = fixture
        .store
        .start_conversation_agent_session(start)
        .expect("matching Conversation session is reserved");

    fixture
        .store
        .create_agent_host_instance(AgentHostInstanceRecord {
            host_instance_id: host_id.to_owned(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            agent_profile_id: PROFILE_ID.to_owned(),
            endpoint_id: ENDPOINT_ID.to_owned(),
            hosting_mode: "LOCAL_PER_SESSION".to_owned(),
            state: "STARTING".to_owned(),
            process_identity_ref: None,
            ownership: "LITECOWORK".to_owned(),
            started_at: NOW.to_owned(),
            last_used_at: NOW.to_owned(),
            idle_since: None,
        })
        .expect("local AgentHost starts");
    fixture
        .store
        .transition_agent_host_instance(
            RUNTIME_ID,
            INCARNATION_ID,
            host_id,
            "STARTING",
            "READY",
            NOW,
            Some("process-activation"),
        )
        .expect("adapter host reports ready");

    (
        fixture,
        reserved,
        conversation_id.to_owned(),
        turn_id.to_owned(),
        session_id.to_owned(),
        host_id.to_owned(),
    )
}

#[test]
fn agent_host_requires_stopping_before_terminal_state() {
    use storage_core::AgentHostStore;

    for from in ["STARTING", "READY", "BUSY", "DEGRADED"] {
        assert!(
            !valid_agent_host_transition(from, "STOPPED"),
            "{from} must not jump directly to STOPPED"
        );
    }
    assert!(!valid_agent_host_transition("STARTING", "STOPPING"));
    assert!(valid_agent_host_transition("READY", "STOPPING"));
    assert!(valid_agent_host_transition("DEGRADED", "STOPPING"));
    assert!(valid_agent_host_transition("STOPPING", "STOPPED"));

    let (fixture, _, _, _, _, host_id) = conversation_activation_fixture();
    let direct_stop = fixture.store.transition_agent_host_instance(
        RUNTIME_ID,
        INCARNATION_ID,
        &host_id,
        "READY",
        "STOPPED",
        NOW,
        None,
    );
    assert!(
        direct_stop.is_err(),
        "READY must enter STOPPING before it can become STOPPED"
    );
    assert_eq!(
        fixture
            .store
            .get_agent_host_instance(RUNTIME_ID, INCARNATION_ID, &host_id)
            .expect("read unchanged AgentHost")
            .expect("AgentHost exists")
            .state,
        "READY",
        "a refused transition must not mutate the host"
    );

    let stopping = fixture
        .store
        .transition_agent_host_instance(
            RUNTIME_ID,
            INCARNATION_ID,
            &host_id,
            "READY",
            "STOPPING",
            NOW,
            None,
        )
        .expect("persist STOPPING before shutdown");
    assert_eq!(stopping.state, "STOPPING");
    let stopped = fixture
        .store
        .transition_agent_host_instance(
            RUNTIME_ID,
            INCARNATION_ID,
            &host_id,
            "STOPPING",
            "STOPPED",
            NOW,
            None,
        )
        .expect("observed exit may settle STOPPING to STOPPED");
    assert_eq!(stopped.state, "STOPPED");
}

#[test]
fn prior_agent_host_history_is_bounded_keyset_paged_and_excludes_current_incarnation() {
    use storage_core::AgentHostStore;

    let fixture = setup();
    let connection = Connection::open(database_path(&fixture.directory))
        .expect("open Runtime-local host history fixture");
    connection
        .pragma_update(None, "foreign_keys", "OFF")
        .expect("seed isolated prior-incarnation rows without unrelated FK fixtures");
    for (host_id, incarnation_id, started_at) in [
        (
            "prior-host-a",
            "prior-incarnation-a",
            "2026-10-01T00:00:00Z",
        ),
        (
            "prior-host-b",
            "prior-incarnation-b",
            "2026-10-02T00:00:00Z",
        ),
        ("current-host", INCARNATION_ID, "2026-10-03T00:00:00Z"),
    ] {
        connection
            .execute(
                "INSERT INTO agent_host_instances(
                    host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,
                    endpoint_id,hosting_mode,state,process_identity_ref,ownership,
                    started_at,last_used_at,idle_since
                 ) VALUES (?1,?2,?3,?4,?5,'LOCAL_PER_SESSION','READY',NULL,'LITECOWORK',?6,?6,NULL)",
                params![
                    host_id,
                    RUNTIME_ID,
                    incarnation_id,
                    PROFILE_ID,
                    ENDPOINT_ID,
                    started_at
                ],
            )
            .expect("insert scoped AgentHostInstance row");
    }
    drop(connection);

    let first = fixture
        .store
        .list_prior_agent_host_instances(RUNTIME_ID, INCARNATION_ID, None, None, 1)
        .expect("first bounded host-history page");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].host_instance_id, "prior-host-a");
    let second = fixture
        .store
        .list_prior_agent_host_instances(
            RUNTIME_ID,
            INCARNATION_ID,
            Some(&first[0].started_at),
            Some(&first[0].host_instance_id),
            1,
        )
        .expect("second bounded host-history page");
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].host_instance_id, "prior-host-b");
    assert!(
        fixture
            .store
            .list_prior_agent_host_instances(
                RUNTIME_ID,
                INCARNATION_ID,
                Some(&second[0].started_at),
                Some(&second[0].host_instance_id),
                1,
            )
            .expect("exhausted prior host-history page")
            .is_empty()
    );
    assert!(
        fixture
            .store
            .list_prior_agent_host_instances(RUNTIME_ID, INCARNATION_ID, None, None, 101)
            .is_err()
    );
}

#[test]
fn conversation_activation_commits_session_turn_and_local_host_binding_atomically() {
    use storage_core::AgentSessionStore;
    use storage_core::conversation::ConversationTurnStatus;

    let (fixture, reserved, conversation_id, turn_id, session_id, host_id) =
        conversation_activation_fixture();
    let canonical_now = "2026-10-15T10:02:00.000000000Z";
    assert_eq!(reserved.session.started_at, canonical_now);
    assert_eq!(
        reserved.session.last_event_at.as_deref(),
        Some(canonical_now)
    );
    assert_eq!(reserved.event.payload["reported_at"], json!(canonical_now));

    let activation_for = |session_event_id: &str,
                          turn_event_id: &str,
                          activation_host_id: &str,
                          expected_turn_version: u64,
                          native_session_ref: &str| {
        storage_core::ActivateConversationAgentSession {
            principal_id: OWNER_ID.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            agent_session_id: session_id.clone(),
            expected_session_version: 1,
            expected_turn_version,
            occurred_at: NOW.to_owned(),
            host_instance_id: activation_host_id.to_owned(),
            native_session_ref: Some(native_session_ref.to_owned()),
            session_event: draft(
                session_event_id,
                WORKSPACE_ID,
                "AgentSession",
                &session_id,
                2,
                "agent.session.started.v1",
                serde_json::json!({
                    "agent_session_id":session_id,
                    "task_spec_revision":null,
                    "scope":{
                        "kind":"CONVERSATION",
                        "conversation_id":conversation_id,
                        "conversation_turn_id":turn_id
                    },
                    "agent_binding_id":BINDING_ID,
                    "endpoint_id":ENDPOINT_ID,
                    "runtime_id":RUNTIME_ID,
                    "runtime_incarnation_id":INCARNATION_ID,
                    "session_state":"ACTIVE",
                    "reported_at":NOW
                }),
            ),
            turn_event: draft(
                turn_event_id,
                WORKSPACE_ID,
                "ConversationTurn",
                &turn_id,
                2,
                "conversation.turn.status.changed.v1",
                serde_json::json!({
                    "turn_id":turn_id,
                    "from":"OPEN",
                    "to":"RUNNING",
                    "reason_code":"SESSION_READY",
                    "agent_session_id":session_id,
                    "aggregate_version":2
                }),
            ),
        }
    };

    let request_with_handle = activation_for(
        "event-session-started-redaction-probe",
        "event-turn-running-redaction-probe",
        &host_id,
        1,
        "native-handle-request-secret",
    );
    let debug_request = format!("{request_with_handle:?}");
    let serialized_request =
        serde_json::to_string(&request_with_handle).expect("activation request is serializable");
    assert!(!debug_request.contains("native-handle-request-secret"));
    assert!(debug_request.contains("native_session_ref_present: true"));
    assert!(!serialized_request.contains("native-handle-request-secret"));
    assert!(!serialized_request.contains("native_session_ref"));
    let deserialized_request: storage_core::ActivateConversationAgentSession =
        serde_json::from_str(&serialized_request).expect("serialized activation request parses");
    assert!(deserialized_request.native_session_ref.is_none());

    assert!(
        fixture
            .store
            .activate_conversation_agent_session(activation_for(
                "event-session-started-stale",
                "event-turn-running-stale",
                &host_id,
                99,
                "native-handle-stale"
            ))
            .is_err()
    );
    assert!(
        fixture
            .store
            .activate_conversation_agent_session(activation_for(
                "event-session-started-wrong-host",
                "event-turn-running-wrong-host",
                "wrong-host",
                1,
                "native-handle-wrong-host"
            ))
            .is_err()
    );

    let mut foreign_owner = activation_for(
        "event-session-started-foreign-owner",
        "event-turn-running-foreign-owner",
        &host_id,
        1,
        "native-handle-foreign-owner",
    );
    foreign_owner.principal_id = "another-principal".to_owned();
    assert!(
        fixture
            .store
            .activate_conversation_agent_session(foreign_owner)
            .is_err()
    );

    fixture
        .store
        .transition_agent_host_instance(
            RUNTIME_ID,
            INCARNATION_ID,
            &host_id,
            "READY",
            "DEGRADED",
            NOW,
            Some("process-activation-degraded"),
        )
        .expect("the reserved host can become degraded during adapter startup");
    assert!(
        fixture
            .store
            .activate_conversation_agent_session(activation_for(
                "event-session-started-degraded-host",
                "event-turn-running-degraded-host",
                &host_id,
                1,
                "native-handle-degraded-host",
            ))
            .is_err()
    );
    fixture
        .store
        .transition_agent_host_instance(
            RUNTIME_ID,
            INCARNATION_ID,
            &host_id,
            "DEGRADED",
            "READY",
            NOW,
            Some("process-activation-restored"),
        )
        .expect("host readiness is restored for the successful path");

    let mut malformed_event = activation_for(
        "event-session-started-malformed",
        "event-turn-running-malformed",
        &host_id,
        1,
        "native-handle-malformed",
    );
    malformed_event.session_event.payload["scope"]["conversation_turn_id"] =
        Value::String("another-turn".to_owned());
    assert!(
        fixture
            .store
            .activate_conversation_agent_session(malformed_event)
            .is_err()
    );

    let mut event_collision = activation_for(
        "event-session-started-collision",
        "event-turn-created-activation",
        &host_id,
        1,
        "native-handle-collision",
    );
    event_collision.turn_event.event_id = "event-turn-created-activation".to_owned();
    assert!(
        fixture
            .store
            .activate_conversation_agent_session(event_collision)
            .is_err()
    );

    let connection = Connection::open(database_path(&fixture.directory))
        .expect("inspect rollback before the successful activation");
    let before_success: (String, String, String, i64) = connection
        .query_row(
            "SELECT s.status,t.status,h.state,
                    (SELECT COUNT(*) FROM agent_session_host_bindings b
                     WHERE b.agent_session_id=s.agent_session_id)
             FROM agent_sessions s
             JOIN conversation_turns t ON t.turn_id=s.conversation_turn_id
             JOIN agent_host_instances h ON h.host_instance_id=?2
             WHERE s.workspace_id=?1 AND s.agent_session_id=?3",
            params![WORKSPACE_ID, host_id, session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("read unchanged session, turn, and host after rejected activations");
    assert_eq!(
        before_success,
        ("STARTING".into(), "OPEN".into(), "READY".into(), 0)
    );
    drop(connection);

    let activated = fixture
        .store
        .activate_conversation_agent_session(activation_for(
            "event-session-started-activation",
            "event-turn-running-activation",
            &host_id,
            1,
            "native-handle-activation",
        ))
        .expect("observed readiness activates the exact pinned turn");
    assert_eq!(activated.session.status, "ACTIVE");
    assert_eq!(activated.session.version, 2);
    assert_eq!(activated.turn.status, ConversationTurnStatus::Running);
    assert_eq!(activated.turn.version, 2);
    assert_eq!(
        activated.turn.agent_session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        activated.session_event.event_type,
        "agent.session.started.v1"
    );
    assert_eq!(
        activated.turn_event.event_type,
        "conversation.turn.status.changed.v1"
    );
    let serialized_result =
        serde_json::to_string(&activated).expect("activation result is serializable");
    assert!(
        !serialized_result.contains("native-handle-activation"),
        "the opaque native session handle never enters the committed result"
    );

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("inspect committed activation");
    let committed_rows: (String, String, String, Option<String>, i64) = connection
        .query_row(
            "SELECT s.status,t.status,h.state,b.native_session_ref,
                    (SELECT COUNT(*) FROM domain_events e
                     WHERE (e.entity_id=s.agent_session_id AND e.type='agent.session.started.v1')
                        OR (e.entity_id=t.turn_id AND e.type='conversation.turn.status.changed.v1'))
             FROM agent_sessions s
             JOIN conversation_turns t ON t.turn_id=s.conversation_turn_id
             JOIN agent_session_host_bindings b ON b.agent_session_id=s.agent_session_id
             JOIN agent_host_instances h ON h.host_instance_id=b.host_instance_id
             WHERE s.workspace_id=?1 AND s.agent_session_id=?2 AND t.turn_id=?3",
            params![WORKSPACE_ID, session_id, turn_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .expect("read committed activation rows");
    assert_eq!(
        committed_rows,
        (
            "ACTIVE".into(),
            "RUNNING".into(),
            "BUSY".into(),
            Some("native-handle-activation".into()),
            2
        )
    );
    let event_payloads = {
        let mut statement = connection
            .prepare(
                "SELECT payload_json FROM domain_events
                 WHERE event_id IN ('event-session-started-activation','event-turn-running-activation')
                 ORDER BY event_id",
            )
            .expect("prepare activation event query");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query activation event payloads")
            .map(|row| row.expect("activation payload"))
            .collect::<Vec<_>>()
    };
    assert_eq!(event_payloads.len(), 2);
    assert!(
        event_payloads
            .iter()
            .all(|payload| !payload.contains("native-handle-activation")),
        "native handle is absent from both durable domain events"
    );
    drop(connection);

    assert_eq!(
        reserved.session.status, "STARTING",
        "the activation result is distinct from the reservation receipt"
    );
}

#[test]
fn conversation_agent_response_commit_settles_turn_and_session_atomically() {
    use storage_core::conversation::{
        CommitConversationAgentResponse, ConversationMessageRecord, ConversationTurnStatus,
        ConversationTurnStore,
    };
    use storage_core::{AgentSessionStore, WorkspaceCreateRequest};

    let (fixture, _reserved, conversation_id, turn_id, session_id, host_id) =
        conversation_activation_fixture();

    // 1. Activate session & turn so turn is RUNNING (v2) and session is ACTIVE (v2)
    let activation = storage_core::ActivateConversationAgentSession {
        principal_id: OWNER_ID.to_owned(),
        workspace_id: WORKSPACE_ID.to_owned(),
        agent_session_id: session_id.clone(),
        expected_session_version: 1,
        expected_turn_version: 1,
        occurred_at: NOW.to_owned(),
        host_instance_id: host_id.clone(),
        native_session_ref: Some("ephemeral-native-session-token".to_owned()),
        session_event: draft(
            "event-session-started-test",
            WORKSPACE_ID,
            "AgentSession",
            &session_id,
            2,
            "agent.session.started.v1",
            serde_json::json!({
                "agent_session_id": session_id,
                "task_spec_revision": null,
                "scope": {
                    "kind": "CONVERSATION",
                    "conversation_id": conversation_id,
                    "conversation_turn_id": turn_id,
                },
                "agent_binding_id": BINDING_ID,
                "endpoint_id": ENDPOINT_ID,
                "runtime_id": RUNTIME_ID,
                "runtime_incarnation_id": INCARNATION_ID,
                "session_state": "ACTIVE",
                "reported_at": NOW,
            }),
        ),
        turn_event: draft(
            "event-turn-running-test",
            WORKSPACE_ID,
            "ConversationTurn",
            &turn_id,
            2,
            "conversation.turn.status.changed.v1",
            serde_json::json!({
                "turn_id": turn_id,
                "from": "OPEN",
                "to": "RUNNING",
                "reason_code": "SESSION_READY",
                "agent_session_id": session_id,
                "aggregate_version": 2,
            }),
        ),
    };

    let activated = fixture
        .store
        .activate_conversation_agent_session(activation)
        .expect("activation succeeds");
    assert_eq!(activated.turn.status, ConversationTurnStatus::Running);
    assert_eq!(activated.turn.version, 2);
    assert_eq!(activated.session.status, "ACTIVE");
    assert_eq!(activated.session.version, 2);

    let conv_store = crate::conversations::SqliteConversationStore::new(fixture.store.clone());

    // 2. Build commit request helper
    let make_commit = |req_id: &str,
                       msg_id: &str,
                       expected_turn_v: u64,
                       expected_sess_v: u64,
                       principal: &str| {
        CommitConversationAgentResponse {
            request: WorkspaceCreateRequest {
                principal_id: principal.to_owned(),
                request_id: req_id.to_owned(),
                request_payload: serde_json::json!({ "answer": "Done!" }),
            },
            principal_id: principal.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            conversation_id: conversation_id.clone(),
            turn_id: turn_id.clone(),
            agent_session_id: session_id.clone(),
            expected_turn_version: expected_turn_v,
            expected_session_version: expected_sess_v,
            retry_ordinal: 0,
            provider_response_id: "provider-response-1".to_owned(),
            usage: Some(storage_core::conversation::ConversationTurnUsage {
                attribution_source:
                    storage_core::conversation::UsageAttributionSource::ProviderReported,
                input_tokens: 11,
                output_tokens: 7,
            }),
            turn_status: ConversationTurnStatus::Completed,
            message: ConversationMessageRecord {
                message_id: msg_id.to_owned(),
                conversation_id: conversation_id.clone(),
                author: serde_json::json!({ "kind": "AGENT", "agent_binding_id": BINDING_ID }),
                role: "AGENT".to_owned(),
                agent_session_id: Some(session_id.clone()),
                agent_binding_id: Some(BINDING_ID.to_owned()),
                turn_id: Some(turn_id.clone()),
                content: serde_json::json!([{ "kind": "TEXT", "text": "Task completed successfully." }]),
                resource_refs: serde_json::json!([]),
                source_channel_ref: None,
                created_at: NOW.to_owned(),
            },
            message_event: draft(
                &format!("event-msg-added-{req_id}"),
                WORKSPACE_ID,
                "Conversation",
                &conversation_id,
                3,
                "conversation.message.added.v1",
                serde_json::json!({
                    "conversation_id": conversation_id,
                    "message_id": msg_id,
                    "role": "AGENT",
                }),
            ),
            turn_event: draft(
                &format!("event-turn-settled-{req_id}"),
                WORKSPACE_ID,
                "ConversationTurn",
                &turn_id,
                3,
                "conversation.turn.settled.v1",
                serde_json::json!({
                    "turn_id": turn_id,
                    "from": "RUNNING",
                    "to": "COMPLETED",
                    "aggregate_version": 3,
                }),
            ),
            session_event: draft(
                &format!("event-session-closed-{req_id}"),
                WORKSPACE_ID,
                "AgentSession",
                &session_id,
                3,
                "agent.session.closed.v1",
                serde_json::json!({
                    "agent_session_id": session_id,
                    "from": "ACTIVE",
                    "to": "CLOSED",
                    "aggregate_version": 3,
                }),
            ),
        }
    };

    // User-request waiting states have their own immutable response and continuation
    // operations (B-06); they are not final Agent response commits (B-04).
    for (request_id, message_id, status) in [
        (
            "req-waiting-user",
            "msg-waiting-user",
            ConversationTurnStatus::WaitingUser,
        ),
        (
            "req-waiting-dependency",
            "msg-waiting-dependency",
            ConversationTurnStatus::WaitingDependency,
        ),
    ] {
        let mut waiting = make_commit(request_id, message_id, 2, 2, OWNER_ID);
        waiting.turn_status = status;
        let error = conv_store
            .commit_conversation_agent_response(waiting)
            .expect_err("B-04 response commit must reject a nonterminal waiting state");
        assert!(matches!(
            error,
            storage_core::StoreError::Invalid(message)
                if message == "Conversation response commit requires a terminal turn status"
        ));
    }
    let conn = Connection::open(database_path(&fixture.directory)).expect("open db");
    let (agent_messages, response_commits, waiting_receipts, turn_status, session_status): (
        i64,
        i64,
        i64,
        String,
        String,
    ) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM conversation_messages WHERE role='AGENT' AND turn_id=?1),
                    (SELECT COUNT(*) FROM conversation_response_commits WHERE turn_id=?1),
                    (SELECT COUNT(*) FROM request_dedup WHERE request_id IN ('req-waiting-user','req-waiting-dependency')),
                    (SELECT status FROM conversation_turns WHERE turn_id=?1),
                    (SELECT status FROM agent_sessions WHERE agent_session_id=?2)",
            params![turn_id, session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .expect("query unchanged state after rejected waiting commits");
    assert_eq!(
        (agent_messages, response_commits, waiting_receipts),
        (0, 0, 0)
    );
    assert_eq!(turn_status, "RUNNING");
    assert_eq!(session_status, "ACTIVE");
    drop(conn);

    // Stale turn version fails
    assert!(
        conv_store
            .commit_conversation_agent_response(make_commit(
                "req-stale-turn",
                "msg-1",
                1,
                2,
                OWNER_ID
            ))
            .is_err()
    );

    // Stale session version fails
    assert!(
        conv_store
            .commit_conversation_agent_response(make_commit(
                "req-stale-sess",
                "msg-1",
                2,
                1,
                OWNER_ID
            ))
            .is_err()
    );

    // Foreign principal fails
    assert!(
        conv_store
            .commit_conversation_agent_response(make_commit(
                "req-foreign",
                "msg-1",
                2,
                2,
                "foreign-user"
            ))
            .is_err()
    );

    // Successful commit
    let committed = conv_store
        .commit_conversation_agent_response(make_commit("req-ok", "msg-agent-1", 2, 2, OWNER_ID))
        .expect("commit_conversation_agent_response succeeds");

    assert_eq!(committed.message.message_id, "msg-agent-1");
    assert_eq!(committed.message.role, "AGENT");
    assert_eq!(committed.turn.status, ConversationTurnStatus::Completed);
    assert_eq!(committed.turn.version, 3);
    assert!(committed.turn.settled_at.is_some());
    assert_eq!(committed.session.status, "CLOSED");
    assert_eq!(committed.session.version, 3);
    assert!(committed.session.closed_at.is_some());

    // Verify database state directly
    let conn = Connection::open(database_path(&fixture.directory)).expect("open db");
    let (msg_count, turn_status, sess_status, binding_count, host_state): (i64, String, String, i64, String) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM conversation_messages WHERE message_id='msg-agent-1' AND role='AGENT'),
                    (SELECT status FROM conversation_turns WHERE turn_id=?1),
                    (SELECT status FROM agent_sessions WHERE agent_session_id=?2),
                    (SELECT COUNT(*) FROM agent_session_host_bindings WHERE agent_session_id=?2),
                    (SELECT state FROM agent_host_instances WHERE host_instance_id=?3)",
            params![turn_id, session_id, host_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .expect("query committed state");

    assert_eq!(msg_count, 1, "AGENT message must be inserted");
    assert_eq!(turn_status, "COMPLETED", "turn must be settled COMPLETED");
    assert_eq!(sess_status, "CLOSED", "session must be CLOSED");
    assert_eq!(binding_count, 0, "ephemeral host binding must be deleted");
    assert_eq!(
        host_state, "READY",
        "host instance state must be restored to READY"
    );
    drop(conn);

    // Replay with exact same request returns identical receipt
    let replay = conv_store
        .commit_conversation_agent_response(make_commit("req-ok", "msg-agent-1", 2, 2, OWNER_ID))
        .expect("idempotent replay succeeds");
    assert_eq!(replay.message.message_id, "msg-agent-1");
    assert_eq!(replay.turn.version, 3);
    assert_eq!(replay.session.status, "CLOSED");

    // The same response identity under a fresh request id replays the stored receipt
    // (AC-026) even though the turn and session have moved on.
    let same_identity = conv_store
        .commit_conversation_agent_response(make_commit(
            "req-ok-retried",
            "msg-agent-other-id",
            2,
            2,
            OWNER_ID,
        ))
        .expect("same provider response identity replays the stored receipt");
    assert_eq!(same_identity.message.message_id, "msg-agent-1");

    // A different provider response for the same turn and retry ordinal is rejected
    // and writes nothing.
    let mut different = make_commit("req-different", "msg-agent-2", 2, 2, OWNER_ID);
    different.provider_response_id = "provider-response-2".to_owned();
    assert!(
        conv_store
            .commit_conversation_agent_response(different)
            .is_err()
    );
    let conn = Connection::open(database_path(&fixture.directory)).expect("open db");
    let (messages, identities, usage): (i64, i64, (String, i64, i64)) = (
        conn.query_row(
            "SELECT COUNT(*) FROM conversation_messages WHERE role='AGENT' AND turn_id=?1",
            params![turn_id],
            |row| row.get(0),
        )
        .expect("count agent messages"),
        conn.query_row(
            "SELECT COUNT(*) FROM conversation_response_commits WHERE turn_id=?1",
            params![turn_id],
            |row| row.get(0),
        )
        .expect("count commit identities"),
        conn.query_row(
            "SELECT attribution_source,input_tokens,output_tokens FROM conversation_turn_usage_records WHERE turn_id=?1",
            params![turn_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("usage record"),
    );
    assert_eq!((messages, identities), (1, 1));
    assert_eq!(usage, ("PROVIDER_REPORTED".to_owned(), 11, 7));
    let intent_state: String = conn
        .query_row(
            "SELECT state FROM conversation_dispatch_intents WHERE turn_id=?1 AND retry_ordinal=0",
            params![turn_id],
            |row| row.get(0),
        )
        .expect("dispatch intent");
    assert_eq!(intent_state, "SETTLED");
}

#[test]
fn conversation_host_resolution_uses_turn_pinned_binding_after_selection_changes() {
    use storage_core::conversation::{
        CommittedConversationTurn, ConversationMessageRecord, ConversationRecord,
        ConversationStore, ConversationTurn, ConversationTurnStatus, ConversationTurnStore,
        CreateConversationCommit, CreateConversationTurnCommit, PresentationPreference,
        ResolvedConversationHost, RuntimeExecutionFence, SetConversationAgentBinding,
    };

    let fixture = setup();
    let current = fixture
        .store
        .read_local_lifecycle_snapshot(RUNTIME_ID, INCARNATION_ID)
        .expect("read the registered Runtime lifecycle")
        .expect("the current local Runtime incarnation exists");
    fixture
        .store
        .transition_local_incarnation(RuntimeIncarnationStateUpdate {
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            expected_version: current.incarnation.version,
            recovery_state: "READY".to_owned(),
            availability: "ONLINE".to_owned(),
            observed_at: NOW.to_owned(),
            stopped_at: None,
        })
        .expect("Runtime lifecycle owner marks its incarnation ready");

    let conversation_id = "conversation-host-resolution";
    let conversation_store = crate::SqliteConversationStore::new(fixture.store.clone());
    let conversation = ConversationRecord {
        conversation_id: conversation_id.to_owned(),
        workspace_id: WORKSPACE_ID.to_owned(),
        title: None,
        active_agent_binding_id: None,
        version: 1,
        created_at: NOW.to_owned(),
    };
    conversation_store
        .create_conversation(CreateConversationCommit {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-create-host-resolution".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"conversation.create.v1",
                    "workspace_id":WORKSPACE_ID,
                    "title":null
                }),
            },
            conversation: conversation.clone(),
            event: draft(
                "event-create-host-resolution",
                WORKSPACE_ID,
                "Conversation",
                conversation_id,
                1,
                "conversation.created.v1",
                serde_json::json!({
                    "conversation_id":conversation_id,
                    "created_by":{"kind":"USER","principal_id":OWNER_ID}
                }),
            ),
        })
        .expect("Conversation is created");

    conversation_store
        .set_conversation_agent_binding_idempotent(SetConversationAgentBinding {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-select-original-agent".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"conversation.agent_binding.set.v1",
                    "workspace_id":WORKSPACE_ID,
                    "conversation_id":conversation_id,
                    "expected_version":1,
                    "agent_binding_id":BINDING_ID
                }),
            },
            principal_id: OWNER_ID.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            conversation_id: conversation_id.to_owned(),
            expected_version: 1,
            agent_binding_id: Some(BINDING_ID.to_owned()),
            event: draft(
                "event-select-original-agent",
                WORKSPACE_ID,
                "Conversation",
                conversation_id,
                2,
                "conversation.agent_binding.changed.v1",
                serde_json::json!({}),
            ),
        })
        .expect("original AgentBinding is selected");

    let message_id = "message-host-resolution";
    let turn_id = "turn-host-resolution";
    let author = serde_json::json!({"kind":"USER","principal_id":OWNER_ID});
    let content = serde_json::json!([{"kind":"TEXT","text":"Keep this turn on agent A."}]);
    let resource_refs = serde_json::json!([]);
    let presentation_preference = PresentationPreference::Auto;
    let message = ConversationMessageRecord {
        message_id: message_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        author: author.clone(),
        role: "USER".to_owned(),
        agent_session_id: None,
        agent_binding_id: None,
        turn_id: Some(turn_id.to_owned()),
        content: content.clone(),
        resource_refs: resource_refs.clone(),
        source_channel_ref: None,
        created_at: NOW.to_owned(),
    };
    let turn = ConversationTurn {
        turn_id: turn_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        user_message_id: message_id.to_owned(),
        agent_session_id: None,
        status: ConversationTurnStatus::Open,
        retry_ordinal: 0,
        presentation_preference,
        created_at: NOW.to_owned(),
        settled_at: None,
        version: 1,
    };
    let message_digest = digest(&canonical_json(&content).expect("canonical message content"));
    let committed: CommittedConversationTurn = conversation_store
        .create_conversation_turn(CreateConversationTurnCommit {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-turn-host-resolution".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"conversation.turn.create.v1",
                    "workspace_id":WORKSPACE_ID,
                    "conversation_id":conversation_id,
                    "turn_id":turn_id,
                    "message_id":message_id,
                    "author":author,
                    "content":content,
                    "resource_refs":resource_refs,
                    "presentation_preference":"AUTO"
                }),
            },
            principal_id: OWNER_ID.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            runtime_fence: RuntimeExecutionFence {
                runtime_id: RUNTIME_ID.to_owned(),
                runtime_incarnation_id: INCARNATION_ID.to_owned(),
            },
            message,
            turn,
            message_event: draft(
                "event-message-host-resolution",
                WORKSPACE_ID,
                "Conversation",
                conversation_id,
                3,
                "conversation.message.added.v1",
                serde_json::json!({
                    "message_id":message_id,
                    "conversation_id":conversation_id,
                    "author":{"kind":"USER","principal_id":OWNER_ID},
                    "content_digest":message_digest,
                    "resource_refs":[]
                }),
            ),
            turn_event: draft(
                "event-turn-host-resolution",
                WORKSPACE_ID,
                "ConversationTurn",
                turn_id,
                1,
                "conversation.turn.created.v2",
                serde_json::json!({
                    "turn_id":turn_id,
                    "conversation_id":conversation_id,
                    "user_message_id":message_id,
                    "agent_binding_id":BINDING_ID,
                    "aggregate_version":1,
                    "presentation_preference":"AUTO"
                }),
            ),
        })
        .expect("turn is committed");
    assert_eq!(committed.turn.status, ConversationTurnStatus::Open);

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("seed newly selected binding");
    connection
        .execute(
            "INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES('profile-next-host','test-provider','Next Agent',?1)",
            [NOW],
        )
        .expect("next agent profile exists");
    connection
        .execute(
            "INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,auth_ref,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-next-host',?1,'profile-next-host',NULL,'{}',NULL,'{}',1,1,?2,1)",
            params![WORKSPACE_ID, NOW],
        )
        .expect("next binding is enabled but has no eligible endpoint");
    drop(connection);

    conversation_store
        .set_conversation_agent_binding_idempotent(SetConversationAgentBinding {
            request: WorkspaceCreateRequest {
                principal_id: OWNER_ID.to_owned(),
                request_id: "request-switch-host-resolution".to_owned(),
                request_payload: serde_json::json!({
                    "operation":"conversation.agent_binding.set.v1",
                    "workspace_id":WORKSPACE_ID,
                    "conversation_id":conversation_id,
                    "expected_version":3,
                    "agent_binding_id":"binding-next-host"
                }),
            },
            principal_id: OWNER_ID.to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            conversation_id: conversation_id.to_owned(),
            expected_version: 3,
            agent_binding_id: Some("binding-next-host".to_owned()),
            event: draft(
                "event-switch-host-resolution",
                WORKSPACE_ID,
                "Conversation",
                conversation_id,
                4,
                "conversation.agent_binding.changed.v1",
                serde_json::json!({}),
            ),
        })
        .expect("Conversation selects agent B after turn A committed");

    let host = conversation_store
        .resolve_conversation_session_host_for_turn(
            OWNER_ID,
            WORKSPACE_ID,
            conversation_id,
            turn_id,
        )
        .expect("resolve the turn-pinned host");
    assert_eq!(
        host,
        Some(ResolvedConversationHost {
            agent_binding_id: BINDING_ID.to_owned(),
            endpoint_id: ENDPOINT_ID.to_owned(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
        }),
        "a committed turn must keep agent A even when the live selector now points to B"
    );

    let start = ConversationAgentSessionStart {
        request: WorkspaceCreateRequest {
            principal_id: OWNER_ID.to_owned(),
            request_id: "request-conversation-session-start".to_owned(),
            request_payload: serde_json::json!({
                "operation":"agent-session.start-conversation.v1",
                "workspace_id":WORKSPACE_ID,
                "conversation_id":conversation_id,
                "conversation_turn_id":turn_id,
                "agent_session_id":"session-host-resolution"
            }),
        },
        session: AgentSessionRecord {
            agent_session_id: "session-host-resolution".to_owned(),
            workspace_id: WORKSPACE_ID.to_owned(),
            scope_kind: "CONVERSATION".to_owned(),
            conversation_id: Some(conversation_id.to_owned()),
            conversation_turn_id: Some(turn_id.to_owned()),
            task_id: None,
            task_spec_revision: None,
            attempt_id: None,
            agent_binding_id: BINDING_ID.to_owned(),
            endpoint_id: ENDPOINT_ID.to_owned(),
            runtime_id: RUNTIME_ID.to_owned(),
            runtime_incarnation_id: INCARNATION_ID.to_owned(),
            configuration_digest: None,
            harness_descriptor_digest: None,
            status: "STARTING".to_owned(),
            started_at: "2026-10-15T10:02:00.000000000Z".to_owned(),
            last_event_at: Some("2026-10-15T10:02:00.000000000Z".to_owned()),
            closed_at: None,
            version: 1,
        },
        event: draft(
            "event-session-starting-host-resolution",
            WORKSPACE_ID,
            "AgentSession",
            "session-host-resolution",
            1,
            "agent.session.starting.v1",
            serde_json::json!({
                "agent_session_id":"session-host-resolution",
                "task_spec_revision":null,
                "scope":{
                    "kind":"CONVERSATION",
                    "conversation_id":conversation_id,
                    "conversation_turn_id":turn_id
                },
                "agent_binding_id":BINDING_ID,
                "endpoint_id":ENDPOINT_ID,
                "runtime_id":RUNTIME_ID,
                "runtime_incarnation_id":INCARNATION_ID,
                "session_state":"STARTING",
                "reported_at":"2026-10-15T10:02:00.000000000Z"
            }),
        ),
    };
    let candidate_for = |suffix: &str| {
        let mut candidate = start.clone();
        let session_id = format!("session-host-resolution-{suffix}");
        candidate.request.request_id = format!("request-conversation-session-{suffix}");
        candidate.request.request_payload["agent_session_id"] = serde_json::json!(session_id);
        candidate.session.agent_session_id = session_id.clone();
        candidate.event = draft(
            &format!("event-session-starting-{suffix}"),
            WORKSPACE_ID,
            "AgentSession",
            &session_id,
            1,
            "agent.session.starting.v1",
            serde_json::json!({
                "agent_session_id":session_id,
                "task_spec_revision":null,
                "scope":{
                    "kind":"CONVERSATION",
                    "conversation_id":conversation_id,
                    "conversation_turn_id":turn_id
                },
                "agent_binding_id":BINDING_ID,
                "endpoint_id":ENDPOINT_ID,
                "runtime_id":RUNTIME_ID,
                "runtime_incarnation_id":INCARNATION_ID,
                "session_state":"STARTING",
                "reported_at":"2026-10-15T10:02:00.000000000Z"
            }),
        );
        candidate
    };
    let mut missing_start_revision = candidate_for("missing-task-revision");
    missing_start_revision
        .event
        .payload
        .as_object_mut()
        .expect("starting event payload is an object")
        .remove("task_spec_revision");
    assert!(matches!(
        fixture
            .store
            .start_conversation_agent_session(missing_start_revision),
        Err(StoreError::Invalid(_))
    ));

    let reserved = fixture
        .store
        .start_conversation_agent_session(start.clone())
        .expect("the turn-pinned host is reserved after selector changes");
    assert_eq!(reserved.session, start.session);
    assert_eq!(reserved.event.event_type, "agent.session.starting.v1");
    let duplicate_active = candidate_for("duplicate-active");
    assert!(
        fixture
            .store
            .start_conversation_agent_session(duplicate_active)
            .is_err(),
        "the partial unique index must reject a second STARTING session for this turn"
    );
    assert!(matches!(
        fixture
            .store
            .list_starting_conversation_agent_sessions(WORKSPACE_ID, None, 0),
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        fixture
            .store
            .list_starting_conversation_agent_sessions(WORKSPACE_ID, None, 101),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        fixture
            .store
            .start_conversation_agent_session(start.clone())
            .expect("an exact request replay returns the original reservation"),
        reserved
    );
    let mut changed_payload_replay = start.clone();
    changed_payload_replay.request.request_payload["replay_payload"] = serde_json::json!("changed");
    assert!(matches!(
        fixture
            .store
            .start_conversation_agent_session(changed_payload_replay),
        Err(StoreError::Conflict { .. })
    ));

    let first_recovery_page = fixture
        .store
        .list_starting_conversation_agent_sessions(WORKSPACE_ID, None, 1)
        .expect("the first Conversation recovery page is available");
    assert_eq!(first_recovery_page, vec![start.session.clone()]);
    assert!(
        fixture
            .store
            .list_starting_conversation_agent_sessions(
                WORKSPACE_ID,
                Some(first_recovery_page[0].agent_session_id.as_str()),
                1
            )
            .expect("the exclusive cursor can continue to the next page")
            .is_empty()
    );
    assert!(matches!(
        fixture
            .store
            .list_starting_conversation_agent_sessions(WORKSPACE_ID, Some(""), 1),
        Err(StoreError::Invalid(_))
    ));

    let mut foreign_owner = candidate_for("foreign-owner");
    foreign_owner.request.principal_id = "different-owner".to_owned();
    assert!(
        fixture
            .store
            .start_conversation_agent_session(foreign_owner)
            .is_err(),
        "a foreign Principal cannot reserve a Conversation session"
    );

    let mut mismatched_turn = candidate_for("mismatched-turn");
    mismatched_turn.session.conversation_turn_id = Some("another-turn".to_owned());
    mismatched_turn.request.request_payload["conversation_turn_id"] =
        serde_json::json!("another-turn");
    mismatched_turn.event.payload["scope"]["conversation_turn_id"] =
        serde_json::json!("another-turn");
    assert!(matches!(
        fixture
            .store
            .start_conversation_agent_session(mismatched_turn),
        Err(StoreError::NotFound)
    ));

    assert!(matches!(
        fixture.store.mark_starting_conversation_agent_session_lost(
            MarkStartingConversationAgentSessionLost {
                workspace_id: "foreign-workspace".to_owned(),
                agent_session_id: start.session.agent_session_id.clone(),
                expected_version: 1,
                occurred_at: "2026-10-15T10:03:00.000000000Z".to_owned(),
                event: draft(
                    "event-session-lost-foreign-workspace",
                    "foreign-workspace",
                    "AgentSession",
                    "session-host-resolution",
                    2,
                    "agent.session.lost.v1",
                    serde_json::json!({})
                ),
            }
        ),
        Err(StoreError::NotFound)
    ));

    assert!(matches!(
        fixture
            .store
            .mark_starting_task_planning_session_lost(MarkStartingAgentSessionLost {
                workspace_id: WORKSPACE_ID.to_owned(),
                agent_session_id: start.session.agent_session_id.clone(),
                expected_version: 1,
                occurred_at: "2026-10-15T10:03:00.000000000Z".to_owned(),
                event: draft(
                    "event-task-lost-conversation-scope",
                    WORKSPACE_ID,
                    "AgentSession",
                    "session-host-resolution",
                    2,
                    "agent.session.lost.v1",
                    serde_json::json!({})
                ),
            }),
        Err(StoreError::Conflict { .. })
    ));

    let lost_event_for = |event_id: &str| {
        draft(
            event_id,
            WORKSPACE_ID,
            "AgentSession",
            "session-host-resolution",
            2,
            "agent.session.lost.v1",
            serde_json::json!({
                "agent_session_id":"session-host-resolution",
                "scope":{
                    "kind":"CONVERSATION",
                    "conversation_id":conversation_id,
                    "conversation_turn_id":turn_id
                },
                "task_spec_revision":null,
                "agent_binding_id":BINDING_ID,
                "endpoint_id":ENDPOINT_ID,
                "runtime_id":RUNTIME_ID,
                "runtime_incarnation_id":INCARNATION_ID,
                "session_state":"LOST",
                "reported_at":"2026-10-15T10:03:00.000000000Z"
            }),
        )
    };

    let mut missing_lost_revision_event =
        lost_event_for("event-session-lost-missing-task-revision");
    missing_lost_revision_event
        .payload
        .as_object_mut()
        .expect("lost event payload is an object")
        .remove("task_spec_revision");
    assert!(matches!(
        fixture.store.mark_starting_conversation_agent_session_lost(
            MarkStartingConversationAgentSessionLost {
                workspace_id: WORKSPACE_ID.to_owned(),
                agent_session_id: start.session.agent_session_id.clone(),
                expected_version: 1,
                occurred_at: "2026-10-15T10:03:00.000000000Z".to_owned(),
                event: missing_lost_revision_event,
            }
        ),
        Err(StoreError::Invalid(_))
    ));

    assert!(
        fixture
            .store
            .mark_starting_conversation_agent_session_lost(
                MarkStartingConversationAgentSessionLost {
                    workspace_id: WORKSPACE_ID.to_owned(),
                    agent_session_id: start.session.agent_session_id.clone(),
                    expected_version: 1,
                    occurred_at: "2026-10-15T10:03:00.000000000Z".to_owned(),
                    event: lost_event_for("event-session-starting-host-resolution"),
                }
            )
            .is_err(),
        "a duplicate event ID must roll back the LOST row transition"
    );
    let connection = Connection::open(database_path(&fixture.directory))
        .expect("inspect rollback after failed LOST event write");
    let state_after_rollback: (String, i64) = connection
        .query_row(
            "SELECT status,version FROM agent_sessions WHERE workspace_id=?1 AND agent_session_id=?2",
            params![WORKSPACE_ID, start.session.agent_session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read session state after event write rollback");
    let lost_events_after_rollback: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events WHERE entity_id=?1 AND type='agent.session.lost.v1'",
            [start.session.agent_session_id.as_str()],
            |row| row.get(0),
        )
        .expect("read LOST event count after event write rollback");
    assert_eq!(state_after_rollback, ("STARTING".to_owned(), 1));
    assert_eq!(lost_events_after_rollback, 0);
    drop(connection);

    let lost = fixture
        .store
        .mark_starting_conversation_agent_session_lost(MarkStartingConversationAgentSessionLost {
            workspace_id: WORKSPACE_ID.to_owned(),
            agent_session_id: start.session.agent_session_id.clone(),
            expected_version: 1,
            occurred_at: "2026-10-15T10:03:00.000000000Z".to_owned(),
            event: lost_event_for("event-session-lost-host-resolution"),
        })
        .expect("the stranded STARTING reservation is fenced to LOST");
    assert_eq!(lost.session.status, "LOST");
    assert_eq!(lost.session.version, 2);
    let mut mismatched_host = candidate_for("mismatched-host-after-lost");
    mismatched_host.session.runtime_id = "runtime-forged".to_owned();
    mismatched_host.event.payload["runtime_id"] = serde_json::json!("runtime-forged");
    assert!(matches!(
        fixture
            .store
            .start_conversation_agent_session(mismatched_host),
        Err(StoreError::Invalid(_))
    ));
    let connection = Connection::open(database_path(&fixture.directory))
        .expect("ConversationTurn remains unchanged by session recovery");
    let lost_event_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events WHERE entity_id=?1 AND type='agent.session.lost.v1'",
            [start.session.agent_session_id.as_str()],
            |row| row.get(0),
        )
        .expect("a LOST transition appends one event");
    assert_eq!(lost_event_count, 1);
    let turn_state: (String, Option<String>) = connection
        .query_row(
            "SELECT status,agent_session_id FROM conversation_turns WHERE turn_id=?1",
            [turn_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("ConversationTurn state is readable");
    assert_eq!(turn_state, ("OPEN".to_owned(), None));
    drop(connection);
    assert!(matches!(
        fixture.store.mark_starting_conversation_agent_session_lost(
            MarkStartingConversationAgentSessionLost {
                workspace_id: WORKSPACE_ID.to_owned(),
                agent_session_id: start.session.agent_session_id.clone(),
                expected_version: 1,
                occurred_at: "2026-10-15T10:04:00.000000000Z".to_owned(),
                event: draft(
                    "event-session-lost-stale-host-resolution",
                    WORKSPACE_ID,
                    "AgentSession",
                    "session-host-resolution",
                    2,
                    "agent.session.lost.v1",
                    serde_json::json!({})
                ),
            }
        ),
        Err(StoreError::Conflict { .. })
    ));
    assert!(
        fixture
            .store
            .list_starting_conversation_agent_sessions(WORKSPACE_ID, None, 10)
            .expect("recovery enumeration excludes settled sessions")
            .is_empty()
    );

    assert!(matches!(
        conversation_store.resolve_conversation_session_host_for_turn(
            "different-owner",
            WORKSPACE_ID,
            conversation_id,
            turn_id
        ),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        conversation_store.resolve_conversation_session_host_for_turn(
            OWNER_ID,
            WORKSPACE_ID,
            "different-conversation",
            turn_id
        ),
        Err(StoreError::NotFound)
    ));

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("expire pinned endpoint");
    connection
        .execute(
            "UPDATE agent_endpoint_bindings SET expires_at='2000-01-01T00:00:00Z' WHERE endpoint_id=?1 AND runtime_incarnation_id=?2",
            params![ENDPOINT_ID, INCARNATION_ID],
        )
        .expect("pinned endpoint binding expires");
    drop(connection);
    assert_eq!(
        conversation_store
            .resolve_conversation_session_host_for_turn(
                OWNER_ID,
                WORKSPACE_ID,
                conversation_id,
                turn_id,
            )
            .expect("expired endpoint yields no host"),
        None,
        "an expired endpoint must not be replaced by the newly selected agent B"
    );

    assert!(
        fixture
            .store
            .start_conversation_agent_session(candidate_for("expired-endpoint"))
            .is_err(),
        "an expired turn-pinned endpoint cannot be silently replaced"
    );

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("take Runtime offline");
    connection
        .execute(
            "UPDATE agent_endpoint_bindings SET expires_at=?1 WHERE endpoint_id=?2 AND runtime_incarnation_id=?3",
            params![FUTURE, ENDPOINT_ID, INCARNATION_ID],
        )
        .expect("endpoint binding is refreshed");
    connection
        .execute(
            "UPDATE runtime_offers SET expires_at='2000-01-01T00:00:00Z' WHERE runtime_id=?1 AND runtime_incarnation_id=?2 AND offer_kind='AGENT_ENDPOINT' AND offer_ref=?3",
            params![RUNTIME_ID, INCARNATION_ID, ENDPOINT_ID],
        )
        .expect("Runtime offer is expired");
    drop(connection);
    assert_eq!(
        conversation_store
            .resolve_conversation_session_host_for_turn(
                OWNER_ID,
                WORKSPACE_ID,
                conversation_id,
                turn_id,
            )
            .expect("expired Runtime offer yields no host"),
        None
    );
    assert!(
        fixture
            .store
            .start_conversation_agent_session(candidate_for("expired-runtime-offer"))
            .is_err(),
        "an expired Runtime offer cannot authorize Conversation session startup"
    );
    let connection = Connection::open(database_path(&fixture.directory))
        .expect("restore Runtime offer before Runtime-offline case");
    connection
        .execute(
            "UPDATE runtime_offers SET expires_at=?1 WHERE runtime_id=?2 AND runtime_incarnation_id=?3 AND offer_kind='AGENT_ENDPOINT' AND offer_ref=?4",
            params![FUTURE, RUNTIME_ID, INCARNATION_ID, ENDPOINT_ID],
        )
        .expect("Runtime offer is refreshed");
    connection
        .execute(
            "UPDATE runtimes SET availability='OFFLINE' WHERE runtime_id=?1",
            [RUNTIME_ID],
        )
        .expect("pinned Runtime is offline");
    drop(connection);
    assert_eq!(
        conversation_store
            .resolve_conversation_session_host_for_turn(
                OWNER_ID,
                WORKSPACE_ID,
                conversation_id,
                turn_id,
            )
            .expect("offline Runtime yields no host"),
        None,
        "an offline pinned Runtime must not be replaced by the newly selected agent B"
    );

    assert!(
        fixture
            .store
            .start_conversation_agent_session(candidate_for("offline-runtime"))
            .is_err(),
        "an offline pinned Runtime cannot be silently replaced"
    );

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("restore pinned host");
    connection
        .execute(
            "UPDATE runtimes SET availability='ONLINE' WHERE runtime_id=?1",
            [RUNTIME_ID],
        )
        .expect("pinned Runtime is online again");
    drop(connection);

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("disable pinned binding");
    connection
        .execute(
            "UPDATE agent_bindings SET enabled=0 WHERE workspace_id=?1 AND agent_binding_id=?2",
            params![WORKSPACE_ID, BINDING_ID],
        )
        .expect("pinned binding is disabled");
    drop(connection);
    assert_eq!(
        conversation_store
            .resolve_conversation_session_host_for_turn(
                OWNER_ID,
                WORKSPACE_ID,
                conversation_id,
                turn_id,
            )
            .expect("disabled pinned binding yields no host"),
        None,
        "an unavailable pinned agent must not fall back to the newly selected agent B"
    );

    assert!(
        fixture
            .store
            .start_conversation_agent_session(candidate_for("disabled-binding"))
            .is_err(),
        "a disabled turn-pinned binding cannot be silently replaced"
    );

    assert_eq!(
        fixture.store.start_conversation_agent_session(start.clone())
            .expect("exact replay returns the original durable receipt even after host eligibility changes"),
        reserved
    );

    let connection = Connection::open(database_path(&fixture.directory))
        .expect("corrupt turn creation event presentation preference");
    let invalid_preference_payload = serde_json::json!({
        "turn_id":turn_id,
        "conversation_id":conversation_id,
        "user_message_id":message_id,
        "agent_binding_id":BINDING_ID,
        "aggregate_version":1,
        "presentation_preference":"UNSUPPORTED"
    })
    .to_string();
    connection
        .execute(
            "UPDATE domain_events SET payload_json=?1 WHERE event_id=?2",
            params![invalid_preference_payload, "event-turn-host-resolution"],
        )
        .expect("turn creation event has an unsupported presentation preference");
    drop(connection);
    assert!(matches!(
        conversation_store.resolve_conversation_session_host_for_turn(
            OWNER_ID,
            WORKSPACE_ID,
            conversation_id,
            turn_id,
        ),
        Err(StoreError::Integrity(_))
    ));

    let connection = Connection::open(database_path(&fixture.directory))
        .expect("replace malformed turn creation event");
    connection
        .execute(
            "UPDATE domain_events SET payload_json='{}' WHERE event_id='event-turn-host-resolution'",
            [],
        )
        .expect("turn creation event payload is corrupted");
    drop(connection);
    assert!(matches!(
        conversation_store.resolve_conversation_session_host_for_turn(
            OWNER_ID,
            WORKSPACE_ID,
            conversation_id,
            turn_id,
        ),
        Err(StoreError::Integrity(_))
    ));
    assert!(matches!(
        fixture
            .store
            .start_conversation_agent_session(candidate_for("corrupt-creation-event")),
        Err(StoreError::Integrity(_))
    ));

    let connection =
        Connection::open(database_path(&fixture.directory)).expect("remove turn creation event");
    connection
        .execute(
            "DELETE FROM domain_events WHERE event_id='event-turn-host-resolution'",
            [],
        )
        .expect("turn creation event is missing");
    drop(connection);
    assert!(matches!(
        conversation_store.resolve_conversation_session_host_for_turn(
            OWNER_ID,
            WORKSPACE_ID,
            conversation_id,
            turn_id,
        ),
        Err(StoreError::Integrity(_))
    ));
    assert!(matches!(
        fixture
            .store
            .start_conversation_agent_session(candidate_for("missing-creation-event")),
        Err(StoreError::Integrity(_))
    ));
}

#[path = "conversation_durable_turn_tests.rs"]
mod conversation_durable_turn_tests;

fn descriptor_gate() -> storage_core::AgentDescriptorGate {
    storage_core::AgentDescriptorGate {
        registry_agent_id: "opencode".to_owned(),
        runtime_id: RUNTIME_ID.to_owned(),
        runtime_incarnation_id: INCARNATION_ID.to_owned(),
        module_version: "2.0.32".to_owned(),
    }
}

fn sample_descriptor_record(
    digest_char: char,
    observed_at: &str,
    expires_at: &str,
) -> storage_core::AgentControlDescriptorRecord {
    storage_core::AgentControlDescriptorRecord {
        registry_agent_id: "opencode".to_owned(),
        runtime_id: RUNTIME_ID.to_owned(),
        runtime_incarnation_id: INCARNATION_ID.to_owned(),
        module_id: "opencode".to_owned(),
        module_version: "2.0.32".to_owned(),
        descriptor_api_version: 1,
        descriptor_digest: format!("sha256:{}", digest_char.to_string().repeat(64)),
        descriptor_json: "{\"module_id\":\"opencode\"}".to_owned(),
        observed_at: observed_at.to_owned(),
        expires_at: expires_at.to_owned(),
    }
}

#[test]
fn enable_requires_the_current_fresh_descriptor_revision_when_the_module_declares_one() {
    use storage_core::AgentDescriptorStore;
    let fixture = setup();
    let disabled = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            fixture.binding.version,
            "request-disable-before-descriptor-gate",
        ))
        .expect("clear the current enablement state")
        .binding;
    let record = sample_descriptor_record('a', "2026-10-15T10:00:00Z", "2026-10-15T10:15:00Z");
    let digest = record.descriptor_digest.clone();
    let before = durable_counts(&fixture.directory);

    // Missing descriptor: no state change.
    let mut request = enable_request(&disabled, disabled.version, "request-enable-no-descriptor");
    request.require_descriptor = Some(descriptor_gate());
    request.descriptor_revision = Some(digest.clone());
    let error = fixture
        .store
        .enable_agent_binding(request)
        .expect_err("missing descriptor");
    assert!(matches!(error, StoreError::Invalid(ref m) if m.starts_with("DESCRIPTOR_STALE")));
    assert_eq!(durable_counts(&fixture.directory), before);

    fixture
        .store
        .put_agent_control_descriptor(record, None)
        .expect("store descriptor");

    // A caller-supplied revision that is not the current digest is stale.
    let mut request = enable_request(&disabled, disabled.version, "request-enable-wrong-revision");
    request.require_descriptor = Some(descriptor_gate());
    request.descriptor_revision = Some(format!("sha256:{}", "b".repeat(64)));
    assert!(fixture.store.enable_agent_binding(request).is_err());

    // No revision at all is stale too.
    let mut request = enable_request(&disabled, disabled.version, "request-enable-none");
    request.require_descriptor = Some(descriptor_gate());
    assert!(fixture.store.enable_agent_binding(request).is_err());
    assert_eq!(durable_counts(&fixture.directory), before);

    // The exact current revision enables, and an exact replay returns the receipt.
    let mut request = enable_request(&disabled, disabled.version, "request-enable-fresh");
    request.require_descriptor = Some(descriptor_gate());
    request.descriptor_revision = Some(digest);
    let committed = fixture
        .store
        .enable_agent_binding(request.clone())
        .expect("enable");
    assert!(committed.binding.enabled);
    let replay = fixture.store.enable_agent_binding(request).expect("replay");
    assert_eq!(replay.binding.version, committed.binding.version);
}

#[test]
fn descriptor_refresh_between_read_and_enable_fails_enable_against_the_older_revision() {
    use storage_core::AgentDescriptorStore;
    let fixture = setup();
    let disabled = fixture
        .store
        .disable_agent_binding(disable_request(
            &fixture.binding,
            fixture.binding.version,
            "request-disable-before-descriptor-gate",
        ))
        .expect("clear the current enablement state")
        .binding;
    let first = sample_descriptor_record('a', "2026-10-15T10:00:00Z", "2026-10-15T10:15:00Z");
    fixture
        .store
        .put_agent_control_descriptor(first.clone(), None)
        .expect("first");
    let second = sample_descriptor_record('c', "2026-10-15T10:01:00Z", "2026-10-15T10:16:00Z");
    fixture
        .store
        .put_agent_control_descriptor(second, Some(first.descriptor_digest.clone()))
        .expect("refresh");
    let mut request = enable_request(&disabled, disabled.version, "request-enable-older");
    request.require_descriptor = Some(descriptor_gate());
    request.descriptor_revision = Some(first.descriptor_digest);
    assert!(fixture.store.enable_agent_binding(request).is_err());
}

#[test]
fn descriptor_is_fresh_one_second_before_expiry_and_stale_at_expiry() {
    use storage_core::AgentDescriptorStore;
    let fixture = setup();
    let record = sample_descriptor_record('a', "2026-10-15T10:00:00Z", "2026-10-15T10:15:00Z");
    fixture
        .store
        .put_agent_control_descriptor(record, None)
        .expect("store");
    let gate = descriptor_gate();
    assert!(
        fixture
            .store
            .current_agent_control_descriptor(&gate, "2026-10-15T10:14:59Z")
            .expect("read")
            .is_some()
    );
    assert!(
        fixture
            .store
            .current_agent_control_descriptor(&gate, "2026-10-15T10:15:00Z")
            .expect("read")
            .is_none()
    );
}

#[test]
fn descriptor_put_is_compare_and_swap_and_rejects_invalid_bodies() {
    use storage_core::AgentDescriptorStore;
    let fixture = setup();
    let first = sample_descriptor_record('a', "2026-10-15T10:00:00Z", "2026-10-15T10:15:00Z");
    fixture
        .store
        .put_agent_control_descriptor(first.clone(), None)
        .expect("first");
    // A second writer that still believes there is no prior descriptor loses.
    let rival = sample_descriptor_record('d', "2026-10-15T10:01:00Z", "2026-10-15T10:16:00Z");
    assert!(matches!(
        fixture
            .store
            .put_agent_control_descriptor(rival.clone(), None),
        Err(StoreError::Conflict { .. })
    ));
    fixture
        .store
        .put_agent_control_descriptor(rival, Some(first.descriptor_digest))
        .expect("correct prior digest wins");
    let mut oversize =
        sample_descriptor_record('e', "2026-10-15T10:02:00Z", "2026-10-15T10:17:00Z");
    oversize.descriptor_json = format!("{{\"pad\":\"{}\"}}", "x".repeat(300 * 1024));
    assert!(matches!(
        fixture.store.put_agent_control_descriptor(oversize, None),
        Err(StoreError::Invalid(_))
    ));
    let mut not_object =
        sample_descriptor_record('e', "2026-10-15T10:02:00Z", "2026-10-15T10:17:00Z");
    not_object.descriptor_json = "[1]".to_owned();
    assert!(
        fixture
            .store
            .put_agent_control_descriptor(not_object, None)
            .is_err()
    );
}
