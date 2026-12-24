#[test]
fn context_document_owner_status_guard_allows_only_active_revoked_transitions() {
    assert!(context_document_owner_transition_allowed(
        "ACTIVE",
        ContextDocumentOwnerStatus::Revoked
    ));
    assert!(context_document_owner_transition_allowed(
        "REVOKED",
        ContextDocumentOwnerStatus::Active
    ));
    assert!(!context_document_owner_transition_allowed(
        "ACTIVE",
        ContextDocumentOwnerStatus::Active
    ));
    assert!(!context_document_owner_transition_allowed(
        "REVOKED",
        ContextDocumentOwnerStatus::Revoked
    ));
    assert!(!context_document_owner_transition_allowed(
        "DELETION_PENDING",
        ContextDocumentOwnerStatus::Active
    ));
    assert!(!context_document_owner_transition_allowed(
        "DELETED",
        ContextDocumentOwnerStatus::Revoked
    ));
}

#[test]
fn context_document_status_revocation_restore_stale_and_replay_are_atomic() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-context");
    seed_workspace_notes_resource(&directory);
    let task_inputs = json!([{
        "workspace_id": "workspace-context",
        "resource_id": "resource-context",
        "revision_id": "revision-context"
    }]);
    let admission_connection =
        Connection::open(state_database(&directory)).expect("Task admission connection");
    assert!(
        validate_task_resource_inputs(
            &admission_connection,
            "workspace-context",
            task_inputs.as_array().unwrap()
        )
        .is_ok()
    );
    assert_eq!(
        validate_task_resource_inputs(
            &admission_connection,
            "workspace-context",
            &[json!({
                "workspace_id": "workspace-context",
                "resource_id": "resource-context",
                "revision_id": "revision-context",
                "path": "/etc/passwd"
            })],
        )
        .unwrap_err(),
        StoreError::Invalid(
            "Task inputs must be unique, pinned Resource revisions in this Workspace".to_owned()
        ),
        "Task pins reject fields outside the closed PinnedResourceRef schema",
    );

    let revoke = SetContextDocumentStatus {
        workspace_id: "workspace-context".to_owned(),
        resource_id: "resource-context".to_owned(),
        principal_id: "owner-local".to_owned(),
        request_id: "request-revoke-context".to_owned(),
        expected_version: 1,
        target_status: ContextDocumentOwnerStatus::Revoked,
        event: context("event-revoke-context", 1),
    };
    let revoked = ResourceService::new(store.clone())
        .set_context_document_status(revoke.clone())
        .expect("owner revocation commits");
    assert_eq!(revoked.resource.resource.version, 2);
    assert_eq!(
        revoked
            .resource
            .context_document
            .as_ref()
            .and_then(|value| value.get("status"))
            .and_then(Value::as_str),
        Some("REVOKED")
    );
    assert_eq!(
        revoked.event.event_type,
        "resource.context_document.status.changed.v1"
    );
    assert_eq!(
        validate_task_resource_inputs(
            &admission_connection,
            "workspace-context",
            task_inputs.as_array().unwrap()
        )
        .unwrap_err(),
        StoreError::Invalid("CONTEXT_DOCUMENT_REVOKED".to_owned()),
        "revoked ContextDocuments cannot be newly pinned as Task inputs",
    );
    assert_eq!(
        store
            .read_resource_content_bounded(
                "workspace-context",
                "resource-context",
                Some("revision-context"),
                10
            )
            .unwrap_err(),
        StoreError::Invalid("CONTEXT_DOCUMENT_REVOKED".to_owned())
    );

    let replay = ResourceService::new(store.clone())
        .set_context_document_status(revoke)
        .expect("same owner request replays after commit");
    assert_eq!(replay, revoked);
    let status_event_count: i64 = Connection::open(state_database(&directory)).expect("inspect database")
        .query_row("SELECT COUNT(*) FROM domain_events WHERE entity_id='resource-context' AND type='resource.context_document.status.changed.v1'", [], |row| row.get(0))
        .expect("count status events");
    assert_eq!(
        status_event_count, 1,
        "idempotent replay must not append another event"
    );

    let stale_restore = SetContextDocumentStatus {
        workspace_id: "workspace-context".to_owned(),
        resource_id: "resource-context".to_owned(),
        principal_id: "owner-local".to_owned(),
        request_id: "request-stale-restore".to_owned(),
        expected_version: 1,
        target_status: ContextDocumentOwnerStatus::Active,
        event: context("event-stale-restore", 2),
    };
    assert!(matches!(
        ResourceService::new(store.clone()).set_context_document_status(stale_restore),
        Err(StoreError::Conflict { .. })
    ));

    let restore = SetContextDocumentStatus {
        workspace_id: "workspace-context".to_owned(),
        resource_id: "resource-context".to_owned(),
        principal_id: "owner-local".to_owned(),
        request_id: "request-restore-context".to_owned(),
        expected_version: 2,
        target_status: ContextDocumentOwnerStatus::Active,
        event: context("event-restore-context", 3),
    };
    let restored = ResourceService::new(store.clone())
        .set_context_document_status(restore)
        .expect("owner restores retained ContextDocument");
    assert_eq!(restored.resource.resource.version, 3);
    assert_eq!(
        restored
            .resource
            .context_document
            .as_ref()
            .and_then(|value| value.get("status"))
            .and_then(Value::as_str),
        Some("ACTIVE")
    );
    assert!(
        validate_task_resource_inputs(
            &admission_connection,
            "workspace-context",
            task_inputs.as_array().unwrap()
        )
        .is_ok()
    );
    assert_eq!(
        validate_task_resource_inputs(
            &admission_connection,
            "workspace-context",
            &[task_inputs[0].clone(), task_inputs[0].clone()]
        )
        .unwrap_err(),
        StoreError::Invalid(
            "Task inputs must be unique, pinned Resource revisions in this Workspace".to_owned()
        ),
    );
    assert_eq!(
        validate_task_resource_inputs(
            &admission_connection,
            "another-workspace",
            task_inputs.as_array().unwrap()
        )
        .unwrap_err(),
        StoreError::Invalid(
            "Task inputs must be unique, pinned Resource revisions in this Workspace".to_owned()
        ),
    );
    let events = store
        .read_workspace_events("workspace-context")
        .expect("read workspace events");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.entity_id == "resource-context"
                && event.event_type == "resource.context_document.status.changed.v1")
            .count(),
        2
    );
}

