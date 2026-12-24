#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    const WORKSPACE: &str = "workspace-membership";
    const ROOT: &str = "root-membership";
    const RUNTIME: &str = "runtime-membership";
    const INCARNATION: &str = "incarnation-membership";
    const NOW: &str = "2026-10-17T12:00:00Z";

    fn schema(connection: &Connection) {
        connection
            .execute_batch(
                "CREATE TABLE resources (
                   resource_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL,
                   kind TEXT NOT NULL, provider_identity_json TEXT NOT NULL,
                   identity_digest TEXT, display_name TEXT NOT NULL,
                   current_revision_id TEXT, sensitivity TEXT NOT NULL,
                   context_document_json TEXT, provenance_json TEXT NOT NULL,
                   created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                   version INTEGER NOT NULL,
                   UNIQUE(workspace_id, identity_digest)
                 );
                 CREATE TABLE resource_locations (
                   location_id TEXT PRIMARY KEY, resource_id TEXT NOT NULL,
                   runtime_id TEXT, environment_id TEXT, connection_id TEXT,
                   provider_ref TEXT, locator_ref_id TEXT NOT NULL,
                   availability TEXT NOT NULL, writable INTEGER NOT NULL,
                   observed_revision_id TEXT, observed_digest TEXT,
                   observed_at TEXT NOT NULL, last_checked_at TEXT
                 );
                 CREATE TABLE resource_location_bindings (
                   location_id TEXT NOT NULL, locator_ref_id TEXT NOT NULL,
                   runtime_id TEXT NOT NULL, runtime_incarnation_id TEXT NOT NULL,
                   private_locator TEXT NOT NULL, observed_at TEXT NOT NULL,
                   expires_at TEXT, PRIMARY KEY(location_id, runtime_incarnation_id)
                 );
                 CREATE TABLE file_identity_bindings (
                   location_id TEXT NOT NULL, runtime_id TEXT NOT NULL,
                   runtime_incarnation_id TEXT NOT NULL,
                   raw_filesystem_instance_id TEXT NOT NULL, raw_volume_id TEXT,
                   raw_file_id TEXT NOT NULL, raw_generation TEXT,
                   platform_kind TEXT NOT NULL, observed_at TEXT NOT NULL,
                   PRIMARY KEY(location_id, runtime_incarnation_id)
                 );
                 CREATE TABLE workspace_root_file_locations (
                   workspace_id TEXT NOT NULL, workspace_root_id TEXT NOT NULL,
                   location_id TEXT NOT NULL UNIQUE, resource_id TEXT NOT NULL,
                   observed_at TEXT NOT NULL,
                   PRIMARY KEY(workspace_root_id, location_id)
                 );
                 CREATE INDEX idx_workspace_root_file_locations_cleanup
                   ON workspace_root_file_locations(workspace_root_id, location_id);
                 CREATE TABLE workspace_root_cleanup_outbox (
                   workspace_id TEXT NOT NULL, workspace_root_id TEXT PRIMARY KEY,
                   after_location_id TEXT, status TEXT NOT NULL,
                   created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                   version INTEGER NOT NULL
                 );
                 CREATE TABLE workspace_roots (
                   workspace_id TEXT NOT NULL, workspace_root_id TEXT PRIMARY KEY,
                   status TEXT NOT NULL
                 );
                 CREATE TABLE domain_events (
                   entity_type TEXT NOT NULL, entity_id TEXT NOT NULL,
                   type TEXT NOT NULL, payload_json TEXT NOT NULL
                 );
                 CREATE TABLE resource_revisions (
                   resource_revision_id TEXT PRIMARY KEY, resource_id TEXT NOT NULL
                 );",
            )
            .expect("membership fixture schema is valid");
        connection
            .execute(
                "INSERT INTO workspace_roots(workspace_id, workspace_root_id, status)
                 VALUES (?1, ?2, 'ACTIVE')",
                params![WORKSPACE, ROOT],
            )
            .expect("seed active WorkspaceRoot");
    }

    fn candidate(
        resource_id: &str,
        identity_digest: &str,
        observation_id: &str,
        location_id: &str,
        name: &str,
    ) -> WorkspaceRootFileMembershipCandidate {
        let locator_ref_id = format!("locator-{location_id}");
        WorkspaceRootFileMembershipCandidate {
            observation: WorkspaceRootFileObservation {
                observation_id: observation_id.to_owned(),
                file_identity_digest: identity_digest.to_owned(),
                resource_id: Some(resource_id.to_owned()),
                display_name: name.to_owned(),
                size_bytes: 41,
                modified_at: None,
                observed_at: NOW.to_owned(),
                private_relative_locator: format!("private/{name}").into_bytes(),
            },
            resource: ResourceRecord {
                resource_id: resource_id.to_owned(),
                workspace_id: WORKSPACE.to_owned(),
                kind: "FILE".to_owned(),
                provider_identity: json!({
                    "provider_instance_id": "litecowork.local_filesystem",
                    "stable_object_id": identity_digest,
                    "confidence": "FILESYSTEM_ID",
                }),
                identity_digest: Some(identity_digest.to_owned()),
                display_name: name.to_owned(),
                current_revision_id: None,
                sensitivity: "PRIVATE".to_owned(),
                provenance: json!({"kind": "WORKSPACE_ROOT_SCAN", "workspace_root_id": ROOT}),
                created_at: NOW.to_owned(),
                updated_at: NOW.to_owned(),
                version: 1,
            },
            location: ResourceLocationRecord {
                location_id: location_id.to_owned(),
                resource_id: resource_id.to_owned(),
                runtime_id: RUNTIME.to_owned(),
                locator_ref_id: locator_ref_id.clone(),
                provider_ref: "litecowork.local_filesystem".to_owned(),
                availability: "AVAILABLE".to_owned(),
                writable: false,
                observed_revision_id: None,
                observed_digest: None,
                observed_at: NOW.to_owned(),
            },
            locator_binding: LocalResourceLocationBindingRecord {
                location_id: location_id.to_owned(),
                locator_ref_id,
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                private_locator: format!("root-relative-v1:{ROOT}:private/{name}"),
                observed_at: NOW.to_owned(),
            },
            file_identity_binding: LocalFileIdentityBindingRecord {
                location_id: location_id.to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                raw_filesystem_instance_id: "private-filesystem-id".to_owned(),
                raw_volume_id: None,
                raw_file_id: format!("private-file-id-{identity_digest}"),
                raw_generation: None,
                platform_kind: "LINUX_DEVICE_INODE".to_owned(),
                observed_at: NOW.to_owned(),
            },
        }
    }

    #[test]
    fn file_identity_reuses_resource_across_paths_and_replacement_changes_identity() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");

        let original = candidate(
            "resource-file-one",
            &format!("sha256:{}", "1".repeat(64)),
            &format!("sha256:{}", "a".repeat(64)),
            "location-path-a",
            "report.txt",
        );
        let first = reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            original,
        )
        .expect("first scan creates one canonical FILE Resource");
        assert!(first.resource_created);
        assert!(first.location_created_or_rebound);
        assert_eq!(first.resource.resource_id, "resource-file-one");
        assert_eq!(
            first.observation.resource_id.as_deref(),
            Some("resource-file-one")
        );
        assert_eq!(first.location.resource_id, "resource-file-one");
        assert_eq!(first.locator_binding.runtime_incarnation_id, INCARNATION);
        assert_eq!(
            first.file_identity_binding.runtime_incarnation_id,
            INCARNATION
        );

        let renamed = candidate(
            "proposed-resource-after-rename",
            &format!("sha256:{}", "1".repeat(64)),
            &format!("sha256:{}", "b".repeat(64)),
            "location-path-b",
            "renamed.txt",
        );
        let second =
            reconcile_file_membership(&transaction, WORKSPACE, ROOT, RUNTIME, INCARNATION, renamed)
                .expect("rename reuses Resource identity and adds a path location");
        assert!(!second.resource_created);
        assert_eq!(second.resource.resource_id, "resource-file-one");
        assert_eq!(second.location.resource_id, "resource-file-one");

        let replacement = candidate(
            "resource-file-replacement",
            &format!("sha256:{}", "2".repeat(64)),
            &format!("sha256:{}", "a".repeat(64)),
            "location-path-a-replacement",
            "report.txt",
        );
        let third = reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            replacement,
        )
        .expect("replacement identity creates a different Resource at the same path");
        assert!(third.resource_created);
        assert_eq!(third.resource.resource_id, "resource-file-replacement");
        assert_eq!(
            third.observation.resource_id.as_deref(),
            Some("resource-file-replacement")
        );

        let resource_count: i64 = transaction
            .query_row("SELECT COUNT(*) FROM resources", [], |row| row.get(0))
            .expect("count canonical resources");
        let location_a: (String, Option<String>, Option<String>) = transaction
            .query_row(
                "SELECT resource_id, observed_revision_id, observed_digest
                 FROM resource_locations WHERE location_id = 'location-path-a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("load replaced path location");
        assert_eq!(resource_count, 2);
        assert_eq!(location_a, ("resource-file-one".to_owned(), None, None));
        let location_replacement: String = transaction
            .query_row(
                "SELECT resource_id FROM resource_locations WHERE location_id = 'location-path-a-replacement'",
                [],
                |row| row.get(0),
            )
            .expect("load replacement's identity-qualified path location");
        assert_eq!(location_replacement, "resource-file-replacement");
        let mapped_resource: String = transaction
            .query_row(
                "SELECT resource_id FROM workspace_root_file_locations
                 WHERE workspace_root_id = ?1 AND location_id = 'location-path-a-replacement'",
                [ROOT],
                |row| row.get(0),
            )
            .expect("load replacement path's root membership");
        assert_eq!(mapped_resource, "resource-file-replacement");
        let revision_count: i64 = transaction
            .query_row("SELECT COUNT(*) FROM resource_revisions", [], |row| {
                row.get(0)
            })
            .expect("count Resource revisions");
        assert_eq!(revision_count, 0, "metadata-only scans create no revisions");
        transaction.commit().expect("commit membership fixture");
    }

    #[test]
    fn location_id_collision_cannot_rebind_an_existing_resource_location() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            candidate(
                "resource-file-original",
                &format!("sha256:{}", "1".repeat(64)),
                &format!("sha256:{}", "a".repeat(64)),
                "location-same-path",
                "report.txt",
            ),
        )
        .expect("create original path location");

        let replacement = reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            candidate(
                "resource-file-replacement",
                &format!("sha256:{}", "2".repeat(64)),
                &format!("sha256:{}", "b".repeat(64)),
                "location-same-path",
                "report.txt",
            ),
        );
        assert!(matches!(replacement, Err(StoreError::Conflict { .. })));
        let still_original: String = transaction
            .query_row(
                "SELECT resource_id FROM resource_locations WHERE location_id = 'location-same-path'",
                [],
                |row| row.get(0),
            )
            .expect("load unchanged original path location");
        assert_eq!(still_original, "resource-file-original");
        transaction.rollback().expect("roll back collision fixture");
    }

    #[test]
    fn inconsistent_root_membership_is_not_silently_rebound() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        let original = candidate(
            "resource-file-original",
            &format!("sha256:{}", "1".repeat(64)),
            &format!("sha256:{}", "a".repeat(64)),
            "location-root-map",
            "report.txt",
        );
        reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            original,
        )
        .expect("create original membership");
        transaction
            .execute(
                "UPDATE workspace_root_file_locations SET resource_id = 'corrupt-resource'
                 WHERE workspace_root_id = ?1 AND location_id = 'location-root-map'",
                [ROOT],
            )
            .expect("inject inconsistent root projection");

        let retry = reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            candidate(
                "resource-file-original",
                &format!("sha256:{}", "1".repeat(64)),
                &format!("sha256:{}", "b".repeat(64)),
                "location-root-map",
                "report.txt",
            ),
        );
        assert!(matches!(retry, Err(StoreError::Conflict { .. })));
        let still_inconsistent: String = transaction
            .query_row(
                "SELECT resource_id FROM workspace_root_file_locations
                 WHERE workspace_root_id = ?1 AND location_id = 'location-root-map'",
                [ROOT],
                |row| row.get(0),
            )
            .expect("load unchanged root membership projection");
        assert_eq!(still_inconsistent, "corrupt-resource");
        let still_original_location: String = transaction
            .query_row(
                "SELECT resource_id FROM resource_locations WHERE location_id = 'location-root-map'",
                [],
                |row| row.get(0),
            )
            .expect("load unchanged canonical location");
        assert_eq!(still_original_location, "resource-file-original");
        transaction
            .rollback()
            .expect("roll back corruption fixture");
    }

    #[test]
    fn malformed_file_identity_digest_is_rejected_before_membership_is_written() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        let malformed = candidate(
            "resource-file-invalid-digest",
            &format!("sha256:{}", "z".repeat(64)),
            &format!("sha256:{}", "a".repeat(64)),
            "location-invalid-digest",
            "report.txt",
        );

        let result = reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            malformed,
        );

        assert!(matches!(result, Err(StoreError::Invalid(_))));
        let resources: i64 = transaction
            .query_row("SELECT COUNT(*) FROM resources", [], |row| row.get(0))
            .expect("count Resources after rejected candidate");
        assert_eq!(resources, 0);
    }

    #[test]
    fn identity_digest_cannot_alias_a_non_file_resource() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        connection
            .execute(
                "INSERT INTO resources(
                   resource_id, workspace_id, kind, provider_identity_json,
                   identity_digest, display_name, current_revision_id, sensitivity,
                   context_document_json, provenance_json, created_at, updated_at, version
                 ) VALUES ('resource-folder', ?1, 'FOLDER', '{}', ?2, 'folder', NULL,
                           'PRIVATE', NULL, '{}', ?3, ?3, 1)",
                params![WORKSPACE, format!("sha256:{}", "4".repeat(64)), NOW],
            )
            .expect("insert conflicting aggregate");
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        let file = candidate(
            "resource-file",
            &format!("sha256:{}", "4".repeat(64)),
            &format!("sha256:{}", "d".repeat(64)),
            "location-conflict",
            "data.bin",
        );
        let result =
            reconcile_file_membership(&transaction, WORKSPACE, ROOT, RUNTIME, INCARNATION, file);
        assert!(matches!(result, Err(StoreError::Integrity(_))));
    }

    #[test]
    fn root_file_cleanup_is_stable_bounded_retryable_and_retains_resources() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        for (location_id, name, suffix) in [
            ("location-one", "one.txt", "6"),
            ("location-two", "two.txt", "7"),
        ] {
            let proposal = candidate(
                "resource-shared-file",
                &format!("sha256:{}", "5".repeat(64)),
                &format!("sha256:{}", suffix.repeat(64)),
                location_id,
                name,
            );
            reconcile_file_membership(
                &transaction,
                WORKSPACE,
                ROOT,
                RUNTIME,
                INCARNATION,
                proposal,
            )
            .expect("commit root-linked FILE location");
        }
        transaction
            .execute(
                "UPDATE workspace_roots SET status = 'REVOKED' WHERE workspace_root_id = ?1",
                [ROOT],
            )
            .expect("revoke owning root");
        enqueue_workspace_root_file_cleanup(&transaction, WORKSPACE, ROOT, NOW)
            .expect("idempotently enqueue revoked root cleanup");
        enqueue_workspace_root_file_cleanup(&transaction, WORKSPACE, ROOT, NOW)
            .expect("exact outbox replay is a no-op");

        let first_batch = next_workspace_root_file_cleanup_batch(&transaction, ROOT, 1)
            .expect("read first bounded batch")
            .expect("pending cleanup exists");
        assert_eq!(first_batch.locations.len(), 1);
        assert!(first_batch.has_more);
        assert_eq!(first_batch.locations[0].location_id, "location-one");
        terminally_revoke_test_location(&transaction, &first_batch.locations[0]);
        commit_workspace_root_file_cleanup_batch(&transaction, &first_batch, NOW)
            .expect("advance first location and cursor atomically");

        let stale_replay =
            commit_workspace_root_file_cleanup_batch(&transaction, &first_batch, NOW);
        assert!(matches!(stale_replay, Err(StoreError::Conflict { .. })));
        let second_batch = next_workspace_root_file_cleanup_batch(&transaction, ROOT, 1)
            .expect("read the next bounded batch")
            .expect("cleanup remains pending");
        assert_eq!(
            second_batch.after_location_id.as_deref(),
            Some("location-one")
        );
        assert_eq!(second_batch.locations[0].location_id, "location-two");
        assert!(!second_batch.has_more);
        terminally_revoke_test_location(&transaction, &second_batch.locations[0]);
        commit_workspace_root_file_cleanup_batch(&transaction, &second_batch, NOW)
            .expect("complete the final location and cursor atomically");

        let (remaining_members, outbox_status, resource_count): (i64, String, i64) = transaction
            .query_row(
                "SELECT
                   (SELECT COUNT(*) FROM workspace_root_file_locations),
                   (SELECT status FROM workspace_root_cleanup_outbox WHERE workspace_root_id = ?1),
                   (SELECT COUNT(*) FROM resources)",
                [ROOT],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read cleanup outcome");
        assert_eq!(remaining_members, 0);
        assert_eq!(outbox_status, "COMPLETE");
        assert_eq!(resource_count, 1, "canonical FILE Resource is retained");
        let (availability, revisions): (String, i64) = transaction
            .query_row(
                "SELECT l.availability,
                        (SELECT COUNT(*) FROM resource_revisions r WHERE r.resource_id = l.resource_id)
                 FROM resource_locations l WHERE l.location_id = 'location-two'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read terminal location");
        assert_eq!(availability, "REVOKED");
        assert_eq!(revisions, 0, "metadata-only membership creates no revision");
    }

    #[test]
    fn root_cleanup_rejects_unrevoked_roots_and_batches_over_the_hard_limit() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        assert!(matches!(
            enqueue_workspace_root_file_cleanup(&transaction, WORKSPACE, ROOT, NOW),
            Err(StoreError::Conflict { .. })
        ));
        transaction
            .execute(
                "UPDATE workspace_roots SET status = 'REVOKED' WHERE workspace_root_id = ?1",
                [ROOT],
            )
            .expect("revoke root");
        enqueue_workspace_root_file_cleanup(&transaction, WORKSPACE, ROOT, NOW)
            .expect("enqueue after terminal root transition");
        assert!(matches!(
            next_workspace_root_file_cleanup_batch(
                &transaction,
                ROOT,
                MAX_ROOT_FILE_CLEANUP_BATCH + 1
            ),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn revoke_fence_removes_all_private_bindings_and_denies_pending_projection_cleanup() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        let proposal = candidate(
            "resource-file",
            &format!("sha256:{}", "8".repeat(64)),
            &format!("sha256:{}", "9".repeat(64)),
            "location-rooted",
            "private.txt",
        );
        reconcile_file_membership(
            &transaction,
            WORKSPACE,
            ROOT,
            RUNTIME,
            INCARNATION,
            proposal,
        )
        .expect("commit root-linked file membership");
        transaction
            .execute(
                "UPDATE workspace_roots SET status = 'REVOKED' WHERE workspace_root_id = ?1",
                [ROOT],
            )
            .expect("apply immediate root policy fence");
        let late_scan = candidate(
            "resource-late-file",
            &format!("sha256:{}", "a".repeat(64)),
            &format!("sha256:{}", "b".repeat(64)),
            "location-late-scan",
            "late.txt",
        );
        assert!(matches!(
            reconcile_file_membership(
                &transaction,
                WORKSPACE,
                ROOT,
                RUNTIME,
                INCARNATION,
                late_scan
            ),
            Err(StoreError::Conflict { .. })
        ));
        transaction
            .execute(
                "INSERT INTO resource_location_bindings(
                   location_id, locator_ref_id, runtime_id, runtime_incarnation_id,
                   private_locator, observed_at
                 ) VALUES ('location-rooted', 'old-locator', ?1, 'old-incarnation',
                           'old-private-locator', ?2)",
                params![RUNTIME, NOW],
            )
            .expect("insert retained prior-incarnation binding");
        transaction
            .execute(
                "INSERT INTO file_identity_bindings(
                   location_id, runtime_id, runtime_incarnation_id,
                   raw_filesystem_instance_id, raw_file_id, platform_kind, observed_at
                 ) VALUES ('location-rooted', ?1, 'old-incarnation', 'raw-volume',
                           'raw-file', 'LINUX_DEVICE_INODE', ?2)",
                params![RUNTIME, NOW],
            )
            .expect("insert prior-incarnation raw identity");

        assert!(
            crate::load_resource_location_record(&transaction, "resource-file", "location-rooted")
                .expect("read root-linked location")
                .is_none(),
            "revoked root denies member read"
        );
        // The unrelated location exists as a row: a missing location also reads as
        // unavailable, which would make the assertion vacuous.
        transaction
            .execute(
                "INSERT INTO resource_locations(
                   location_id, resource_id, runtime_id, environment_id, connection_id,
                   provider_ref, locator_ref_id, availability, writable,
                   observed_revision_id, observed_digest, observed_at, last_checked_at
                 ) VALUES ('location-unrelated', 'resource-unrelated', ?1, NULL, NULL,
                           'litecowork.local_filesystem', 'locator-unrelated', 'AVAILABLE', 0,
                           NULL, NULL, ?2, ?2)",
                params![RUNTIME, NOW],
            )
            .expect("seed unrelated location");
        assert!(
            crate::load_resource_location_record(
                &transaction,
                "resource-unrelated",
                "location-unrelated"
            )
            .expect("read unrelated location")
            .is_some(),
            "unrelated location has no root grant"
        );
        fence_revoked_workspace_root_file_locations(&transaction, WORKSPACE, ROOT, NOW)
            .expect("remove old and current bindings and queue projection cleanup");

        let (locator_count, identity_count, location_availability, outbox_status):
            (i64, i64, String, String) = transaction
                .query_row(
                    "SELECT
                       (SELECT COUNT(*) FROM resource_location_bindings WHERE location_id = 'location-rooted'),
                       (SELECT COUNT(*) FROM file_identity_bindings WHERE location_id = 'location-rooted'),
                       (SELECT availability FROM resource_locations WHERE location_id = 'location-rooted'),
                       (SELECT status FROM workspace_root_cleanup_outbox WHERE workspace_root_id = ?1)",
                    [ROOT],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .expect("read revocation fence outcome");
        assert_eq!((locator_count, identity_count), (0, 0));
        assert_eq!(
            location_availability, "AVAILABLE",
            "batch projection cleanup is pending"
        );
        assert_eq!(outbox_status, "PENDING");
        assert!(
            crate::load_resource_location_record(&transaction, "resource-file", "location-rooted")
                .expect("read fenced location")
                .is_none(),
            "root fence denies reads before outbox completion"
        );

        transaction
            .execute(
                "UPDATE workspace_roots SET status = 'PAUSED' WHERE workspace_root_id = ?1",
                [ROOT],
            )
            .expect("simulate an independently paused root");
        assert!(
            crate::load_resource_location_record(&transaction, "resource-file", "location-rooted")
                .expect("read paused-root location")
                .is_none(),
            "paused roots also deny location use"
        );
        transaction.commit().expect("commit root cleanup test");
    }

    #[test]
    fn membership_without_a_root_row_fails_closed() {
        let mut connection = Connection::open_in_memory().expect("open in-memory database");
        schema(&connection);
        let transaction = connection
            .transaction()
            .expect("start membership transaction");
        transaction
            .execute(
                "INSERT INTO resource_locations(
                   location_id, resource_id, runtime_id, environment_id, connection_id,
                   provider_ref, locator_ref_id, availability, writable,
                   observed_revision_id, observed_digest, observed_at, last_checked_at
                 ) VALUES ('location-orphaned', 'resource-orphaned', ?1, NULL, NULL,
                           'litecowork.local_filesystem', 'locator-orphaned', 'AVAILABLE', 0,
                           NULL, NULL, ?2, ?2)",
                params![RUNTIME, NOW],
            )
            .expect("seed orphaned location");
        transaction
            .execute(
                "INSERT INTO workspace_root_file_locations(
                   workspace_id, workspace_root_id, location_id, resource_id, observed_at
                 ) VALUES (?1, 'root-absent', 'location-orphaned', 'resource-orphaned', ?2)",
                params![WORKSPACE, NOW],
            )
            .expect("seed membership whose root row is absent");
        assert!(
            crate::load_resource_location_record(
                &transaction,
                "resource-orphaned",
                "location-orphaned"
            )
            .expect("read orphaned location")
            .is_none(),
            "a membership row whose root row is absent must fail closed"
        );
    }

    fn terminally_revoke_test_location(
        transaction: &Transaction<'_>,
        location: &WorkspaceRootCleanupLocation,
    ) {
        transaction
            .execute(
                "UPDATE resource_locations SET availability = 'REVOKED', writable = 0
                 WHERE location_id = ?1 AND resource_id = ?2",
                params![location.location_id, location.resource_id],
            )
            .expect("terminally revoke location");
        transaction
            .execute(
                "DELETE FROM resource_location_bindings WHERE location_id = ?1",
                [&location.location_id],
            )
            .expect("remove private locator");
        transaction
            .execute(
                "DELETE FROM file_identity_bindings WHERE location_id = ?1",
                [&location.location_id],
            )
            .expect("remove raw identity");
        transaction
            .execute(
                "INSERT INTO domain_events(entity_type, entity_id, type, payload_json)
                 VALUES ('Resource', ?1, 'resource.location.changed.v1', ?2)",
                params![
                    location.resource_id,
                    serde_json::json!({
                        "location_id": location.location_id,
                        "resource_id": location.resource_id,
                        "availability": "REVOKED",
                        "observed_at": NOW,
                    })
                    .to_string(),
                ],
            )
            .expect("append ResourceLocation revocation event");
    }
}
