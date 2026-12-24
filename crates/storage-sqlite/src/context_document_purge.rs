use super::*;
use std::collections::BTreeMap;
use storage_core::{
    AcknowledgeContextDocumentPurgeTargetCommand, CommittedContextDocumentPurge,
    ContextDocumentDeletionStatus, ContextDocumentPurgeReplicaKind,
    ContextDocumentPurgeStartCommand, ContextDocumentPurgeStatus, ContextDocumentPurgeStore,
    ContextDocumentPurgeTarget, ContextDocumentPurgeUploadChunkRef,
    ContextDocumentStatusEventContext, PendingContextDocumentPurgeTarget,
    PendingEmptyContextDocumentPurge,
};

type PurgeTargetGroupKey = (String, &'static str);
type PurgeTargetRevisionAndChunkRefs = (Vec<String>, Vec<ContextDocumentPurgeUploadChunkRef>);
type PurgeReceiptIdentityRow = (String, Option<String>, Option<String>, String, String);

const PURGE_RECONCILER_SERVICE_ID: &str = "context_document_purge_reconciler";
const RESOURCE_AGGREGATE_MEDIA_TYPE: &str = "application/vnd.litecowork.resource+json";

impl ContextDocumentPurgeStore for SqliteWorkspaceStore {
    fn begin_context_document_purge(
        &self,
        mut command: ContextDocumentPurgeStartCommand,
    ) -> Result<CommittedContextDocumentPurge, StoreError> {
        validate_nonempty(&[
            &command.workspace_id,
            &command.resource_id,
            &command.principal_id,
            &command.request_id,
        ])?;
        if command.workspace_id.contains('\0')
            || command.resource_id.contains('\0')
            || command.principal_id.contains('\0')
            || !valid_shared_idempotency_key(&command.request_id)
            || command.expected_version == 0
        {
            return Err(StoreError::Invalid(
                "ContextDocument purge command identity is invalid".to_owned(),
            ));
        }
        command.event = normalize_event_context(command.event)?;
        let expected_payload = json!({
            "workspace_id": &command.workspace_id,
            "resource_id": &command.resource_id,
            "status": "DELETION_PENDING",
            "expected_version": command.expected_version,
        });
        if command.request_payload != expected_payload {
            return Err(StoreError::Invalid(
                "ContextDocument purge request payload is inconsistent".to_owned(),
            ));
        }
        let request_digest = digest(&canonical_json(&command.request_payload)?);

        // ResourceIndex writers and its collector use this workspace lock. Exact
        // Resource content references are locked separately before entering SQLite so
        // the collector can finish an already-claimed deletion without a lock cycle.
        let index_lock = self.resource_index_write_lock(&command.workspace_id);
        let _index_guard = self.lock_resource_index_write(&command.workspace_id, &index_lock);
        let content_digests = self.resource_content_digests(&command.resource_id)?;
        let content_locks = content_digests
            .iter()
            .map(|digest| self.resource_content_blob_operation_lock(&command.workspace_id, digest))
            .collect::<Vec<_>>();
        let _content_guards = content_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();
        let upload_digests = self.resource_upload_chunk_digests(&command.resource_id)?;
        let upload_locks = upload_digests
            .iter()
            .map(|digest| self.blob_operation_lock(&command.workspace_id, digest))
            .collect::<Vec<_>>();
        let _upload_guards = upload_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();

        let blobs = Arc::clone(&self.inner.blobs);
        let preflight_command = command.clone();
        let preflight_digest = request_digest.clone();
        let inspection = run_operation(self, move |connection| {
            inspect_context_document_purge_start(connection, &preflight_command, &preflight_digest)
        })?;
        let candidate = match inspection {
            PurgeStartInspection::Replay(replayed) => return Ok(replayed),
            PurgeStartInspection::Candidate(candidate) => candidate,
        };
        if unregistered_resource_revision_blob_present(
            blobs.as_ref(),
            &command.workspace_id,
            &candidate.unregistered_revision_blobs,
        )? {
            return Err(StoreError::Integrity(
                "unregistered Resource revision content remains in the local BlobStore".to_owned(),
            ));
        }
        let resource_state_ref =
            write_resource_snapshot(blobs.as_ref(), &command.workspace_id, &candidate.resource)?;
        let mut upload_state_refs = Vec::with_capacity(candidate.uploads.len());
        for upload in &candidate.uploads {
            upload_state_refs.push(write_resource_upload_snapshot(
                blobs.as_ref(),
                &command.workspace_id,
                &upload.expired,
            )?);
        }
        let prepared = PreparedContextDocumentPurgeStart {
            candidate,
            resource_state_ref,
            upload_state_refs,
        };
        run_operation(self, move |connection| {
            commit_context_document_purge_start(connection, command, &request_digest, prepared)
        })
    }

    fn get_context_document_deletion_status(
        &self,
        workspace_id: &str,
        resource_id: &str,
        principal_id: &str,
    ) -> Result<Option<ContextDocumentDeletionStatus>, StoreError> {
        validate_nonempty(&[workspace_id, resource_id, principal_id])?;
        if workspace_id.contains('\0') || resource_id.contains('\0') || principal_id.contains('\0')
        {
            return Err(StoreError::Invalid(
                "ContextDocument deletion status identity is invalid".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let resource_id = resource_id.to_owned();
        let principal_id = principal_id.to_owned();
        run_operation(self, move |connection| {
            context_document_deletion_status(connection, &workspace_id, &resource_id, &principal_id)
        })
    }

    fn list_pending_context_document_purge_targets(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingContextDocumentPurgeTarget>, StoreError> {
        validate_limit(limit)?;
        run_operation(self, move |connection| {
            list_pending_targets(connection, limit)
        })
    }

    fn list_pending_empty_context_document_purge_plans(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingEmptyContextDocumentPurge>, StoreError> {
        validate_limit(limit)?;
        run_operation(self, move |connection| {
            list_pending_empty_plans(connection, limit)
        })
    }

    fn acknowledge_context_document_purge_target_if_object_physically_removed(
        &self,
        mut command: AcknowledgeContextDocumentPurgeTargetCommand,
    ) -> Result<bool, StoreError> {
        validate_nonempty(&[
            &command.workspace_id,
            &command.resource_id,
            &command.manifest_digest,
        ])?;
        if command.workspace_id.contains('\0')
            || command.resource_id.contains('\0')
            || !storage_core::is_sha256_digest(&command.manifest_digest)
        {
            return Err(StoreError::Invalid(
                "ContextDocument purge acknowledgement identity is invalid".to_owned(),
            ));
        }
        validate_local_target(&command.target)?;
        command.acknowledged_at = canonicalize_utc_timestamp(&command.acknowledged_at)?;
        command.event = normalize_event_context(command.event)?;
        command.completion_event = normalize_event_context(command.completion_event)?;

        let index_lock = self.resource_index_write_lock(&command.workspace_id);
        let _index_guard = self.lock_resource_index_write(&command.workspace_id, &index_lock);
        let content_lock = (command.target.replica_kind == ContextDocumentPurgeReplicaKind::Blob)
            .then(|| {
                self.resource_content_blob_operation_lock(
                    &command.workspace_id,
                    &command.target.replica_ref,
                )
            });
        let upload_lock = (command.target.replica_kind
            == ContextDocumentPurgeReplicaKind::UploadChunk)
            .then(|| self.blob_operation_lock(&command.workspace_id, &command.target.replica_ref));
        let _content_guard = content_lock.as_ref().map(|lock| {
            lock.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        let _upload_guard = upload_lock.as_ref().map(|lock| {
            lock.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        let blobs = Arc::clone(&self.inner.blobs);
        let preflight_command = command.clone();
        let inspection = run_operation(self, move |connection| {
            inspect_purge_target_acknowledgement(connection, &preflight_command)
        })?;
        let candidate = match inspection {
            PurgeAcknowledgementInspection::Result(result) => return Ok(result),
            PurgeAcknowledgementInspection::Candidate(candidate) => *candidate,
        };
        let state_ref =
            write_resource_snapshot(blobs.as_ref(), &command.workspace_id, &candidate.resource)?;
        let prepared = PreparedPurgeAcknowledgement {
            candidate,
            state_ref,
        };
        run_operation(self, move |connection| {
            commit_purge_target_acknowledgement(connection, command, prepared)
        })
    }

    fn complete_empty_context_document_purge_plan_if_verified_empty(
        &self,
        workspace_id: &str,
        resource_id: &str,
        manifest_digest: &str,
        event: ContextDocumentStatusEventContext,
    ) -> Result<bool, StoreError> {
        validate_nonempty(&[workspace_id, resource_id, manifest_digest])?;
        if workspace_id.contains('\0')
            || resource_id.contains('\0')
            || !storage_core::is_sha256_digest(manifest_digest)
        {
            return Err(StoreError::Invalid(
                "empty ContextDocument purge identity is invalid".to_owned(),
            ));
        }
        let event = normalize_event_context(event)?;
        let workspace_id = workspace_id.to_owned();
        let resource_id = resource_id.to_owned();
        let manifest_digest = manifest_digest.to_owned();

        let index_lock = self.resource_index_write_lock(&workspace_id);
        let _index_guard = self.lock_resource_index_write(&workspace_id, &index_lock);
        let content_digests = self.resource_content_digests(&resource_id)?;
        let content_locks = content_digests
            .iter()
            .map(|digest| self.resource_content_blob_operation_lock(&workspace_id, digest))
            .collect::<Vec<_>>();
        let _content_guards = content_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();
        let upload_digests = self.resource_upload_chunk_digests(&resource_id)?;
        let upload_locks = upload_digests
            .iter()
            .map(|digest| self.blob_operation_lock(&workspace_id, digest))
            .collect::<Vec<_>>();
        let _upload_guards = upload_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();

        let blobs = Arc::clone(&self.inner.blobs);
        let preflight_workspace_id = workspace_id.clone();
        let preflight_resource_id = resource_id.clone();
        let preflight_manifest_digest = manifest_digest.clone();
        let preflight_event = event.clone();
        let inspection = run_operation(self, move |connection| {
            inspect_empty_purge_completion(
                connection,
                &preflight_workspace_id,
                &preflight_resource_id,
                &preflight_manifest_digest,
                &preflight_event,
            )
        })?;
        let candidate = match inspection {
            EmptyPurgeCompletionInspection::Result(result) => return Ok(result),
            EmptyPurgeCompletionInspection::Candidate(candidate) => *candidate,
        };
        if unregistered_resource_revision_blob_present(
            blobs.as_ref(),
            &workspace_id,
            &candidate.unregistered_revision_blobs,
        )? {
            return Ok(false);
        }
        let state_ref =
            write_resource_snapshot(blobs.as_ref(), &workspace_id, &candidate.resource)?;
        let prepared = PreparedEmptyPurgeCompletion {
            candidate,
            state_ref,
        };
        run_operation(self, move |connection| {
            commit_empty_purge_completion(
                connection,
                &workspace_id,
                &resource_id,
                &manifest_digest,
                event,
                prepared,
            )
        })
    }
}

impl SqliteWorkspaceStore {
    fn resource_content_digests(&self, resource_id: &str) -> Result<Vec<String>, StoreError> {
        let resource_id = resource_id.to_owned();
        run_operation(self, move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT DISTINCT content_digest FROM resource_revisions
                     WHERE resource_id = ?1 AND content_digest IS NOT NULL
                     ORDER BY content_digest",
                )
                .map_err(map_database_error)?;
            statement
                .query_map([resource_id], |row| row.get::<_, String>(0))
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)
        })
    }

    fn resource_upload_chunk_digests(&self, resource_id: &str) -> Result<Vec<String>, StoreError> {
        let resource_id = resource_id.to_owned();
        run_operation(self, move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT DISTINCT refs.digest
                     FROM (
                       SELECT chunk.temporary_blob_ref AS digest, chunk.upload_id
                       FROM resource_upload_chunks chunk
                       UNION
                       SELECT reservation.digest, reservation.upload_id
                       FROM resource_upload_blob_reservations reservation
                     ) refs
                     JOIN resource_upload_sessions session ON session.upload_id = refs.upload_id
                     WHERE session.resource_id = ?1 OR session.committed_resource_id = ?1
                     ORDER BY refs.digest",
                )
                .map_err(map_database_error)?;
            statement
                .query_map([resource_id], |row| row.get::<_, String>(0))
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)
        })
    }
}

fn run_operation<T, F>(store: &SqliteWorkspaceStore, operation: F) -> Result<T, StoreError>
where
    T: Send + 'static,
    F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
{
    let (reply, receive) = mpsc::channel();
    store.execute_command(
        Command::Operation {
            operation: Box::new(move |connection| {
                let _ = reply.send(operation(connection));
            }),
        },
        receive,
    )
}

fn validate_limit(limit: usize) -> Result<(), StoreError> {
    if !(1..=100).contains(&limit) {
        return Err(StoreError::Invalid(
            "ContextDocument purge page limit must be between 1 and 100".to_owned(),
        ));
    }
    Ok(())
}

fn normalize_event_context(
    mut event: ContextDocumentStatusEventContext,
) -> Result<ContextDocumentStatusEventContext, StoreError> {
    validate_nonempty(&[
        &event.event_id,
        &event.origin_runtime_id,
        &event.hlc_timestamp,
        &event.correlation_id,
        &event.recorded_at,
    ])?;
    if [
        event.event_id.as_str(),
        event.origin_runtime_id.as_str(),
        event.hlc_timestamp.as_str(),
        event.correlation_id.as_str(),
    ]
    .iter()
    .any(|value| value.contains('\0'))
        || event
            .causation_id
            .as_deref()
            .is_some_and(|value| value.trim().is_empty() || value.contains('\0'))
    {
        return Err(StoreError::Invalid(
            "ContextDocument purge event identity is invalid".to_owned(),
        ));
    }
    event.recorded_at = canonicalize_utc_timestamp(&event.recorded_at)?;
    Ok(event)
}

#[derive(Clone, Debug, PartialEq)]
struct PreparedUploadExpiration {
    current: storage_core::ResourceUploadSessionRecord,
    expired: storage_core::ResourceUploadSessionRecord,
}

#[derive(Clone, Debug, PartialEq)]
struct ContextDocumentPurgeStartCandidate {
    current_resource_version: u64,
    current_status: String,
    resource: storage_core::ResourceDetailRecord,
    targets: Vec<ContextDocumentPurgeTarget>,
    manifest_digest: String,
    target_count: u32,
    uploads: Vec<PreparedUploadExpiration>,
    unregistered_revision_blobs: Vec<BlobRef>,
}

enum PurgeStartInspection {
    Replay(CommittedContextDocumentPurge),
    Candidate(ContextDocumentPurgeStartCandidate),
}

struct PreparedContextDocumentPurgeStart {
    candidate: ContextDocumentPurgeStartCandidate,
    resource_state_ref: AggregateStateRef,
    upload_state_refs: Vec<AggregateStateRef>,
}

fn inspect_context_document_purge_start(
    connection: &Connection,
    command: &ContextDocumentPurgeStartCommand,
    request_digest: &str,
) -> Result<PurgeStartInspection, StoreError> {
    if let Some(replayed) = verify_request_receipt::<CommittedContextDocumentPurge>(
        connection,
        &command.principal_id,
        &command.request_id,
        request_digest,
    )? {
        if replayed.status.resource_id != command.resource_id
            || replayed.event.workspace_id != command.workspace_id
            || replayed.event.entity_id != command.resource_id
            || replayed.event.entity_type != "Resource"
        {
            return Err(StoreError::Integrity(
                "ContextDocument purge replay identity does not match its request".to_owned(),
            ));
        }
        return Ok(PurgeStartInspection::Replay(replayed));
    }

    workspace_owner_active(connection, &command.principal_id, &command.workspace_id)?;
    let mut resource =
        load_resource_detail_record(connection, &command.workspace_id, &command.resource_id)?
            .ok_or(StoreError::NotFound)?;
    let current_resource_version = resource.resource.version;
    let mut metadata = resource
        .context_document
        .take()
        .ok_or(StoreError::NotFound)?;
    if current_resource_version != command.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current_resource_version),
        });
    }
    let metadata = metadata.as_object_mut().ok_or_else(|| {
        StoreError::Integrity("ContextDocument metadata is not an object".to_owned())
    })?;
    let current_status = metadata
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Integrity("ContextDocument status is missing".to_owned()))?
        .to_owned();
    if !matches!(current_status.as_str(), "ACTIVE" | "REVOKED") {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current_resource_version),
        });
    }
    let resource_updated_at = canonicalize_utc_timestamp(&resource.resource.updated_at)?;
    if command.event.recorded_at <= resource_updated_at {
        return Err(StoreError::Invalid(
            "ContextDocument purge timestamp must advance the Resource".to_owned(),
        ));
    }
    if metadata
        .get("purge_manifest_digest")
        .is_some_and(|value| !value.is_null())
        || metadata
            .get("purge_target_count")
            .is_some_and(|value| !value.is_null())
    {
        return Err(StoreError::Integrity(
            "ContextDocument already contains purge metadata without a plan".to_owned(),
        ));
    }
    reject_external_locations(connection, &command.resource_id)?;
    let targets = discover_local_targets(connection, &command.workspace_id, &command.resource_id)?;
    if targets.is_empty()
        && empty_plan_inventory_present(connection, &command.workspace_id, &command.resource_id)?
    {
        return Err(StoreError::Invalid(
            "ContextDocument purge cannot seal an empty plan while local inventory remains"
                .to_owned(),
        ));
    }
    let unregistered_revision_blobs = unregistered_resource_revision_blobs(
        connection,
        &command.workspace_id,
        &command.resource_id,
    )?;
    let target_count = u32::try_from(targets.len())
        .map_err(|_| StoreError::Invalid("ContextDocument purge plan is too large".to_owned()))?;
    let targets_json_bytes = canonical_json(&targets)?;
    let manifest_digest = digest(&targets_json_bytes);
    let uploads = inspect_linked_revision_upload_expirations(connection, command)?;

    metadata.insert(
        "status".to_owned(),
        Value::String(
            ContextDocumentPurgeStatus::DeletionPending
                .as_str()
                .to_owned(),
        ),
    );
    metadata.insert(
        "purge_manifest_digest".to_owned(),
        Value::String(manifest_digest.clone()),
    );
    metadata.insert(
        "purge_target_count".to_owned(),
        Value::Number(target_count.into()),
    );
    resource.resource.version = current_resource_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Resource version overflow".to_owned()))?;
    resource.resource.updated_at = command.event.recorded_at.clone();
    resource.context_document = Some(Value::Object(metadata.clone()));

    Ok(PurgeStartInspection::Candidate(
        ContextDocumentPurgeStartCandidate {
            current_resource_version,
            current_status,
            resource,
            targets,
            manifest_digest,
            target_count,
            uploads,
            unregistered_revision_blobs,
        },
    ))
}

