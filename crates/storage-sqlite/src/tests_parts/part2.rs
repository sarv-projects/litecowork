#[test]
fn shared_idempotency_key_bound_is_200_printable_ascii_bytes() {
    use super::valid_shared_idempotency_key;

    assert!(valid_shared_idempotency_key("k"));
    assert!(valid_shared_idempotency_key(&"k".repeat(128)));
    assert!(valid_shared_idempotency_key(&"k".repeat(129)));
    assert!(valid_shared_idempotency_key(&"k".repeat(200)));
    assert!(!valid_shared_idempotency_key(""));
    assert!(!valid_shared_idempotency_key(&"k".repeat(201)));
    assert!(!valid_shared_idempotency_key("has space"));
    assert!(!valid_shared_idempotency_key("é"));
}

#[test]
fn workspace_root_status_receipt_replays_exact_payload_and_rejects_key_reuse() {
    use storage_core::{
        AggregateStateRef, BlobRef, CommittedWorkspaceRootStatus, DomainEvent,
        WorkspaceCreateRequest, WorkspaceRootRecord,
    };

    let connection = Connection::open_in_memory().expect("in-memory SQLite");
    connection
        .execute_batch(
            "CREATE TABLE request_dedup(
               principal_id TEXT NOT NULL,
               request_id TEXT NOT NULL,
               request_digest TEXT NOT NULL,
               response_json TEXT,
               response_digest TEXT,
               created_at TEXT NOT NULL,
               expires_at TEXT,
               PRIMARY KEY(principal_id, request_id)
             );",
        )
        .expect("idempotency receipt fixture");

    let request_payload = json!({
        "operation": "workspace.root.pause.v1",
        "workspace_id": "workspace-root-receipt",
        "workspace_root_id": "root-receipt",
        "expected_version": 1,
    });
    let committed = CommittedWorkspaceRootStatus {
        root: WorkspaceRootRecord {
            workspace_root_id: "root-receipt".to_owned(),
            workspace_id: "workspace-root-receipt".to_owned(),
            resource_id: "resource-root-receipt".to_owned(),
            location_id: "location-root-receipt".to_owned(),
            display_name: "root".to_owned(),
            watch_policy: "METADATA".to_owned(),
            replication_policy: "NONE".to_owned(),
            status: "PAUSED".to_owned(),
            added_by: json!({"kind":"USER","principal_id":"owner"}),
            created_at: "2026-10-15T10:00:00Z".to_owned(),
            updated_at: "2026-10-15T10:01:00Z".to_owned(),
            version: 2,
        },
        location_availability: Some("AVAILABLE".to_owned()),
        event: DomainEvent {
            event_id: "event-root-receipt".to_owned(),
            workspace_id: "workspace-root-receipt".to_owned(),
            entity_type: "WorkspaceRoot".to_owned(),
            entity_id: "root-receipt".to_owned(),
            origin_runtime_id: "runtime-root-receipt".to_owned(),
            origin_sequence: 1,
            entity_revision: 2,
            hlc_timestamp: "2026-10-15T10:01:00Z".to_owned(),
            correlation_id: "correlation-root-receipt".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "workspace.root.status.changed.v1".to_owned(),
            payload: json!({"workspace_root_id":"root-receipt","from":"ACTIVE","to":"PAUSED","reason_code":"USER_PAUSED","aggregate_version":2}),
            aggregate_state_ref: AggregateStateRef {
                blob: BlobRef {
                    digest: format!("sha256:{}", "a".repeat(64)),
                    size_bytes: 1,
                    media_type: "application/vnd.litecowork.workspace-root+json".to_owned(),
                },
                entity_revision: 2,
                record_schema_version: 1,
            },
            recorded_at: "2026-10-15T10:01:00Z".to_owned(),
            payload_digest: format!("sha256:{}", "b".repeat(64)),
        },
    };
    let response_json = String::from_utf8(canonical_json(&committed).expect("canonical response"))
        .expect("response JSON is UTF-8");
    connection
        .execute(
            "INSERT INTO request_dedup(
               principal_id, request_id, request_digest, response_json,
               response_digest, created_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            rusqlite::params![
                "owner",
                "root-status-key",
                digest(&canonical_json(&request_payload).expect("canonical request")),
                response_json,
                digest(response_json.as_bytes()),
                "2026-10-15T10:01:00Z",
            ],
        )
        .expect("committed receipt fixture");

    let request = WorkspaceCreateRequest {
        principal_id: "owner".to_owned(),
        request_id: "root-status-key".to_owned(),
        request_payload: request_payload.clone(),
    };
    assert_eq!(
        get_workspace_root_status_receipt(&connection, &request)
            .expect("exact payload replays")
            .expect("receipt exists"),
        committed,
    );

    let changed_request = WorkspaceCreateRequest {
        request_payload: json!({
            "operation": "workspace.root.pause.v1",
            "workspace_id": "workspace-root-receipt",
            "workspace_root_id": "root-receipt",
            "expected_version": 2,
        }),
        ..request
    };
    let error = get_workspace_root_status_receipt(&connection, &changed_request)
        .expect_err("changed payload cannot replay the receipt");
    assert_eq!(
        error.to_string(),
        "idempotency key was reused with a different request payload"
    );
}

