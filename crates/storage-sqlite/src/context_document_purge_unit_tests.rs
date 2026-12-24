#[cfg(test)]
mod tests {
    use super::*;
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use std::{
        path::{Path, PathBuf},
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        time::Duration,
    };
    use storage_core::{
        BlobPurpose, BlobRef, BlobStore, ContextDocumentPurgeStore,
        ContextDocumentStatusEventContext, EventDraft, ResourceRecord, ResourceRevisionRecord,
        ResourceStore, ResourceUploadSessionRecord, ResourceUploadState, StoreError,
        WorkspaceCreateRequest,
    };
    use zeroize::Zeroizing;

    const WORKSPACE: &str = "workspace-purge-blob-boundary";
    const OWNER: &str = "owner-purge-blob-boundary";
    const CREATED_AT: &str = "2026-10-15T10:00:00Z";
    const CONTEXT_ADDED_AT: &str = "2026-10-15T10:00:02Z";
    const GC_AT: &str = "2099-01-01T00:00:00Z";

    struct BoundaryTestKeys;

    impl WorkspaceBlobKeyProvider for BoundaryTestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([41_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob(
                    "unknown transaction-boundary test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    struct BoundaryBlobStore {
        inner: Arc<FileBlobStore<BoundaryTestKeys>>,
        database_path: PathBuf,
        calls: AtomicUsize,
        resource_gets: AtomicUsize,
        violations: AtomicUsize,
        reject_next_put_by_version_update: AtomicBool,
        raced_resource: Mutex<Option<(String, u64)>>,
        last_aggregate_state_digest: Mutex<Option<String>>,
    }

    impl BoundaryBlobStore {
        fn new(root: &Path, database_path: PathBuf) -> Self {
            Self {
                inner: Arc::new(FileBlobStore::new(root, BoundaryTestKeys)),
                database_path,
                calls: AtomicUsize::new(0),
                resource_gets: AtomicUsize::new(0),
                violations: AtomicUsize::new(0),
                reject_next_put_by_version_update: AtomicBool::new(false),
                raced_resource: Mutex::new(None),
                last_aggregate_state_digest: Mutex::new(None),
            }
        }

        fn arm_resource_version_race(&self, resource_id: &str, expected_version: u64) {
            *self
                .raced_resource
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some((resource_id.to_owned(), expected_version));
            self.reject_next_put_by_version_update
                .store(true, Ordering::SeqCst);
        }

        fn verify_no_sql_writer_transaction(&self) -> Result<(), StoreError> {
            let connection = Connection::open(&self.database_path).map_err(|error| {
                StoreError::Blob(format!("open BlobStore boundary probe: {error}"))
            })?;
            connection.busy_timeout(Duration::ZERO).map_err(|error| {
                StoreError::Blob(format!("configure BlobStore boundary probe: {error}"))
            })?;
            match connection.execute_batch("BEGIN IMMEDIATE") {
                Ok(()) => {
                    connection.execute_batch("ROLLBACK").map_err(|error| {
                        StoreError::Blob(format!("rollback BlobStore boundary probe: {error}"))
                    })?;
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
                Err(error) => {
                    self.violations.fetch_add(1, Ordering::SeqCst);
                    Err(StoreError::Blob(format!(
                        "BlobStore I/O ran while the SQLite writer transaction was open: {error}"
                    )))
                }
            }
        }

        fn race_resource_version_if_armed(&self) -> Result<(), StoreError> {
            if !self
                .reject_next_put_by_version_update
                .swap(false, Ordering::SeqCst)
            {
                return Ok(());
            }
            let (resource_id, expected_version) = self
                .raced_resource
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .expect("armed version race has a Resource identity and version");
            let connection = Connection::open(&self.database_path).map_err(map_database_error)?;
            let changed = connection
                .execute(
                    "UPDATE resources SET version = version + 1, updated_at = '2026-10-15T10:00:03Z'
                     WHERE workspace_id = ?1 AND resource_id = ?2 AND version = ?3",
                    params![
                        WORKSPACE,
                        resource_id,
                        to_sql_i64(expected_version, "raced Resource version")?,
                    ],
                )
                .map_err(map_database_error)?;
            if changed != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: None,
                });
            }
            Ok(())
        }
    }

