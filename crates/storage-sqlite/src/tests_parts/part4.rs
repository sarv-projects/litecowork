#[cfg(unix)]
#[test]
fn sqlite_state_directory_and_database_file_are_private() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let state_dir = directory.path().join("state");
    let database = state_dir.join("state.sqlite3");

    assert_eq!(
        fs::metadata(state_dir)
            .expect("state directory metadata")
            .permissions()
            .mode()
            & 0o077,
        0
    );
    assert_eq!(
        fs::metadata(database)
            .expect("database metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(store);
}

#[cfg(unix)]
#[test]
fn sqlite_store_rejects_symlink_database_path() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().expect("temporary directory");
    let state_dir = directory.path().join("state");
    ensure_private_directory(&state_dir).expect("private state directory");
    let target = state_dir.join("outside.sqlite3");
    fs::write(&target, b"do not open").expect("create target");
    let linked_database = state_dir.join("linked.sqlite3");
    symlink(&target, &linked_database).expect("make database symlink");
    let blobs = Arc::new(FileBlobStore::new(
        directory.path().join("blobs"),
        TestKeys { key: [19_u8; 32] },
    ));

    let result = SqliteWorkspaceStore::open(linked_database, blobs, SqliteConfig::default());
    assert!(matches!(result, Err(StoreError::Io(_))));
    assert_eq!(
        fs::read(target).expect("target is unchanged"),
        b"do not open"
    );
}

#[cfg(unix)]
#[test]
fn sqlite_store_rejects_broad_state_directory_without_creating_database() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().expect("temporary directory");
    let state_dir = directory.path().join("state");
    fs::create_dir(&state_dir).expect("create state directory");
    fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o755))
        .expect("make state directory broad");
    let blobs = Arc::new(FileBlobStore::new(
        directory.path().join("blobs"),
        TestKeys { key: [19_u8; 32] },
    ));

    let result = SqliteWorkspaceStore::open(
        state_dir.join("state.sqlite3"),
        blobs,
        SqliteConfig::default(),
    );
    assert!(matches!(result, Err(StoreError::Io(_))));
    assert!(!state_dir.join("state.sqlite3").exists());
}

#[test]
fn canonical_json_uses_jcs_object_and_number_encoding() {
    let value: serde_json::Value = serde_json::from_str(
        r#"{"numbers":[333333333.33333329,1E30,4.50,2e-3,0.000000000000000000000000001],"z":1,"a":2}"#,
    )
    .expect("valid JSON fixture");

    assert_eq!(
        canonical_json(&value).expect("JCS canonical bytes"),
        br#"{"a":2,"numbers":[333333333.3333333,1e+30,4.5,0.002,1e-27],"z":1}"#,
    );
    assert!(matches!(
        canonical_json(&serde_json::json!({"sequence": 9_007_199_254_740_992_u64})),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn workspace_create_update_restart_and_projection_replay_match() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-persist");
    service(store.clone())
        .change_replication_policy(ChangeReplicationPolicy {
            workspace_id: "workspace-persist".to_owned(),
            expected_version: 1,
            policy: ReplicationPolicy::MetadataOnly,
            replication_scope_root_ids: Vec::new(),
            event: context("event-policy", 1),
        })
        .expect("policy update commits");
    drop(store);

    let reopened = test_store(&directory, Duration::from_secs(1));
    let stored = reopened
        .get_workspace("workspace-persist")
        .expect("read Workspace")
        .expect("Workspace exists");
    let replayed = reopened
        .rebuild_workspace_projection("workspace-persist")
        .expect("rebuild projection")
        .expect("projection exists");
    assert_eq!(replayed, stored);
    assert_eq!(replayed.replication_policy, ReplicationPolicy::MetadataOnly);
    assert_eq!(replayed.version, 2);

    let events = reopened
        .read_workspace_events("workspace-persist")
        .expect("read event stream");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].origin_sequence, 1);
    assert_eq!(events[1].origin_sequence, 2);
    assert_eq!(events[0].entity_revision, 1);
    assert_eq!(events[1].entity_revision, 2);
    println!(
        "storage replay: sqlite={}, workspace={}, version={}, policy={}, events={}, replay_matches=true",
        reopened.sqlite_version().expect("SQLite version"),
        replayed.workspace_id,
        replayed.version,
        replayed.replication_policy.as_str(),
        events.len(),
    );
}