#[test]
fn resource_location_list_is_workspace_scoped_public_and_uses_committed_freshness() {
    const CURRENT_DIGEST: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const STALE_DIGEST: &str =
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let directory = tempfile::tempdir().expect("temporary store directory");
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-context");
    seed_workspace_notes_resource(&directory);
    let connection = Connection::open(state_database(&directory)).expect("fixture connection");
    connection
        .execute(
            "UPDATE resource_locations SET locator_ref_id = 'opaque-stable-location-ref' WHERE location_id = 'location-context'",
            [],
        )
        .expect("private locator sentinel");
    connection
        .execute(
            "INSERT INTO resource_locations(location_id, resource_id, provider_ref, locator_ref_id, availability, writable, observed_revision_id, observed_digest, observed_at, last_checked_at)
             VALUES ('location-offline', 'resource-context', 'provider.private', 'opaque-private-locator', 'OFFLINE', 1, 'revision-context', ?1, '2026-10-06T10:01:00Z', '2026-10-06T10:02:00Z'),
                    ('location-stale', 'resource-context', 'provider.private', 'opaque-private-locator-2', 'AVAILABLE', 0, 'revision-context', ?2, '2026-10-06T10:03:00Z', NULL),
                    ('location-unknown', 'resource-context', 'provider.private', 'opaque-private-locator-3', 'UNKNOWN', 0, NULL, NULL, '2026-10-06T10:04:00Z', NULL),
                    ('location-placeholder', 'resource-context', 'provider.private', 'opaque-private-locator-5', 'PLACEHOLDER', 0, 'revision-context', ?1, '2026-10-06T10:04:30Z', NULL),
                    ('location-revoked', 'resource-context', 'provider.private', 'opaque-private-locator-8', 'REVOKED', 0, 'revision-context', ?1, '2026-10-06T10:04:40Z', NULL),
                    ('location-unavailable', 'resource-context', 'provider.private', 'opaque-private-locator-9', 'UNAVAILABLE', 0, 'revision-context', ?1, '2026-10-06T10:04:50Z', NULL)",
            [CURRENT_DIGEST, STALE_DIGEST],
        )
        .expect("additional location observations");
    connection
        .execute(
            "INSERT INTO resource_revisions(resource_revision_id, resource_id, content_digest, size_bytes, media_type, observed_at, created_by_json)
             VALUES ('revision-old', 'resource-context', ?1, 0, 'text/plain', '2026-10-06T09:00:00Z', '{}')",
            [CURRENT_DIGEST],
        )
        .expect("historical Resource revision");
    connection
        .execute(
            "INSERT INTO resource_revision_parents(resource_id, child_revision_id, parent_revision_id)
             VALUES ('resource-context', 'revision-context', 'revision-old')",
            [],
        )
        .expect("historical revision ancestry");
    connection
        .execute(
            "INSERT INTO resource_locations(location_id, resource_id, provider_ref, locator_ref_id, availability, writable, observed_revision_id, observed_digest, observed_at, last_checked_at)
             VALUES ('location-old-revision', 'resource-context', 'provider.private', 'opaque-location-ref-6', 'AVAILABLE', 0, 'revision-old', ?1, '2026-10-06T10:04:45Z', NULL)",
            [CURRENT_DIGEST],
        )
        .expect("historical revision location observation");
    connection
        .execute(
            "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, display_name, current_revision_id, sensitivity, context_document_json, provenance_json, created_at, updated_at, version)
             VALUES ('resource-without-locations', 'workspace-context', 'FILE', '{}', 'empty.txt', NULL, 'PERSONAL', NULL, '{}', '2026-10-06T10:05:00Z', '2026-10-06T10:05:00Z', 1)",
            [],
        )
        .expect("resource without a location");
    connection
        .execute(
            "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, display_name, current_revision_id, sensitivity, context_document_json, provenance_json, created_at, updated_at, version)
             VALUES ('resource-no-digest', 'workspace-context', 'WEB_RESOURCE', '{}', 'remote', NULL, 'PERSONAL', NULL, '{}', '2026-10-06T10:06:00Z', '2026-10-06T10:06:00Z', 1)",
            [],
        )
        .expect("resource with an uncomparable current revision");
    connection
        .execute(
            "INSERT INTO resource_revisions(resource_revision_id, resource_id, content_digest, size_bytes, media_type, observed_at, created_by_json)
             VALUES ('revision-no-digest', 'resource-no-digest', NULL, NULL, 'text/html', '2026-10-06T10:06:00Z', '{}')",
            [],
        )
        .expect("current Resource revision without content digest");
    connection
        .execute(
            "UPDATE resources SET current_revision_id = 'revision-no-digest' WHERE resource_id = 'resource-no-digest'",
            [],
        )
        .expect("select digestless current revision");
    connection
        .execute(
            "INSERT INTO resource_locations(location_id, resource_id, provider_ref, locator_ref_id, availability, writable, observed_revision_id, observed_digest, observed_at, last_checked_at)
             VALUES ('location-no-current-digest', 'resource-no-digest', 'provider.private', 'opaque-location-ref-4', 'AVAILABLE', 0, 'revision-no-digest', ?1, '2026-10-06T10:06:00Z', '2026-10-06T10:06:00Z')",
            [CURRENT_DIGEST],
        )
        .expect("location of Resource revision without digest");
    connection
        .execute(
            "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, display_name, current_revision_id, sensitivity, context_document_json, provenance_json, created_at, updated_at, version)
             VALUES ('resource-revisionless', 'workspace-context', 'FOLDER', '{}', 'folder', NULL, 'PERSONAL', NULL, '{}', '2026-10-06T10:07:00Z', '2026-10-06T10:07:00Z', 1)",
            [],
        )
        .expect("revisionless Resource");
    connection
        .execute(
            "INSERT INTO resource_locations(location_id, resource_id, provider_ref, locator_ref_id, availability, writable, observed_revision_id, observed_digest, observed_at, last_checked_at)
             VALUES ('location-revisionless', 'resource-revisionless', 'provider.private', 'opaque-location-ref-7', 'AVAILABLE', 0, NULL, NULL, '2026-10-06T10:07:00Z', NULL)",
            [],
        )
        .expect("revisionless resource location");
    connection
        .execute(
            "INSERT INTO workspace_roots(
               workspace_root_id, workspace_id, resource_id, location_id, display_name,
               watch_policy, replication_policy, status, added_by_json,
               created_at, updated_at, version
             ) VALUES (
               'root-resource-location-view', 'workspace-context', 'resource-context',
               'location-context', 'root', 'METADATA', 'NONE', 'ACTIVE',
               '{\"kind\":\"USER\",\"principal_id\":\"owner\"}',
               '2026-10-06T10:00:00Z', '2026-10-06T10:00:00Z', 1
             )",
            [],
        )
        .expect("root owning the selected FILE location");
    connection
        .execute(
            "INSERT INTO workspace_root_file_locations(
               workspace_id, workspace_root_id, location_id, resource_id, observed_at
             ) VALUES (
               'workspace-context', 'root-resource-location-view',
               'location-context', 'resource-context', '2026-10-06T10:00:00Z'
             )",
            [],
        )
        .expect("index root-linked FILE location");

    let locations = store
        .list_resource_locations("workspace-context", "resource-context")
        .expect("location projection query")
        .expect("resource exists in selected Workspace");
    assert_eq!(
        locations
            .iter()
            .map(|location| (location.location_id.as_str(), location.freshness.as_str()))
            .collect::<Vec<_>>(),
        [
            ("location-context", "CURRENT"),
            ("location-offline", "UNAVAILABLE"),
            ("location-old-revision", "STALE"),
            ("location-placeholder", "UNKNOWN"),
            ("location-revoked", "UNAVAILABLE"),
            ("location-stale", "STALE"),
            ("location-unavailable", "UNAVAILABLE"),
            ("location-unknown", "UNKNOWN"),
        ]
    );
    connection
        .execute(
            "UPDATE workspace_roots SET status='REVOKED'
             WHERE workspace_root_id='root-resource-location-view'",
            [],
        )
        .expect("revoke owning root for read-projection check");
    let after_revocation = store
        .list_resource_locations("workspace-context", "resource-context")
        .expect("read after root revocation")
        .expect("resource remains retained");
    assert!(
        after_revocation
            .iter()
            .all(|location| location.location_id != "location-context"),
        "a root-revoked ResourceLocation must not remain in the read projection"
    );
    assert_eq!(locations[0].runtime_id, None);
    assert_eq!(locations[0].environment_id, None);
    assert_eq!(locations[0].connection_id, None);
    assert_eq!(
        locations[0].last_checked_at.as_deref(),
        Some("2026-10-06T10:00:00Z")
    );
    let public_json =
        serde_json::to_string(&locations).expect("public location projection serializes");
    assert!(!public_json.contains("opaque-stable-location-ref"));
    assert!(!public_json.contains("opaque-location-ref"));
    assert!(!public_json.contains("provider.private"));
    assert!(!public_json.contains("locator_ref_id"));
    assert!(!public_json.contains("provider_ref"));

    assert_eq!(
        store
            .list_resource_locations("workspace-other", "resource-context")
            .expect("cross-Workspace query succeeds as a lookup"),
        None,
        "a Resource from another Workspace is not disclosed"
    );
    assert_eq!(
        store
            .list_resource_locations("workspace-context", "missing-resource")
            .expect("missing Resource query succeeds as a lookup"),
        None
    );
    assert_eq!(
        store
            .list_resource_locations("workspace-context", "resource-without-locations")
            .expect("empty location query succeeds"),
        Some(Vec::new())
    );
    assert_eq!(
        store
            .list_resource_locations("workspace-context", "resource-no-digest")
            .expect("uncomparable observation query succeeds")
            .expect("resource exists")
            .first()
            .expect("location exists")
            .freshness,
        "UNKNOWN",
        "freshness cannot be called STALE without a current digest to compare"
    );
    assert_eq!(
        store
            .list_resource_locations("workspace-context", "resource-revisionless")
            .expect("revisionless observation query succeeds")
            .expect("resource exists")
            .first()
            .expect("location exists")
            .freshness,
        "UNKNOWN"
    );
}

