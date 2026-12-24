#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileBlobStore, SqliteConfig, SqliteWorkspaceStore};
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use std::sync::Arc;

    const WORKSPACE: &str = "workspace-backup";
    const PASSPHRASE: &str = "correct horse battery staple";

    /// A deterministic Workspace-scoped key provider.
    ///
    /// The production provider keeps the key material in the OS credential
    /// store. The tests use a deterministic key so the backup/restore proofs
    /// can run without a platform credential service.
    struct FixedKeys;

    impl WorkspaceBlobKeyProvider for FixedKeys {
        fn current_key(
            &self,
            workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<crate::WorkspaceBlobKey, StoreError> {
            Ok(crate::WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new(sha256(workspace_id.as_bytes())),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            _purpose: BlobPurpose,
            version: u32,
        ) -> Result<crate::WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown key version".to_owned()));
            }
            self.current_key(workspace_id, BlobPurpose::AggregateState)
        }
    }

    struct Installation {
        _directory: tempfile::TempDir,
        store: SqliteWorkspaceStore,
        blobs: Arc<dyn storage_core::BlobStore>,
    }

    fn install() -> Installation {
        let directory = tempfile::tempdir().expect("temporary installation directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                .expect("restrict the installation directory");
        }
        let blobs: Arc<dyn storage_core::BlobStore> = Arc::new(FileBlobStore::new(
            directory.path().join("blobs"),
            FixedKeys,
        ));
        let store = SqliteWorkspaceStore::open(
            directory.path().join(DATABASE_FILE_NAME),
            Arc::clone(&blobs),
            SqliteConfig::default(),
        )
        .expect("the local store opens");
        Installation {
            _directory: directory,
            store,
            blobs,
        }
    }

    fn context(event_id: &str) -> EventContext {
        EventContext {
            event_id: event_id.to_owned(),
            origin_runtime_id: "runtime-local".to_owned(),
            hlc_timestamp: "2026-10-20T10:00:00Z".to_owned(),
            correlation_id: "correlation-backup".to_owned(),
            causation_id: None,
            recorded_at: "2026-10-20T10:00:00Z".to_owned(),
        }
    }

    fn create_workspace(store: &SqliteWorkspaceStore) {
        create_workspace_named(store, WORKSPACE, "event-backup-create");
    }

    fn create_workspace_named(store: &SqliteWorkspaceStore, workspace_id: &str, event_id: &str) {
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.to_owned(),
                name: format!("Backup workspace {workspace_id}"),
                owner_principal_id: "owner-local".to_owned(),
                event: context(event_id),
            })
            .expect("the workspace commits");
    }

    /// Writes an aggregate blob and records the durable `BlobRef` that names it.
    fn write_blob(installation: &Installation, bytes: &[u8]) -> storage_core::BlobRef {
        let blob = installation
            .blobs
            .put(
                WORKSPACE,
                BlobPurpose::AggregateState,
                bytes,
                "application/json",
            )
            .expect("the aggregate blob commits");
        let connection =
            rusqlite::Connection::open(installation._directory.path().join(DATABASE_FILE_NAME))
                .expect("inspect the store");
        connection
            .execute(
                "INSERT INTO aggregate_snapshots (workspace_id, entity_type, entity_id, through_revision, projection_schema_version, state_digest, blob_ref_json, created_at) VALUES (?1, 'Task', 'task-backup', 1, 1, ?2, ?3, '2026-10-20T10:00:00Z')",
                params![
                    WORKSPACE,
                    digest_bytes(bytes),
                    serde_json::to_string(&serde_json::json!({
                        "digest": blob.digest,
                        "size_bytes": blob.size_bytes,
                        "media_type": blob.media_type,
                    }))
                    .expect("encode the blob reference"),
                ],
            )
            .expect("record the aggregate snapshot");
        blob
    }

    fn request(backup_id: &str) -> BackupCreateRequest {
        BackupCreateRequest {
            backup_id: backup_id.to_owned(),
            workspace_id: WORKSPACE.to_owned(),
            passphrase: BackupPassphrase::new(PASSPHRASE),
            kdf_iterations: BACKUP_KDF_MINIMUM_ITERATIONS,
            now: "2026-10-20T10:00:00Z".to_owned(),
        }
    }

    #[test]
    fn container_v1_kdf_range_is_enforced_before_key_derivation() {
        assert_eq!(BACKUP_KDF_MINIMUM_ITERATIONS, 600_000);
        assert_eq!(BACKUP_KDF_MAXIMUM_ITERATIONS, 1_000_000);
        assert!(kdf_iterations_are_supported(BACKUP_KDF_MINIMUM_ITERATIONS));
        assert!(kdf_iterations_are_supported(BACKUP_KDF_MAXIMUM_ITERATIONS));
        assert!(!kdf_iterations_are_supported(
            BACKUP_KDF_MINIMUM_ITERATIONS - 1
        ));
        assert!(!kdf_iterations_are_supported(
            BACKUP_KDF_MAXIMUM_ITERATIONS + 1
        ));

        let mut header = build_header(
            BACKUP_KDF_MAXIMUM_ITERATIONS + 1,
            &[0; 16],
            &[0; NONCE_LEN],
            1,
            1,
        );
        assert!(matches!(
            parse_container_kdf_iterations(&header),
            Err(StoreError::Integrity(_))
        ));
        let directory = tempfile::tempdir().expect("temporary archive directory");
        let invalid_archive = directory.path().join("over-limit.lcbbackup");
        fs::write(&invalid_archive, &header).expect("write invalid KDF header");
        let derivation_called = std::cell::Cell::new(false);
        assert!(matches!(
            read_container_with_key_deriver(&invalid_archive, PASSPHRASE, |_, _, _| {
                derivation_called.set(true);
                Err(StoreError::Invalid("unexpected KDF call".to_owned()))
            }),
            Err(StoreError::Integrity(_))
        ));
        assert!(!derivation_called.get());
        header = build_header(
            BACKUP_KDF_MINIMUM_ITERATIONS,
            &[0; 16],
            &[0; NONCE_LEN],
            1,
            1,
        );
        assert_eq!(
            parse_container_kdf_iterations(&header).expect("accepted header KDF"),
            BACKUP_KDF_MINIMUM_ITERATIONS
        );
        header = build_header(
            BACKUP_KDF_MAXIMUM_ITERATIONS,
            &[0; 16],
            &[0; NONCE_LEN],
            1,
            1,
        );
        assert_eq!(
            parse_container_kdf_iterations(&header).expect("accepted maximum header KDF"),
            BACKUP_KDF_MAXIMUM_ITERATIONS
        );
        header = build_header(
            BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS,
            &[0; 16],
            &[0; NONCE_LEN],
            1,
            1,
        );
        assert_eq!(
            parse_container_kdf_iterations(&header).expect("accepted legacy v1 KDF"),
            BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS
        );
        header = build_header(
            BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS - 1,
            &[0; 16],
            &[0; NONCE_LEN],
            1,
            1,
        );
        assert!(matches!(
            parse_container_kdf_iterations(&header),
            Err(StoreError::Integrity(_))
        ));
    }

    #[test]
    #[ignore = "manual KDF timing probe; use only as a host-specific benchmark"]
    fn measure_container_kdf_work_factors() {
        let salt = [0x5a; 16];
        for iterations in [
            BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS,
            BACKUP_KDF_MINIMUM_ITERATIONS,
            BACKUP_KDF_MAXIMUM_ITERATIONS,
        ] {
            let started = std::time::Instant::now();
            let key = derive_container_key(PASSPHRASE, &salt, iterations)
                .expect("derive a benchmark container key");
            std::hint::black_box(key.as_ref());
            eprintln!(
                "backup_kdf iterations={iterations} elapsed_ms={}",
                started.elapsed().as_millis()
            );
        }
    }

    #[test]
    fn backup_creation_rejects_kdf_values_outside_the_supported_range() {
        let directory = tempfile::tempdir().expect("temporary backup directory");
        let service = LocalBackupService::new(directory.path());
        for iterations in [
            BACKUP_KDF_MINIMUM_ITERATIONS - 1,
            BACKUP_KDF_MAXIMUM_ITERATIONS + 1,
        ] {
            let mut create = request("invalid-kdf");
            create.kdf_iterations = iterations;
            assert!(matches!(
                service.create_backup(&FixedKeys, &create),
                Err(StoreError::Invalid(_))
            ));
        }
        let mut upper_bound_request = request("valid-upper-bound");
        upper_bound_request.kdf_iterations = BACKUP_KDF_MAXIMUM_ITERATIONS;
        assert!(matches!(
            service.create_backup(&FixedKeys, &upper_bound_request),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn backup_and_restore_round_trip_preserves_the_workspace_and_its_blobs() {
        let installation = install();
        create_workspace(&installation.store);
        let blob = write_blob(&installation, b"{\"value\":42}");

        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("round-trip"))
            .expect("the backup is created");
        assert!(outcome.blob_count >= 1);
        assert!(outcome.manifest_row_recorded);
        assert_eq!(outcome.schema_version, crate::SCHEMA_VERSION);

        // Repackage this pre-release v1 fixture at the former 100,000 floor.
        // Current creation never emits this cost, but existing user archives
        // within the bounded compatibility range must remain readable.
        let (manifest, _header, payloads) =
            read_container(Path::new(&outcome.archive_path), PASSPHRASE)
                .expect("read the newly created archive before legacy repackaging");
        let legacy_staging = tempfile::tempdir().expect("temporary legacy archive staging");
        let legacy_files = payloads
            .iter()
            .enumerate()
            .map(|(index, payload)| {
                let source = legacy_staging.path().join(format!("payload-{index}.bin"));
                fs::write(&source, payload).expect("write staged archive payload");
                ContainerFile { source }
            })
            .collect::<Vec<_>>();
        let legacy_archive = legacy_staging.path().join("legacy.lcbbackup");
        write_container(
            &legacy_archive,
            PASSPHRASE,
            BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS,
            &canonical_json(&manifest).expect("serialize archive manifest"),
            &legacy_files,
        )
        .expect("write the old-work-factor v1 fixture");

        let verification = service
            .verify_backup(&legacy_archive, &BackupPassphrase::new(PASSPHRASE))
            .expect("the legacy v1 backup verifies");
        assert_eq!(verification.backup_id, "round-trip");
        assert!(verification.compatibility.is_compatible());

        let destination = installation._directory.path().join("restored");
        let restored = service
            .restore_backup(
                &legacy_archive,
                &BackupPassphrase::new(PASSPHRASE),
                &destination,
                &FixedKeys,
                None,
            )
            .expect("the backup restores");
        assert_eq!(restored.restored_blob_count, outcome.blob_count);
        assert!(restored.new_runtime_identity_required);

        let restored_database = destination.join(DATABASE_FILE_NAME);
        assert!(restored_database.is_file());
        let restored_blobs = FileBlobStore::new(destination.join(BLOB_DIRECTORY_NAME), FixedKeys);
        assert_eq!(
            storage_core::BlobStore::get(
                &restored_blobs,
                WORKSPACE,
                BlobPurpose::AggregateState,
                &blob,
            )
            .expect("the restored blob decrypts"),
            b"{\"value\":42}"
        );

        let connection =
            rusqlite::Connection::open(&restored_database).expect("inspect the restore");
        let workspaces: i64 = connection
            .query_row("SELECT COUNT(*) FROM workspaces", [], |row| row.get(0))
            .expect("count workspaces");
        assert_eq!(workspaces, 1);
        let grants: i64 = connection
            .query_row("SELECT COUNT(*) FROM capability_grants", [], |row| {
                row.get(0)
            })
            .expect("count grants");
        assert_eq!(grants, 0, "live authority is never restored");
    }

    #[test]
    fn the_filtered_snapshot_drops_runtime_local_tables_and_keeps_workspace_rows() {
        let installation = install();
        create_workspace(&installation.store);
        let connection =
            rusqlite::Connection::open(installation._directory.path().join(DATABASE_FILE_NAME))
                .expect("inspect the store");
        connection
            .execute(
                "INSERT INTO runtimes (runtime_id, device_identity_json, runtime_version, platform, architecture, roles_json, trust_zone, availability, startup_policy, resource_capacity_json, last_seen, version) VALUES ('runtime-backup', '{}', '0.1.0', 'linux', 'x86_64', '[]', 'LOCAL', 'ONLINE', 'MANUAL', '{}', '2026-10-20T10:00:00Z', 1)",
                [],
            )
            .expect("insert the runtime row");
        connection
            .execute(
                "INSERT INTO provider_circuit_states (runtime_id, provider_kind, provider_ref, status, consecutive_failures, updated_at, version) VALUES ('runtime-backup', 'CAPABILITY', 'provider-backup', 'CLOSED', 0, '2026-10-20T10:00:00Z', 1)",
                [],
            )
            .expect("insert the local circuit state");

        let snapshot_path = installation._directory.path().join("snapshot.sqlite3");
        let summary = build_filtered_snapshot(
            &installation._directory.path().join(DATABASE_FILE_NAME),
            &snapshot_path,
            WORKSPACE,
        )
        .expect("the filtered snapshot is built");
        assert_eq!(summary.schema_version, crate::SCHEMA_VERSION);
        assert_eq!(
            summary
                .dropped_local_row_counts
                .get("provider_circuit_states"),
            Some(&1)
        );

        let snapshot = rusqlite::Connection::open(&snapshot_path).expect("open the snapshot");
        let circuits: i64 = snapshot
            .query_row("SELECT COUNT(*) FROM provider_circuit_states", [], |row| {
                row.get(0)
            })
            .expect("count circuits");
        assert_eq!(circuits, 0, "local provider state is not carried");
        let workspaces: i64 = snapshot
            .query_row("SELECT COUNT(*) FROM workspaces", [], |row| row.get(0))
            .expect("count workspaces");
        assert_eq!(workspaces, 1, "workspace rows are carried");
        let triggers: i64 = snapshot
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'immutable_workspace_backup_manifest_update'",
                [],
                |row| row.get(0),
            )
            .expect("count triggers");
        assert_eq!(triggers, 1, "the snapshot keeps the source schema guards");
    }

    #[test]
    fn snapshot_contains_only_the_requested_workspace_and_its_events() {
        let installation = install();
        create_workspace_named(&installation.store, "workspace-a", "event-workspace-a");
        create_workspace_named(&installation.store, "workspace-b", "event-workspace-b");

        let database_path = installation._directory.path().join(DATABASE_FILE_NAME);
        let source = rusqlite::Connection::open(&database_path).expect("open the source store");
        for (workspace_id, bytes) in [
            ("workspace-a", b"workspace-a-blob".as_slice()),
            ("workspace-b", b"workspace-b-blob".as_slice()),
        ] {
            source
                .execute(
                    "INSERT INTO resource_content_blob_registry (workspace_id, digest, size_bytes, media_type, created_at, state) VALUES (?1, ?2, ?3, 'application/octet-stream', '2026-10-20T10:00:00Z', 'TRACKED')",
                    params![workspace_id, digest_bytes(bytes), bytes.len() as i64],
                )
                .expect("seed a Workspace-owned content blob registry row");
        }

        let snapshot_path = installation._directory.path().join("workspace-a.sqlite3");
        let summary = build_filtered_snapshot(&database_path, &snapshot_path, "workspace-a")
            .expect("the Workspace snapshot is built");
        assert_eq!(summary.schema_version, crate::SCHEMA_VERSION);

        // A post-copy live registry change must not alter blob candidates
        // associated with the already-created database snapshot.
        source
            .execute(
                "DELETE FROM resource_content_blob_registry WHERE workspace_id = 'workspace-a'",
                [],
            )
            .expect("change the live Workspace registry after snapshot creation");
        let post_snapshot_digest = digest_bytes(b"workspace-a-post-snapshot-blob");
        source
            .execute(
                "INSERT INTO resource_content_blob_registry (workspace_id, digest, size_bytes, media_type, created_at, state) VALUES ('workspace-a', ?1, ?2, 'application/octet-stream', '2026-10-20T10:00:00Z', 'TRACKED')",
                params![post_snapshot_digest, b"workspace-a-post-snapshot-blob".len() as i64],
            )
            .expect("add a live registry row after snapshot creation");

        let snapshot = rusqlite::Connection::open(&snapshot_path).expect("open the snapshot");
        let workspaces: Vec<String> = snapshot
            .prepare("SELECT workspace_id FROM workspaces ORDER BY workspace_id")
            .expect("prepare Workspace query")
            .query_map([], |row| row.get(0))
            .expect("query Workspaces")
            .collect::<Result<_, _>>()
            .expect("read Workspaces");
        assert_eq!(workspaces, vec!["workspace-a"]);

        let event_workspaces: Vec<String> = snapshot
            .prepare("SELECT DISTINCT workspace_id FROM domain_events ORDER BY workspace_id")
            .expect("prepare event query")
            .query_map([], |row| row.get(0))
            .expect("query event Workspaces")
            .collect::<Result<_, _>>()
            .expect("read event Workspaces");
        assert_eq!(event_workspaces, vec!["workspace-a"]);
        assert!(
            foreign_key_violations(&snapshot)
                .expect("check Workspace snapshot foreign keys")
                .is_empty()
        );

        let blob_candidates = &summary.blob_ref_candidates;
        let requested_digest = digest_bytes(b"workspace-a-blob");
        let foreign_digest = digest_bytes(b"workspace-b-blob");
        assert!(
            blob_candidates
                .iter()
                .any(|candidate| candidate.digest == requested_digest)
        );
        assert!(
            !blob_candidates
                .iter()
                .any(|candidate| candidate.digest == foreign_digest),
            "another Workspace's registry row cannot nominate its blob"
        );
        assert!(
            !blob_candidates
                .iter()
                .any(|candidate| candidate.digest == post_snapshot_digest),
            "a post-snapshot live registry row cannot alter the candidate set"
        );
        let retained_registry_rows: i64 = snapshot
            .query_row(
                "SELECT COUNT(*) FROM resource_content_blob_registry",
                [],
                |row| row.get(0),
            )
            .expect("count excluded registry rows in the final snapshot");
        assert_eq!(retained_registry_rows, 0);
    }

    #[test]
    fn snapshot_drops_resumable_uploads_and_their_chunk_receipts() {
        let installation = install();
        create_workspace(&installation.store);
        let database_path = installation._directory.path().join(DATABASE_FILE_NAME);
        let connection = rusqlite::Connection::open(&database_path).expect("inspect the store");

        for (upload_id, state) in [
            ("upload-open", "OPEN"),
            ("upload-received", "CONTENT_RECEIVED"),
            ("upload-failed", "FAILED"),
        ] {
            connection
                .execute(
                    "INSERT INTO resource_upload_sessions (upload_id, workspace_id, display_name, media_type, expected_size_bytes, expected_digest, chunk_size_bytes, state, expires_at, parent_revision_ids_json, created_at) VALUES (?1, ?2, ?3, 'application/octet-stream', 4, ?4, 4, ?5, '2026-10-21T10:00:00Z', '[]', '2026-10-20T10:00:00Z')",
                    params![upload_id, WORKSPACE, upload_id, digest_bytes(upload_id.as_bytes()), state],
                )
                .expect("seed a Workspace upload state");
            if state == "OPEN" {
                let chunk_digest = digest_bytes(upload_id.as_bytes());
                connection
                    .execute(
                        "INSERT INTO resource_upload_chunk_blob_registry (workspace_id, digest, size_bytes, created_at, state) VALUES (?1, ?2, 4, '2026-10-20T10:00:00Z', 'TRACKED')",
                        params![WORKSPACE, chunk_digest],
                    )
                    .expect("track a temporary upload chunk object");
                connection
                    .execute(
                        "INSERT INTO resource_upload_chunks (upload_id, chunk_index, start_offset, end_offset_exclusive, sha256, temporary_blob_ref, received_at) VALUES (?1, 0, 0, 4, ?2, ?3, '2026-10-20T10:00:00Z')",
                        params![upload_id, chunk_digest, chunk_digest],
                    )
                    .expect("seed upload chunk metadata");
                connection
                    .execute(
                        "INSERT INTO resource_upload_chunk_requests (upload_id, request_id, chunk_index, request_payload_digest, created_at) VALUES (?1, ?2, 0, ?3, '2026-10-20T10:00:00Z')",
                        params![upload_id, format!("request-{upload_id}"), digest_bytes(upload_id.as_bytes())],
                    )
                    .expect("seed the upload chunk request receipt");
            }
        }
        drop(connection);

        let snapshot_path = installation._directory.path().join("uploads.sqlite3");
        build_filtered_snapshot(&database_path, &snapshot_path, WORKSPACE)
            .expect("build the Workspace snapshot");
        let snapshot = rusqlite::Connection::open(&snapshot_path).expect("open the snapshot");

        let upload_states: Vec<(String, String)> = snapshot
            .prepare("SELECT upload_id, state FROM resource_upload_sessions ORDER BY upload_id")
            .expect("prepare upload state query")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query upload states")
            .collect::<Result<_, _>>()
            .expect("read upload states");
        assert_eq!(
            upload_states,
            vec![("upload-failed".to_owned(), "FAILED".to_owned())]
        );

        for table in ["resource_upload_chunks", "resource_upload_chunk_requests"] {
            let count: i64 = snapshot
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count upload child receipts");
            assert_eq!(
                count, 0,
                "active upload child state is removed from {table}"
            );
        }
        assert!(
            foreign_key_violations(&snapshot)
                .expect("check upload snapshot foreign keys")
                .is_empty()
        );
        let snapshot_bytes = fs::read(snapshot_path).expect("read the filtered snapshot");
        assert!(!contains_bytes(&snapshot_bytes, b"temporary-upload-open"));
        assert!(!contains_bytes(
            &snapshot_bytes,
            b"temporary-upload-received"
        ));
    }

    #[test]
    fn verification_rejects_a_corrupt_archive() {
        let installation = install();
        create_workspace(&installation.store);
        write_blob(&installation, b"payload");
        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("corrupt"))
            .expect("the backup is created");
        let archive = PathBuf::from(&outcome.archive_path);
        let mut bytes = fs::read(&archive).expect("read the archive");
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        fs::write(&archive, &bytes).expect("corrupt the archive");
        assert!(matches!(
            service.verify_backup(&archive, &BackupPassphrase::new(PASSPHRASE)),
            Err(StoreError::Integrity(_))
        ));
    }

    #[test]
    fn verification_rejects_the_wrong_passphrase() {
        let installation = install();
        create_workspace(&installation.store);
        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("wrong-key"))
            .expect("the backup is created");
        assert!(matches!(
            service.verify_backup(
                Path::new(&outcome.archive_path),
                &BackupPassphrase::new("not the passphrase")
            ),
            Err(StoreError::Integrity(_))
        ));
    }

    #[test]
    fn a_failed_restore_leaves_the_destination_untouched() {
        let installation = install();
        create_workspace(&installation.store);
        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("partial"))
            .expect("the backup is created");
        let archive = PathBuf::from(&outcome.archive_path);
        let mut bytes = fs::read(&archive).expect("read the archive");
        bytes.truncate(bytes.len() / 2);
        fs::write(&archive, &bytes).expect("truncate the archive");

        let destination = installation._directory.path().join("restored-partial");
        assert!(matches!(
            service.restore_backup(
                &archive,
                &BackupPassphrase::new(PASSPHRASE),
                &destination,
                &FixedKeys,
                None,
            ),
            Err(StoreError::Integrity(_))
        ));
        assert!(
            !destination.exists(),
            "a rejected restore never creates the destination"
        );
    }

    #[test]
    fn a_restore_refuses_a_non_empty_destination() {
        let installation = install();
        create_workspace(&installation.store);
        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("occupied"))
            .expect("the backup is created");
        let destination = installation._directory.path().join("occupied");
        fs::create_dir(&destination).expect("create the destination");
        fs::write(destination.join("owner.txt"), b"owner data").expect("owner file");

        assert!(matches!(
            service.restore_backup(
                Path::new(&outcome.archive_path),
                &BackupPassphrase::new(PASSPHRASE),
                &destination,
                &FixedKeys,
                None,
            ),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(
            fs::read(destination.join("owner.txt")).expect("owner file survives"),
            b"owner data"
        );
    }

    #[test]
    fn a_restore_refuses_a_live_runtime_lock() {
        let installation = install();
        create_workspace(&installation.store);
        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("live-daemon"))
            .expect("the backup is created");
        let destination = installation._directory.path().join("live");
        fs::create_dir(&destination).expect("create the destination");
        let lock_path = destination.join("runtime.lock");
        let lock = fs::File::create(&lock_path).expect("create the lock file");
        lock.lock_exclusive().expect("hold the runtime lock");

        assert!(matches!(
            service.restore_backup(
                Path::new(&outcome.archive_path),
                &BackupPassphrase::new(PASSPHRASE),
                &destination,
                &FixedKeys,
                Some(&lock_path),
            ),
            Err(StoreError::Busy)
        ));
        assert!(
            !destination.join(DATABASE_FILE_NAME).exists(),
            "a refused restore never writes the destination"
        );
    }

    #[test]
    fn the_upgrade_check_refuses_an_unknown_schema_version() {
        let installation = install();
        let service = LocalBackupService::new(installation._directory.path());
        assert!(
            service
                .check_upgrade_compatibility()
                .expect("version")
                .is_compatible()
        );

        let connection =
            rusqlite::Connection::open(installation._directory.path().join(DATABASE_FILE_NAME))
                .expect("inspect the store");
        connection
            .pragma_update(None, "user_version", crate::SCHEMA_VERSION + 1)
            .expect("raise the schema version");
        let compatibility = service
            .check_upgrade_compatibility()
            .expect("the compatibility verdict");
        assert!(!compatibility.is_compatible());
        assert!(compatibility.reason().contains("newer"));
    }

    #[test]
    fn a_restore_refuses_a_manifest_that_declares_a_foreign_schema() {
        let installation = install();
        create_workspace(&installation.store);
        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("foreign-schema"))
            .expect("the backup is created");
        let archive = PathBuf::from(&outcome.archive_path);
        let mut manifest =
            read_container_manifest(&archive, PASSPHRASE).expect("read the manifest");
        manifest.schema_version = crate::SCHEMA_VERSION + 1;
        let snapshot = installation._directory.path().join("foreign.sqlite3");
        fs::copy(
            installation._directory.path().join(DATABASE_FILE_NAME),
            &snapshot,
        )
        .expect("copy the database");
        assert!(matches!(
            verify_restored_snapshot(&snapshot, &manifest),
            Err(StoreError::CorruptSchema(_))
        ));
    }

    #[test]
    fn excluded_secrets_and_local_locators_never_appear_in_backup_payloads() {
        let installation = install();
        create_workspace(&installation.store);
        create_workspace_named(
            &installation.store,
            "workspace-native-handle-canary",
            "event-native-handle-canary-workspace",
        );

        let secret_store_canary = "secretstore-token-canary-8f21";
        let native_locator_canary = "native-locator-canary-C:\\private\\agent.sock";
        let native_session_handle_canary = "native-session-handle-canary-6b2d";
        let foreign_workspace_content_canary = "foreign-workspace-conversation-canary";
        let token_canary = "provider-token-canary-lc-0042";
        let filesystem_instance_canary = "filesystem-canary";
        let raw_file_id_canary = "raw-file-id-canary";
        let key_material = sha256(WORKSPACE.as_bytes());
        let key_material_canary = format!(
            "key-material-canary:{}",
            key_material
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        let canaries = [
            secret_store_canary.as_bytes(),
            native_locator_canary.as_bytes(),
            native_session_handle_canary.as_bytes(),
            foreign_workspace_content_canary.as_bytes(),
            token_canary.as_bytes(),
            PASSPHRASE.as_bytes(),
            &key_material,
            key_material_canary.as_bytes(),
            filesystem_instance_canary.as_bytes(),
            raw_file_id_canary.as_bytes(),
        ];

        let database_path = installation._directory.path().join(DATABASE_FILE_NAME);
        let mut connection = rusqlite::Connection::open(&database_path).expect("inspect the store");
        let response_json = serde_json::json!({
            "secret_store": secret_store_canary,
            "provider_token": token_canary,
            "passphrase": PASSPHRASE,
            "key_material": key_material_canary,
        });
        connection
            .execute(
                "INSERT INTO request_dedup (principal_id, request_id, request_digest, response_json, created_at) VALUES ('local-canary', 'canary-request', ?1, ?2, '2026-10-20T10:00:00Z')",
                params![
                    digest_bytes(b"canary request"),
                    serde_json::to_string(&response_json).expect("encode canary response"),
                ],
            )
            .expect("seed a generic deduplication response canary");
        connection
            .execute(
                "INSERT INTO agent_registry_cache (registry_agent_id, source_registry, metadata_json, observed_at) VALUES ('canary-agent', 'test-registry', ?1, '2026-10-20T10:00:00Z')",
                params![serde_json::to_string(&serde_json::json!({
                    "private_locator": native_locator_canary,
                }))
                .expect("encode locator canary")],
            )
            .expect("seed local agent metadata canary");

        let transaction = connection
            .transaction()
            .expect("begin the local binding fixture transaction");
        transaction
            .execute(
                "INSERT INTO runtimes (runtime_id, device_identity_json, runtime_version, platform, architecture, roles_json, trust_zone, availability, startup_policy, current_incarnation_id, resource_capacity_json, last_seen, version) VALUES ('runtime-locator-canary', '{}', '0.1.0', 'windows', 'x86_64', '[]', 'LOCAL', 'ONLINE', 'MANUAL', 'incarnation-locator-canary', '{}', '2026-10-20T10:00:00Z', 1)",
                [],
            )
            .expect("seed a Runtime for a valid local locator binding");
        transaction
            .execute(
                "INSERT INTO runtime_incarnations (runtime_incarnation_id, runtime_id, process_started_at, litecowork_version, recovered_from_unclean_shutdown, recovery_state, version) VALUES ('incarnation-locator-canary', 'runtime-locator-canary', '2026-10-20T10:00:00Z', '0.1.0', 0, 'READY', 1)",
                [],
            )
            .expect("seed the Runtime incarnation for the local locator binding");
        transaction
            .execute(
                "INSERT INTO agent_profiles (agent_profile_id, provider_key, display_name, discovered_at) VALUES ('profile-native-handle-canary', 'test-provider', 'Native handle canary', '2026-10-20T10:00:00Z')",
                [],
            )
            .expect("seed an agent profile for the native session handle");
        transaction
            .execute(
                "INSERT INTO agent_endpoints (endpoint_id, agent_profile_id, protocol, topology, protocol_version, capabilities_json) VALUES ('endpoint-native-handle-canary', 'profile-native-handle-canary', 'ACP', 'PROCESS_ADAPTER', '1', '{}')",
                [],
            )
            .expect("seed an endpoint for the native session handle");
        transaction
            .execute(
                "INSERT INTO agent_bindings (agent_binding_id, workspace_id, agent_profile_id, runtime_id, endpoint_selection_policy_json, auth_ref, configuration_json, enabled, lead_eligible, created_at) VALUES ('binding-native-handle-canary', 'workspace-native-handle-canary', 'profile-native-handle-canary', 'runtime-locator-canary', '{}', NULL, '{}', 0, 0, '2026-10-20T10:00:00Z')",
                [],
            )
            .expect("seed a Workspace-owned binding for the native session handle");
        transaction
            .execute(
                "INSERT INTO conversations (conversation_id, workspace_id, title, active_agent_binding_id, created_at) VALUES ('conversation-native-handle-canary', 'workspace-native-handle-canary', 'Native handle canary', 'binding-native-handle-canary', '2026-10-20T10:00:00Z')",
                [],
            )
            .expect("seed the Conversation for the native session handle");
        transaction
            .execute(
                "INSERT INTO conversation_messages (message_id, conversation_id, author_json, role, agent_binding_id, turn_id, content_json, resource_refs_json, created_at) VALUES ('message-native-handle-canary', 'conversation-native-handle-canary', '{\"kind\":\"USER\",\"principal_id\":\"owner-local\"}', 'USER', NULL, 'turn-native-handle-canary', '[{\"kind\":\"TEXT\",\"text\":\"foreign-workspace-conversation-canary\"}]', '[]', '2026-10-20T10:00:00Z')",
                [],
            )
            .expect("seed the USER message for the native session turn");
        transaction
            .execute(
                "INSERT INTO conversation_turns (turn_id, conversation_id, user_message_id, status, created_at) VALUES ('turn-native-handle-canary', 'conversation-native-handle-canary', 'message-native-handle-canary', 'RUNNING', '2026-10-20T10:00:00Z')",
                [],
            )
            .expect("seed the running Conversation turn for the native session handle");
        transaction
            .execute(
                "INSERT INTO agent_host_instances (host_instance_id, runtime_id, runtime_incarnation_id, agent_profile_id, endpoint_id, hosting_mode, state, process_identity_ref, ownership, started_at, last_used_at, idle_since) VALUES ('host-native-handle-canary', 'runtime-locator-canary', 'incarnation-locator-canary', 'profile-native-handle-canary', 'endpoint-native-handle-canary', 'LOCAL_PER_SESSION', 'BUSY', NULL, 'LITECOWORK', '2026-10-20T10:00:00Z', '2026-10-20T10:00:00Z', NULL)",
                [],
            )
            .expect("seed the Runtime-local host for the native session handle");
        transaction
            .execute(
                "INSERT INTO agent_sessions (agent_session_id, workspace_id, scope_kind, conversation_id, conversation_turn_id, agent_binding_id, endpoint_id, runtime_id, runtime_incarnation_id, status, started_at) VALUES ('session-native-handle-canary', 'workspace-native-handle-canary', 'CONVERSATION', 'conversation-native-handle-canary', 'turn-native-handle-canary', 'binding-native-handle-canary', 'endpoint-native-handle-canary', 'runtime-locator-canary', 'incarnation-locator-canary', 'ACTIVE', '2026-10-20T10:00:00Z')",
                [],
            )
            .expect("seed the Workspace session for the native session handle");
        transaction
            .execute(
                "UPDATE conversation_turns SET agent_session_id = 'session-native-handle-canary' WHERE turn_id = 'turn-native-handle-canary'",
                [],
            )
            .expect("bind the turn to its exact AgentSession");
        transaction
            .execute(
                "INSERT INTO agent_session_host_bindings (agent_session_id, host_instance_id, native_session_ref, bound_at) VALUES ('session-native-handle-canary', 'host-native-handle-canary', ?1, '2026-10-20T10:00:00Z')",
                params![native_session_handle_canary],
            )
            .expect("seed the opaque native session handle in its Runtime-local binding");
        let (runtime_id, runtime_incarnation_id): (String, String) = transaction
            .query_row(
                "SELECT runtime_id, current_incarnation_id FROM runtimes WHERE runtime_id = 'runtime-locator-canary'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the installation has a current Runtime incarnation");
        transaction
            .execute(
                "INSERT INTO resources (resource_id, workspace_id, kind, provider_identity_json, display_name, sensitivity, provenance_json, created_at, updated_at) VALUES ('resource-locator-canary', ?1, 'FILE', '{}', 'Locator canary', 'PERSONAL', '{}', '2026-10-20T10:00:00Z', '2026-10-20T10:00:00Z')",
                params![WORKSPACE],
            )
            .expect("seed a resource for a valid local locator binding");
        transaction
            .execute(
                "INSERT INTO resource_locations (location_id, resource_id, runtime_id, provider_ref, locator_ref_id, availability, writable, observed_at) VALUES ('location-locator-canary', 'resource-locator-canary', ?1, 'test.local', 'locator-ref-canary', 'AVAILABLE', 0, '2026-10-20T10:00:00Z')",
                params![runtime_id],
            )
            .expect("seed a ResourceLocation for the local locator canary");
        transaction
            .execute(
                "INSERT INTO resource_location_bindings (location_id, locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at) VALUES ('location-locator-canary', 'locator-ref-canary', ?1, ?2, ?3, '2026-10-20T10:00:00Z')",
                params![runtime_id, runtime_incarnation_id, native_locator_canary],
            )
            .expect("seed a valid Runtime-local locator binding");
        transaction
            .execute(
                "INSERT INTO file_identity_bindings (location_id, runtime_id, runtime_incarnation_id, raw_filesystem_instance_id, raw_file_id, platform_kind, observed_at) VALUES ('location-locator-canary', ?1, ?2, ?3, ?4, 'TEST', '2026-10-20T10:00:00Z')",
                params![runtime_id, runtime_incarnation_id, filesystem_instance_canary, raw_file_id_canary],
            )
            .expect("seed Runtime-local raw file identity canaries");
        transaction
            .commit()
            .expect("commit the local locator canary fixture");
        drop(connection);

        let staged_snapshot = installation
            ._directory
            .path()
            .join("canary-staged-snapshot.sqlite3");
        build_filtered_snapshot(&database_path, &staged_snapshot, WORKSPACE)
            .expect("build a Workspace-filtered staged snapshot");
        let snapshot_bytes = fs::read(&staged_snapshot).expect("read the staged snapshot");
        for canary in canaries {
            assert!(
                !contains_bytes(&snapshot_bytes, canary),
                "excluded canary {:?} never appears in the staged snapshot",
                String::from_utf8_lossy(canary)
            );
        }
        let snapshot = rusqlite::Connection::open(&staged_snapshot)
            .expect("open the filtered snapshot for Workspace isolation checks");
        let foreign_conversation_count: i64 = snapshot
            .query_row(
                "SELECT COUNT(*) FROM conversations WHERE workspace_id = 'workspace-native-handle-canary'",
                [],
                |row| row.get(0),
            )
            .expect("count foreign-Workspace Conversations in the archive snapshot");
        assert_eq!(foreign_conversation_count, 0);

        let service = LocalBackupService::new(installation._directory.path());
        let outcome = service
            .create_backup(&FixedKeys, &request("no-secret"))
            .expect("the backup is created");
        assert!(!outcome.archive_path.contains(PASSPHRASE));
        let archive_path = PathBuf::from(&outcome.archive_path);
        let archive_bytes = fs::read(&archive_path).expect("read the archive");
        let (manifest, _header, payloads) =
            read_container(&archive_path, PASSPHRASE).expect("decrypt all payloads");
        let manifest_bytes = serde_json::to_vec(&manifest).expect("serialize the manifest");
        let staging = tempfile::tempdir().expect("create extraction directory");
        extract_container(&archive_path, PASSPHRASE, staging.path(), &manifest)
            .expect("extract authenticated payloads");

        for canary in canaries {
            assert!(
                !contains_bytes(&archive_bytes, canary),
                "excluded canary {:?} never appears in the encrypted archive",
                String::from_utf8_lossy(canary)
            );
            assert!(
                !contains_bytes(&manifest_bytes, canary),
                "excluded canary {:?} never appears in the manifest",
                String::from_utf8_lossy(canary)
            );
            for payload in &payloads {
                assert!(
                    !contains_bytes(payload, canary),
                    "excluded canary {:?} never appears in a decrypted payload",
                    String::from_utf8_lossy(canary)
                );
            }
        }

        let mut extracted_paths = vec![staging.path().join(DATABASE_FILE_NAME)];
        extracted_paths.extend(
            manifest
                .blobs
                .iter()
                .map(|blob| staging.path().join(&blob.relative_path)),
        );
        for path in extracted_paths {
            let extracted = fs::read(&path).expect("read every extracted payload file");
            for canary in canaries {
                assert!(
                    !contains_bytes(&extracted, canary),
                    "excluded canary {:?} never appears in extracted file {}",
                    String::from_utf8_lossy(canary),
                    path.display()
                );
            }
        }
    }

    #[test]
    fn a_failed_backup_leaves_no_usable_archive_or_staging_area() {
        let installation = install();
        create_workspace(&installation.store);
        let service = LocalBackupService::new(installation._directory.path());
        let backup_directory = installation._directory.path().join("backups");
        let mut failed_request = request("failed-container");
        // Force container-key derivation to fail after the database snapshot and
        // referenced blobs have been staged. This is deterministic on every OS and
        // still exercises the failure cleanup path without relying on Unix chmod.
        failed_request.passphrase = BackupPassphrase::new("");
        let result = service.create_backup(&FixedKeys, &failed_request);

        assert!(
            result.is_err(),
            "an invalid container passphrase fails backup creation"
        );
        assert!(
            !backup_directory.join("failed-container.lcbbackup").exists(),
            "a failed backup leaves no published archive"
        );
        assert!(
            !backup_directory
                .join("failed-container.lcbbackup.partial")
                .exists(),
            "a failed backup leaves no partial archive"
        );
        assert!(
            !installation
                ._directory
                .path()
                .join(".backup-staging-failed-container")
                .exists(),
            "a failed backup leaves no staging area"
        );
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        if needle.is_empty() || haystack.len() < needle.len() {
            return false;
        }
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }
}