#[test]
fn workspace_policy_receipt_replays_after_store_reopen() {
    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-policy-receipt-reopen");

    let principal_id = "owner-local".to_owned();
    let request_id = "request-policy-receipt-reopen".to_owned();
    let request_payload = serde_json::json!({
        "operation": "workspace.replication_policy.change.v1",
        "workspace_id": "workspace-policy-receipt-reopen",
        "expected_version": 1,
        "policy": "METADATA_ONLY",
    });
    let command = ChangeReplicationPolicy {
        workspace_id: "workspace-policy-receipt-reopen".to_owned(),
        expected_version: 1,
        policy: ReplicationPolicy::MetadataOnly,
        replication_scope_root_ids: Vec::new(),
        event: context("event-policy-receipt-reopen", 1),
    };
    let committed = service(store.clone())
        .change_replication_policy_idempotent(
            command.clone(),
            principal_id.clone(),
            request_id.clone(),
            request_payload.clone(),
        )
        .expect("commit the idempotent policy request");
    drop(store);

    let reopened = test_store(&directory, Duration::from_secs(1));
    let replayed = service(reopened.clone())
        .change_replication_policy_idempotent(
            command,
            principal_id.clone(),
            request_id.clone(),
            request_payload,
        )
        .expect("replay the original receipt after reopening the store");
    assert_eq!(replayed, committed);

    let changed_request_payload = serde_json::json!({
        "operation": "workspace.replication_policy.change.v1",
        "workspace_id": "workspace-policy-receipt-reopen",
        "expected_version": 1,
        "policy": "FULL_WORKSPACE",
    });
    let changed_command = ChangeReplicationPolicy {
        workspace_id: "workspace-policy-receipt-reopen".to_owned(),
        expected_version: 1,
        policy: ReplicationPolicy::FullWorkspace,
        replication_scope_root_ids: Vec::new(),
        event: context("event-policy-receipt-reopen-conflict", 2),
    };
    assert!(matches!(
        service(reopened.clone()).change_replication_policy_idempotent(
            changed_command,
            principal_id.clone(),
            request_id.clone(),
            changed_request_payload,
        ),
        Err(StoreError::Conflict { .. })
    ));

    let workspace = reopened
        .get_workspace("workspace-policy-receipt-reopen")
        .expect("read Workspace after replay and conflict")
        .expect("Workspace remains present");
    assert_eq!(workspace, committed.workspace);
    let events = reopened
        .read_workspace_events("workspace-policy-receipt-reopen")
        .expect("read Workspace events after replay and conflict");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].origin_sequence, 1);
    assert_eq!(events[1].origin_sequence, 2);
    assert_eq!(
        reopened
            .rebuild_workspace_projection("workspace-policy-receipt-reopen")
            .expect("rebuild projection after replay and conflict"),
        Some(committed.workspace.clone())
    );

    let connection = Connection::open(state_database(&directory)).expect("inspect receipt");
    let receipt_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            [&principal_id, &request_id],
            |row| row.get(0),
        )
        .expect("count durable request receipts");
    assert_eq!(receipt_count, 1);
}

#[test]
fn workspace_event_replay_pages_use_stable_origin_sequences_and_reject_gaps() {
    use storage_core::EventStore;

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-replay-page");
    service(store.clone())
        .change_replication_policy(ChangeReplicationPolicy {
            workspace_id: "workspace-replay-page".to_owned(),
            expected_version: 1,
            policy: ReplicationPolicy::MetadataOnly,
            replication_scope_root_ids: Vec::new(),
            event: EventContext {
                event_id: "event-replay-page-2".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: "2026-10-06T09:00:00Z".to_owned(),
                correlation_id: "correlation-replay-page".to_owned(),
                causation_id: None,
                recorded_at: "2026-10-06T10:01:00Z".to_owned(),
            },
        })
        .expect("second origin event commits");

    let first = store
        .read_workspace_event_page("workspace-replay-page", "runtime-local", 0, 1)
        .expect("first replay page reads");
    assert_eq!(first.head_sequence, 2);
    assert_eq!(first.retained_from_sequence, Some(1));
    assert_eq!(first.events.len(), 1);
    assert_eq!(first.events[0].origin_sequence, 1);
    assert_eq!(first.events[0].event_id, "event-create");
    assert!(first.has_more);
    assert!(!first.has_gap);
    assert!(!first.cursor_is_ahead);

    drop(store);
    let reopened = test_store(&directory, Duration::from_secs(1));
    let second = reopened
        .read_workspace_event_page("workspace-replay-page", "runtime-local", 1, 1)
        .expect("resume after restart reads the next event");
    assert_eq!(second.head_sequence, 2);
    assert_eq!(second.events.len(), 1);
    assert_eq!(second.events[0].origin_sequence, 2);
    assert_eq!(second.events[0].event_id, "event-replay-page-2");
    assert!(!second.has_more);
    assert!(!second.has_gap);

    let ahead = reopened
        .read_workspace_event_page("workspace-replay-page", "runtime-local", 3, 10)
        .expect("future cursor is reported as a resync condition");
    assert_eq!(ahead.head_sequence, 2);
    assert!(ahead.cursor_is_ahead);
    assert!(ahead.events.is_empty());

    let isolated = reopened
        .read_workspace_event_page("workspace-replay-page", "another-runtime", 0, 10)
        .expect("origin scope is isolated");
    assert_eq!(isolated.head_sequence, 0);
    assert!(isolated.events.is_empty());
    assert!(
        reopened
            .read_workspace_event_page("workspace-replay-page", "runtime-local", 0, 0)
            .is_err()
    );
    assert!(
        reopened
            .read_workspace_event_page(
                "workspace-replay-page",
                "runtime-local",
                0,
                storage_core::MAX_WORKSPACE_EVENT_REPLAY_PAGE_SIZE + 1,
            )
            .is_err()
    );

    let database = Connection::open(state_database(&directory)).expect("open gap fixture");
    database
        .execute(
            "DELETE FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2 AND origin_sequence = 2",
            params!["workspace-replay-page", "runtime-local"],
        )
        .expect("simulate an archived replay entry");
    let gap = reopened
        .read_workspace_event_page("workspace-replay-page", "runtime-local", 1, 10)
        .expect("missing retained sequence is reported");
    assert_eq!(gap.head_sequence, 2);
    assert_eq!(gap.retained_from_sequence, Some(1));
    assert!(gap.events.is_empty());
    assert!(gap.has_gap);

    database
        .execute(
            "DELETE FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2 AND origin_sequence = 1",
            params!["workspace-replay-page", "runtime-local"],
        )
        .expect("simulate an expired replay prefix");
    let expired = reopened
        .read_workspace_event_page("workspace-replay-page", "runtime-local", 0, 10)
        .expect("cursor older than retained floor is reported");
    assert_eq!(expired.head_sequence, 2);
    assert_eq!(expired.retained_from_sequence, None);
    assert!(expired.has_gap);
}