#[test]
fn applies_full_contract_schema_and_reports_sqlite_runtime() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = test_store(&directory, Duration::from_secs(1));
    let version = store.sqlite_version().expect("SQLite version");
    let mut components = version.split('.').map(|part| part.parse::<u32>().unwrap());
    let actual = (
        components.next().expect("major version"),
        components.next().expect("minor version"),
        components.next().expect("patch version"),
    );
    assert!(
        actual >= (3, 38, 0),
        "SQLite {version} is below the contract minimum"
    );
    println!("SQLite {version}");

    let connection =
        Connection::open(state_database(&directory)).expect("inspect migrated database");
    let user_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version");
    assert_eq!(user_version, SCHEMA_VERSION);
    let migration: (String, String, String) = connection
        .query_row(
            "SELECT name, source_checksum, schema_fingerprint FROM schema_migrations WHERE version = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("migration receipt");
    assert_eq!(migration.0, MIGRATION_NAME);
    assert!(migration.1.starts_with("sha256:") && migration.1.len() == 71);
    assert!(migration.2.starts_with("sha256:") && migration.2.len() == 71);
    let trust_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 14",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("Trust v14 migration receipt");
    assert_eq!(trust_migration.0, V14_MIGRATION_NAME);
    assert_eq!(trust_migration.0, "trust_policy_decision_audit_v14");
    assert!(trust_migration.1.starts_with("sha256:") && trust_migration.1.len() == 71);
    let invocation_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 15",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("Invocation v15 migration receipt");
    assert_eq!(invocation_migration.0, V15_MIGRATION_NAME);
    assert!(invocation_migration.1.starts_with("sha256:") && invocation_migration.1.len() == 71);
    let v16_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 16",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("Agent Registry migration receipt");
    assert_eq!(v16_migration.0, V16_MIGRATION_NAME);
    assert_eq!(v16_migration.1, digest(SQLITE_V16_DDL.as_bytes()));
    let v19_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 19",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("ResourceIndex v19 migration receipt");
    assert_eq!(v19_migration.0, V19_MIGRATION_NAME);
    assert_eq!(v19_migration.1, digest(SQLITE_V19_DDL.as_bytes()));
    let v20_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 20",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("VerificationRun v20 migration receipt");
    assert_eq!(v20_migration.0, V20_MIGRATION_NAME);
    assert_eq!(v20_migration.1, digest(SQLITE_V20_DDL.as_bytes()));
    let v21_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 21",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("WorkspaceRoot observations v21 migration receipt");
    assert_eq!(v21_migration.0, V21_MIGRATION_NAME);
    assert_eq!(v21_migration.1, digest(SQLITE_V21_DDL.as_bytes()));
    let v22_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 22",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("VerificationRun Evidence binding v22 migration receipt");
    assert_eq!(v22_migration.0, V22_MIGRATION_NAME);
    assert_eq!(v22_migration.1, digest(SQLITE_V22_DDL.as_bytes()));
    let v23_migration: (String, String) = connection
        .query_row(
            "SELECT name, source_checksum FROM schema_migrations WHERE version = 23",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("WorkspaceRoot membership v23 migration receipt");
    assert_eq!(v23_migration.0, V23_MIGRATION_NAME);
    assert_eq!(v23_migration.1, digest(SQLITE_V23_DDL.as_bytes()));
    let policy_decision_column: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('audit_records') WHERE name='policy_decision_json')",
            [],
            |row| row.get(0),
        )
        .expect("Trust v14 policy-decision column");
    assert!(policy_decision_column);
    for table in [
        "workspaces",
        "domain_events",
        "schema_migrations",
        "workspace_origin_sequences",
        "resource_text_indexes",
        "resource_text_index_terms",
        "agent_registry_cache",
        "agent_installation_observations",
        "agent_control_descriptors",
        "agent_lifecycle_operations",
        "agent_binding_configurations",
        "resource_index_blob_registry",
        "resource_content_blob_registry",
        "resource_upload_chunk_blob_registry",
        "workspace_root_observation_generations",
        "workspace_root_observations",
        "workspace_root_observation_bindings",
        "workspace_root_observation_batch_receipts",
        "workspace_root_file_locations",
        "workspace_root_cleanup_outbox",
    ] {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                [table],
                |row| row.get(0),
            )
            .expect("look up schema table");
        assert!(exists, "missing contract table {table}");
    }
    assert!(store.get_workspace("missing").expect("read").is_none());
}

