#[test]
fn writer_metrics_record_send_wait_and_bounded_in_flight_pressure() {
    const WRITERS: usize = 24;

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_millis(120));
    create_workspace(&store, "workspace-pressure");
    let lock = Connection::open(state_database(&directory)).expect("open lock connection");
    lock.execute_batch("BEGIN IMMEDIATE")
        .expect("hold writer lock");

    let barrier = Arc::new(Barrier::new(WRITERS + 1));
    let writers: Vec<_> = (0..WRITERS)
        .map(|index| {
            let store = store.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                service(store).change_replication_policy(ChangeReplicationPolicy {
                    workspace_id: "workspace-pressure".to_owned(),
                    expected_version: 1,
                    policy: ReplicationPolicy::MetadataOnly,
                    replication_scope_root_ids: Vec::new(),
                    event: context(&format!("event-pressure-{index}"), 1),
                })
            })
        })
        .collect();
    barrier.wait();

    for writer in writers {
        assert!(matches!(
            writer.join().expect("writer thread joins"),
            Err(StoreError::Busy)
        ));
    }

    lock.execute_batch("ROLLBACK").expect("release writer lock");
    let metrics = store.writer_metrics_snapshot();
    assert_eq!(metrics.outstanding_commands, 0);
    assert!(metrics.outstanding_commands_peak > 8);
    assert!(metrics.send_wait_nanos_total > 10_000_000);
    assert!(metrics.send_wait_nanos_max > 10_000_000);
    assert_eq!(
        store
            .get_workspace("workspace-pressure")
            .expect("read state")
            .expect("Workspace exists")
            .version,
        1
    );
}

#[test]
fn workspace_policy_event_payload_is_closed_and_versioned() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-schema");
    service(store.clone())
        .change_replication_policy(ChangeReplicationPolicy {
            workspace_id: "workspace-schema".to_owned(),
            expected_version: 1,
            policy: ReplicationPolicy::MetadataOnly,
            replication_scope_root_ids: Vec::new(),
            event: context("event-schema", 1),
        })
        .expect("update policy");
    let events = store
        .read_workspace_events("workspace-schema")
        .expect("read events");
    assert_eq!(events[0].event_type, "workspace.created.v1");
    assert_eq!(
        events[1].event_type,
        "workspace.replication_policy.changed.v1"
    );
    assert_eq!(events[1].payload.as_object().expect("object").len(), 5);
    assert_eq!(events[1].payload["aggregate_version"], 2);
    assert_eq!(events[1].payload["from"], "LOCAL_ONLY");
    assert_eq!(events[1].payload["to"], "METADATA_ONLY");
}

#[test]
fn reports_blob_commit_failure_before_any_aggregate_write() {
    struct NoSpaceBlobStore;
    impl BlobStore for NoSpaceBlobStore {
        fn put(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
            _bytes: &[u8],
            _media_type: &str,
        ) -> Result<storage_core::BlobRef, StoreError> {
            Err(StoreError::Io("simulated no space".to_owned()))
        }
        fn get(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
            _blob: &storage_core::BlobRef,
        ) -> Result<Vec<u8>, StoreError> {
            unreachable!("put fails before get")
        }
    }

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = SqliteWorkspaceStore::open(
        directory.path().join("no-space").join("state.sqlite3"),
        Arc::new(NoSpaceBlobStore),
        SqliteConfig::default(),
    )
    .expect("database opens");
    let result = service(store.clone()).create(CreateWorkspace {
        workspace_id: "workspace-diskfull".to_owned(),
        name: "No space".to_owned(),
        owner_principal_id: "owner".to_owned(),
        event: context("event-no-space", 0),
    });
    assert!(matches!(result, Err(StoreError::Io(_))));
    assert!(
        store
            .get_workspace("workspace-diskfull")
            .expect("read database")
            .is_none()
    );
}