#[test]
fn workspace_event_replay_detects_gap_beyond_truncated_page() {
    use storage_core::EventStore;

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-replay-truncated-gap");
    for (version, sequence) in [(1, 2), (2, 3)] {
        service(store.clone())
            .change_replication_policy(ChangeReplicationPolicy {
                workspace_id: "workspace-replay-truncated-gap".to_owned(),
                expected_version: version,
                policy: ReplicationPolicy::MetadataOnly,
                replication_scope_root_ids: Vec::new(),
                event: EventContext {
                    event_id: format!("event-truncated-gap-{sequence}"),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: format!("2026-10-06T09:00:0{sequence}Z"),
                    correlation_id: format!("correlation-truncated-gap-{sequence}"),
                    causation_id: None,
                    recorded_at: format!("2026-10-06T10:01:0{sequence}Z"),
                },
            })
            .expect("origin event commits");
    }

    let database = Connection::open(state_database(&directory)).expect("open gap fixture");
    database
        .execute(
            "DELETE FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2 AND origin_sequence = 3",
            params!["workspace-replay-truncated-gap", "runtime-local"],
        )
        .expect("simulate a missing event after the returned page");

    let page = store
        .read_workspace_event_page("workspace-replay-truncated-gap", "runtime-local", 0, 1)
        .expect("truncated replay page reads");
    assert_eq!(page.head_sequence, 3);
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].origin_sequence, 1);
    assert!(page.has_more);
    assert!(page.has_gap);
}

#[test]
fn workspace_event_replay_rejects_allocator_head_behind_persisted_events() {
    use storage_core::EventStore;

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-replay-corrupt");
    let database = Connection::open(state_database(&directory)).expect("open corruption fixture");
    database
        .execute(
            "UPDATE workspace_origin_sequences SET last_sequence = 0 WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params!["workspace-replay-corrupt", "runtime-local"],
        )
        .expect("simulate an inconsistent durable head");

    assert!(matches!(
        store.read_workspace_event_page("workspace-replay-corrupt", "runtime-local", 0, 10),
        Err(StoreError::Integrity(_))
    ));
}

#[test]
fn concurrent_expected_version_writes_have_one_winner() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-race");
    let barrier = Arc::new(Barrier::new(3));

    let make_candidate = |policy: ReplicationPolicy, event_id: &'static str| {
        let mut workspace = store
            .get_workspace("workspace-race")
            .expect("read Workspace")
            .expect("Workspace exists");
        workspace.replication_policy = policy.clone();
        workspace.version = 2;
        workspace.updated_at = "2026-10-06T10:01:00Z".to_owned();
        let event = EventDraft {
            event_id: event_id.to_owned(),
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-10-06T10:01:00Z".to_owned(),
            correlation_id: "race".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "workspace.replication_policy.changed.v1".to_owned(),
            payload: json!({
                "workspace_id": workspace.workspace_id,
                "from": "LOCAL_ONLY",
                "to": policy.as_str(),
                "replication_scope_root_ids": [],
                "aggregate_version": 2,
            }),
            recorded_at: "2026-10-06T10:01:00Z".to_owned(),
        };
        (workspace, event)
    };
    let left = make_candidate(ReplicationPolicy::MetadataOnly, "event-left");
    let right = make_candidate(ReplicationPolicy::FullWorkspace, "event-right");

    let spawn =
        |store: SqliteWorkspaceStore, barrier: Arc<Barrier>, candidate: (Workspace, EventDraft)| {
            std::thread::spawn(move || {
                barrier.wait();
                store.commit_workspace(Some(1), candidate.0, candidate.1)
            })
        };
    let left_thread = spawn(store.clone(), barrier.clone(), left);
    let right_thread = spawn(store.clone(), barrier.clone(), right);
    barrier.wait();

    let results = [
        left_thread.join().expect("left writer finished"),
        right_thread.join().expect("right writer finished"),
    ];
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(StoreError::Conflict { .. })))
            .count(),
        1
    );
    assert_eq!(
        store
            .read_workspace_events("workspace-race")
            .expect("events")
            .len(),
        2
    );
    assert_eq!(
        store
            .get_workspace("workspace-race")
            .expect("Workspace")
            .expect("exists")
            .version,
        2
    );
}