    impl BlobStore for BoundaryBlobStore {
        fn put(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            bytes: &[u8],
            media_type: &str,
        ) -> Result<BlobRef, StoreError> {
            self.verify_no_sql_writer_transaction()?;
            let blob = self.inner.put(workspace_id, purpose, bytes, media_type)?;
            if purpose == BlobPurpose::AggregateState {
                *self
                    .last_aggregate_state_digest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(blob.digest.clone());
                self.race_resource_version_if_armed()?;
            }
            Ok(blob)
        }

        fn get(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            blob: &BlobRef,
        ) -> Result<Vec<u8>, StoreError> {
            if purpose == BlobPurpose::Resource {
                self.resource_gets.fetch_add(1, Ordering::SeqCst);
            }
            self.verify_no_sql_writer_transaction()?;
            self.inner.get(workspace_id, purpose, blob)
        }

        fn remove(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            blob: &BlobRef,
        ) -> Result<(), StoreError> {
            self.inner.remove(workspace_id, purpose, blob)
        }

        fn resource_index_token(
            &self,
            workspace_id: &str,
            key_version: Option<u32>,
            normalized_term: &str,
        ) -> Result<(u32, String), StoreError> {
            self.inner
                .resource_index_token(workspace_id, key_version, normalized_term)
        }

        fn resource_index_tokens(
            &self,
            workspace_id: &str,
            key_version: Option<u32>,
            normalized_terms: &[String],
        ) -> Result<(u32, Vec<String>), StoreError> {
            self.inner
                .resource_index_tokens(workspace_id, key_version, normalized_terms)
        }
    }

    struct PurgeFixture {
        directory: tempfile::TempDir,
        blobs: Arc<BoundaryBlobStore>,
        store: SqliteWorkspaceStore,
    }

