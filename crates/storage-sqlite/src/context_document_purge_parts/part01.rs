fn discover_local_targets(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<Vec<ContextDocumentPurgeTarget>, StoreError> {
    let has_local_location: bool = connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM resource_locations
                 WHERE resource_id = ?1
                   AND provider_ref = 'litecowork.encrypted_blob'
                   AND runtime_id IS NULL AND environment_id IS NULL AND connection_id IS NULL
             )",
            [resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let missing_local_registry: bool = connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM resource_revisions revision
                 LEFT JOIN resource_content_blob_registry registry
                   ON registry.workspace_id = ?1 AND registry.digest = revision.content_digest
                 WHERE revision.resource_id = ?2
                   AND revision.content_digest IS NOT NULL
                   AND registry.digest IS NULL
             )",
            params![workspace_id, resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if has_local_location && missing_local_registry {
        return Err(StoreError::Integrity(
            "managed Resource revision is missing its content registry row".to_owned(),
        ));
    }

    let mut grouped: BTreeMap<PurgeTargetGroupKey, PurgeTargetRevisionAndChunkRefs> =
        BTreeMap::new();
    {
        let mut statement = connection
            .prepare(
                "SELECT revision.content_digest, revision.resource_revision_id,
                        revision.size_bytes, COALESCE(revision.media_type, 'application/octet-stream'),
                        registry.size_bytes, registry.media_type, registry.state
                 FROM resource_revisions revision
                 JOIN resource_content_blob_registry registry
                   ON registry.workspace_id = ?1 AND registry.digest = revision.content_digest
                 WHERE revision.resource_id = ?2
                 ORDER BY revision.content_digest, revision.resource_revision_id",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(params![workspace_id, resource_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })
            .map_err(map_database_error)?;
        for row in rows {
            let (
                replica_ref,
                revision_id,
                size,
                media_type,
                registry_size,
                registry_media_type,
                state,
            ) = row.map_err(map_database_error)?;
            if !storage_core::is_sha256_digest(&replica_ref)
                || size.is_none_or(|size| size < 0)
                || from_sql_i64(registry_size, "Resource content registry size")?
                    != u64::try_from(size.unwrap_or_default()).unwrap_or_default()
                || media_type != registry_media_type
                || !matches!(state.as_str(), "RESERVED" | "TRACKED" | "DELETING")
            {
                return Err(StoreError::Integrity(
                    "Resource revision and content registry disagree".to_owned(),
                ));
            }
            grouped
                .entry((replica_ref, ContextDocumentPurgeReplicaKind::Blob.as_str()))
                .or_default()
                .0
                .push(revision_id);
        }
    }

    {
        let mut statement = connection
            .prepare(
                "SELECT index_row.extracted_blob_digest, index_row.resource_revision_id,
                        index_row.extracted_size_bytes, registry.size_bytes, registry.state
                 FROM resource_text_indexes index_row
                 LEFT JOIN resource_index_blob_registry registry
                   ON registry.workspace_id = index_row.workspace_id
                  AND registry.digest = index_row.extracted_blob_digest
                 WHERE index_row.workspace_id = ?1 AND index_row.resource_id = ?2
                 ORDER BY index_row.extracted_blob_digest, index_row.resource_revision_id",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(params![workspace_id, resource_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(map_database_error)?;
        for row in rows {
            let (replica_ref, revision_id, extracted_size, registry_size, state) =
                row.map_err(map_database_error)?;
            if !storage_core::is_sha256_digest(&replica_ref)
                || registry_size != Some(extracted_size)
                || !matches!(state.as_deref(), Some("RESERVED" | "TRACKED" | "DELETING"))
            {
                return Err(StoreError::Integrity(
                    "ResourceIndex projection and registry disagree".to_owned(),
                ));
            }
            grouped
                .entry((
                    replica_ref,
                    ContextDocumentPurgeReplicaKind::DerivedIndex.as_str(),
                ))
                .or_default()
                .0
                .push(revision_id);
        }
    }

    {
        let mut statement = connection
            .prepare(
                "SELECT refs.digest, refs.upload_id, refs.chunk_index, refs.size_bytes,
                        session.state, registry.size_bytes, registry.state
                 FROM (
                   SELECT chunk.upload_id, chunk.chunk_index,
                          chunk.temporary_blob_ref AS digest,
                          chunk.end_offset_exclusive - chunk.start_offset AS size_bytes
                   FROM resource_upload_chunks chunk
                   UNION
                   SELECT reservation.upload_id, reservation.chunk_index,
                          reservation.digest, reservation.size_bytes
                   FROM resource_upload_blob_reservations reservation
                 ) refs
                 JOIN resource_upload_sessions session ON session.upload_id = refs.upload_id
                 LEFT JOIN resource_upload_chunk_blob_registry registry
                   ON registry.workspace_id = session.workspace_id
                  AND registry.digest = refs.digest
                 WHERE session.workspace_id = ?1
                   AND (session.resource_id = ?2 OR session.committed_resource_id = ?2)
                 ORDER BY refs.digest, refs.upload_id, refs.chunk_index",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(params![workspace_id, resource_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(map_database_error)?;
        for row in rows {
            let (
                replica_ref,
                upload_id,
                chunk_index,
                size_bytes,
                session_state,
                registry_size,
                registry_state,
            ) = row.map_err(map_database_error)?;
            if !storage_core::is_sha256_digest(&replica_ref)
                || upload_id.trim().is_empty()
                || upload_id.contains('\0')
                || size_bytes <= 0
                || from_sql_i64(size_bytes, "ResourceUpload chunk size")? > 4_194_304
            {
                return Err(StoreError::Integrity(
                    "ResourceUpload chunk ledger identity is invalid".to_owned(),
                ));
            }
            let Some(registry_size) = registry_size else {
                if matches!(session_state.as_str(), "OPEN" | "CONTENT_RECEIVED") {
                    return Err(StoreError::Integrity(
                        "active ResourceUpload chunk is missing its blob registry row".to_owned(),
                    ));
                }
                // Terminal uploads may already have had their transfer object collected.
                continue;
            };
            if registry_size != size_bytes
                || !matches!(
                    registry_state.as_deref(),
                    Some("RESERVED" | "TRACKED" | "DELETING")
                )
            {
                return Err(StoreError::Integrity(
                    "ResourceUpload chunk and blob registry disagree".to_owned(),
                ));
            }
            let chunk_index = from_sql_i64(chunk_index, "ResourceUpload chunk index")?;
            grouped
                .entry((
                    replica_ref,
                    ContextDocumentPurgeReplicaKind::UploadChunk.as_str(),
                ))
                .or_default()
                .1
                .push(ContextDocumentPurgeUploadChunkRef {
                    upload_id,
                    chunk_index,
                });
        }
    }

    let mut targets = grouped
        .into_iter()
        .map(
            |((replica_ref, kind), (mut target_revision_ids, mut target_upload_chunk_refs))| {
                target_revision_ids.sort();
                target_revision_ids.dedup();
                target_upload_chunk_refs.sort();
                target_upload_chunk_refs.dedup();
                let replica_kind = match kind {
                    "BLOB" => ContextDocumentPurgeReplicaKind::Blob,
                    "DERIVED_INDEX" => ContextDocumentPurgeReplicaKind::DerivedIndex,
                    "UPLOAD_CHUNK" => ContextDocumentPurgeReplicaKind::UploadChunk,
                    _ => unreachable!("the grouped replica kind is locally constructed"),
                };
                if replica_kind == ContextDocumentPurgeReplicaKind::UploadChunk {
                    target_revision_ids.clear();
                } else {
                    target_upload_chunk_refs.clear();
                }
                ContextDocumentPurgeTarget {
                    replica_ref,
                    replica_kind,
                    runtime_id: None,
                    runtime_incarnation_id: None,
                    target_revision_ids,
                    target_upload_chunk_refs,
                }
            },
        )
        .collect::<Vec<_>>();
    targets.sort_by(|left, right| {
        left.replica_ref
            .as_bytes()
            .cmp(right.replica_ref.as_bytes())
            .then_with(|| left.replica_kind.as_str().cmp(right.replica_kind.as_str()))
    });
    Ok(targets)
}

fn unregistered_resource_revision_blobs(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<Vec<BlobRef>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT revision.content_digest, revision.size_bytes, revision.media_type
             FROM resource_revisions revision
             JOIN resources resource
               ON resource.workspace_id = ?1 AND resource.resource_id = revision.resource_id
             LEFT JOIN resource_content_blob_registry registry
               ON registry.workspace_id = resource.workspace_id
              AND registry.digest = revision.content_digest
             WHERE revision.resource_id = ?2
               AND revision.content_digest IS NOT NULL
               AND registry.digest IS NULL
             ORDER BY revision.content_digest, revision.resource_revision_id",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(params![workspace_id, resource_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(map_database_error)?;
    let mut by_digest = BTreeMap::<String, BlobRef>::new();
    for row in rows {
        let (digest, size_bytes, media_type) = row.map_err(map_database_error)?;
        if !storage_core::is_sha256_digest(&digest) {
            return Err(StoreError::Integrity(
                "unregistered Resource revision has an invalid content digest".to_owned(),
            ));
        }
        let size_bytes = size_bytes
            .and_then(|size| u64::try_from(size).ok())
            .ok_or_else(|| {
                StoreError::Integrity(
                    "unregistered Resource revision has no valid content size".to_owned(),
                )
            })?;
        let media_type = media_type.unwrap_or_else(|| "application/octet-stream".to_owned());
        if media_type.trim().is_empty() || media_type.contains('\0') {
            return Err(StoreError::Integrity(
                "unregistered Resource revision has invalid content media type".to_owned(),
            ));
        }
        let blob = BlobRef {
            digest: digest.clone(),
            size_bytes,
            media_type,
        };
        if let Some(existing) = by_digest.get(&digest) {
            if existing != &blob {
                return Err(StoreError::Integrity(
                    "unregistered Resource revisions disagree on blob metadata".to_owned(),
                ));
            }
        } else {
            by_digest.insert(digest, blob);
        }
    }
    Ok(by_digest.into_values().collect())
}

// BlobStore deliberately exposes exact reads rather than an inventory API. Probe only
// retained revision digests that have lost their recovery-registry row. A successful
// read means the exact local object still exists; NotFound proves only that this exact
// object is absent. Callers
// perform this outside SQLite transactions while holding the digest locks.
fn unregistered_resource_revision_blob_present(
    blobs: &dyn BlobStore,
    workspace_id: &str,
    unregistered_blobs: &[BlobRef],
) -> Result<bool, StoreError> {
    for blob in unregistered_blobs {
        match blobs.get(workspace_id, BlobPurpose::Resource, blob) {
            Ok(_) => return Ok(true),
            Err(StoreError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn context_document_deletion_status(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
    principal_id: &str,
) -> Result<Option<ContextDocumentDeletionStatus>, StoreError> {
    let owner: Option<String> = connection
        .query_row(
            "SELECT owner_principal_id FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if owner.as_deref() != Some(principal_id) {
        return Err(StoreError::NotFound);
    }
    let Some(mut resource) = load_resource_detail_record(connection, workspace_id, resource_id)?
    else {
        return Ok(None);
    };
    let Some(metadata) = resource.context_document.take() else {
        return Ok(None);
    };
    let metadata = metadata.as_object().ok_or_else(|| {
        StoreError::Integrity("ContextDocument metadata is not an object".to_owned())
    })?;
    let status = parse_purge_status(
        metadata
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| StoreError::Integrity("ContextDocument status is missing".to_owned()))?,
    )?;
    let plan: Option<(String, i64, String)> = connection
        .query_row(
            "SELECT manifest_digest, target_count, targets_json
             FROM context_document_purge_plans WHERE workspace_id = ?1 AND resource_id = ?2",
            params![workspace_id, resource_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match status {
        ContextDocumentPurgeStatus::Active | ContextDocumentPurgeStatus::Revoked => {
            if plan.is_some()
                || metadata
                    .get("purge_manifest_digest")
                    .is_some_and(|value| !value.is_null())
                || metadata
                    .get("purge_target_count")
                    .is_some_and(|value| !value.is_null())
            {
                return Err(StoreError::Integrity(
                    "active ContextDocument has purge state".to_owned(),
                ));
            }
            Ok(Some(ContextDocumentDeletionStatus {
                resource_id: resource_id.to_owned(),
                status,
                manifest_digest: None,
                required_replica_count: 0,
                acknowledged_replica_count: 0,
                updated_at: resource.resource.updated_at,
            }))
        }
        ContextDocumentPurgeStatus::DeletionPending | ContextDocumentPurgeStatus::Deleted => {
            let digest_in_metadata = metadata
                .get("purge_manifest_digest")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    StoreError::Integrity("purge manifest digest is missing".to_owned())
                })?;
            let target_count_in_metadata = metadata
                .get("purge_target_count")
                .and_then(Value::as_u64)
                .and_then(|count| u32::try_from(count).ok())
                .ok_or_else(|| StoreError::Integrity("purge target count is missing".to_owned()))?;
            let Some((plan_digest, plan_count, targets_json)) = plan else {
                return Err(StoreError::Integrity(
                    "ContextDocument purge tombstone has no sealed plan".to_owned(),
                ));
            };
            let targets: Vec<ContextDocumentPurgeTarget> = serde_json::from_str(&targets_json)
                .map_err(|error| StoreError::Integrity(error.to_string()))?;
            if !storage_core::is_sha256_digest(&plan_digest)
                || plan_digest != digest_in_metadata
                || from_sql_i64(plan_count, "ContextDocument purge target count")?
                    != u64::from(target_count_in_metadata)
                || targets.len()
                    != usize::try_from(target_count_in_metadata).map_err(|_| {
                        StoreError::Integrity("purge target count overflows usize".to_owned())
                    })?
                || digest(&canonical_json(&targets)?) != plan_digest
            {
                return Err(StoreError::Integrity(
                    "ContextDocument purge metadata does not match its sealed plan".to_owned(),
                ));
            }
            let (receipt_count, acknowledged_count): (i64, i64) = connection
                .query_row(
                    "SELECT COUNT(*), COALESCE(SUM(status = 'ACKNOWLEDGED'), 0)
                     FROM context_document_purge_receipts
                     WHERE workspace_id = ?1 AND resource_id = ?2",
                    params![workspace_id, resource_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(map_database_error)?;
            let receipt_count = from_sql_i64(receipt_count, "ContextDocument purge receipt count")?;
            let acknowledged_count = from_sql_i64(
                acknowledged_count,
                "ContextDocument purge acknowledged count",
            )?;
            if receipt_count != u64::from(target_count_in_metadata)
                || acknowledged_count > receipt_count
                || (status == ContextDocumentPurgeStatus::Deleted
                    && acknowledged_count != receipt_count)
            {
                return Err(StoreError::Integrity(
                    "ContextDocument purge receipt totals are inconsistent".to_owned(),
                ));
            }
            Ok(Some(ContextDocumentDeletionStatus {
                resource_id: resource_id.to_owned(),
                status,
                manifest_digest: Some(plan_digest),
                required_replica_count: target_count_in_metadata,
                acknowledged_replica_count: u32::try_from(acknowledged_count).map_err(|_| {
                    StoreError::Integrity("purge receipt count overflows".to_owned())
                })?,
                updated_at: resource.resource.updated_at,
            }))
        }
    }
}

fn list_pending_targets(
    connection: &Connection,
    limit: usize,
) -> Result<Vec<PendingContextDocumentPurgeTarget>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT receipt.workspace_id, receipt.resource_id, plan.manifest_digest,
                    receipt.replica_ref, receipt.replica_kind, receipt.runtime_id,
                    receipt.runtime_incarnation_id, receipt.target_revision_ids_json,
                    receipt.target_upload_chunk_refs_json,
                    plan.targets_json
             FROM context_document_purge_receipts receipt
             JOIN context_document_purge_plans plan
               ON plan.workspace_id = receipt.workspace_id AND plan.resource_id = receipt.resource_id
             JOIN resources resource
               ON resource.workspace_id = receipt.workspace_id AND resource.resource_id = receipt.resource_id
             WHERE receipt.status = 'PENDING'
               AND json_extract(resource.context_document_json, '$.status') = 'DELETION_PENDING'
             ORDER BY receipt.workspace_id, receipt.resource_id, receipt.replica_ref, receipt.replica_kind
             LIMIT ?1",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map([to_sql_i64(limit as u64, "purge page limit")?], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })
        .map_err(map_database_error)?;
    rows.map(|row| {
        let (
            workspace_id,
            resource_id,
            manifest_digest,
            replica_ref,
            replica_kind,
            runtime_id,
            runtime_incarnation_id,
            target_revision_ids_json,
            target_upload_chunk_refs_json,
            targets_json,
        ) = row.map_err(map_database_error)?;
        let target = ContextDocumentPurgeTarget {
            replica_ref,
            replica_kind: parse_replica_kind(&replica_kind)?,
            runtime_id,
            runtime_incarnation_id,
            target_revision_ids: serde_json::from_str(&target_revision_ids_json)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            target_upload_chunk_refs: serde_json::from_str(&target_upload_chunk_refs_json)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
        };
        validate_local_target(&target)?;
        let manifest: Vec<ContextDocumentPurgeTarget> = serde_json::from_str(&targets_json)
            .map_err(|error| StoreError::Integrity(error.to_string()))?;
        if !manifest.contains(&target) || digest(&canonical_json(&manifest)?) != manifest_digest {
            return Err(StoreError::Integrity(
                "pending purge receipt is outside its sealed manifest".to_owned(),
            ));
        }
        Ok(PendingContextDocumentPurgeTarget {
            workspace_id,
            resource_id,
            manifest_digest,
            target,
        })
    })
    .collect()
}

fn list_pending_empty_plans(
    connection: &Connection,
    limit: usize,
) -> Result<Vec<PendingEmptyContextDocumentPurge>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT plan.workspace_id, plan.resource_id, plan.manifest_digest, plan.targets_json
             FROM context_document_purge_plans plan
             JOIN resources resource
               ON resource.workspace_id = plan.workspace_id AND resource.resource_id = plan.resource_id
             WHERE plan.target_count = 0
               AND json_extract(resource.context_document_json, '$.status') = 'DELETION_PENDING'
             ORDER BY plan.workspace_id, plan.resource_id
             LIMIT ?1",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map([to_sql_i64(limit as u64, "purge page limit")?], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(map_database_error)?;
    rows.map(|row| {
        let (workspace_id, resource_id, manifest_digest, targets_json) =
            row.map_err(map_database_error)?;
        let targets: Vec<ContextDocumentPurgeTarget> = serde_json::from_str(&targets_json)
            .map_err(|error| StoreError::Integrity(error.to_string()))?;
        if !targets.is_empty() || digest(&canonical_json(&targets)?) != manifest_digest {
            return Err(StoreError::Integrity(
                "empty ContextDocument purge plan is inconsistent".to_owned(),
            ));
        }
        Ok(PendingEmptyContextDocumentPurge {
            workspace_id,
            resource_id,
            manifest_digest,
        })
    })
    .collect()
}

#[derive(Clone, Debug, PartialEq)]
struct PurgeAcknowledgementCandidate {
    original_resource_version: u64,
    target_count: u32,
    receipt_digest: String,
    acknowledgement_payload: Value,
    final_acknowledgement: bool,
    resource: storage_core::ResourceDetailRecord,
}

enum PurgeAcknowledgementInspection {
    Result(bool),
    Candidate(Box<PurgeAcknowledgementCandidate>),
}

struct PreparedPurgeAcknowledgement {
    candidate: PurgeAcknowledgementCandidate,
    state_ref: AggregateStateRef,
}

fn inspect_purge_target_acknowledgement(
    connection: &Connection,
    command: &AcknowledgeContextDocumentPurgeTargetCommand,
) -> Result<PurgeAcknowledgementInspection, StoreError> {
    let plan: Option<(String, i64, String)> = connection
        .query_row(
            "SELECT manifest_digest, target_count, targets_json
             FROM context_document_purge_plans WHERE workspace_id = ?1 AND resource_id = ?2",
            params![command.workspace_id, command.resource_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((plan_digest, plan_count, targets_json)) = plan else {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    };
    if plan_digest != command.manifest_digest {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    }
    let targets: Vec<ContextDocumentPurgeTarget> = serde_json::from_str(&targets_json)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    if digest(&canonical_json(&targets)?) != plan_digest || !targets.contains(&command.target) {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    }
    let target_count = u32::try_from(from_sql_i64(
        plan_count,
        "ContextDocument purge target count",
    )?)
    .map_err(|_| StoreError::Integrity("purge target count overflows".to_owned()))?;

    let receipt: Option<PurgeReceiptIdentityRow> = connection
        .query_row(
            "SELECT status, runtime_id, runtime_incarnation_id, target_revision_ids_json,
                    target_upload_chunk_refs_json
             FROM context_document_purge_receipts
             WHERE workspace_id = ?1 AND resource_id = ?2
               AND replica_ref = ?3 AND replica_kind = ?4",
            params![
                command.workspace_id,
                command.resource_id,
                command.target.replica_ref,
                command.target.replica_kind.as_str(),
            ],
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
        .optional()
        .map_err(map_database_error)?;
    let Some((
        receipt_status,
        runtime_id,
        runtime_incarnation_id,
        revision_ids_json,
        upload_refs_json,
    )) = receipt
    else {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    };
    let receipt_revision_ids: Vec<String> = serde_json::from_str(&revision_ids_json)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    let receipt_upload_refs: Vec<ContextDocumentPurgeUploadChunkRef> =
        serde_json::from_str(&upload_refs_json)
            .map_err(|error| StoreError::Integrity(error.to_string()))?;
    if runtime_id != command.target.runtime_id
        || runtime_incarnation_id != command.target.runtime_incarnation_id
        || receipt_revision_ids != command.target.target_revision_ids
        || receipt_upload_refs != command.target.target_upload_chunk_refs
    {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    }
    if receipt_status == "ACKNOWLEDGED" {
        return Ok(PurgeAcknowledgementInspection::Result(true));
    }
    if receipt_status != "PENDING" {
        return Err(StoreError::Integrity(
            "ContextDocument purge receipt has an invalid state".to_owned(),
        ));
    }
    let mut resource =
        load_resource_detail_record(connection, &command.workspace_id, &command.resource_id)?
            .ok_or(StoreError::NotFound)?;
    let original_resource_version = resource.resource.version;
    let mut metadata = resource
        .context_document
        .take()
        .ok_or(StoreError::NotFound)?;
    let metadata_object = metadata.as_object_mut().ok_or_else(|| {
        StoreError::Integrity("ContextDocument metadata is not an object".to_owned())
    })?;
    if metadata_object.get("status").and_then(Value::as_str) != Some("DELETION_PENDING")
        || metadata_object
            .get("purge_manifest_digest")
            .and_then(Value::as_str)
            != Some(command.manifest_digest.as_str())
        || metadata_object
            .get("purge_target_count")
            .and_then(Value::as_u64)
            != Some(u64::from(target_count))
    {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    }
    if replica_registry_exists(connection, &command.workspace_id, &command.target)? {
        return Ok(PurgeAcknowledgementInspection::Result(false));
    }
    let (total_receipts, acknowledged_receipts): (i64, i64) = connection
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(status = 'ACKNOWLEDGED'), 0)
             FROM context_document_purge_receipts
             WHERE workspace_id = ?1 AND resource_id = ?2",
            params![command.workspace_id, command.resource_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(map_database_error)?;
    let total_receipts = from_sql_i64(total_receipts, "ContextDocument purge receipt count")?;
    let acknowledged_receipts = from_sql_i64(
        acknowledged_receipts,
        "ContextDocument purge acknowledgement count",
    )?;
    if total_receipts != u64::from(target_count) || acknowledged_receipts >= total_receipts {
        return Err(StoreError::Integrity(
            "ContextDocument purge receipt totals are inconsistent".to_owned(),
        ));
    }
    let final_acknowledgement = acknowledged_receipts + 1 == total_receipts;
    let previous_updated_at = canonicalize_utc_timestamp(&resource.resource.updated_at)?;
    if command.event.recorded_at <= previous_updated_at
        || (final_acknowledgement
            && (command.completion_event.recorded_at <= previous_updated_at
                || command.completion_event.recorded_at < command.event.recorded_at))
    {
        return Err(StoreError::Invalid(
            "purge acknowledgement event timestamps must advance".to_owned(),
        ));
    }

    let target_digest = digest(&canonical_json(&command.target)?);
    let acknowledgement_payload = json!({
        "resource_id": command.resource_id,
        "purge_manifest_digest": command.manifest_digest,
        "replica_ref": command.target.replica_ref,
        "replica_kind": command.target.replica_kind.as_str(),
        "runtime_id": command.target.runtime_id,
        "runtime_incarnation_id": command.target.runtime_incarnation_id,
        "target_digest": target_digest,
        "acknowledged_at": command.acknowledged_at,
    });
    let receipt_digest = digest(&canonical_json(&acknowledgement_payload)?);
    if final_acknowledgement {
        metadata_object.insert(
            "status".to_owned(),
            Value::String(ContextDocumentPurgeStatus::Deleted.as_str().to_owned()),
        );
        resource.resource.updated_at = command.completion_event.recorded_at.clone();
    } else {
        resource.resource.updated_at = command.event.recorded_at.clone();
    }
    resource.resource.version = resource
        .resource
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Resource version overflow".to_owned()))?;
    resource.context_document = Some(Value::Object(metadata_object.clone()));

    Ok(PurgeAcknowledgementInspection::Candidate(Box::new(
        PurgeAcknowledgementCandidate {
            original_resource_version,
            target_count,
            receipt_digest,
            acknowledgement_payload,
            final_acknowledgement,
            resource,
        },
    )))
}

fn commit_purge_target_acknowledgement(
    connection: &mut Connection,
    command: AcknowledgeContextDocumentPurgeTargetCommand,
    prepared: PreparedPurgeAcknowledgement,
) -> Result<bool, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let candidate = match inspect_purge_target_acknowledgement(&transaction, &command)? {
        PurgeAcknowledgementInspection::Result(result) => return Ok(result),
        PurgeAcknowledgementInspection::Candidate(candidate) => *candidate,
    };
    if candidate != prepared.candidate {
        return Ok(false);
    }
    let PurgeAcknowledgementCandidate {
        original_resource_version,
        target_count,
        receipt_digest,
        mut acknowledgement_payload,
        final_acknowledgement,
        resource,
    } = prepared.candidate;
    let changed_receipt = transaction
        .execute(
            "UPDATE context_document_purge_receipts
             SET status = 'ACKNOWLEDGED', acknowledged_at = ?1, receipt_digest = ?2
             WHERE workspace_id = ?3 AND resource_id = ?4
               AND replica_ref = ?5 AND replica_kind = ?6 AND status = 'PENDING'",
            params![
                command.acknowledged_at,
                receipt_digest,
                command.workspace_id,
                command.resource_id,
                command.target.replica_ref,
                command.target.replica_kind.as_str(),
            ],
        )
        .map_err(map_database_error)?;
    if changed_receipt != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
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
                to_sql_i64(original_resource_version, "previous Resource version")?,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(original_resource_version),
            actual: None,
        });
    }
    acknowledgement_payload["receipt_digest"] = Value::String(receipt_digest);
    acknowledgement_payload["aggregate_version"] = json!(resource.resource.version);
    insert_domain_event(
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
            event_type: "resource.context_document.purge.acknowledged.v2".to_owned(),
            payload: acknowledgement_payload,
            recorded_at: command.event.recorded_at.clone(),
        },
        &prepared.state_ref,
    )?;
    if final_acknowledgement {
        insert_domain_event(
            &transaction,
            EventDraft {
                event_id: command.completion_event.event_id,
                workspace_id: command.workspace_id.clone(),
                entity_type: "Resource".to_owned(),
                entity_id: command.resource_id.clone(),
                origin_runtime_id: command.completion_event.origin_runtime_id,
                entity_revision: resource.resource.version,
                hlc_timestamp: command.completion_event.hlc_timestamp,
                correlation_id: command.completion_event.correlation_id,
                causation_id: command.completion_event.causation_id,
                schema_version: 1,
                event_type: "resource.context_document.status.changed.v1".to_owned(),
                payload: status_changed_payload(
                    &command.resource_id,
                    ContextDocumentPurgeStatus::DeletionPending.as_str(),
                    ContextDocumentPurgeStatus::Deleted,
                    json!({"kind": "SERVICE", "service_id": PURGE_RECONCILER_SERVICE_ID}),
                    &command.manifest_digest,
                    target_count,
                    resource.resource.version,
                ),
                recorded_at: command.completion_event.recorded_at,
            },
            &prepared.state_ref,
        )?;
    }
    transaction.commit().map_err(map_database_error)?;
    Ok(true)
}

fn replica_registry_exists(
    connection: &Connection,
    workspace_id: &str,
    target: &ContextDocumentPurgeTarget,
) -> Result<bool, StoreError> {
    let table = match target.replica_kind {
        ContextDocumentPurgeReplicaKind::Blob => "resource_content_blob_registry",
        ContextDocumentPurgeReplicaKind::DerivedIndex => "resource_index_blob_registry",
        ContextDocumentPurgeReplicaKind::UploadChunk => "resource_upload_chunk_blob_registry",
    };
    let sql =
        format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE workspace_id = ?1 AND digest = ?2)");
    connection
        .query_row(&sql, params![workspace_id, target.replica_ref], |row| {
            row.get(0)
        })
        .map_err(map_database_error)
}

#[derive(Clone, Debug, PartialEq)]
struct EmptyPurgeCompletionCandidate {
    original_resource_version: u64,
    resource: storage_core::ResourceDetailRecord,
    unregistered_revision_blobs: Vec<BlobRef>,
}

enum EmptyPurgeCompletionInspection {
    Result(bool),
    Candidate(Box<EmptyPurgeCompletionCandidate>),
}

struct PreparedEmptyPurgeCompletion {
    candidate: EmptyPurgeCompletionCandidate,
    state_ref: AggregateStateRef,
}

fn inspect_empty_purge_completion(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
    manifest_digest: &str,
    event: &ContextDocumentStatusEventContext,
) -> Result<EmptyPurgeCompletionInspection, StoreError> {
    let plan: Option<(String, i64, String)> = connection
        .query_row(
            "SELECT manifest_digest, target_count, targets_json
             FROM context_document_purge_plans WHERE workspace_id = ?1 AND resource_id = ?2",
            params![workspace_id, resource_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((plan_digest, target_count, targets_json)) = plan else {
        return Ok(EmptyPurgeCompletionInspection::Result(false));
    };
    if plan_digest != manifest_digest || target_count != 0 || targets_json != "[]" {
        return Ok(EmptyPurgeCompletionInspection::Result(false));
    }
    let Some(mut resource) = load_resource_detail_record(connection, workspace_id, resource_id)?
    else {
        return Ok(EmptyPurgeCompletionInspection::Result(false));
    };
    let original_resource_version = resource.resource.version;
    let mut metadata = resource
        .context_document
        .take()
        .ok_or(StoreError::NotFound)?;
    let metadata_object = metadata.as_object_mut().ok_or_else(|| {
        StoreError::Integrity("ContextDocument metadata is not an object".to_owned())
    })?;
    let current_status = metadata_object.get("status").and_then(Value::as_str);
    if metadata_object
        .get("purge_manifest_digest")
        .and_then(Value::as_str)
        != Some(manifest_digest)
        || metadata_object
            .get("purge_target_count")
            .and_then(Value::as_u64)
            != Some(0)
    {
        return Ok(EmptyPurgeCompletionInspection::Result(false));
    }
    if current_status == Some(ContextDocumentPurgeStatus::Deleted.as_str()) {
        return Ok(EmptyPurgeCompletionInspection::Result(true));
    }
    if current_status != Some(ContextDocumentPurgeStatus::DeletionPending.as_str()) {
        return Ok(EmptyPurgeCompletionInspection::Result(false));
    }
    if empty_plan_inventory_present(connection, workspace_id, resource_id)? {
        return Ok(EmptyPurgeCompletionInspection::Result(false));
    }
    let unregistered_revision_blobs =
        unregistered_resource_revision_blobs(connection, workspace_id, resource_id)?;
    let previous_updated_at = canonicalize_utc_timestamp(&resource.resource.updated_at)?;
    if event.recorded_at <= previous_updated_at {
        return Err(StoreError::Invalid(
            "ContextDocument purge completion timestamp must advance the Resource".to_owned(),
        ));
    }
    metadata_object.insert(
        "status".to_owned(),
        Value::String(ContextDocumentPurgeStatus::Deleted.as_str().to_owned()),
    );
    resource.resource.version = resource
        .resource
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Resource version overflow".to_owned()))?;
    resource.resource.updated_at = event.recorded_at.clone();
    resource.context_document = Some(Value::Object(metadata_object.clone()));
    Ok(EmptyPurgeCompletionInspection::Candidate(Box::new(
        EmptyPurgeCompletionCandidate {
            original_resource_version,
            resource,
            unregistered_revision_blobs,
        },
    )))
}

fn commit_empty_purge_completion(
    connection: &mut Connection,
    workspace_id: &str,
    resource_id: &str,
    manifest_digest: &str,
    event: ContextDocumentStatusEventContext,
    prepared: PreparedEmptyPurgeCompletion,
) -> Result<bool, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let candidate = match inspect_empty_purge_completion(
        &transaction,
        workspace_id,
        resource_id,
        manifest_digest,
        &event,
    )? {
        EmptyPurgeCompletionInspection::Result(result) => return Ok(result),
        EmptyPurgeCompletionInspection::Candidate(candidate) => *candidate,
    };
    if candidate != prepared.candidate {
        return Ok(false);
    }
    let EmptyPurgeCompletionCandidate {
        original_resource_version,
        resource,
        unregistered_revision_blobs: _,
    } = prepared.candidate;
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
                workspace_id,
                resource_id,
                to_sql_i64(original_resource_version, "previous Resource version")?,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(original_resource_version),
            actual: None,
        });
    }
    insert_domain_event(
        &transaction,
        EventDraft {
            event_id: event.event_id,
            workspace_id: workspace_id.to_owned(),
            entity_type: "Resource".to_owned(),
            entity_id: resource_id.to_owned(),
            origin_runtime_id: event.origin_runtime_id,
            entity_revision: resource.resource.version,
            hlc_timestamp: event.hlc_timestamp,
            correlation_id: event.correlation_id,
            causation_id: event.causation_id,
            schema_version: 1,
            event_type: "resource.context_document.status.changed.v1".to_owned(),
            payload: status_changed_payload(
                resource_id,
                ContextDocumentPurgeStatus::DeletionPending.as_str(),
                ContextDocumentPurgeStatus::Deleted,
                json!({"kind": "SERVICE", "service_id": PURGE_RECONCILER_SERVICE_ID}),
                manifest_digest,
                0,
                resource.resource.version,
            ),
            recorded_at: event.recorded_at,
        },
        &prepared.state_ref,
    )?;
    transaction.commit().map_err(map_database_error)?;
    Ok(true)
}

fn empty_plan_inventory_present(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<bool, StoreError> {
    let any_locations: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resource_locations WHERE resource_id = ?1)",
            [resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if any_locations {
        return Ok(true);
    }
    let any_indexes: bool = connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM resource_text_indexes
                 WHERE workspace_id = ?1 AND resource_id = ?2
             )",
            params![workspace_id, resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if any_indexes {
        return Ok(true);
    }
    let content_object_registered: bool = connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM resource_revisions revision
                 JOIN resource_content_blob_registry registry
                   ON registry.workspace_id = ?1 AND registry.digest = revision.content_digest
                 WHERE revision.resource_id = ?2 AND revision.content_digest IS NOT NULL
             )",
            params![workspace_id, resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if content_object_registered {
        return Ok(true);
    }
    let upload_object_registered: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resource_upload_chunk_blob_registry registry
               WHERE registry.workspace_id = ?1
                 AND (
                   EXISTS (
                     SELECT 1 FROM resource_upload_chunks chunk
                     JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
                     WHERE session.workspace_id = registry.workspace_id
                       AND chunk.temporary_blob_ref = registry.digest
                       AND (session.resource_id = ?2 OR session.committed_resource_id = ?2)
                   ) OR EXISTS (
                   SELECT 1 FROM resource_upload_blob_reservations reservation
                   JOIN resource_upload_sessions session ON session.upload_id = reservation.upload_id
                   WHERE session.workspace_id = registry.workspace_id
                     AND reservation.digest = registry.digest
                     AND (session.resource_id = ?2 OR session.committed_resource_id = ?2)
                 )
                 )
             )",
            params![workspace_id, resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if upload_object_registered {
        return Ok(true);
    }
    // Once a ResourceIndex row is removed there is no longer a durable owner pointer
    // from that digest to a particular Resource. An unrooted Workspace registry row is
    // therefore conservatively treated as unresolved local inventory until the fenced
    // collector removes it. Rooted objects belonging to other Resources do not block.
    connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM resource_index_blob_registry registry
                 WHERE registry.workspace_id = ?1
                   AND NOT EXISTS (
                       SELECT 1 FROM resource_text_indexes index_row
                       WHERE index_row.workspace_id = registry.workspace_id
                         AND index_row.extracted_blob_digest = registry.digest
                   )
             )",
            [workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)
}