#[test]
fn upgrades_schema_v13_through_resource_index_registry_v19() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let database = state_database(&directory);
    std::fs::create_dir_all(database.parent().expect("database parent path"))
        .expect("create the private state directory before opening the v13 boundary");
    let mut connection = Connection::open(database).expect("open database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");
    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV14Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read the v13 migration boundary");
    assert_eq!(version, 13);

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV17Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read the Agent Registry v16 boundary");
    assert_eq!(version, 16);
    let agent_registry_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'agent_registry_cache')",
            [],
            |row| row.get(0),
        )
        .expect("inspect Agent Registry v16 table");
    let resource_index_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'resource_index_blob_registry')",
            [],
            |row| row.get(0),
        )
        .expect("inspect ResourceIndex v19 table before its migration");
    assert!(agent_registry_exists);
    assert!(!resource_index_exists);

    migrate(&mut connection).expect("apply migrations v14 through current SCHEMA_VERSION in order");

    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read migrated schema version");
    assert_eq!(version, SCHEMA_VERSION);
    let applied: Vec<i64> = connection
        .prepare("SELECT version FROM schema_migrations WHERE version >= 14 ORDER BY version")
        .expect("prepare migration query")
        .query_map([], |row| row.get(0))
        .expect("query applied migrations")
        .collect::<Result<_, _>>()
        .expect("collect migration versions");
    assert_eq!(
        applied,
        [
            14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35,
            36, 37, 38, 39, 40, 41, 42, 43, 44, 45
        ]
    );
}