#[test]
fn injected_failures_roll_back_aggregate_event_and_sequence_together() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let database_path = directory.path().join("fault").join("fault.sqlite3");
    ensure_private_directory(database_path.parent().expect("database parent"))
        .expect("private database parent");
    let mut connection = Connection::open(&database_path).expect("open test database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable FK");
    connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })
        .expect("enable WAL");
    migrate(&mut connection).expect("initial migration");

    for failpoint in [
        Failpoint::AfterAggregate,
        Failpoint::AfterSequence,
        Failpoint::AfterEvent,
        Failpoint::BeforeCommit,
    ] {
        let workspace = Workspace {
            workspace_id: "workspace-rollback".to_owned(),
            name: "Rollback".to_owned(),
            owner_principal_id: "owner".to_owned(),
            replication_policy: ReplicationPolicy::LocalOnly,
            replication_scope_root_ids: Vec::new(),
            current_instruction_revision: None,
            default_agent_binding_id: None,
            primary_coworker_id: None,
            hub_runtime_id: None,
            status: "ACTIVE".to_owned(),
            created_at: "2026-10-06T10:00:00Z".to_owned(),
            updated_at: "2026-10-06T10:00:00Z".to_owned(),
            version: 1,
        };
        let event = EventDraft {
            event_id: "event-rollback".to_owned(),
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: "runtime-1".to_owned(),
            entity_revision: 1,
            hlc_timestamp: workspace.created_at.clone(),
            correlation_id: "correlation".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "workspace.created.v1".to_owned(),
            payload: json!({
                "workspace_id": workspace.workspace_id,
                "owner_principal_id": workspace.owner_principal_id,
                "replication_policy": "LOCAL_ONLY",
                "replication_scope_root_ids": [],
            }),
            recorded_at: workspace.created_at.clone(),
        };
        let state_ref = AggregateStateRef {
            blob: storage_core::BlobRef {
                digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_owned(),
                size_bytes: 1,
                media_type: "application/json".to_owned(),
            },
            entity_revision: 1,
            record_schema_version: 1,
        };

        let result = commit_workspace_transaction(
            &mut connection,
            None,
            workspace,
            event,
            state_ref,
            Some(failpoint),
        );
        assert!(result.is_err());
        for table in ["workspaces", "domain_events", "workspace_origin_sequences"] {
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count rows");
            assert_eq!(count, 0, "{table} changed at {failpoint:?}");
        }
    }
}

#[test]
fn before_commit_failure_rolls_back_request_receipt_with_workspace_event_and_sequence() {
    fn assert_table_counts(connection: &Connection, expected: i64) {
        for table in [
            "workspaces",
            "domain_events",
            "workspace_origin_sequences",
            "request_dedup",
        ] {
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count transaction rows");
            assert_eq!(count, expected, "unexpected rows in {table}");
        }
    }

    let directory = tempfile::tempdir().expect("temporary directory");
    let database_path = directory.path().join("fault").join("fault.sqlite3");
    ensure_private_directory(database_path.parent().expect("database parent"))
        .expect("private database parent");
    let mut connection = Connection::open(&database_path).expect("open test database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable FK");
    connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })
        .expect("enable WAL");
    migrate(&mut connection).expect("initial migration");

    let command = || {
        let workspace = Workspace {
            workspace_id: "workspace-receipt-rollback".to_owned(),
            name: "Receipt rollback".to_owned(),
            owner_principal_id: "owner".to_owned(),
            replication_policy: ReplicationPolicy::LocalOnly,
            replication_scope_root_ids: Vec::new(),
            current_instruction_revision: None,
            default_agent_binding_id: None,
            primary_coworker_id: None,
            hub_runtime_id: None,
            status: "ACTIVE".to_owned(),
            created_at: "2026-10-13T10:00:00Z".to_owned(),
            updated_at: "2026-10-13T10:00:00Z".to_owned(),
            version: 1,
        };
        let event = EventDraft {
            event_id: "event-receipt-rollback".to_owned(),
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: "runtime-1".to_owned(),
            entity_revision: 1,
            hlc_timestamp: workspace.created_at.clone(),
            correlation_id: "correlation".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "workspace.created.v1".to_owned(),
            payload: json!({
                "workspace_id": workspace.workspace_id,
                "owner_principal_id": workspace.owner_principal_id,
                "replication_policy": "LOCAL_ONLY",
                "replication_scope_root_ids": [],
            }),
            recorded_at: workspace.created_at.clone(),
        };
        let state_ref = AggregateStateRef {
            blob: BlobRef {
                digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_owned(),
                size_bytes: 1,
                media_type: "application/json".to_owned(),
            },
            entity_revision: 1,
            record_schema_version: 1,
        };
        (workspace, event, state_ref)
    };
    let request = || RequestDeduplication {
        principal_id: "owner".to_owned(),
        request_id: "create-workspace-receipt-rollback".to_owned(),
        request_digest: digest(b"canonical create workspace request"),
        archive_request_payload: None,
        created_at: "2026-10-13T10:00:00Z".to_owned(),
    };
    let (workspace, event, state_ref) = command();
    let failed = commit_workspace_transaction_with_dedup(
        &mut connection,
        None,
        workspace,
        event,
        state_ref,
        Some(request()),
        Some(Failpoint::BeforeCommit),
    );
    assert!(matches!(
        failed,
        Err(StoreError::Database(message)) if message == "injected BeforeCommit"
    ));
    assert_table_counts(&connection, 0);

    let (workspace, event, state_ref) = command();
    let committed = commit_workspace_transaction_with_dedup(
        &mut connection,
        None,
        workspace,
        event,
        state_ref,
        Some(request()),
        None,
    )
    .expect("retry the exact command after rollback");
    assert_eq!(committed.workspace.version, 1);
    assert_eq!(committed.event.origin_sequence, 1);
    assert_table_counts(&connection, 1);

    let (workspace, event, state_ref) = command();
    let replayed = commit_workspace_transaction_with_dedup(
        &mut connection,
        None,
        workspace,
        event,
        state_ref,
        Some(request()),
        None,
    )
    .expect("exact retry replays the committed response");
    assert_eq!(replayed, committed);
    assert_table_counts(&connection, 1);

    let (request_digest, response_json, response_digest): (String, String, String) = connection
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            ["owner", "create-workspace-receipt-rollback"],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read committed request receipt");
    assert_eq!(
        request_digest,
        digest(b"canonical create workspace request")
    );
    assert_eq!(response_digest, digest(response_json.as_bytes()));
    let saved_response: CommittedWorkspace =
        serde_json::from_str(&response_json).expect("decode saved response");
    assert_eq!(saved_response, committed);
}