#[test]
fn sqlite_full_error_maps_safely_and_rolls_back_workspace_commit() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let created = create_workspace(&store, "workspace-sqlite-full");
    drop(store);

    let database = state_database(&directory);
    let mut connection = Connection::open(&database).expect("reopen migrated database");
    let page_count: u32 = connection
        .pragma_query_value(None, "page_count", |row| row.get(0))
        .expect("read page count");
    connection
        .pragma_update(None, "max_page_count", page_count)
        .expect("cap database at current page count");

    let mut changed = created.workspace.clone();
    changed.name = "x".repeat(1024 * 1024);
    changed.version = 2;
    changed.updated_at = "2026-10-07T12:00:00Z".to_owned();
    let event = EventDraft {
        event_id: "event-full-update".to_owned(),
        workspace_id: changed.workspace_id.clone(),
        entity_type: "Workspace".to_owned(),
        entity_id: changed.workspace_id.clone(),
        origin_runtime_id: "runtime-local".to_owned(),
        entity_revision: 2,
        hlc_timestamp: "2026-10-07T12:00:00Z".to_owned(),
        correlation_id: "correlation-full".to_owned(),
        causation_id: None,
        schema_version: 1,
        event_type: "workspace.replication_policy.changed.v1".to_owned(),
        payload: serde_json::json!({"padding": "x".repeat(1024 * 1024)}),
        recorded_at: "2026-10-07T12:00:00Z".to_owned(),
    };
    let state_ref = AggregateStateRef {
        blob: BlobRef {
            digest: format!("sha256:{}", "0".repeat(64)),
            size_bytes: 1,
            media_type: STATE_MEDIA_TYPE.to_owned(),
        },
        entity_revision: 2,
        record_schema_version: 1,
    };

    let result = commit_workspace_transaction(
        &mut connection,
        Some(1),
        changed.clone(),
        event.clone(),
        state_ref.clone(),
        None,
    );
    assert!(matches!(
        result,
        Err(StoreError::Io(ref message)) if message == "database disk is full"
    ));

    let version: i64 = connection
        .query_row(
            "SELECT version FROM workspaces WHERE workspace_id = ?1",
            ["workspace-sqlite-full"],
            |row| row.get(0),
        )
        .expect("read committed Workspace after failed transaction");
    let event_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events WHERE workspace_id = ?1",
            ["workspace-sqlite-full"],
            |row| row.get(0),
        )
        .expect("read events after failed transaction");
    let sequence: i64 = connection
        .query_row(
            "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = 'runtime-local'",
            ["workspace-sqlite-full"],
            |row| row.get(0),
        )
        .expect("read origin sequence after failed transaction");
    assert_eq!(version, 1);
    assert_eq!(event_count, 1);
    assert_eq!(sequence, 1);

    connection
        .pragma_update(None, "max_page_count", page_count.saturating_add(1024))
        .expect("restore database growth allowance");
    let retried =
        commit_workspace_transaction(&mut connection, Some(1), changed, event, state_ref, None)
            .expect("retry after capacity is restored");
    assert_eq!(retried.event.origin_sequence, 2);
    assert_eq!(retried.workspace.version, 2);

    let final_sequence: i64 = connection
        .query_row(
            "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = 'runtime-local'",
            ["workspace-sqlite-full"],
            |row| row.get(0),
        )
        .expect("read retried origin sequence");
    assert_eq!(final_sequence, 2);
}