#[test]
fn v33_agent_session_environment_binding_migration_enforces_scope_and_identity() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let database = state_database(&directory);
    std::fs::create_dir_all(database.parent().expect("database parent path"))
        .expect("create the private state directory before opening the v32 boundary");
    let mut connection = Connection::open(database).expect("open database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV33Migration)).is_err());
    let prior_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read the v32 migration boundary");
    assert_eq!(prior_version, V32_SCHEMA_VERSION);
    let prior_binding_column: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('agent_sessions') WHERE name = 'environment_id'",
            [],
            |row| row.get(0),
        )
        .expect("inspect the v32 AgentSession schema");
    assert_eq!(prior_binding_column, 0);

    migrate(&mut connection).expect("apply migrations through the latest schema");

    let user_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read migrated user_version");
    assert_eq!(user_version, SCHEMA_VERSION);
    let environment_column: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('agent_sessions') WHERE name = 'environment_id' AND \"notnull\" = 0",
            [],
            |row| row.get(0),
        )
        .expect("inspect agent_sessions environment binding column");
    assert_eq!(environment_column, 1);
    let environment_foreign_key: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('agent_sessions')
             WHERE \"table\" = 'environments' AND \"from\" = 'environment_id' AND \"to\" = 'environment_id'",
            [],
            |row| row.get(0),
        )
        .expect("inspect AgentSession Environment foreign key");
    assert_eq!(environment_foreign_key, 1);
    let environment_index: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_agent_sessions_environment_id'",
            [],
            |row| row.get(0),
        )
        .expect("inspect AgentSession Environment index");
    assert_eq!(environment_index, 1);
    let environment_scope_guards: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name IN (
               'agent_session_environment_scope_guard_insert',
               'agent_session_environment_scope_guard_start'
             )",
            [],
            |row| row.get(0),
        )
        .expect("inspect AgentSession Environment scope guards");
    assert_eq!(environment_scope_guards, 2);
    let identity_guard_binds_environment: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger'
             AND name = 'agent_session_identity_immutable' AND sql LIKE '%environment_id%'",
            [],
            |row| row.get(0),
        )
        .expect("inspect AgentSession immutable identity guard");
    assert_eq!(identity_guard_binds_environment, 1);

    fn insert_session(
        connection: &Connection,
        session_id: &str,
        scope_kind: &str,
        conversation_id: Option<&str>,
        turn_id: Option<&str>,
        task_id: Option<&str>,
        task_spec_revision: Option<i64>,
        attempt_id: Option<&str>,
        status: &str,
        environment_id: Option<&str>,
    ) -> rusqlite::Result<usize> {
        connection.execute(
            "INSERT INTO agent_sessions (
                 agent_session_id, workspace_id, scope_kind, conversation_id,
                 conversation_turn_id, task_id, task_spec_revision, attempt_id,
                 agent_binding_id, endpoint_id, runtime_id, runtime_incarnation_id,
                 status, started_at, environment_id
             ) VALUES (
                 ?1, 'workspace', ?2, ?3, ?4, ?5, ?6, ?7,
                 'binding', 'endpoint', 'runtime', 'incarnation', ?8, 'now', ?9
             )",
            rusqlite::params![
                session_id,
                scope_kind,
                conversation_id,
                turn_id,
                task_id,
                task_spec_revision,
                attempt_id,
                status,
                environment_id
            ],
        )
    }

    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("disable foreign keys for isolated trigger-boundary fixtures");

    assert!(
        insert_session(
            &connection,
            "task-start-without-environment",
            "TASK_PLANNING",
            None,
            None,
            Some("task-without-environment"),
            Some(1),
            None,
            "STARTING",
            None,
        )
        .is_err()
    );
    assert!(
        insert_session(
            &connection,
            "task-start-with-wrong-environment",
            "TASK_PLANNING",
            None,
            None,
            Some("task-with-wrong-environment"),
            Some(1),
            None,
            "STARTING",
            Some("missing-environment"),
        )
        .is_err()
    );
    assert!(
        insert_session(
            &connection,
            "attempt-start-with-wrong-environment",
            "ATTEMPT_EXECUTION",
            None,
            None,
            Some("task-with-attempt"),
            Some(1),
            Some("attempt"),
            "STARTING",
            Some("missing-environment"),
        )
        .is_err()
    );

    assert!(
        insert_session(
            &connection,
            "conversation-with-environment",
            "CONVERSATION",
            Some("conversation"),
            Some("turn"),
            None,
            None,
            None,
            "STARTING",
            Some("environment"),
        )
        .is_err()
    );
    insert_session(
        &connection,
        "legacy-conversation-session",
        "CONVERSATION",
        Some("conversation"),
        Some("turn"),
        None,
        None,
        None,
        "STARTING",
        None,
    )
    .expect("allow an unbound Conversation session");
    assert!(
        connection
            .execute(
                "UPDATE agent_sessions SET environment_id = 'environment'
             WHERE agent_session_id = 'legacy-conversation-session'",
                [],
            )
            .is_err()
    );
    let conversation_environment: Option<String> = connection
        .query_row(
            "SELECT environment_id FROM agent_sessions
             WHERE agent_session_id = 'legacy-conversation-session'",
            [],
            |row| row.get(0),
        )
        .expect("read the unchanged Conversation Environment binding");
    assert_eq!(conversation_environment, None);
}