fn inspect_linked_revision_upload_expirations(
    connection: &Connection,
    command: &ContextDocumentPurgeStartCommand,
) -> Result<Vec<PreparedUploadExpiration>, StoreError> {
    let upload_ids: Vec<String> = {
        let mut statement = connection
            .prepare(
                "SELECT upload_id FROM resource_upload_sessions
                 WHERE workspace_id = ?1
                   AND (resource_id = ?2 OR committed_resource_id = ?2)
                   AND state IN ('OPEN', 'CONTENT_RECEIVED')
                 ORDER BY upload_id",
            )
            .map_err(map_database_error)?;
        statement
            .query_map(params![command.workspace_id, command.resource_id], |row| {
                row.get(0)
            })
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };
    upload_ids
        .into_iter()
        .map(|upload_id| {
            let current = load_resource_upload(connection, &command.workspace_id, &upload_id)?
                .ok_or_else(|| {
                    StoreError::Integrity("linked ResourceUpload disappeared".to_owned())
                })?;
            if !matches!(
                current.state,
                storage_core::ResourceUploadState::Open
                    | storage_core::ResourceUploadState::ContentReceived
            ) {
                return Err(StoreError::Integrity(
                    "linked ResourceUpload is not active".to_owned(),
                ));
            }
            let mut expired = current.clone();
            expired.state = storage_core::ResourceUploadState::Expired;
            expired.version = current
                .version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("ResourceUpload version overflow".to_owned()))?;
            Ok(PreparedUploadExpiration { current, expired })
        })
        .collect()
}