#[test]
fn a_reopened_store_verifies_the_current_schema_fingerprint() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-reopen-fingerprint");
    drop(store);
    let reopened = test_store(&directory, Duration::from_secs(1));
    assert_eq!(
        reopened
            .list_workspaces()
            .expect("reopened store reads Workspaces")
            .len(),
        1
    );
}

#[test]
fn migration_crash_rolls_back_ddl_and_can_retry() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut connection =
        Connection::open(directory.path().join("migration.sqlite3")).expect("open test database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable FK");
    connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })
        .expect("enable WAL");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringMigration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read schema version");
    assert_eq!(version, 0);
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .expect("count schema objects");
    assert_eq!(count, 0);

    migrate(&mut connection).expect("retry full migration");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read schema version");
    assert_eq!(version, SCHEMA_VERSION);
}

#[test]
fn v27_test_run_migration_rolls_back_and_replays() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut connection = Connection::open(directory.path().join("migration-v27.sqlite3"))
        .expect("open test database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable FK");
    connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })
        .expect("enable WAL");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV27Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read version after injected v27 failure");
    assert_eq!(version, V26_SCHEMA_VERSION);
    let v27_objects: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN (
               'automation_test_runs',
               'automation_test_run_insert_guard',
               'automation_test_run_link_guard',
               'task_automation_test_run_guard',
               'task_automation_test_run_immutable',
               'task_automation_test_occurrence_exclusive'
             ) OR (type = 'table' AND name = 'tasks' AND sql LIKE '%automation_test_run_id%')",
            [],
            |row| row.get(0),
        )
        .expect("inspect failed v27 objects");
    assert_eq!(v27_objects, 0);
    let receipt: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 27",
            [],
            |row| row.get(0),
        )
        .expect("inspect failed v27 receipt");
    assert_eq!(receipt, 0);

    migrate(&mut connection).expect("retry v27 migration after rollback");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read replayed v27 version");
    assert_eq!(version, SCHEMA_VERSION);
    verify_migration_record(&connection, 27, V27_MIGRATION_NAME, SQLITE_V27_DDL, false)
        .expect("verify replayed v27 receipt");
    verify_migration_record(&connection, 29, V29_MIGRATION_NAME, SQLITE_V29_DDL, false)
        .expect("verify historical v29 receipt");
    verify_migration_record(&connection, 30, V30_MIGRATION_NAME, SQLITE_V30_DDL, false)
        .expect("verify historical v30 receipt");
    verify_migration_record(&connection, 31, V31_MIGRATION_NAME, SQLITE_V31_DDL, false)
        .expect("verify historical v31 receipt");
    verify_migration_record(&connection, 32, V32_MIGRATION_NAME, SQLITE_V32_DDL, false)
        .expect("verify historical v32 receipt");
    verify_migration_record(&connection, 33, V33_MIGRATION_NAME, SQLITE_V33_DDL, false)
        .expect("verify historical v33 receipt");
    verify_migration_record(&connection, 34, V34_MIGRATION_NAME, SQLITE_V34_DDL, false)
        .expect("verify historical v34 receipt");
    verify_migration_record(&connection, 35, V35_MIGRATION_NAME, SQLITE_V35_DDL, false)
        .expect("verify v35 receipt");
    verify_migration_record(&connection, 36, V36_MIGRATION_NAME, SQLITE_V36_DDL, false)
        .expect("verify historical v36 receipt");
    verify_migration_record(&connection, 37, V37_MIGRATION_NAME, SQLITE_V37_DDL, false)
        .expect("verify historical v37 receipt");
    verify_migration_record(&connection, 38, V38_MIGRATION_NAME, SQLITE_V38_DDL, false)
        .expect("verify historical v38 receipt");
    verify_migration_record(&connection, 39, V39_MIGRATION_NAME, SQLITE_V39_DDL, false)
        .expect("verify historical v39 receipt");
    verify_migration_record(&connection, 40, V40_MIGRATION_NAME, SQLITE_V40_DDL, false)
        .expect("verify historical v40 receipt");
verify_migration_record(&connection, 41, V41_MIGRATION_NAME, SQLITE_V41_DDL, false)
.expect("verify historical v41 receipt");
verify_migration_record(&connection, 42, V42_MIGRATION_NAME, SQLITE_V42_DDL, true)
.expect("verify latest v42 receipt");
}