#[test]
fn sqlite_full_through_writer_actor_preserves_state_and_allows_retry() {
    use storage_core::StateStore;

    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let created = create_workspace(&store, "workspace-actor-sqlite-full");

    let (page_count_sender, page_count_receiver) = mpsc::channel();
    let page_count = store
        .execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = page_count_sender.send(
                        connection
                            .pragma_query_value(None, "page_count", |row| row.get::<_, u32>(0))
                            .map_err(map_database_error),
                    );
                }),
            },
            page_count_receiver,
        )
        .expect("read page count on production writer");

    let (cap_sender, cap_receiver) = mpsc::channel();
    let applied_cap = store
        .execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = connection
                        .pragma_update(None, "max_page_count", page_count)
                        .map_err(map_database_error)
                        .and_then(|()| {
                            connection
                                .pragma_query_value(None, "max_page_count", |row| {
                                    row.get::<_, u32>(0)
                                })
                                .map_err(map_database_error)
                        });
                    let _ = cap_sender.send(result);
                }),
            },
            cap_receiver,
        )
        .expect("cap production writer database");
    assert_eq!(applied_cap, page_count);

    let mut changed = created.workspace.clone();
    changed.name = "x".repeat(1024 * 1024);
    changed.version = 2;
    changed.updated_at = "2026-10-12T12:00:00Z".to_owned();
    let event = EventDraft {
        event_id: "event-actor-full-update".to_owned(),
        workspace_id: changed.workspace_id.clone(),
        entity_type: "Workspace".to_owned(),
        entity_id: changed.workspace_id.clone(),
        origin_runtime_id: "runtime-local".to_owned(),
        entity_revision: 2,
        hlc_timestamp: "2026-10-12T12:00:00Z".to_owned(),
        correlation_id: "correlation-actor-full".to_owned(),
        causation_id: None,
        schema_version: 1,
        event_type: "workspace.replication_policy.changed.v1".to_owned(),
        payload: serde_json::json!({"padding": "x".repeat(1024 * 1024)}),
        recorded_at: "2026-10-12T12:00:00Z".to_owned(),
    };

    let failed = store.commit_workspace(Some(1), changed.clone(), event.clone());
    assert!(matches!(
        failed,
        Err(StoreError::Io(ref message)) if message == "database disk is full"
    ));
    assert_eq!(
        store
            .get_workspace("workspace-actor-sqlite-full")
            .expect("read after failed commit"),
        Some(created.workspace.clone())
    );
    let events_after_failure = store
        .read_workspace_events("workspace-actor-sqlite-full")
        .expect("read events after failed commit");
    assert_eq!(events_after_failure.len(), 1);
    assert_eq!(events_after_failure[0].origin_sequence, 1);
    assert_eq!(
        store
            .rebuild_workspace_projection("workspace-actor-sqlite-full")
            .expect("replay after failed commit"),
        Some(created.workspace)
    );

    let (restore_sender, restore_receiver) = mpsc::channel();
    store
        .execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let current_pages = connection
                        .pragma_query_value(None, "page_count", |row| row.get::<_, u32>(0))
                        .map_err(map_database_error);
                    let result = current_pages.and_then(|pages| {
                        connection
                            .pragma_update(None, "max_page_count", pages.saturating_add(1024))
                            .map_err(map_database_error)
                    });
                    let _ = restore_sender.send(result);
                }),
            },
            restore_receiver,
        )
        .expect("restore production writer capacity");

    let retried = store
        .commit_workspace(Some(1), changed, event)
        .expect("retry exact revision through production writer");
    assert_eq!(retried.workspace.version, 2);
    assert_eq!(retried.event.origin_sequence, 2);
    let final_events = store
        .read_workspace_events("workspace-actor-sqlite-full")
        .expect("read retried event stream");
    assert_eq!(final_events.len(), 2);
    assert_eq!(final_events[1].origin_sequence, 2);
    assert_eq!(
        store
            .rebuild_workspace_projection("workspace-actor-sqlite-full")
            .expect("replay retried commit"),
        Some(retried.workspace)
    );
}