    fn fixture() -> PurgeFixture {
        let directory = tempfile::tempdir().expect("create temporary purge fixture");
        let database_path = directory.path().join("state").join("state.sqlite3");
        let blobs = Arc::new(BoundaryBlobStore::new(
            &directory.path().join("blobs"),
            database_path,
        ));
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            blobs.clone(),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("open temporary purge fixture");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: WORKSPACE.to_owned(),
                name: "Blob boundary test Workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "event-create-purge-boundary-workspace".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: CREATED_AT.to_owned(),
                    correlation_id: "correlation-create-purge-boundary-workspace".to_owned(),
                    causation_id: None,
                    recorded_at: CREATED_AT.to_owned(),
                },
            })
            .expect("create fixture Workspace");
        PurgeFixture {
            directory,
            blobs,
            store,
        }
    }

    fn event(event_id: &str, timestamp: &str) -> ContextDocumentStatusEventContext {
        ContextDocumentStatusEventContext {
            event_id: event_id.to_owned(),
            origin_runtime_id: "runtime-local".to_owned(),
            hlc_timestamp: timestamp.to_owned(),
            correlation_id: format!("correlation-{event_id}"),
            causation_id: None,
            recorded_at: timestamp.to_owned(),
        }
    }

    fn create_context_resource(
        fixture: &PurgeFixture,
        resource_id: &str,
        revision_id: &str,
        content: &[u8],
    ) -> (String, String) {
        let content_digest = digest(content);
        let resource = ResourceRecord {
            resource_id: resource_id.to_owned(),
            workspace_id: WORKSPACE.to_owned(),
            kind: "FILE".to_owned(),
            provider_identity: json!({}),
            identity_digest: None,
            display_name: format!("{resource_id}.txt"),
            current_revision_id: Some(revision_id.to_owned()),
            sensitivity: "PERSONAL".to_owned(),
            provenance: json!({"source_inputs": [], "transformations": [], "tool_reports": []}),
            created_at: CREATED_AT.to_owned(),
            updated_at: CREATED_AT.to_owned(),
            version: 1,
        };
        let revision = ResourceRevisionRecord {
            resource_revision_id: revision_id.to_owned(),
            resource_id: resource_id.to_owned(),
            parent_revision_ids: Vec::new(),
            provider_revision: None,
            content_digest: Some(content_digest.clone()),
            size_bytes: Some(content.len() as u64),
            media_type: Some("text/plain".to_owned()),
            observed_at: CREATED_AT.to_owned(),
            created_by: json!({"kind": "USER", "principal_id": OWNER}),
        };
        let event_id = format!("event-create-{resource_id}");
        fixture
            .store
            .create_resource(
                WorkspaceCreateRequest {
                    principal_id: OWNER.to_owned(),
                    request_id: format!("request-create-{resource_id}"),
                    request_payload: json!({
                        "operation": "resource.create.v1",
                        "workspace_id": WORKSPACE,
                        "resource_id": resource_id,
                        "upload_id": format!("fixture-upload-{resource_id}"),
                    }),
                },
                resource.clone(),
                revision,
                EventDraft {
                    event_id: event_id.clone(),
                    workspace_id: WORKSPACE.to_owned(),
                    entity_type: "Resource".to_owned(),
                    entity_id: resource_id.to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    entity_revision: 1,
                    hlc_timestamp: CREATED_AT.to_owned(),
                    correlation_id: format!("correlation-{event_id}"),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "resource.created.v1".to_owned(),
                    payload: json!({
                        "resource_id": resource_id,
                        "workspace_id": WORKSPACE,
                        "kind": "FILE",
                        "provenance": resource.provenance,
                        "aggregate_version": 1,
                    }),
                    recorded_at: CREATED_AT.to_owned(),
                },
                content.to_vec(),
            )
            .expect("create managed Resource content");
        let database_path = fixture.directory.path().join("state").join("state.sqlite3");
        Connection::open(database_path)
            .expect("open fixture Resource database")
            .execute(
                "UPDATE resources SET context_document_json = ?1, updated_at = ?2, version = 2
                 WHERE workspace_id = ?3 AND resource_id = ?4 AND version = 1",
                params![
                    String::from_utf8(
                        canonical_json(&json!({
                            "kind": "WORKSPACE_NOTES",
                            "owner_ref": {"kind": "WORKSPACE", "workspace_id": WORKSPACE},
                            "status": "ACTIVE",
                        }))
                        .expect("serialize ContextDocument metadata")
                    )
                    .expect("metadata is UTF-8"),
                    CONTEXT_ADDED_AT,
                    WORKSPACE,
                    resource_id,
                ],
            )
            .expect("attach active ContextDocument metadata");
        let index_digest =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("open fixture index database")
                .query_row(
                    "SELECT extracted_blob_digest FROM resource_text_indexes
                 WHERE workspace_id = ?1 AND resource_id = ?2 AND resource_revision_id = ?3",
                    params![WORKSPACE, resource_id, revision_id],
                    |row| row.get(0),
                )
                .expect("read ResourceIndex object identity");
        (content_digest, index_digest)
    }

    fn begin_command(
        resource_id: &str,
        request_id: &str,
        event_id: &str,
        time: &str,
    ) -> ContextDocumentPurgeStartCommand {
        ContextDocumentPurgeStartCommand {
            workspace_id: WORKSPACE.to_owned(),
            resource_id: resource_id.to_owned(),
            principal_id: OWNER.to_owned(),
            request_id: request_id.to_owned(),
            expected_version: 2,
            request_payload: json!({
                "workspace_id": WORKSPACE,
                "resource_id": resource_id,
                "status": "DELETION_PENDING",
                "expected_version": 2,
            }),
            event: event(event_id, time),
        }
    }

    fn create_open_pinned_upload(fixture: &PurgeFixture, resource_id: &str, revision_id: &str) {
        let upload_id = "upload-purge-blob-boundary";
        let expected_digest = digest(b"revision bytes awaiting upload");
        fixture
            .store
            .create_revision(
                WorkspaceCreateRequest {
                    principal_id: OWNER.to_owned(),
                    request_id: format!("request-create-{upload_id}"),
                    request_payload: json!({
                        "operation": "resource.revision.upload.create.v1",
                        "workspace_id": WORKSPACE,
                        "resource_id": resource_id,
                        "expected_resource_version": 2,
                        "parent_revision_ids": [revision_id],
                        "media_type": "text/plain",
                        "size_bytes": b"revision bytes awaiting upload".len(),
                        "expected_digest": expected_digest,
                    }),
                },
                ResourceUploadSessionRecord {
                    upload_id: upload_id.to_owned(),
                    workspace_id: WORKSPACE.to_owned(),
                    display_name: String::new(),
                    media_type: "text/plain".to_owned(),
                    expected_size_bytes: b"revision bytes awaiting upload".len() as u64,
                    expected_digest: Some(expected_digest.clone()),
                    context_document: None,
                    folder_import: None,
                    resource_id: Some(resource_id.to_owned()),
                    committed_resource_id: None,
                    expected_resource_version: Some(2),
                    parent_revision_ids: vec![revision_id.to_owned()],
                    chunk_size_bytes: 4_194_304,
                    received_ranges: Vec::new(),
                    next_missing_offset: 0,
                    state: ResourceUploadState::Open,
                    expires_at: "2099-01-01T00:00:00Z".to_owned(),
                    created_at: "2026-10-15T10:00:03Z".to_owned(),
                    version: 1,
                    progress_version: 1,
                },
                EventDraft {
                    event_id: format!("event-create-{upload_id}"),
                    workspace_id: WORKSPACE.to_owned(),
                    entity_type: "ResourceUpload".to_owned(),
                    entity_id: upload_id.to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    entity_revision: 1,
                    hlc_timestamp: "2026-10-15T10:00:03Z".to_owned(),
                    correlation_id: format!("correlation-create-{upload_id}"),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "resource.upload.created.v1".to_owned(),
                    payload: json!({
                        "upload_id": upload_id,
                        "workspace_id": WORKSPACE,
                        "expected_size_bytes": b"revision bytes awaiting upload".len(),
                        "expected_digest": expected_digest,
                        "chunk_size_bytes": 4_194_304,
                        "expires_at": "2099-01-01T00:00:00Z",
                        "resource_id": resource_id,
                        "expected_resource_version": 2,
                        "parent_revision_ids": [revision_id],
                        "aggregate_version": 1,
                    }),
                    recorded_at: "2026-10-15T10:00:03Z".to_owned(),
                },
            )
            .expect("create a pinned open upload for the purge expiry path");
    }

    #[test]
    fn purge_start_acknowledgement_and_empty_completion_do_blob_io_outside_sql_transactions() {
        let fixture = fixture();
        let (content_digest, index_digest) = create_context_resource(
            &fixture,
            "resource-purge-blob-boundary-nonempty",
            "revision-purge-blob-boundary-nonempty",
            b"purge aggregate snapshot boundary",
        );
        create_open_pinned_upload(
            &fixture,
            "resource-purge-blob-boundary-nonempty",
            "revision-purge-blob-boundary-nonempty",
        );
        let calls_before_start = fixture.blobs.calls.load(Ordering::SeqCst);
        let start = begin_command(
            "resource-purge-blob-boundary-nonempty",
            "request-purge-blob-boundary-nonempty",
            "event-purge-blob-boundary-nonempty",
            "2026-10-15T10:00:03Z",
        );
        let first = fixture
            .store
            .begin_context_document_purge(start.clone())
            .expect("begin purge prepares its snapshots outside SQL transactions");
        let calls_after_first_start = fixture.blobs.calls.load(Ordering::SeqCst);
        assert!(
            calls_after_first_start >= calls_before_start + 4,
            "start prepares and verifies both the Resource and linked upload snapshots"
        );
        fixture
            .store
            .begin_context_document_purge(start)
            .expect("exact replay returns the committed purge result");
        assert_eq!(
            fixture.blobs.calls.load(Ordering::SeqCst),
            calls_after_first_start,
            "an exact start replay does not prepare duplicate snapshots"
        );
        assert_eq!(first.status.required_replica_count, 2);
        let upload_state: String =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("open the expired-upload fixture state")
                .query_row(
                    "SELECT state FROM resource_upload_sessions WHERE upload_id = ?1",
                    ["upload-purge-blob-boundary"],
                    |row| row.get(0),
                )
                .expect("read the upload lifecycle after purge admission");
        assert_eq!(upload_state, "EXPIRED");

        assert_eq!(
            fixture
                .store
                .collect_orphan_resource_content_blobs(GC_AT, 100)
                .expect("physically remove the exact unshared Resource object"),
            1
        );
        assert_eq!(
            fixture
                .store
                .collect_orphan_resource_index_blobs(GC_AT, 100)
                .expect("physically remove the exact unshared ResourceIndex object"),
            1
        );
        let targets = fixture
            .store
            .list_pending_context_document_purge_targets(100)
            .expect("list exact pending purge targets");
        assert_eq!(targets.len(), 2);
        for (index, target) in targets.iter().enumerate() {
            let calls_before_ack = fixture.blobs.calls.load(Ordering::SeqCst);
            assert!(
                fixture
                    .store
                    .acknowledge_context_document_purge_target_if_object_physically_removed(
                        AcknowledgeContextDocumentPurgeTargetCommand {
                            workspace_id: target.workspace_id.clone(),
                            resource_id: target.resource_id.clone(),
                            manifest_digest: target.manifest_digest.clone(),
                            target: target.target.clone(),
                            acknowledged_at: format!("2026-10-15T10:00:{:02}Z", index + 10),
                            event: event(
                                &format!("event-purge-boundary-ack-{index}"),
                                &format!("2026-10-15T10:00:{:02}Z", index + 10),
                            ),
                            completion_event: event(
                                &format!("event-purge-boundary-complete-{index}"),
                                &format!("2026-10-15T10:00:{:02}Z", index + 11),
                            ),
                        }
                    )
                    .expect("acknowledge the exact physically removed object")
            );
            assert!(
                fixture.blobs.calls.load(Ordering::SeqCst) >= calls_before_ack + 2,
                "each acknowledgement prepares and verifies its resulting Resource snapshot"
            );
        }
        let ack_call_count = fixture.blobs.calls.load(Ordering::SeqCst);
        assert!(
            fixture
                .store
                .acknowledge_context_document_purge_target_if_object_physically_removed(
                    AcknowledgeContextDocumentPurgeTargetCommand {
                        workspace_id: targets[0].workspace_id.clone(),
                        resource_id: targets[0].resource_id.clone(),
                        manifest_digest: targets[0].manifest_digest.clone(),
                        target: targets[0].target.clone(),
                        acknowledged_at: "2026-10-15T10:00:20Z".to_owned(),
                        event: event("event-purge-boundary-ack-replay", "2026-10-15T10:00:20Z"),
                        completion_event: event(
                            "event-purge-boundary-complete-replay",
                            "2026-10-15T10:00:21Z",
                        ),
                    }
                )
                .expect("exact acknowledgement replay is idempotent")
        );
        assert_eq!(
            fixture.blobs.calls.load(Ordering::SeqCst),
            ack_call_count,
            "an acknowledgement replay does not prepare another Resource snapshot"
        );

        let (_empty_content_digest, _empty_index_digest) = create_context_resource(
            &fixture,
            "resource-purge-blob-boundary-empty",
            "revision-purge-blob-boundary-empty",
            b"removed before the empty plan is sealed",
        );
        let connection =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("open empty-plan fixture database");
        connection
            .execute(
                "DELETE FROM resource_locations WHERE resource_id = ?1",
                ["resource-purge-blob-boundary-empty"],
            )
            .expect("remove the Resource location before sealing an empty plan");
        connection
            .execute(
                "DELETE FROM resource_text_indexes WHERE workspace_id = ?1 AND resource_id = ?2",
                params![WORKSPACE, "resource-purge-blob-boundary-empty"],
            )
            .expect("remove the derived projection before sealing an empty plan");
        drop(connection);
        fixture
            .store
            .collect_orphan_resource_content_blobs(GC_AT, 100)
            .expect("remove the empty-plan Resource object");
        fixture
            .store
            .collect_orphan_resource_index_blobs(GC_AT, 100)
            .expect("remove the empty-plan ResourceIndex object");
        let resource_gets_before_empty_start = fixture.blobs.resource_gets.load(Ordering::SeqCst);
        let empty_start = fixture
            .store
            .begin_context_document_purge(begin_command(
                "resource-purge-blob-boundary-empty",
                "request-purge-blob-boundary-empty",
                "event-purge-blob-boundary-empty",
                "2026-10-15T10:00:03Z",
            ))
            .expect("seal the verified empty purge plan");
        assert_eq!(empty_start.status.required_replica_count, 0);
        assert_eq!(
            fixture.blobs.resource_gets.load(Ordering::SeqCst),
            resource_gets_before_empty_start + 1,
            "empty-plan admission probes the retained digest whose registry row was collected"
        );
        let resource_gets_before_empty_completion =
            fixture.blobs.resource_gets.load(Ordering::SeqCst);
        let calls_before_empty_completion = fixture.blobs.calls.load(Ordering::SeqCst);
        assert!(
            fixture
                .store
                .complete_empty_context_document_purge_plan_if_verified_empty(
                    WORKSPACE,
                    "resource-purge-blob-boundary-empty",
                    empty_start
                        .status
                        .manifest_digest
                        .as_deref()
                        .expect("empty plan digest"),
                    event(
                        "event-purge-blob-boundary-empty-complete",
                        "2026-10-15T10:00:04Z"
                    ),
                )
                .expect("complete the exact verified empty plan")
        );
        assert_eq!(
            fixture.blobs.resource_gets.load(Ordering::SeqCst),
            resource_gets_before_empty_completion + 1,
            "empty-plan completion repeats the exact retained-digest absence probe"
        );
        let empty_completion_calls = fixture.blobs.calls.load(Ordering::SeqCst);
        assert!(
            empty_completion_calls >= calls_before_empty_completion + 2,
            "empty-plan completion prepares and verifies its resulting Resource snapshot"
        );
        assert!(
            fixture
                .store
                .complete_empty_context_document_purge_plan_if_verified_empty(
                    WORKSPACE,
                    "resource-purge-blob-boundary-empty",
                    empty_start
                        .status
                        .manifest_digest
                        .as_deref()
                        .expect("empty plan digest"),
                    event(
                        "event-purge-blob-boundary-empty-replay",
                        "2026-10-15T10:00:05Z"
                    ),
                )
                .expect("empty completion replay is idempotent")
        );
        assert_eq!(
            fixture.blobs.calls.load(Ordering::SeqCst),
            empty_completion_calls,
            "an already-completed empty plan does not prepare another snapshot"
        );

        assert_eq!(
            fixture.blobs.violations.load(Ordering::SeqCst),
            0,
            "every BlobStore put/get must run while a competing BEGIN IMMEDIATE can succeed"
        );
        assert!(fixture.blobs.calls.load(Ordering::SeqCst) > 0);
        assert!(!content_digest.is_empty());
        assert!(!index_digest.is_empty());
    }

    #[test]
    fn purge_start_rejects_stale_preflight_and_leaves_only_an_unreferenced_snapshot() {
        let fixture = fixture();
        let (content_digest, _index_digest) = create_context_resource(
            &fixture,
            "resource-purge-blob-boundary-race",
            "revision-purge-blob-boundary-race",
            b"stale purge preparation must not commit",
        );
        fixture
            .blobs
            .arm_resource_version_race("resource-purge-blob-boundary-race", 2);
        let result = fixture.store.begin_context_document_purge(begin_command(
            "resource-purge-blob-boundary-race",
            "request-purge-blob-boundary-race",
            "event-purge-blob-boundary-race",
            "2026-10-15T10:00:04Z",
        ));
        assert!(matches!(result, Err(StoreError::Conflict { .. })));

        let connection =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("inspect the rejected stale purge");
        let (version, status): (i64, String) = connection
            .query_row(
                "SELECT version, json_extract(context_document_json, '$.status')
                 FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
                params![WORKSPACE, "resource-purge-blob-boundary-race"],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read the concurrently changed Resource");
        assert_eq!(version, 3);
        assert_eq!(status, "ACTIVE");
        let plans: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM context_document_purge_plans WHERE workspace_id = ?1 AND resource_id = ?2",
                params![WORKSPACE, "resource-purge-blob-boundary-race"],
                |row| row.get(0),
            )
            .expect("count purge plans");
        let purge_events: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE workspace_id = ?1 AND entity_id = ?2
                   AND type LIKE 'resource.context_document.purge.%'",
                params![WORKSPACE, "resource-purge-blob-boundary-race"],
                |row| row.get(0),
            )
            .expect("count purge events");
        let purge_receipts: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
                params![OWNER, "request-purge-blob-boundary-race"],
                |row| row.get(0),
            )
            .expect("count purge idempotency receipts");
        let snapshot_digest = fixture
            .blobs
            .last_aggregate_state_digest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .expect("stale preflight reached aggregate snapshot preparation");
        let referenced_snapshots: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE aggregate_state_ref_json LIKE ?1",
                [format!("%{snapshot_digest}%")],
                |row| row.get(0),
            )
            .expect("check whether the prepared snapshot was referenced");

        assert_eq!(plans, 0);
        assert_eq!(purge_events, 0);
        assert_eq!(purge_receipts, 0);
        assert_eq!(referenced_snapshots, 0);
        assert_ne!(snapshot_digest, content_digest);
        assert_eq!(fixture.blobs.violations.load(Ordering::SeqCst), 0);
        assert!(fixture.blobs.calls.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn purge_acknowledgement_rejects_stale_preflight_without_receipt_or_event() {
        let fixture = fixture();
        let (content_digest, _) = create_context_resource(
            &fixture,
            "resource-purge-ack-boundary-race",
            "revision-purge-ack-boundary-race",
            b"stale acknowledgement preparation must not commit",
        );
        let purge = fixture
            .store
            .begin_context_document_purge(begin_command(
                "resource-purge-ack-boundary-race",
                "request-purge-ack-boundary-race",
                "event-purge-ack-boundary-race",
                "2026-10-15T10:00:03Z",
            ))
            .expect("admit the purge before acknowledgement");
        assert_eq!(purge.status.required_replica_count, 2);
        assert_eq!(
            fixture
                .store
                .collect_orphan_resource_content_blobs(GC_AT, 100)
                .expect("remove the exact Resource content object"),
            1
        );
        assert_eq!(
            fixture
                .store
                .collect_orphan_resource_index_blobs(GC_AT, 100)
                .expect("remove the exact ResourceIndex object"),
            1
        );
        let target = fixture
            .store
            .list_pending_context_document_purge_targets(100)
            .expect("list the durable purge targets")
            .into_iter()
            .next()
            .expect("the purge has a pending target");
        fixture
            .blobs
            .arm_resource_version_race(&target.resource_id, 3);

        let result = fixture
            .store
            .acknowledge_context_document_purge_target_if_object_physically_removed(
                AcknowledgeContextDocumentPurgeTargetCommand {
                    workspace_id: target.workspace_id.clone(),
                    resource_id: target.resource_id.clone(),
                    manifest_digest: target.manifest_digest.clone(),
                    target: target.target.clone(),
                    acknowledged_at: "2026-10-15T10:00:10Z".to_owned(),
                    event: event("event-purge-ack-boundary-race", "2026-10-15T10:00:10Z"),
                    completion_event: event(
                        "event-purge-ack-boundary-race-complete",
                        "2026-10-15T10:00:11Z",
                    ),
                },
            );
        assert!(matches!(result, Ok(false)));

        let connection =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("inspect rejected stale acknowledgement");
        let (version, status): (i64, String) = connection
            .query_row(
                "SELECT version, json_extract(context_document_json, '$.status')
                 FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
                params![WORKSPACE, target.resource_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read the concurrently changed Resource");
        assert_eq!((version, status.as_str()), (4, "DELETION_PENDING"));
        let receipt_status: String = connection
            .query_row(
                "SELECT status FROM context_document_purge_receipts
                 WHERE workspace_id = ?1 AND resource_id = ?2 AND replica_ref = ?3 AND replica_kind = ?4",
                params![
                    WORKSPACE,
                    target.resource_id,
                    target.target.replica_ref,
                    target.target.replica_kind.as_str(),
                ],
                |row| row.get(0),
            )
            .expect("read the pending purge receipt");
        assert_eq!(receipt_status, "PENDING");
        let acknowledgement_events: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE workspace_id = ?1 AND entity_id = ?2
                   AND type = 'resource.context_document.purge.acknowledged.v2'",
                params![WORKSPACE, target.resource_id],
                |row| row.get(0),
            )
            .expect("count purge acknowledgement events");
        assert_eq!(acknowledgement_events, 0);
        let snapshot_digest = fixture
            .blobs
            .last_aggregate_state_digest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .expect("stale acknowledgement reached snapshot preparation");
        let referenced_snapshots: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE aggregate_state_ref_json LIKE ?1",
                [format!("%{snapshot_digest}%")],
                |row| row.get(0),
            )
            .expect("check whether the prepared snapshot was referenced");
        assert_eq!(referenced_snapshots, 0);
        assert_ne!(snapshot_digest, content_digest);
        assert_eq!(fixture.blobs.violations.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn empty_purge_completion_rejects_stale_preflight_without_deletion_event() {
        let fixture = fixture();
        create_context_resource(
            &fixture,
            "resource-purge-empty-boundary-race",
            "revision-purge-empty-boundary-race",
            b"stale empty completion must not commit",
        );
        let connection =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("open empty-plan fixture database");
        connection
            .execute(
                "DELETE FROM resource_locations WHERE resource_id = ?1",
                ["resource-purge-empty-boundary-race"],
            )
            .expect("remove the Resource location before sealing an empty plan");
        connection
            .execute(
                "DELETE FROM resource_text_indexes WHERE workspace_id = ?1 AND resource_id = ?2",
                params![WORKSPACE, "resource-purge-empty-boundary-race"],
            )
            .expect("remove the derived projection before sealing an empty plan");
        drop(connection);
        assert_eq!(
            fixture
                .store
                .collect_orphan_resource_content_blobs(GC_AT, 100)
                .expect("remove the empty-plan Resource object"),
            1
        );
        assert_eq!(
            fixture
                .store
                .collect_orphan_resource_index_blobs(GC_AT, 100)
                .expect("remove the empty-plan ResourceIndex object"),
            1
        );
        let purge = fixture
            .store
            .begin_context_document_purge(begin_command(
                "resource-purge-empty-boundary-race",
                "request-purge-empty-boundary-race",
                "event-purge-empty-boundary-race",
                "2026-10-15T10:00:03Z",
            ))
            .expect("seal the verified empty plan");
        assert_eq!(purge.status.required_replica_count, 0);
        let manifest_digest = purge
            .status
            .manifest_digest
            .expect("empty plan has a stable manifest digest");
        fixture
            .blobs
            .arm_resource_version_race("resource-purge-empty-boundary-race", 3);

        let result = fixture
            .store
            .complete_empty_context_document_purge_plan_if_verified_empty(
                WORKSPACE,
                "resource-purge-empty-boundary-race",
                &manifest_digest,
                event(
                    "event-purge-empty-boundary-race-complete",
                    "2026-10-15T10:00:10Z",
                ),
            );
        assert!(matches!(result, Ok(false)));

        let connection =
            Connection::open(fixture.directory.path().join("state").join("state.sqlite3"))
                .expect("inspect rejected stale empty completion");
        let (version, status): (i64, String) = connection
            .query_row(
                "SELECT version, json_extract(context_document_json, '$.status')
                 FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
                params![WORKSPACE, "resource-purge-empty-boundary-race"],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read the concurrently changed Resource");
        assert_eq!((version, status.as_str()), (4, "DELETION_PENDING"));
        let deletion_events: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE workspace_id = ?1 AND entity_id = ?2
                   AND type = 'resource.context_document.status.changed.v1'
                   AND json_extract(payload_json, '$.to') = 'DELETED'",
                params![WORKSPACE, "resource-purge-empty-boundary-race"],
                |row| row.get(0),
            )
            .expect("count empty-plan deletion events");
        assert_eq!(deletion_events, 0);
        let snapshot_digest = fixture
            .blobs
            .last_aggregate_state_digest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .expect("stale empty completion reached snapshot preparation");
        let referenced_snapshots: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE aggregate_state_ref_json LIKE ?1",
                [format!("%{snapshot_digest}%")],
                |row| row.get(0),
            )
            .expect("check whether the prepared snapshot was referenced");
        assert_eq!(referenced_snapshots, 0);
        assert_eq!(fixture.blobs.violations.load(Ordering::SeqCst), 0);
    }
}