#[test]
fn v28_to_v37_migrations_roll_back_and_replay() {
    for (failpoint, expected_version, name) in [
        (Failpoint::DuringV28Migration, V27_SCHEMA_VERSION, "v28"),
        (Failpoint::DuringV29Migration, V28_SCHEMA_VERSION, "v29"),
        (Failpoint::DuringV30Migration, V29_SCHEMA_VERSION, "v30"),
        (Failpoint::DuringV31Migration, V30_SCHEMA_VERSION, "v31"),
        (Failpoint::DuringV32Migration, V31_SCHEMA_VERSION, "v32"),
        (Failpoint::DuringV33Migration, V32_SCHEMA_VERSION, "v33"),
        (Failpoint::DuringV34Migration, V33_SCHEMA_VERSION, "v34"),
        (Failpoint::DuringV35Migration, V34_SCHEMA_VERSION, "v35"),
        (Failpoint::DuringV36Migration, V35_SCHEMA_VERSION, "v36"),
        (Failpoint::DuringV37Migration, V36_SCHEMA_VERSION, "v37"),
    ] {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut connection = Connection::open(directory.path().join("migration.sqlite3"))
            .expect("open test database");
        connection
            .pragma_update(None, "foreign_keys", true)
            .expect("enable FK");
        assert!(migrate_with_failpoint(&mut connection, Some(failpoint)).is_err());
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read version after injected failure");
        assert_eq!(
            version, expected_version,
            "{name} rolls back to its predecessor"
        );
        let receipts: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version >= ?1",
                [expected_version + 1],
                |row| row.get(0),
            )
            .expect("count rolled back receipts");
        assert_eq!(receipts, 0, "{name} leaves no receipt");
        migrate(&mut connection).expect("retry migration after rollback");
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read replayed version");
        assert_eq!(version, SCHEMA_VERSION);
        verify_migration_record(&connection, 28, V28_MIGRATION_NAME, SQLITE_V28_DDL, false)
            .expect("verify v28 receipt");
        verify_migration_record(&connection, 29, V29_MIGRATION_NAME, SQLITE_V29_DDL, false)
            .expect("verify v29 receipt");
        verify_migration_record(&connection, 30, V30_MIGRATION_NAME, SQLITE_V30_DDL, false)
            .expect("verify historical v30 receipt");
        verify_migration_record(&connection, 31, V31_MIGRATION_NAME, SQLITE_V31_DDL, false)
            .expect("verify historical v31 receipt");
        verify_migration_record(&connection, 32, V32_MIGRATION_NAME, SQLITE_V32_DDL, false)
            .expect("verify historical v32 receipt");
        verify_migration_record(&connection, 33, V33_MIGRATION_NAME, SQLITE_V33_DDL, false)
            .expect("verify historical v33 receipt");
        verify_migration_record(&connection, 34, V34_MIGRATION_NAME, SQLITE_V34_DDL, false)
            .expect("verify historical v34 receipt");
        verify_migration_record(&connection, 35, V35_MIGRATION_NAME, SQLITE_V35_DDL, false)
            .expect("verify v35 receipt");
        verify_migration_record(&connection, 36, V36_MIGRATION_NAME, SQLITE_V36_DDL, false)
            .expect("verify historical v36 receipt");
        verify_migration_record(&connection, 37, V37_MIGRATION_NAME, SQLITE_V37_DDL, false)
            .expect("verify historical v37 receipt");
        verify_migration_record(&connection, 38, V38_MIGRATION_NAME, SQLITE_V38_DDL, false)
            .expect("verify historical v38 receipt");
        verify_migration_record(&connection, 39, V39_MIGRATION_NAME, SQLITE_V39_DDL, false)
            .expect("verify historical v39 receipt");
        verify_migration_record(&connection, 40, V40_MIGRATION_NAME, SQLITE_V40_DDL, false)
            .expect("verify historical v40 receipt");
        verify_migration_record(&connection, 41, V41_MIGRATION_NAME, SQLITE_V41_DDL, false)
            .expect("verify historical v41 receipt");
        verify_migration_record(&connection, 42, V42_MIGRATION_NAME, SQLITE_V42_DDL, true)
            .expect("verify latest v42 receipt");
    }
}