fn commit_context_document_purge_start(
    connection: &mut Connection,
    command: ContextDocumentPurgeStartCommand,
    request_digest: &str,
    prepared: PreparedContextDocumentPurgeStart,
) -> Result<CommittedContextDocumentPurge, StoreError> {
    if prepared.upload_state_refs.len() != prepared.candidate.uploads.len() {
        return Err(StoreError::Integrity(
            "prepared ContextDocument upload snapshot count is inconsistent".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let candidate =
        match inspect_context_document_purge_start(&transaction, &command, request_digest)? {
            PurgeStartInspection::Replay(replayed) => return Ok(replayed),
            PurgeStartInspection::Candidate(candidate) => candidate,
        };
    if candidate != prepared.candidate {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: (candidate.current_resource_version
                != prepared.candidate.current_resource_version)
                .then_some(candidate.current_resource_version),
        });
    }
    let ContextDocumentPurgeStartCandidate {
        current_resource_version,
        current_status,
        resource,
        targets,
        manifest_digest,
        target_count,
        uploads,
        unregistered_revision_blobs: _,
    } = prepared.candidate;
    let targets_json = String::from_utf8(canonical_json(&targets)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;

    transaction
        .execute(
            "INSERT INTO context_document_purge_plans(
                 workspace_id, resource_id, manifest_digest, target_count, targets_json, sealed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                command.workspace_id,
                command.resource_id,
                manifest_digest,
                i64::from(target_count),
                targets_json,
                command.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;

    let metadata_json = String::from_utf8(canonical_json(&resource.context_document)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let changed = transaction
        .execute(
            "UPDATE resources SET context_document_json = ?1, updated_at = ?2, version = ?3
             WHERE workspace_id = ?4 AND resource_id = ?5 AND version = ?6",
            params![
                metadata_json,
                resource.resource.updated_at,
                to_sql_i64(resource.resource.version, "Resource version")?,
                command.workspace_id,
                command.resource_id,
                to_sql_i64(current_resource_version, "expected Resource version")?,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(current_resource_version),
            actual: None,
        });
    }

    for target in &targets {
        let revisions_json = String::from_utf8(canonical_json(&target.target_revision_ids)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let upload_chunks_json =
            String::from_utf8(canonical_json(&target.target_upload_chunk_refs)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
        transaction
            .execute(
                "INSERT INTO context_document_purge_receipts(
                     workspace_id, resource_id, replica_ref, replica_kind, runtime_id,
                     runtime_incarnation_id, target_revision_ids_json,
                     target_upload_chunk_refs_json, status, requested_at,
                     acknowledged_at, receipt_digest
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'PENDING', ?9, NULL, NULL)",
                params![
                    command.workspace_id,
                    command.resource_id,
                    target.replica_ref,
                    target.replica_kind.as_str(),
                    target.runtime_id,
                    target.runtime_incarnation_id,
                    revisions_json,
                    upload_chunks_json,
                    command.event.recorded_at,
                ],
            )
            .map_err(map_database_error)?;
    }

    expire_linked_revision_uploads(
        &transaction,
        &command,
        &uploads,
        &prepared.upload_state_refs,
    )?;
    transaction
        .execute(
            "DELETE FROM resource_text_indexes WHERE workspace_id = ?1 AND resource_id = ?2",
            params![command.workspace_id, command.resource_id],
        )
        .map_err(map_database_error)?;
    transaction
        .execute(
            "DELETE FROM resource_locations WHERE resource_id = ?1",
            [&command.resource_id],
        )
        .map_err(map_database_error)?;

    let status_event = insert_domain_event(
        &transaction,
        EventDraft {
            event_id: command.event.event_id,
            workspace_id: command.workspace_id.clone(),
            entity_type: "Resource".to_owned(),
            entity_id: command.resource_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: resource.resource.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "resource.context_document.status.changed.v1".to_owned(),
            payload: status_changed_payload(
                &command.resource_id,
                &current_status,
                ContextDocumentPurgeStatus::DeletionPending,
                json!({"kind": "USER", "principal_id": command.principal_id.clone()}),
                &manifest_digest,
                target_count,
                resource.resource.version,
            ),
            recorded_at: command.event.recorded_at.clone(),
        },
        &prepared.resource_state_ref,
    )?;

    let status = ContextDocumentDeletionStatus {
        resource_id: command.resource_id.clone(),
        status: ContextDocumentPurgeStatus::DeletionPending,
        manifest_digest: Some(manifest_digest),
        required_replica_count: target_count,
        acknowledged_replica_count: 0,
        updated_at: resource.resource.updated_at.clone(),
    };
    let committed = CommittedContextDocumentPurge {
        status,
        event: status_event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO request_dedup(
                 principal_id, request_id, request_digest, response_json, response_digest,
                 created_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![
                command.principal_id,
                command.request_id,
                request_digest,
                response_json,
                digest(response_json.as_bytes()),
                command.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn expire_linked_revision_uploads(
    transaction: &Transaction<'_>,
    command: &ContextDocumentPurgeStartCommand,
    uploads: &[PreparedUploadExpiration],
    state_refs: &[AggregateStateRef],
) -> Result<(), StoreError> {
    if uploads.len() != state_refs.len() {
        return Err(StoreError::Integrity(
            "prepared ContextDocument upload snapshots are inconsistent".to_owned(),
        ));
    }
    for (upload, state_ref) in uploads.iter().zip(state_refs) {
        let current = &upload.current;
        let expired = &upload.expired;
        let upload_id = &current.upload_id;
        let event_id_seed = format!("{}:{}", command.event.event_id, upload_id);
        let event_id = format!(
            "event-purge-upload-{}",
            &digest(event_id_seed.as_bytes())[7..]
        );
        let draft = EventDraft {
            event_id,
            workspace_id: command.workspace_id.clone(),
            entity_type: "ResourceUpload".to_owned(),
            entity_id: upload_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id.clone(),
            entity_revision: expired.version,
            hlc_timestamp: command.event.hlc_timestamp.clone(),
            correlation_id: command.event.correlation_id.clone(),
            causation_id: Some(command.event.event_id.clone()),
            schema_version: 1,
            event_type: "resource.upload.status.changed.v1".to_owned(),
            payload: json!({
                "upload_id": upload_id,
                "from": match current.state {
                    storage_core::ResourceUploadState::Open => "OPEN",
                    storage_core::ResourceUploadState::ContentReceived => "CONTENT_RECEIVED",
                    _ => return Err(StoreError::Integrity(
                        "linked ResourceUpload is not active".to_owned(),
                    )),
                },
                "to": "EXPIRED",
                "aggregate_version": expired.version,
                "reason_code": "CONTEXT_DOCUMENT_DELETION"
            }),
            recorded_at: command.event.recorded_at.clone(),
        };
        let changed = transaction
            .execute(
                "UPDATE resource_upload_sessions
                 SET state = 'EXPIRED', version = version + 1
                 WHERE workspace_id = ?1 AND upload_id = ?2
                   AND state IN ('OPEN', 'CONTENT_RECEIVED') AND version = ?3
                   AND progress_version = ?4",
                params![
                    command.workspace_id,
                    upload_id,
                    to_sql_i64(current.version, "ResourceUpload version")?,
                    to_sql_i64(current.progress_version, "ResourceUpload progress version")?,
                ],
            )
            .map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(current.progress_version),
                actual: None,
            });
        }
        transaction
            .execute(
                "UPDATE resource_upload_blob_reservations
                 SET state = 'DELETING'
                 WHERE workspace_id = ?1 AND upload_id = ?2 AND state = 'RESERVED'",
                params![command.workspace_id, upload_id],
            )
            .map_err(map_database_error)?;
        insert_upload_domain_event(transaction, draft, state_ref.clone())?;
    }
    Ok(())
}

fn write_resource_upload_snapshot(
    blobs: &dyn BlobStore,
    workspace_id: &str,
    upload: &storage_core::ResourceUploadSessionRecord,
) -> Result<AggregateStateRef, StoreError> {
    let state_bytes = canonical_json(upload)?;
    let blob = blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &state_bytes,
        "application/vnd.litecowork.resource-upload+json",
    )?;
    if blob.size_bytes != state_bytes.len() as u64
        || blobs.get(workspace_id, BlobPurpose::AggregateState, &blob)? != state_bytes
    {
        return Err(StoreError::Integrity(
            "ContextDocument deletion upload snapshot failed verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: upload.version,
        record_schema_version: 1,
    })
}

fn reject_external_locations(connection: &Connection, resource_id: &str) -> Result<(), StoreError> {
    let external: bool = connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM resource_locations
                 WHERE resource_id = ?1
                   AND NOT (
                       provider_ref = 'litecowork.encrypted_blob'
                       AND runtime_id IS NULL
                       AND environment_id IS NULL
                       AND connection_id IS NULL
                   )
             )",
            [resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if external {
        return Err(StoreError::Invalid(
            "local ContextDocument purge cannot remove provider-backed locations".to_owned(),
        ));
    }
    Ok(())
}

include!("context_document_purge_parts/part01.rs");
include!("context_document_purge_parts/part02.rs");