#[test]
fn sqlite_full_workspace_policy_command_rolls_back_idempotency_receipt_and_retries() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let created = create_workspace(&store, "workspace-policy-sqlite-full");
    let database = state_database(&directory);
    let principal_id = "owner-local".to_owned();

    let (page_count_sender, page_count_receiver) = mpsc::channel();
    let page_count = store
        .execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = page_count_sender.send(
                        connection
                            .pragma_query_value(None, "page_count", |row| row.get::<_, u32>(0))
                            .map_err(map_database_error),
                    );
                }),
            },
            page_count_receiver,
        )
        .expect("read page count on production writer");

    let (cap_sender, cap_receiver) = mpsc::channel();
    let applied_cap = store
        .execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = connection
                        .pragma_update(None, "max_page_count", page_count)
                        .map_err(map_database_error)
                        .and_then(|()| {
                            connection
                                .pragma_query_value(None, "max_page_count", |row| {
                                    row.get::<_, u32>(0)
                                })
                                .map_err(map_database_error)
                        });
                    let _ = cap_sender.send(result);
                }),
            },
            cap_receiver,
        )
        .expect("cap production writer database");
    assert_eq!(applied_cap, page_count);

    let mut committed = created.clone();
    let policies = [
        ReplicationPolicy::MetadataOnly,
        ReplicationPolicy::ActiveTaskInputs,
        ReplicationPolicy::FullWorkspace,
    ];
    let mut failed_command = None;
    for index in 0..10_000_u64 {
        let policy = policies[index as usize % policies.len()].clone();
        let request_id = format!("request-policy-sqlite-full-{index}");
        let request_payload = serde_json::json!({
            "operation": "workspace.replication_policy.change.v1",
            "workspace_id": committed.workspace.workspace_id,
            "expected_version": committed.workspace.version,
            "policy": policy.as_str(),
        });
        let command = ChangeReplicationPolicy {
            workspace_id: committed.workspace.workspace_id.clone(),
            expected_version: committed.workspace.version,
            policy,
            replication_scope_root_ids: Vec::new(),
            event: context(&format!("event-policy-sqlite-full-{index}"), 1),
        };
        match service(store.clone()).change_replication_policy_idempotent(
            command.clone(),
            principal_id.clone(),
            request_id.clone(),
            request_payload.clone(),
        ) {
            Ok(next) => committed = next,
            Err(StoreError::Io(message)) if message == "database disk is full" => {
                failed_command = Some((command, request_id, request_payload));
                break;
            }
            Err(error) => {
                panic!("unexpected policy command failure at iteration {index}: {error:?}")
            }
        }
    }
    let (command, request_id, request_payload) =
        failed_command.expect("SQLite page cap eventually rejects a service command");

    assert_eq!(
        store
            .get_workspace(&created.workspace.workspace_id)
            .expect("read Workspace after failed command"),
        Some(committed.workspace.clone())
    );
    let events_after_failure = store
        .read_workspace_events(&created.workspace.workspace_id)
        .expect("read events after failed command");
    assert_eq!(
        events_after_failure.len() as u64,
        committed.workspace.version
    );
    assert_eq!(
        events_after_failure
            .last()
            .map(|event| event.origin_sequence),
        Some(committed.event.origin_sequence)
    );
    assert_eq!(
        store
            .rebuild_workspace_projection(&created.workspace.workspace_id)
            .expect("replay after failed command"),
        Some(committed.workspace.clone())
    );
    let connection = Connection::open(&database).expect("inspect failed receipt");
    let failed_receipt_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            [&principal_id, &request_id],
            |row| row.get(0),
        )
        .expect("count failed command receipts");
    assert_eq!(failed_receipt_count, 0);
    drop(connection);

    let (restore_sender, restore_receiver) = mpsc::channel();
    store
        .execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let current_pages = connection
                        .pragma_query_value(None, "page_count", |row| row.get::<_, u32>(0))
                        .map_err(map_database_error);
                    let result = current_pages.and_then(|pages| {
                        connection
                            .pragma_update(None, "max_page_count", pages.saturating_add(1024))
                            .map_err(map_database_error)
                    });
                    let _ = restore_sender.send(result);
                }),
            },
            restore_receiver,
        )
        .expect("restore production writer capacity");

    let retried = service(store.clone())
        .change_replication_policy_idempotent(
            command.clone(),
            principal_id.clone(),
            request_id.clone(),
            request_payload.clone(),
        )
        .expect("retry exact policy command through WorkspaceService");
    assert_eq!(retried.workspace.version, committed.workspace.version + 1);
    assert_eq!(retried.workspace.replication_policy, command.policy);
    assert_eq!(
        retried.event.origin_sequence,
        committed.event.origin_sequence + 1
    );

    let replayed_receipt = service(store.clone())
        .change_replication_policy_idempotent(
            command,
            principal_id.clone(),
            request_id.clone(),
            request_payload,
        )
        .expect("same request returns its original committed response");
    assert_eq!(replayed_receipt, retried);

    let connection = Connection::open(&database).expect("inspect committed receipt");
    let (response_json, response_digest): (String, String) = connection
        .query_row(
            "SELECT response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            [&principal_id, &request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read committed command receipt");
    assert_eq!(response_digest, digest(response_json.as_bytes()));
    let stored_response: CommittedWorkspace =
        serde_json::from_str(&response_json).expect("decode idempotent response");
    assert_eq!(stored_response, retried);

    let final_events = store
        .read_workspace_events(&created.workspace.workspace_id)
        .expect("read events after receipt replay");
    assert_eq!(final_events.len() as u64, retried.workspace.version);
    assert_eq!(
        final_events.last().map(|event| event.origin_sequence),
        Some(retried.event.origin_sequence)
    );
    assert_eq!(
        store
            .rebuild_workspace_projection(&created.workspace.workspace_id)
            .expect("replay after successful retry"),
        Some(retried.workspace)
    );
}