#[test]
fn runtime_workspace_binding_migration_preserves_authorization_across_v4_retry() {
    #[derive(Debug, PartialEq, Eq)]
    struct MigratedBinding {
        binding_id: String,
        runtime_id: String,
        workspace_id: String,
        enrollment_mode: String,
        status: String,
        roles_json: String,
        created_at: String,
        activated_at: Option<String>,
        revoked_at: Option<String>,
        version: i64,
    }

    fn migrated_bindings(connection: &Connection) -> Vec<MigratedBinding> {
        connection
            .prepare(
                "SELECT runtime_workspace_binding_id, runtime_id, workspace_id, enrollment_mode,
                        status, roles_json, created_at, activated_at, revoked_at, version
                 FROM runtime_workspace_bindings ORDER BY runtime_id",
            )
            .expect("prepare migrated binding query")
            .query_map([], |row| {
                Ok(MigratedBinding {
                    binding_id: row.get(0)?,
                    runtime_id: row.get(1)?,
                    workspace_id: row.get(2)?,
                    enrollment_mode: row.get(3)?,
                    status: row.get(4)?,
                    roles_json: row.get(5)?,
                    created_at: row.get(6)?,
                    activated_at: row.get(7)?,
                    revoked_at: row.get(8)?,
                    version: row.get(9)?,
                })
            })
            .expect("query migrated bindings")
            .collect::<Result<_, _>>()
            .expect("collect migrated bindings")
    }

    let mut connection = Connection::open_in_memory().expect("open legacy database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");
    connection
        .execute_batch(SQLITE_V1_DDL)
        .expect("create v1 schema");
    record_migration(&connection, 1, V1_MIGRATION_NAME, SQLITE_V1_DDL).expect("record v1 baseline");
    connection
        .execute_batch(SQLITE_V2_DDL)
        .expect("create v2 schema");
    record_migration(&connection, 2, V2_MIGRATION_NAME, SQLITE_V2_DDL).expect("record v2 baseline");
    connection
        .execute("INSERT INTO workspaces(workspace_id, name, owner_principal_id, replication_policy, status, created_at, updated_at, version) VALUES ('workspace-v2', 'Legacy workspace', 'owner', 'LOCAL_ONLY', 'ACTIVE', '2026-10-10T10:00:00Z', '2026-10-10T10:00:00Z', 1)", [])
        .expect("insert legacy Workspace");
    for (runtime_id, availability, roles_json) in [
        (
            "runtime-active",
            "ONLINE",
            r#"["EXECUTOR","WORKSPACE_HUB"]"#,
        ),
        ("runtime-revoked", "REVOKED", r#"["EXECUTOR"]"#),
    ] {
        connection
            .execute(
                "INSERT INTO runtimes(runtime_id, workspace_id, device_identity_json, runtime_version,
                    platform, architecture, roles_json, trust_zone, availability, startup_policy,
                    current_incarnation_id, resource_capacity_json, last_seen, version)
                 VALUES (?1, 'workspace-v2', '{}', '0.1.0', 'linux', 'x86_64', ?2,
                    'PERSONAL_DEVICE', ?3, 'MANUAL', NULL, '{}', '2026-10-10T10:01:00Z', 1)",
                params![runtime_id, roles_json, availability],
            )
            .expect("insert legacy Runtime");
    }
    connection
        .pragma_update(None, "user_version", 2)
        .expect("mark legacy schema version");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV4Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read version after interrupted v4 migration");
    assert_eq!(version, V3_SCHEMA_VERSION);
    let expected = vec![
        MigratedBinding {
            binding_id: "rwb_migrated_runtime-active".to_owned(),
            runtime_id: "runtime-active".to_owned(),
            workspace_id: "workspace-v2".to_owned(),
            enrollment_mode: "MESH_PAIRING".to_owned(),
            status: "ACTIVE".to_owned(),
            roles_json: r#"["EXECUTOR","WORKSPACE_HUB"]"#.to_owned(),
            created_at: "2026-10-10T10:01:00Z".to_owned(),
            activated_at: Some("2026-10-10T10:01:00Z".to_owned()),
            revoked_at: None,
            version: 1,
        },
        MigratedBinding {
            binding_id: "rwb_migrated_runtime-revoked".to_owned(),
            runtime_id: "runtime-revoked".to_owned(),
            workspace_id: "workspace-v2".to_owned(),
            enrollment_mode: "MESH_PAIRING".to_owned(),
            status: "REVOKED".to_owned(),
            roles_json: r#"["EXECUTOR"]"#.to_owned(),
            created_at: "2026-10-10T10:01:00Z".to_owned(),
            activated_at: None,
            revoked_at: Some("2026-10-10T10:01:00Z".to_owned()),
            version: 1,
        },
    ];
    assert_eq!(migrated_bindings(&connection), expected);

    migrate(&mut connection).expect("retry remaining migrations");
    let final_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read final schema version");
    assert_eq!(final_version, SCHEMA_VERSION);
    assert_eq!(migrated_bindings(&connection), expected);
}

#[test]
fn resource_index_migration_failure_is_atomic_and_retryable() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut connection = Connection::open(directory.path().join("migration-v7.sqlite3"))
        .expect("open test database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable FK");
    connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })
        .expect("enable WAL");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV7Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read schema version after interrupted v7");
    assert_eq!(version, V6_SCHEMA_VERSION);
    let indexes_exist: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'resource_text_indexes')",
        [],
        |row| row.get(0),
    ).expect("check interrupted v7 rollback");
    assert!(!indexes_exist);

    migrate(&mut connection).expect("retry Resource index migration");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read final schema version");
    assert_eq!(version, SCHEMA_VERSION);
}

#[test]
fn schema_drift_and_unknown_newer_versions_fail_closed() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = state_database(&directory);
    let store = test_store(&directory, Duration::from_secs(1));
    drop(store);
    let connection = Connection::open(&path).expect("open database");
    connection
        .execute_batch("DROP TRIGGER workspace_default_agent_binding_insert_guard")
        .expect("remove trigger to simulate corruption");
    drop(connection);
    let blob_store = Arc::new(FileBlobStore::new(
        directory.path().join("blobs"),
        TestKeys { key: [19_u8; 32] },
    ));
    let result = SqliteWorkspaceStore::open(&path, blob_store, SqliteConfig::default());
    assert!(matches!(result, Err(StoreError::CorruptSchema(_))));

    let newer_path = directory.path().join("state").join("newer.sqlite3");
    let connection = Connection::open(&newer_path).expect("open future database");
    connection
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .expect("set newer schema marker");
    drop(connection);
    let blob_store = Arc::new(FileBlobStore::new(
        directory.path().join("blobs"),
        TestKeys { key: [19_u8; 32] },
    ));
    let result = SqliteWorkspaceStore::open(&newer_path, blob_store, SqliteConfig::default());
    assert!(
        matches!(result, Err(StoreError::UnsupportedSchema(version)) if version == SCHEMA_VERSION + 1)
    );

    let checksum_directory =
        tempfile::tempdir_in(directory.path()).expect("temporary checksum-drift directory");
    let checksum_path = state_database(&checksum_directory);
    let checksum_store = test_store(&checksum_directory, Duration::from_secs(1));
    drop(checksum_store);
    let connection = Connection::open(&checksum_path).expect("open migrated checksum database");
    connection
        .execute(
            "UPDATE schema_migrations SET source_checksum = ?1 WHERE version = 1",
            [format!("sha256:{}", "0".repeat(64))],
        )
        .expect("tamper with recorded migration source checksum");
    drop(connection);
    let blob_store = Arc::new(FileBlobStore::new(
        directory.path().join("blobs"),
        TestKeys { key: [19_u8; 32] },
    ));
    let result = SqliteWorkspaceStore::open(&checksum_path, blob_store, SqliteConfig::default());
    assert!(matches!(result, Err(StoreError::CorruptSchema(_))));
    let connection = Connection::open(&checksum_path).expect("reopen checksum database");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read schema version after refused open");
    assert_eq!(version, SCHEMA_VERSION);
}