#[test]
fn v21_workspace_root_observation_migration_rolls_back_atomically_and_replays() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let database = state_database(&directory);
    std::fs::create_dir_all(database.parent().expect("database parent path"))
        .expect("create the private state directory");
    let mut connection = Connection::open(database).expect("open migration database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV21Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read version after injected failure");
    assert_eq!(version, 20);
    let uncommitted_objects: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN (
               'workspace_root_observation_generations',
               'workspace_root_observations',
               'workspace_root_observation_bindings',
               'workspace_root_observation_batch_receipts',
               'workspace_root_observations_delete_private_binding'
             )",
            [],
            |row| row.get(0),
        )
        .expect("inspect failed migration objects");
    assert_eq!(uncommitted_objects, 0);
    let uncommitted_receipt: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 21",
            [],
            |row| row.get(0),
        )
        .expect("inspect failed migration receipt");
    assert_eq!(uncommitted_receipt, 0);

    migrate(&mut connection).expect("retry WorkspaceRoot observations migration");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read replayed schema version");
    assert_eq!(version, SCHEMA_VERSION);
    verify_migration_record(&connection, 21, V21_MIGRATION_NAME, SQLITE_V21_DDL, false)
        .expect("verify replayed v21 migration receipt");
    verify_migration_record(&connection, 22, V22_MIGRATION_NAME, SQLITE_V22_DDL, false)
        .expect("verify v22 migration receipt");
    verify_migration_record(&connection, 23, V23_MIGRATION_NAME, SQLITE_V23_DDL, false)
        .expect("verify v23 migration receipt");
    verify_migration_record(&connection, 24, V24_MIGRATION_NAME, SQLITE_V24_DDL, false)
        .expect("verify historical v24 migration receipt");
    verify_migration_record(&connection, 26, V26_MIGRATION_NAME, SQLITE_V26_DDL, false)
        .expect("verify historical v26 migration receipt");
    verify_migration_record(&connection, 27, V27_MIGRATION_NAME, SQLITE_V27_DDL, false)
        .expect("verify historical v27 migration receipt");
    verify_migration_record(&connection, 28, V28_MIGRATION_NAME, SQLITE_V28_DDL, false)
        .expect("verify historical v28 migration receipt");
    verify_migration_record(&connection, 29, V29_MIGRATION_NAME, SQLITE_V29_DDL, false)
        .expect("verify historical v29 migration receipt");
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
fn v19_resource_index_migration_rolls_back_atomically_and_replays() {
    const WORKSPACE_ID: &str = "workspace-v19-rollback";
    const SHARED_INDEX_CONTENT: &[u8] = b"legacy ResourceIndex snapshot shared by two Resources";
    const INDEXED_AT: &str = "2026-10-16T10:00:00Z";

    type ResourceIndexMigrationRow = (
        String,
        String,
        String,
        String,
        String,
        i64,
        String,
        i64,
        String,
    );

    fn resource_index_rows(connection: &Connection) -> Vec<ResourceIndexMigrationRow> {
        let mut statement = connection
            .prepare(
                "SELECT workspace_id, resource_id, resource_revision_id,
                        source_content_digest, extracted_blob_digest, extracted_size_bytes,
                        parser_id, token_key_version, indexed_at
                 FROM resource_text_indexes
                 ORDER BY resource_id, resource_revision_id",
            )
            .expect("prepare ResourceTextIndex snapshot query");
        statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })
            .expect("query ResourceTextIndex snapshot")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect ResourceTextIndex rows")
    }

    let directory = tempfile::tempdir().expect("temporary directory");
    let database = state_database(&directory);
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, WORKSPACE_ID);
    drop(store);

    let mut connection = Connection::open(database).expect("open migration test database");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("enable foreign keys");

    let content_digest = digest(SHARED_INDEX_CONTENT);
    let index_digest = digest(SHARED_INDEX_CONTENT);
    connection
        .execute(
            "INSERT INTO resource_index_blob_registry(
                 workspace_id, digest, size_bytes, created_at, expires_at, state, claimed_at
             ) VALUES (?1, ?2, ?3, ?4, NULL, 'TRACKED', NULL)",
            rusqlite::params![
                WORKSPACE_ID,
                index_digest,
                SHARED_INDEX_CONTENT.len() as i64,
                INDEXED_AT,
            ],
        )
        .expect("register the existing v19 index snapshot before seeding legacy rows");

    for (resource_id, revision_id, display_name) in [
        (
            "resource-v19-rollback-a",
            "revision-v19-rollback-a",
            "rollback-a.txt",
        ),
        (
            "resource-v19-rollback-b",
            "revision-v19-rollback-b",
            "rollback-b.txt",
        ),
    ] {
        connection
            .execute(
                "INSERT INTO resources(
                     resource_id, workspace_id, kind, provider_identity_json, identity_digest,
                     display_name, current_revision_id, sensitivity, provenance_json,
                     created_at, updated_at, version
                 ) VALUES (?1, ?2, 'FILE', '{}', NULL, ?3, NULL, 'PERSONAL', '{}', ?4, ?4, 1)",
                rusqlite::params![resource_id, WORKSPACE_ID, display_name, INDEXED_AT],
            )
            .expect("insert a legacy Resource");
        connection
            .execute(
                "INSERT INTO resource_revisions(
                     resource_revision_id, resource_id, content_digest, size_bytes,
                     media_type, observed_at, created_by_json
                 ) VALUES (?1, ?2, ?3, ?4, 'text/plain', ?5, '{\"kind\":\"USER\",\"principal_id\":\"owner-local\"}')",
                rusqlite::params![
                    revision_id,
                    resource_id,
                    content_digest,
                    SHARED_INDEX_CONTENT.len() as i64,
                    INDEXED_AT,
                ],
            )
            .expect("insert the matching immutable Resource revision");
        connection
            .execute(
                "UPDATE resources SET current_revision_id = ?1 WHERE resource_id = ?2",
                rusqlite::params![revision_id, resource_id],
            )
            .expect("select the Resource's current revision");
        connection
            .execute(
                "INSERT INTO resource_text_indexes(
                     workspace_id, resource_id, resource_revision_id, source_content_digest,
                     extracted_blob_digest, extracted_size_bytes, parser_id, token_key_version,
                     indexed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'litecowork.plain-text.v1', 1, ?7)",
                rusqlite::params![
                    WORKSPACE_ID,
                    resource_id,
                    revision_id,
                    content_digest,
                    index_digest,
                    SHARED_INDEX_CONTENT.len() as i64,
                    INDEXED_AT,
                ],
            )
            .expect("insert a valid current-revision ResourceTextIndex row");
    }
    let source_rows_before = resource_index_rows(&connection);
    assert_eq!(source_rows_before.len(), 2);

    downgrade_v33_to_v32_for_test(&connection);
    connection
        .execute_batch(DOWNGRADE_V29_TO_V27_SQL)
        .expect("restore the v27 migration boundary");
    connection
        .execute_batch(
            "DROP TRIGGER IF EXISTS task_automation_test_occurrence_exclusive;
             DROP TRIGGER IF EXISTS task_automation_test_run_immutable;
             DROP TRIGGER IF EXISTS task_automation_test_run_guard;
             DROP TRIGGER IF EXISTS automation_test_run_link_guard;
             DROP TRIGGER IF EXISTS automation_test_run_insert_guard;
             ALTER TABLE tasks DROP COLUMN automation_test_run_id;
             DROP TABLE IF EXISTS automation_test_runs;
             DELETE FROM schema_migrations WHERE version = 27;
             PRAGMA user_version = 26;
             DROP TRIGGER IF EXISTS capability_invocation_dispatch_requires_consumed_approval;
             DROP TRIGGER IF EXISTS capability_invocation_status_transition_guard;
             DELETE FROM schema_migrations WHERE version = 26;
             PRAGMA user_version = 25;",
        )
        .expect("restore the v26 migration boundary");
    connection
        .execute_batch(SQLITE_V15_DDL)
        .expect("restore the v15 invocation guards");
    connection
        .execute_batch(
            "DROP TRIGGER IF EXISTS resource_edges_immutable_update;
             DROP TRIGGER IF EXISTS resource_edges_immutable_delete;
             DELETE FROM schema_migrations WHERE version = 25;
             DROP TRIGGER IF EXISTS delegation_results_immutable_update;
             DROP TRIGGER IF EXISTS delegation_results_immutable_delete;
             DROP TABLE IF EXISTS delegation_results;
             DELETE FROM schema_migrations WHERE version = 24;
             DROP INDEX IF EXISTS idx_workspace_root_file_locations_cleanup;
             DROP TABLE IF EXISTS workspace_root_file_locations;
             DROP TABLE IF EXISTS workspace_root_cleanup_outbox;
             DELETE FROM schema_migrations WHERE version = 23;
             DROP TRIGGER effect_verified_requires_bound_evidence_v22;
             DROP TRIGGER verification_run_pass_requires_bound_evidence;
             DROP TRIGGER evidence_verification_run_binding_insert_guard;
             DROP INDEX evidence_verification_run;
             ALTER TABLE evidence DROP COLUMN verification_run_id;
             DELETE FROM schema_migrations WHERE version = 22;
             PRAGMA user_version = 21;
             DROP TRIGGER workspace_root_observations_delete_private_binding;
             DROP TABLE workspace_root_observation_batch_receipts;
             DROP TABLE workspace_root_observation_bindings;
             DROP TABLE workspace_root_observations;
             DROP TABLE workspace_root_observation_generations;
             DELETE FROM schema_migrations WHERE version = 21;
             PRAGMA user_version = 20;
             DROP TRIGGER verification_run_insert_guard;
             DROP TRIGGER verification_run_transition_guard;
             DROP TRIGGER verification_run_terminal_immutable;
             DROP TRIGGER verification_run_delete_guard;
             DROP INDEX idx_verification_runs_task_status_time;
             ALTER TABLE verification_runs DROP COLUMN failure_code;
             ALTER TABLE verification_runs DROP COLUMN version;
             DELETE FROM schema_migrations WHERE version = 20;
             DROP TRIGGER resource_index_blob_registry_reference_delete_guard;
             DROP TRIGGER resource_text_index_blob_registry_update_guard;
             DROP TRIGGER resource_text_index_blob_registry_insert_guard;
             DROP INDEX resource_index_blob_registry_gc;
             DROP TABLE resource_index_blob_registry;
             DELETE FROM schema_migrations WHERE version = 19;
             PRAGMA user_version = 18;",
        )
        .expect("restore a valid v18 migration boundary");

    assert!(migrate_with_failpoint(&mut connection, Some(Failpoint::DuringV19Migration)).is_err());
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read version after failed v19 migration");
    assert_eq!(version, 18);
    assert_eq!(
        resource_index_rows(&connection),
        source_rows_before,
        "failed v19 backfill must preserve every source projection row"
    );
    let v19_objects: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN (
               'resource_index_blob_registry',
               'resource_index_blob_registry_gc',
               'resource_text_index_blob_registry_insert_guard',
               'resource_text_index_blob_registry_update_guard',
               'resource_index_blob_registry_reference_delete_guard'
             )",
            [],
            |row| row.get(0),
        )
        .expect("inspect rolled back ResourceIndex objects");
    assert_eq!(v19_objects, 0);
    let v19_receipts: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 19",
            [],
            |row| row.get(0),
        )
        .expect("inspect rolled back v19 receipt");
    assert_eq!(v19_receipts, 0);

    migrate(&mut connection).expect("retry v19 migration after rollback");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read replayed v19 version");
    assert_eq!(version, SCHEMA_VERSION);
    verify_migration_record(&connection, 19, V19_MIGRATION_NAME, SQLITE_V19_DDL, false)
        .expect("verify replayed v19 receipt");
    verify_migration_record(&connection, 20, V20_MIGRATION_NAME, SQLITE_V20_DDL, false)
        .expect("verify v20 receipt after v21 replay");
    verify_migration_record(&connection, 21, V21_MIGRATION_NAME, SQLITE_V21_DDL, false)
        .expect("verify replayed v21 receipt");
    verify_migration_record(&connection, 22, V22_MIGRATION_NAME, SQLITE_V22_DDL, false)
        .expect("verify replayed v22 receipt");
    verify_migration_record(&connection, 23, V23_MIGRATION_NAME, SQLITE_V23_DDL, false)
        .expect("verify replayed v23 receipt");
    verify_migration_record(&connection, 24, V24_MIGRATION_NAME, SQLITE_V24_DDL, false)
        .expect("verify v24 receipt after v25 replay");
    verify_migration_record(&connection, 26, V26_MIGRATION_NAME, SQLITE_V26_DDL, false)
        .expect("verify historical v26 migration receipt");
    verify_migration_record(&connection, 27, V27_MIGRATION_NAME, SQLITE_V27_DDL, false)
        .expect("verify historical v27 migration receipt");
    verify_migration_record(&connection, 28, V28_MIGRATION_NAME, SQLITE_V28_DDL, false)
        .expect("verify historical v28 migration receipt");
    verify_migration_record(&connection, 29, V29_MIGRATION_NAME, SQLITE_V29_DDL, false)
        .expect("verify historical v29 migration receipt");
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

    let (registry_count, size_bytes, state, reference_count): (i64, i64, String, i64) = connection
        .query_row(
            "SELECT COUNT(*), MAX(registry.size_bytes), MAX(registry.state),
                    (SELECT COUNT(*) FROM resource_text_indexes idx
                     WHERE idx.workspace_id = ?1
                       AND idx.extracted_blob_digest = ?2)
             FROM resource_index_blob_registry registry
             WHERE registry.workspace_id = ?1 AND registry.digest = ?2",
            rusqlite::params![WORKSPACE_ID, index_digest],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("read the backfilled shared ResourceIndex root");
    assert_eq!(registry_count, 1);
    assert_eq!(size_bytes, SHARED_INDEX_CONTENT.len() as i64);
    assert_eq!(state, "TRACKED");
    assert_eq!(reference_count, 2);
    assert_eq!(resource_index_rows(&connection), source_rows_before);
}