#[test]
fn workspace_root_status_transaction_rejects_changed_digest_at_commit_boundary() {
    use storage_core::{
        AggregateStateRef, BlobRef, EventDraft, WorkspaceCreateRequest, WorkspaceRootRecord,
        WorkspaceRootStatusAction, WorkspaceRootStatusCommit,
    };

    let mut connection = Connection::open_in_memory().expect("in-memory SQLite");
    connection
        .execute_batch(
            "CREATE TABLE request_dedup(
               principal_id TEXT NOT NULL,
               request_id TEXT NOT NULL,
               request_digest TEXT NOT NULL,
               response_json TEXT,
               response_digest TEXT,
               created_at TEXT NOT NULL,
               expires_at TEXT,
               PRIMARY KEY(principal_id, request_id)
             );",
        )
        .expect("idempotency receipt fixture");

    let request_payload = json!({
        "operation": "workspace.root.pause.v1",
        "workspace_id": "workspace-root-transaction-receipt",
        "workspace_root_id": "root-transaction-receipt",
        "expected_version": 1,
    });
    let prior_payload = json!({
        "operation": "workspace.root.pause.v1",
        "workspace_id": "workspace-root-transaction-receipt",
        "workspace_root_id": "root-transaction-receipt",
        "expected_version": 2,
    });
    connection
        .execute(
            "INSERT INTO request_dedup(
               principal_id, request_id, request_digest, response_json,
               response_digest, created_at, expires_at
             ) VALUES (?1, ?2, ?3, NULL, NULL, ?4, NULL)",
            rusqlite::params![
                "owner",
                "root-status-transaction-key",
                digest(&canonical_json(&prior_payload).expect("canonical prior request")),
                "2026-10-15T10:01:00Z",
            ],
        )
        .expect("seed the concurrent request's receipt");

    let commit = WorkspaceRootStatusCommit {
        request: WorkspaceCreateRequest {
            principal_id: "owner".to_owned(),
            request_id: "root-status-transaction-key".to_owned(),
            request_payload,
        },
        expected_version: 1,
        action: WorkspaceRootStatusAction::Pause,
        runtime_id: None,
        runtime_incarnation_id: None,
        root: WorkspaceRootRecord {
            workspace_root_id: "root-transaction-receipt".to_owned(),
            workspace_id: "workspace-root-transaction-receipt".to_owned(),
            resource_id: "resource-transaction-receipt".to_owned(),
            location_id: "location-transaction-receipt".to_owned(),
            display_name: "root".to_owned(),
            watch_policy: "METADATA".to_owned(),
            replication_policy: "NONE".to_owned(),
            status: "PAUSED".to_owned(),
            added_by: json!({"kind":"USER","principal_id":"owner"}),
            created_at: "2026-10-15T10:00:00Z".to_owned(),
            updated_at: "2026-10-15T10:01:00Z".to_owned(),
            version: 2,
        },
        event: EventDraft {
            event_id: "event-root-transaction-receipt".to_owned(),
            workspace_id: "workspace-root-transaction-receipt".to_owned(),
            entity_type: "WorkspaceRoot".to_owned(),
            entity_id: "root-transaction-receipt".to_owned(),
            origin_runtime_id: "runtime-root-transaction-receipt".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-10-15T10:01:00Z".to_owned(),
            correlation_id: "correlation-root-transaction-receipt".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "workspace.root.status.changed.v1".to_owned(),
            payload: json!({
                "workspace_root_id": "root-transaction-receipt",
                "from": "ACTIVE",
                "to": "PAUSED",
                "reason_code": "USER_PAUSED",
                "aggregate_version": 2,
            }),
            recorded_at: "2026-10-15T10:01:00Z".to_owned(),
        },
    };
    let root_state_ref = AggregateStateRef {
        blob: BlobRef {
            digest: format!("sha256:{}", "a".repeat(64)),
            size_bytes: 1,
            media_type: "application/vnd.litecowork.workspace-root+json".to_owned(),
        },
        entity_revision: 2,
        record_schema_version: 1,
    };

    let error = update_workspace_root_status_transaction(&mut connection, commit, root_state_ref)
        .expect_err("transactional receipt recheck rejects a changed request digest");
    assert!(matches!(error, StoreError::IdempotencyConflict));
}