#[test]
fn external_writer_lock_returns_busy_without_partial_state() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_millis(30));
    create_workspace(&store, "workspace-busy");
    let lock = Connection::open(state_database(&directory)).expect("open lock connection");
    lock.execute_batch("BEGIN IMMEDIATE")
        .expect("hold writer lock");

    let result = service(store.clone()).change_replication_policy(ChangeReplicationPolicy {
        workspace_id: "workspace-busy".to_owned(),
        expected_version: 1,
        policy: ReplicationPolicy::MetadataOnly,
        replication_scope_root_ids: Vec::new(),
        event: context("event-busy", 1),
    });
    assert!(matches!(result, Err(StoreError::Busy)));
    lock.execute_batch("ROLLBACK").expect("release writer lock");

    let current = store
        .get_workspace("workspace-busy")
        .expect("read state")
        .expect("Workspace exists");
    assert_eq!(current.version, 1);
    assert_eq!(
        store
            .read_workspace_events("workspace-busy")
            .expect("read events")
            .len(),
        1
    );
}

#[test]
fn idempotent_workspace_policy_busy_leaves_no_receipt_and_retries_once() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_millis(30));
    let created = create_workspace(&store, "workspace-busy-idempotent");
    let lock = Connection::open(state_database(&directory)).expect("open lock connection");
    lock.execute_batch("BEGIN IMMEDIATE")
        .expect("hold external writer lock");

    let principal_id = "owner-local".to_owned();
    let request_id = "request-policy-busy-retry".to_owned();
    let policy = ReplicationPolicy::MetadataOnly;
    let request_payload = serde_json::json!({
        "operation": "workspace.replication_policy.change.v1",
        "workspace_id": "workspace-busy-idempotent",
        "expected_version": 1,
        "policy": "METADATA_ONLY",
    });
    let command = ChangeReplicationPolicy {
        workspace_id: "workspace-busy-idempotent".to_owned(),
        expected_version: 1,
        policy,
        replication_scope_root_ids: Vec::new(),
        event: context("event-policy-busy-retry", 1),
    };

    let failed = service(store.clone()).change_replication_policy_idempotent(
        command.clone(),
        principal_id.clone(),
        request_id.clone(),
        request_payload.clone(),
    );
    assert!(matches!(failed, Err(StoreError::Busy)));
    lock.execute_batch("ROLLBACK")
        .expect("release external writer lock");

    assert_eq!(
        store
            .get_workspace("workspace-busy-idempotent")
            .expect("read Workspace after Busy"),
        Some(created.workspace.clone())
    );
    let events_after_busy = store
        .read_workspace_events("workspace-busy-idempotent")
        .expect("read events after Busy");
    assert_eq!(events_after_busy.len(), 1);
    assert_eq!(events_after_busy[0].origin_sequence, 1);
    assert_eq!(
        store
            .rebuild_workspace_projection("workspace-busy-idempotent")
            .expect("replay after Busy"),
        Some(created.workspace.clone())
    );
    let connection =
        Connection::open(state_database(&directory)).expect("inspect receipt after Busy");
    let receipts_after_busy: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            [&principal_id, &request_id],
            |row| row.get(0),
        )
        .expect("count receipts after Busy");
    assert_eq!(receipts_after_busy, 0);
    drop(connection);

    let retried = service(store.clone())
        .change_replication_policy_idempotent(
            command.clone(),
            principal_id.clone(),
            request_id.clone(),
            request_payload.clone(),
        )
        .expect("retry identical policy request after lock release");
    assert_eq!(retried.workspace.version, 2);
    assert_eq!(retried.event.origin_sequence, 2);

    let replayed = service(store.clone())
        .change_replication_policy_idempotent(
            command,
            principal_id.clone(),
            request_id.clone(),
            request_payload,
        )
        .expect("replay the committed request");
    assert_eq!(replayed, retried);

    let events_after_replay = store
        .read_workspace_events("workspace-busy-idempotent")
        .expect("read events after replay");
    assert_eq!(events_after_replay.len(), 2);
    assert_eq!(events_after_replay[1].origin_sequence, 2);
    assert_eq!(
        store
            .rebuild_workspace_projection("workspace-busy-idempotent")
            .expect("replay committed policy update"),
        Some(retried.workspace.clone())
    );

    let connection =
        Connection::open(state_database(&directory)).expect("inspect committed request receipt");
    let (response_json, response_digest): (String, String) = connection
        .query_row(
            "SELECT response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            [&principal_id, &request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read committed policy receipt");
    assert_eq!(response_digest, digest(response_json.as_bytes()));
    let stored_response: CommittedWorkspace =
        serde_json::from_str(&response_json).expect("decode committed policy response");
    assert_eq!(stored_response, retried);
}