#[test]
fn v39_and_v40_migrations_apply_enforce_invariants_and_replay_cleanly() {
    for (failpoint, expected_version, name) in [
        (Failpoint::DuringV39Migration, V38_SCHEMA_VERSION, "v39"),
        (Failpoint::DuringV40Migration, V39_SCHEMA_VERSION, "v40"),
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

    let mut connection = Connection::open_in_memory().expect("open in-memory database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable FK");
    migrate(&mut connection).expect("migrate fresh database to v40");

    let digest_hex = format!("sha256:{}", "a".repeat(64));
    let now = "2026-12-06T00:00:00Z";
    connection
        .execute(
            "INSERT INTO workspaces (workspace_id, name, owner_principal_id, replication_policy, status, created_at, updated_at, version)
             VALUES ('ws-1', 'Test Workspace', 'owner-1', 'LOCAL_ONLY', 'ACTIVE', ?1, ?1, 1)",
            [now],
        )
        .expect("insert workspace");
    connection
        .execute(
            "INSERT INTO conversations (conversation_id, workspace_id, title, created_at, version)
             VALUES ('conv-1', 'ws-1', 'Test Conv', ?1, 1)",
            [now],
        )
        .expect("insert conversation");
    connection
        .execute(
            "INSERT INTO conversation_messages (message_id, conversation_id, author_json, role, content_json, created_at)
             VALUES ('msg-1', 'conv-1', '{}', 'USER', '{}', ?1)",
            [now],
        )
        .expect("insert message");
    connection
        .execute(
            "INSERT INTO conversation_turns (turn_id, conversation_id, user_message_id, status, retry_ordinal, created_at, version)
             VALUES ('turn-1', 'conv-1', 'msg-1', 'OPEN', 0, ?1, 1)",
            [now],
        )
        .expect("insert turn");
    connection
        .execute(
            "INSERT INTO resources (resource_id, workspace_id, kind, provider_identity_json, display_name, sensitivity, provenance_json, created_at, updated_at, version)
             VALUES ('res-1', 'ws-1', 'FILE', '{}', 'doc.md', 'INTERNAL', '{}', ?1, ?1, 1)",
            [now],
        )
        .expect("insert resource");
    connection
        .execute(
            "INSERT INTO resource_revisions (resource_revision_id, resource_id, content_digest, size_bytes, media_type, observed_at, created_by_json)
             VALUES ('rev-1', 'res-1', ?1, 12, 'text/markdown', ?2, '{}')",
            [&digest_hex, now],
        )
        .expect("insert resource revision");
    connection
        .execute(
            "UPDATE resources SET current_revision_id = 'rev-1', version = version + 1 WHERE resource_id = 'res-1'",
            [],
        )
        .expect("bind resource current revision");

    // v39: retrieval_receipts insert + immutability triggers
    connection
        .execute(
            "INSERT INTO retrieval_receipts (
                retrieval_receipt_id, workspace_id, conversation_id, turn_id,
                query_digest, provider_id, cited_revisions_json, outcome,
                created_at, idempotency_key
             ) VALUES ('rcpt-1', 'ws-1', 'conv-1', 'turn-1', ?1, 'local-rag', '[\"rev-1\"]', 'GROUNDED', ?2, 'idem-rcpt-1')",
            [&digest_hex, now],
        )
        .expect("insert retrieval receipt");
    let update_rcpt_err = connection
        .execute(
            "UPDATE retrieval_receipts SET outcome = 'INSUFFICIENT_EVIDENCE' WHERE retrieval_receipt_id = 'rcpt-1'",
            [],
        )
        .expect_err("retrieval_receipts must reject UPDATE");
    assert!(
        update_rcpt_err
            .to_string()
            .contains("RETRIEVAL_RECEIPT_IMMUTABLE"),
        "unexpected error: {update_rcpt_err}"
    );
    let delete_rcpt_err = connection
        .execute(
            "DELETE FROM retrieval_receipts WHERE retrieval_receipt_id = 'rcpt-1'",
            [],
        )
        .expect_err("retrieval_receipts must reject DELETE");
    assert!(
        delete_rcpt_err
            .to_string()
            .contains("RETRIEVAL_RECEIPT_NO_DELETE"),
        "unexpected error: {delete_rcpt_err}"
    );

    // v39: context_attachments A-69 nullable root_id / retrieval_receipt_id + immutability triggers
    connection
        .execute(
            "INSERT INTO context_attachments (
                context_attachment_id, workspace_id, conversation_id, turn_id,
                resource_id, resource_revision_id, content_digest,
                root_id, retrieval_receipt_id, created_at, idempotency_key
             ) VALUES ('att-1', 'ws-1', 'conv-1', 'turn-1', 'res-1', 'rev-1', ?1, NULL, NULL, ?2, 'idem-att-1')",
            [&digest_hex, now],
        )
        .expect("insert context attachment with nullable provenance");
    connection
        .execute(
            "INSERT INTO context_attachments (
                context_attachment_id, workspace_id, conversation_id, turn_id,
                resource_id, resource_revision_id, content_digest,
                root_id, retrieval_receipt_id, created_at, idempotency_key
             ) VALUES ('att-2', 'ws-1', 'conv-1', 'turn-1', 'res-1', 'rev-1', ?1, NULL, 'rcpt-1', ?2, 'idem-att-2')",
            [&digest_hex, now],
        )
        .expect("insert context attachment linked to retrieval receipt");
    let update_att_err = connection
        .execute(
            "UPDATE context_attachments SET root_id = 'missing-root' WHERE context_attachment_id = 'att-1'",
            [],
        )
        .expect_err("context_attachments must reject UPDATE");
    assert!(
        update_att_err
            .to_string()
            .contains("CONTEXT_ATTACHMENT_IMMUTABLE"),
        "unexpected error: {update_att_err}"
    );
    let delete_att_err = connection
        .execute(
            "DELETE FROM context_attachments WHERE context_attachment_id = 'att-1'",
            [],
        )
        .expect_err("context_attachments must reject DELETE");
    assert!(
        delete_att_err
            .to_string()
            .contains("CONTEXT_ATTACHMENT_NO_DELETE"),
        "unexpected error: {delete_att_err}"
    );

    // v40: artifacts conversation origin pair trigger
    let pair_insert_err = connection
        .execute(
            "INSERT INTO artifacts (
                artifact_id, workspace_id, resource_id, kind, display_name,
                current_version, library_status, created_at, version,
                source_conversation_id, source_message_id
             ) VALUES ('art-bad', 'ws-1', 'res-1', 'REPORT', 'Bad', 1, 'SAVED', ?1, 1, 'conv-1', NULL)",
            [now],
        )
        .expect_err("half-populated conversation origin must fail");
    assert!(
        pair_insert_err
            .to_string()
            .contains("ARTIFACT_CONVERSATION_ORIGIN_PAIR_REQUIRED"),
        "unexpected error: {pair_insert_err}"
    );

    {
        let tx = connection
            .transaction()
            .expect("begin artifact insert tx");
        tx.execute(
            "INSERT INTO artifacts (
                artifact_id, workspace_id, resource_id, kind, display_name,
                current_version, library_status, created_at, version,
                source_conversation_id, source_message_id
             ) VALUES ('art-1', 'ws-1', 'res-1', 'REPORT', 'Good', 1, 'SAVED', ?1, 1, 'conv-1', 'msg-1')",
            [now],
        )
        .expect("insert artifact with complete conversation origin pair");
        tx.execute(
            "INSERT INTO artifact_versions (
                artifact_id, resource_id, version, resource_revision_id,
                content_kind, content_digest, storage_ref_json, content_media_type,
                content_size_bytes, provenance_json, created_at
             ) VALUES ('art-1', 'res-1', 1, 'rev-1', 'MANAGED_BLOB', ?1, '{}', 'text/markdown', 12, '{}', ?2)",
            [&digest_hex, now],
        )
        .expect("insert artifact version");
        tx.commit().expect("commit artifact + version");
    }

    let pair_update_err = connection
        .execute(
            "UPDATE artifacts SET source_message_id = NULL, version = version + 1 WHERE artifact_id = 'art-1'",
            [],
        )
        .expect_err("unpairing conversation origin on UPDATE must fail");
    assert!(
        pair_update_err
            .to_string()
            .contains("ARTIFACT_CONVERSATION_ORIGIN_PAIR_REQUIRED"),
        "unexpected error: {pair_update_err}"
    );

    // v40: artifact_export_receipts insert + immutability triggers
    connection
        .execute(
            "INSERT INTO artifact_export_receipts (
                export_receipt_id, workspace_id, artifact_id, artifact_version,
                export_format, transformer_version, destination_class,
                exported_digest, actor_principal_id, created_at
             ) VALUES ('exp-1', 'ws-1', 'art-1', 1, 'MARKDOWN', '1.0.0', 'LOCAL_OWNER_SELECTED_FILE', ?1, 'owner-1', ?2)",
            [&digest_hex, now],
        )
        .expect("insert artifact export receipt");
    let update_exp_err = connection
        .execute(
            "UPDATE artifact_export_receipts SET export_format = 'PDF' WHERE export_receipt_id = 'exp-1'",
            [],
        )
        .expect_err("artifact_export_receipts must reject UPDATE");
    assert!(
        update_exp_err
            .to_string()
            .contains("ARTIFACT_EXPORT_RECEIPT_IMMUTABLE"),
        "unexpected error: {update_exp_err}"
    );
    let delete_exp_err = connection
        .execute(
            "DELETE FROM artifact_export_receipts WHERE export_receipt_id = 'exp-1'",
            [],
        )
        .expect_err("artifact_export_receipts must reject DELETE");
    assert!(
        delete_exp_err
            .to_string()
            .contains("ARTIFACT_EXPORT_RECEIPT_NO_DELETE"),
        "unexpected error: {delete_exp_err}"
    );
}