#[test]
fn automation_occurrence_aggregate_version_is_not_claim_fencing() {
    let connection = Connection::open_in_memory().expect("in-memory SQLite");
    connection.execute_batch(
        "CREATE TABLE automation_occurrences(workspace_id TEXT NOT NULL, occurrence_id TEXT PRIMARY KEY);
         CREATE TABLE domain_events(workspace_id TEXT, entity_type TEXT, entity_id TEXT, entity_revision INTEGER);
         INSERT INTO automation_occurrences VALUES('workspace', 'existing');
         INSERT INTO domain_events VALUES('workspace', 'AutomationOccurrence', 'existing', 4);",
    ).expect("legacy occurrence fixture");
    connection
        .execute_batch(include_str!("../../../../docs/schemas/sqlite-v11.sql"))
        .expect("v11 aggregate revision migration");
    let migrated: i64 = connection
        .query_row(
            "SELECT version FROM automation_occurrences WHERE occurrence_id = 'existing'",
            [],
            |row| row.get(0),
        )
        .expect("migrated occurrence version");
    assert_eq!(migrated, 4);
    connection
        .execute(
            "UPDATE automation_occurrences SET version = 5 WHERE occurrence_id = 'existing'",
            [],
        )
        .expect("one aggregate transition increments exactly once");
    assert!(
        connection
            .execute(
                "UPDATE automation_occurrences SET version = 5 WHERE occurrence_id = 'existing'",
                []
            )
            .is_err()
    );
    assert!(
        connection
            .execute(
                "UPDATE automation_occurrences SET version = 7 WHERE occurrence_id = 'existing'",
                []
            )
            .is_err()
    );
    connection.execute("INSERT INTO automation_occurrences(workspace_id, occurrence_id) VALUES('workspace', 'new')", [])
        .expect("new aggregate begins with default version one");
    assert!(
        connection
            .execute(
                "UPDATE automation_occurrences SET version = 3 WHERE occurrence_id = 'new'",
                []
            )
            .is_err()
    );
}
#[test]
fn effect_start_is_blocked_before_any_storage_mutation() {
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let database = state_database(&directory);
    let before = {
        let connection = Connection::open(&database).expect("open read-only check connection");
        (
            connection
                .query_row("SELECT COUNT(*) FROM effects", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count Effects"),
            connection
                .query_row("SELECT COUNT(*) FROM domain_events", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count events"),
            connection
                .query_row("SELECT COUNT(*) FROM request_dedup", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count idempotency receipts"),
        )
    };

    let error = SqliteEffectEvidenceStore::new(store.clone())
        .transition_effect(TransitionEffectCommit {
            workspace_id: "workspace".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            request_id: "start-effect".to_owned(),
            effect_id: "effect".to_owned(),
            expected_version: 1,
            next_state: domain_effects::EffectState::Started,
            fence: None,
            metadata: EffectTransitionMetadata {
                result_ref: None,
                observed_state: None,
                observation_evidence_ref: None,
                verification_ref: None,
                retry_authorization: None,
                failure_code: None,
                failure_retryable: None,
                failure_digest: None,
                ambiguity_reason_digest: None,
            },
            event: EffectEvidenceEventContext {
                event_id: "event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_runtime_incarnation_id: "incarnation".to_owned(),
                hlc_timestamp: "2026-10-09T10:00:00Z".to_owned(),
                correlation_id: "correlation".to_owned(),
                causation_id: None,
                recorded_at: "2026-10-09T10:00:00Z".to_owned(),
            },
        })
        .expect_err("Effect start must fail closed until atomic dispatch admission exists");

    assert_eq!(
        error,
        StoreError::DispatchAdmissionUnavailable {
            blockers: vec![
                DispatchAdmissionBlocker::TrustDecisionUnavailable,
                DispatchAdmissionBlocker::InvocationTransitionWriterUnavailable,
                DispatchAdmissionBlocker::ApprovalUseConsumptionUnavailable,
            ],
        }
    );
    let after = {
        let connection = Connection::open(&database).expect("open read-only check connection");
        (
            connection
                .query_row("SELECT COUNT(*) FROM effects", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count Effects"),
            connection
                .query_row("SELECT COUNT(*) FROM domain_events", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count events"),
            connection
                .query_row("SELECT COUNT(*) FROM request_dedup", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count idempotency receipts"),
        )
    };
    assert_eq!(
        after, before,
        "blocked admission writes no rows or receipts"
    );
    let blob_root = directory.path().join("blobs");
    let blob_count = if blob_root.exists() {
        std::fs::read_dir(blob_root)
            .expect("read BlobStore root")
            .count()
    } else {
        0
    };
    assert_eq!(
        blob_count, 0,
        "blocked admission writes no aggregate-state blob"
    );
    drop(store);
}

#[test]
fn task_create_receipt_resolves_exact_replay_before_admission_state() {
    let connection = Connection::open_in_memory().expect("in-memory SQLite");
    connection
        .execute_batch(
            "CREATE TABLE request_dedup(
           principal_id TEXT NOT NULL, request_id TEXT NOT NULL, request_digest TEXT NOT NULL,
           response_json TEXT, response_digest TEXT, PRIMARY KEY(principal_id, request_id)
         );",
        )
        .expect("idempotency receipt fixture");
    let payload = json!({
        "workspace_id": "workspace",
        "automation_id": "automation",
        "automation_revision": 3,
        "expected_automation_version": 7,
        "trigger_id": "manual",
        "inputs": {"name": "value"},
    });
    let response = json!({"committed": "READY task"});
    let request_digest = digest(&canonical_json(&payload).expect("canonical request"));
    let response_json = String::from_utf8(canonical_json(&response).expect("canonical response"))
        .expect("response JSON is UTF-8");
    connection.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params!["owner", "request-1", request_digest, response_json, digest(response_json.as_bytes())],
    ).expect("commit receipt");

    assert_eq!(
        verify_request_receipt::<Value>(
            &connection,
            "owner",
            "request-1",
            &digest(&canonical_json(&payload).expect("canonical request")),
        )
        .expect("exact receipt resolves"),
        Some(response),
    );
    let changed = json!({"workspace_id": "workspace", "inputs": {"name": "changed"}});
    assert!(matches!(
        verify_request_receipt::<Value>(
            &connection,
            "owner",
            "request-1",
            &digest(&canonical_json(&changed).expect("canonical changed request")),
        ),
        Err(StoreError::Conflict { .. }),
    ));
    assert_eq!(
        verify_request_receipt::<Value>(
            &connection,
            "owner",
            "missing",
            &digest(&canonical_json(&payload).expect("canonical request")),
        )
        .expect("missing receipt is not a replay"),
        None,
    );
}

#[derive(Clone)]
struct TestKeys {
    key: [u8; 32],
}

impl WorkspaceBlobKeyProvider for TestKeys {
    fn current_key(
        &self,
        _workspace_id: &str,
        _purpose: BlobPurpose,
    ) -> Result<WorkspaceBlobKey, StoreError> {
        Ok(WorkspaceBlobKey {
            version: 1,
            bytes: Zeroizing::new(self.key),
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

fn test_store(directory: &tempfile::TempDir, busy_timeout: Duration) -> SqliteWorkspaceStore {
    let blob_store = Arc::new(FileBlobStore::new(
        directory.path().join("blobs"),
        TestKeys { key: [19_u8; 32] },
    ));
    SqliteWorkspaceStore::open(
        state_database(directory),
        blob_store,
        SqliteConfig {
            writer_queue_capacity: 8,
            busy_timeout,
        },
    )
    .expect("SQLite store opens")
}

#[test]
fn sqlite_planning_admission_fails_closed_before_persisting_a_starting_session() {
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let timestamp = "2026-10-09T10:00:00Z".to_owned();
    let session = AgentSessionRecord {
        agent_session_id: "planner-session".to_owned(),
        workspace_id: "workspace".to_owned(),
        scope_kind: "TASK_PLANNING".to_owned(),
        conversation_id: None,
        conversation_turn_id: None,
        task_id: Some("task".to_owned()),
        task_spec_revision: Some(1),
        attempt_id: None,
        agent_binding_id: "binding".to_owned(),
        endpoint_id: "endpoint".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        configuration_digest: None,
        harness_descriptor_digest: None,
        status: "STARTING".to_owned(),
        started_at: timestamp.clone(),
        last_event_at: Some(timestamp.clone()),
        closed_at: None,
        version: 1,
    };
    let start = TaskPlanningSessionStart {
        principal_id: "owner".to_owned(),
        request_id: "request".to_owned(),
        request_payload: json!({"task":"task"}),
        expected_task_version: 1,
        session,
        event: EventDraft {
            event_id: "event-start".to_owned(),
            workspace_id: "workspace".to_owned(),
            entity_type: "AgentSession".to_owned(),
            entity_id: "planner-session".to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            entity_revision: 1,
            hlc_timestamp: timestamp.clone(),
            correlation_id: "correlation".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "agent.session.starting.v1".to_owned(),
            payload: json!({}),
            recorded_at: timestamp.clone(),
        },
        isolation_admission: None,
    };

    assert_eq!(
        store.start_task_planning_session(start).unwrap_err(),
        StoreError::Invalid("TASK_PLANNING_ISOLATION_UNAVAILABLE".to_owned()),
    );

    let connection = Connection::open(state_database(&directory)).expect("inspect store");
    let sessions: i64 = connection
        .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
        .expect("read session count");
    let events: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events WHERE entity_type = 'AgentSession'",
            [],
            |row| row.get(0),
        )
        .expect("read event count");
    assert_eq!(sessions, 0);
    assert_eq!(events, 0);
}

fn planning_isolation_proof(
    enforced: bool,
    evaluated_at_ms: i64,
) -> PlanningIsolationAdmissionProof {
    let status = if enforced { "ENFORCED" } else { "UNKNOWN" };
    PlanningIsolationAdmissionProof {
        environment_id: "environment".to_owned(),
        workspace_id: "workspace".to_owned(),
        task_id: "task".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        filesystem_enforcement: status.to_owned(),
        process_tree_enforcement: status.to_owned(),
        network_enforcement: status.to_owned(),
        resource_limit_enforcement: status.to_owned(),
        observed_at_ms: 1_000,
        expires_at_ms: 1_000_000,
        evaluated_at_ms,
    }
}

#[test]
fn sqlite_planning_admission_rejects_incomplete_isolation_proof() {
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let timestamp = "2026-10-09T10:00:00Z".to_owned();
    let session = AgentSessionRecord {
        agent_session_id: "planner-session".to_owned(),
        workspace_id: "workspace".to_owned(),
        scope_kind: "TASK_PLANNING".to_owned(),
        conversation_id: None,
        conversation_turn_id: None,
        task_id: Some("task".to_owned()),
        task_spec_revision: Some(1),
        attempt_id: None,
        agent_binding_id: "binding".to_owned(),
        endpoint_id: "endpoint".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        configuration_digest: None,
        harness_descriptor_digest: None,
        status: "STARTING".to_owned(),
        started_at: timestamp.clone(),
        last_event_at: Some(timestamp.clone()),
        closed_at: None,
        version: 1,
    };
    let error = store
        .start_task_planning_session(TaskPlanningSessionStart {
            principal_id: "owner".to_owned(),
            request_id: "request-incomplete".to_owned(),
            request_payload: json!({"task":"task"}),
            expected_task_version: 1,
            session,
            event: EventDraft {
                event_id: "event-start-incomplete".to_owned(),
                workspace_id: "workspace".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "planner-session".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 1,
                hlc_timestamp: timestamp.clone(),
                correlation_id: "correlation".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.starting.v1".to_owned(),
                payload: json!({}),
                recorded_at: timestamp,
            },
            isolation_admission: Some(planning_isolation_proof(false, 5_000)),
        })
        .unwrap_err();
    assert_eq!(
        error,
        StoreError::Invalid("TASK_PLANNING_ISOLATION_UNAVAILABLE".to_owned())
    );
}

#[test]
fn sqlite_planning_admission_accepts_enforced_isolation_proof_past_gate() {
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let timestamp = "2026-10-09T10:00:00Z".to_owned();
    let session = AgentSessionRecord {
        agent_session_id: "planner-session".to_owned(),
        workspace_id: "workspace".to_owned(),
        scope_kind: "TASK_PLANNING".to_owned(),
        conversation_id: None,
        conversation_turn_id: None,
        task_id: Some("task".to_owned()),
        task_spec_revision: Some(1),
        attempt_id: None,
        agent_binding_id: "binding".to_owned(),
        endpoint_id: "endpoint".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        configuration_digest: None,
        harness_descriptor_digest: None,
        status: "STARTING".to_owned(),
        started_at: timestamp.clone(),
        last_event_at: Some(timestamp.clone()),
        closed_at: None,
        version: 1,
    };
    let error = store
        .start_task_planning_session(TaskPlanningSessionStart {
            principal_id: "owner".to_owned(),
            request_id: "request-enforced".to_owned(),
            request_payload: json!({"task":"task"}),
            expected_task_version: 1,
            session,
            event: EventDraft {
                event_id: "event-start-enforced".to_owned(),
                workspace_id: "workspace".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "planner-session".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 1,
                hlc_timestamp: timestamp.clone(),
                correlation_id: "correlation".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.starting.v1".to_owned(),
                payload: json!({}),
                recorded_at: timestamp,
            },
            isolation_admission: Some(planning_isolation_proof(true, 5_000)),
        })
        .unwrap_err();
    assert_ne!(
        error,
        StoreError::Invalid("TASK_PLANNING_ISOLATION_UNAVAILABLE".to_owned()),
        "ENFORCED proof must clear the isolation gate; later Task/binding checks may still fail: {error:?}"
    );
}

#[test]
fn sqlite_planning_activation_fails_closed_before_session_lookup_or_task_transition() {
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let timestamp = "2026-10-09T10:00:00Z".to_owned();

    assert_eq!(
        store
            .activate_task_planning_session(ActivateTaskPlanningSession {
                workspace_id: "workspace".to_owned(),
                agent_session_id: "planner-session".to_owned(),
                expected_session_version: 1,
                expected_task_version: 1,
                occurred_at: timestamp,
                host_instance_id: "host".to_owned(),
                native_session_ref: None,
                session_event: EventDraft {
                    event_id: "event-started".to_owned(),
                    workspace_id: "workspace".to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: "planner-session".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    entity_revision: 2,
                    hlc_timestamp: "2026-10-09T10:00:00Z".to_owned(),
                    correlation_id: "correlation".to_owned(),
                    causation_id: Some("event-starting".to_owned()),
                    schema_version: 1,
                    event_type: "agent.session.started.v1".to_owned(),
                    payload: json!({}),
                    recorded_at: "2026-10-09T10:00:00Z".to_owned(),
                },
                task_status_event: None,
                isolation_admission: None,
            })
            .unwrap_err(),
        StoreError::Invalid("TASK_PLANNING_ISOLATION_UNAVAILABLE".to_owned()),
    );

    let connection = Connection::open(state_database(&directory)).expect("inspect store");
    let sessions: i64 = connection
        .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
        .expect("read session count");
    let events: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events WHERE entity_type IN ('AgentSession', 'Task')",
            [],
            |row| row.get(0),
        )
        .expect("read event count");
    assert_eq!(sessions, 0);
    assert_eq!(events, 0);
}

fn state_database(directory: &tempfile::TempDir) -> std::path::PathBuf {
    directory.path().join("state").join("state.sqlite3")
}

fn service(store: SqliteWorkspaceStore) -> WorkspaceService<SqliteWorkspaceStore> {
    WorkspaceService::new(store)
}

fn context(event_id: &str, minute: u8) -> EventContext {
    let timestamp = format!("2026-10-06T10:{minute:02}:00Z");
    EventContext {
        event_id: event_id.to_owned(),
        origin_runtime_id: "runtime-local".to_owned(),
        hlc_timestamp: timestamp.clone(),
        correlation_id: "correlation-1".to_owned(),
        causation_id: None,
        recorded_at: timestamp,
    }
}

fn create_workspace(store: &SqliteWorkspaceStore, workspace_id: &str) -> CommittedWorkspace {
    service(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.to_owned(),
            name: "Desktop workspace".to_owned(),
            owner_principal_id: "owner-local".to_owned(),
            event: context("event-create", 0),
        })
        .expect("Workspace creation commits")
}

#[test]
fn conversation_create_is_durable_idempotent_and_workspace_scoped() {
    use storage_core::{
        ConversationRecord, ConversationStore, CreateConversationCommit, WorkspaceCreateRequest,
    };
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-conversation");
    let at = "2026-10-09T12:00:00Z";
    let record = ConversationRecord {
        conversation_id: "conversation-one".into(),
        workspace_id: "workspace-conversation".into(),
        title: Some("Release notes".into()),
        active_agent_binding_id: None,
        version: 1,
        created_at: at.into(),
    };
    let event_context = context("event-conversation-one", 7);
    let payload = serde_json::json!({"operation":"conversation.create.v1","workspace_id":"workspace-conversation","title":"Release notes"});
    let commit = CreateConversationCommit {
        request: WorkspaceCreateRequest {
            principal_id: "owner-local".into(),
            request_id: "i".repeat(200),
            request_payload: payload,
        },
        conversation: record.clone(),
        event: EventDraft {
            event_id: event_context.event_id,
            workspace_id: record.workspace_id.clone(),
            entity_type: "Conversation".into(),
            entity_id: record.conversation_id.clone(),
            origin_runtime_id: event_context.origin_runtime_id,
            entity_revision: 1,
            hlc_timestamp: event_context.hlc_timestamp,
            correlation_id: event_context.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.created.v1".into(),
            payload: serde_json::json!({"conversation_id":"conversation-one","created_by":{"kind":"USER","principal_id":"owner-local"}}),
            recorded_at: event_context.recorded_at,
        },
    };
    let adapter = SqliteConversationStore::new(store.clone());
    let created = adapter
        .create_conversation(commit.clone())
        .expect("Conversation commits");
    fn count_blob_files(path: &std::path::Path) -> usize {
        std::fs::read_dir(path)
            .expect("blob directory lists")
            .map(|entry| {
                let entry = entry.expect("blob directory entry reads");
                if entry.file_type().expect("blob entry type reads").is_dir() {
                    count_blob_files(&entry.path())
                } else {
                    1
                }
            })
            .sum()
    }
    let blob_count_before_replay = count_blob_files(&directory.path().join("blobs"));
    let mut retry = commit.clone();
    retry.conversation.conversation_id = "conversation-retry-candidate".into();
    retry.event.event_id = "event-conversation-retry-candidate".into();
    retry.event.entity_id = retry.conversation.conversation_id.clone();
    retry.event.payload = serde_json::json!({
        "conversation_id":retry.conversation.conversation_id,
        "created_by":{"kind":"USER","principal_id":"owner-local"}
    });
    let replay = adapter
        .create_conversation(retry)
        .expect("same request replays exact result");
    assert_eq!(created.conversation, record);
    assert_eq!(replay, created);
    assert_eq!(
        count_blob_files(&directory.path().join("blobs")),
        blob_count_before_replay,
        "a lost-response retry must resolve its receipt before writing a candidate aggregate Blob"
    );
    assert_eq!(
        store
            .read_workspace_events("workspace-conversation")
            .unwrap()
            .iter()
            .filter(|event| event.event_type == "conversation.created.v1")
            .count(),
        1
    );
    assert_eq!(
        adapter
            .get_conversation("owner-local", "workspace-conversation", "conversation-one")
            .unwrap(),
        Some(record)
    );
    assert!(
        adapter
            .get_conversation("someone-else", "workspace-conversation", "conversation-one")
            .is_err()
    );
}

fn seed_workspace_notes_resource(directory: &tempfile::TempDir) {
    const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut connection = Connection::open(state_database(directory)).expect("fixture connection");
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable constraints");
    let transaction = connection.transaction().expect("fixture transaction");
    transaction.execute(
        "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,current_revision_id,sensitivity,context_document_json,provenance_json,created_at,updated_at,version)
         VALUES ('resource-context','workspace-context','FILE','{}','notes.txt','revision-context','PERSONAL',
                 '{\"kind\":\"WORKSPACE_NOTES\",\"owner_ref\":{\"kind\":\"WORKSPACE\",\"workspace_id\":\"workspace-context\"},\"status\":\"ACTIVE\"}',
                 '{\"source_inputs\":[],\"transformations\":[],\"tool_reports\":[]}',
                 '2026-10-06T10:00:00Z','2026-10-06T10:00:00Z',1)",
        [],
    ).expect("ContextDocument Resource fixture");
    transaction.execute(
        "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,size_bytes,media_type,observed_at,created_by_json)
         VALUES ('revision-context','resource-context',?1,0,'text/plain','2026-10-06T10:00:00Z','{}')",
        [DIGEST],
    ).expect("Resource revision fixture");
    transaction.execute(
        "INSERT INTO resource_content_blob_registry(workspace_id,digest,size_bytes,media_type,created_at,expires_at,state,claimed_at)
         VALUES ('workspace-context',?1,0,'text/plain','2026-10-06T10:00:00Z',NULL,'TRACKED',NULL)",
        [DIGEST],
    ).expect("Resource content registry fixture");
    transaction.execute(
        "INSERT INTO resource_locations(location_id,resource_id,provider_ref,locator_ref_id,availability,writable,observed_revision_id,observed_digest,observed_at,last_checked_at)
         VALUES ('location-context','resource-context','litecowork.encrypted_blob',?1,'AVAILABLE',0,'revision-context',?1,'2026-10-06T10:00:00Z','2026-10-06T10:00:00Z')",
        [DIGEST],
    ).expect("Resource location fixture");
    transaction.commit().expect("fixture commits");
}

#[test]
fn blob_read_failure_reports_context_document_transition_only_when_proven() {
    let blob_error = StoreError::Blob("Resource blob disappeared during read".to_owned());

    assert_eq!(
        prefer_context_document_status_error_after_read_failure(
            blob_error.clone(),
            Ok(Some("DELETION_PENDING".to_owned())),
        ),
        StoreError::Invalid("CONTEXT_DOCUMENT_DELETION_PENDING".to_owned()),
    );
    assert_eq!(
        prefer_context_document_status_error_after_read_failure(
            blob_error.clone(),
            Ok(Some("REVOKED".to_owned())),
        ),
        StoreError::Invalid("CONTEXT_DOCUMENT_REVOKED".to_owned()),
    );
    assert_eq!(
        prefer_context_document_status_error_after_read_failure(
            blob_error.clone(),
            Ok(Some("ACTIVE".to_owned())),
        ),
        blob_error,
    );
    assert_eq!(
        prefer_context_document_status_error_after_read_failure(
            StoreError::Blob("Resource blob unavailable".to_owned()),
            Err(StoreError::Database("status read failed".to_owned())),
        ),
        StoreError::Blob("Resource blob unavailable".to_owned()),
    );
}

#[test]
fn pinned_resource_content_reads_exact_historical_revision_without_head_fallback() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(5));
    create_workspace(&store, "workspace-history");
    let old_bytes = b"first revision\n";
    let head_bytes = b"second revision\n";
    let old_blob = store
        .inner
        .blobs
        .put(
            "workspace-history",
            BlobPurpose::Resource,
            old_bytes,
            "text/plain",
        )
        .expect("store old bytes");
    let head_blob = store
        .inner
        .blobs
        .put(
            "workspace-history",
            BlobPurpose::Resource,
            head_bytes,
            "text/plain",
        )
        .expect("store head bytes");
    let mut connection = Connection::open(state_database(&directory)).expect("fixture connection");
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable constraints");
    let transaction = connection.transaction().expect("fixture transaction");
    transaction.execute(
        "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,current_revision_id,sensitivity,context_document_json,provenance_json,created_at,updated_at,version)
         VALUES ('resource-history','workspace-history','FILE','{}','notes.txt','revision-two','PERSONAL',NULL,'{}','2026-10-08T00:00:00Z','2026-10-08T00:00:00Z',1)",
        [],
    ).expect("Resource fixture");
    transaction.execute(
        "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,size_bytes,media_type,observed_at,created_by_json)
         VALUES ('revision-one','resource-history',?1,?2,'text/plain','2026-10-08T00:00:00Z','{}')",
        params![old_blob.digest, i64::try_from(old_bytes.len()).expect("old size")],
    ).expect("old revision fixture");
    transaction.execute(
        "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,size_bytes,media_type,observed_at,created_by_json)
         VALUES ('revision-two','resource-history',?1,?2,'text/plain','2026-10-08T00:01:00Z','{}')",
        params![head_blob.digest, i64::try_from(head_bytes.len()).expect("head size")],
    ).expect("head revision fixture");
    transaction.execute(
        "INSERT INTO resource_revision_parents(resource_id,child_revision_id,parent_revision_id) VALUES ('resource-history','revision-two','revision-one')",
        [],
    ).expect("revision ancestry fixture");
    for blob in [&old_blob, &head_blob] {
        transaction
            .execute(
                "INSERT INTO resource_content_blob_registry(
                   workspace_id, digest, size_bytes, media_type, created_at,
                   expires_at, state, claimed_at
                 ) VALUES ('workspace-history', ?1, ?2, 'text/plain',
                           '2026-10-08T00:00:00Z', NULL, 'TRACKED', NULL)",
                rusqlite::params![blob.digest, blob.size_bytes as i64],
            )
            .expect("Resource content registry fixture");
    }
    transaction.execute(
        "INSERT INTO resource_locations(location_id,resource_id,provider_ref,locator_ref_id,availability,writable,observed_revision_id,observed_digest,observed_at,last_checked_at)
         VALUES ('location-history','resource-history','litecowork.encrypted_blob',?1,'AVAILABLE',0,'revision-two',?1,'2026-10-08T00:01:00Z','2026-10-08T00:01:00Z')",
        [&head_blob.digest],
    ).expect("managed local location fixture");
    transaction.commit().expect("fixture commits");

    let old = store
        .read_resource_content_bounded(
            "workspace-history",
            "resource-history",
            Some("revision-one"),
            1024,
        )
        .expect("pinned historical read succeeds")
        .expect("old Resource exists");
    assert_eq!(old.summary.resource_revision_id, "revision-one");
    assert_eq!(old.content, old_bytes);
    let head = store
        .read_resource_content_bounded(
            "workspace-history",
            "resource-history",
            Some("revision-two"),
            1024,
        )
        .expect("pinned head read succeeds")
        .expect("Resource exists");
    assert_eq!(head.summary.resource_revision_id, "revision-two");
    assert_eq!(head.content, head_bytes);
    assert!(
        store
            .read_resource_content_bounded(
                "workspace-history",
                "resource-history",
                Some("revision-foreign"),
                1024
            )
            .expect("unknown pin is a normal miss")
            .is_none()
    );
    assert!(
        store
            .read_resource_content_bounded(
                "workspace-other",
                "resource-history",
                Some("revision-one"),
                1024
            )
            .expect("cross-Workspace selection is a normal miss")
            .is_none()
    );
    assert_eq!(
        store
            .read_resource_content_bounded(
                "workspace-history",
                "resource-history",
                Some("revision-one"),
                4
            )
            .unwrap_err(),
        StoreError::Invalid("RESOURCE_READ_LIMIT_EXCEEDED".to_owned()),
        "the metadata bound rejects before any blob fetch",
    );

    let task = storage_core::TaskView {
        task: storage_core::TaskRecord {
            task_id: "task-history".to_owned(),
            workspace_id: "workspace-history".to_owned(),
            conversation_id: None,
            current_spec_revision: 3,
            current_plan_revision: None,
            status: "READY".to_owned(),
            resume_status: None,
            routine_id: None,
            routine_revision: None,
            automation_id: None,
            automation_occurrence_id: None,
            automation_test_run_id: None,
            origin_coworker_id: None,
            origin_coworker_revision: None,
            lead_agent_binding_id: "agent-1".to_owned(),
            blocking_conditions: Vec::new(),
            priority: "NORMAL".to_owned(),
            created_by: json!({"kind": "USER"}),
            created_at: "2026-10-08T00:00:00Z".to_owned(),
            updated_at: "2026-10-08T00:00:00Z".to_owned(),
            completed_at: None,
            version: 9,
        },
        current_spec_revision: storage_core::TaskSpecRevisionRecord {
            task_id: "task-history".to_owned(),
            workspace_id: "workspace-history".to_owned(),
            revision: 3,
            parent_revisions: vec![2],
            objective: "Use the immutable selected source".to_owned(),
            task_category: None,
            constraints: Vec::new(),
            non_goals: Vec::new(),
            input_refs: vec![json!({
                "workspace_id": "workspace-history",
                "resource_id": "resource-history",
                "revision_id": "revision-one"
            })],
            workspace_instruction_revision: None,
            required_outputs: Vec::new(),
            acceptance_criteria: Vec::new(),
            approvals_required: Vec::new(),
            budget: None,
            delegation_budget_policy: None,
            lead_failover_policy: json!({"mode": "ASK"}),
            deadline: None,
            source_message_refs: Vec::new(),
            placement_preference: json!({"kind": "LOCAL"}),
            preferred_lead_agent_binding_id: Some("agent-1".to_owned()),
            authored_by: json!({"kind": "USER"}),
            created_at: "2026-10-08T00:01:00Z".to_owned(),
            delegation_policy_snapshot: None,
        },
    };
    let staging_parent = directory.path().join("staging");
    std::fs::create_dir(&staging_parent).expect("staging parent");
    let prepared = local_environment_staging::stage_task_spec_inputs(
        &store,
        &task,
        "workspace-history",
        "task-history",
        9,
        3,
        &staging_parent,
        local_environment_staging::StagingLimits {
            max_files: 4,
            max_file_bytes: 1024,
            max_total_input_bytes: 2048,
            max_path_bytes: 240,
        },
    )
    .expect("Task's exact historical revision stages from ResourceStore");
    assert_eq!(
        prepared.status,
        local_environment_staging::PreparationStatus::PreparedOnly
    );
    assert_eq!(prepared.input_file_count, 1);
    assert_eq!(prepared.input_bytes, old_bytes.len() as u64);
    assert_eq!(
        std::fs::read(prepared.input_root.join("notes.txt")).expect("staged bytes"),
        old_bytes,
        "staging must not substitute the newer Resource head",
    );
    prepared.cleanup().expect("prepared directory cleanup");
}

#[test]
fn task_input_admission_rejects_all_non_active_context_document_states() {
    assert!(ensure_context_document_content_readable(None).is_ok());
    assert!(
        ensure_context_document_content_readable(Some(
            r#"{"kind":"WORKSPACE_NOTES","status":"ACTIVE"}"#
        ))
        .is_ok()
    );
    assert_eq!(
        ensure_context_document_content_readable(Some(
            r#"{"kind":"WORKSPACE_NOTES","status":"DELETION_PENDING"}"#
        ))
        .unwrap_err(),
        StoreError::Invalid("CONTEXT_DOCUMENT_DELETION_PENDING".to_owned()),
    );
    assert_eq!(
        ensure_context_document_content_readable(Some(
            r#"{"kind":"WORKSPACE_NOTES","status":"DELETED"}"#
        ))
        .unwrap_err(),
        StoreError::Invalid("CONTEXT_DOCUMENT_DELETED".to_owned()),
    );
}

