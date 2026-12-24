fn write_resource_snapshot(
    blobs: &dyn BlobStore,
    workspace_id: &str,
    resource: &storage_core::ResourceDetailRecord,
) -> Result<AggregateStateRef, StoreError> {
    let state_bytes = canonical_json(resource)?;
    let blob = blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &state_bytes,
        RESOURCE_AGGREGATE_MEDIA_TYPE,
    )?;
    if blobs.get(workspace_id, BlobPurpose::AggregateState, &blob)? != state_bytes {
        return Err(StoreError::Integrity(
            "ContextDocument purge aggregate snapshot failed verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: resource.resource.version,
        record_schema_version: 1,
    })
}

fn status_changed_payload(
    resource_id: &str,
    from: &str,
    to: ContextDocumentPurgeStatus,
    changed_by: Value,
    manifest_digest: &str,
    target_count: u32,
    aggregate_version: u64,
) -> Value {
    json!({
        "resource_id": resource_id,
        "from": from,
        "to": to.as_str(),
        "changed_by": changed_by,
        "aggregate_version": aggregate_version,
        "purge_manifest_digest": manifest_digest,
        "purge_target_count": target_count,
    })
}

fn parse_purge_status(value: &str) -> Result<ContextDocumentPurgeStatus, StoreError> {
    match value {
        "ACTIVE" => Ok(ContextDocumentPurgeStatus::Active),
        "REVOKED" => Ok(ContextDocumentPurgeStatus::Revoked),
        "DELETION_PENDING" => Ok(ContextDocumentPurgeStatus::DeletionPending),
        "DELETED" => Ok(ContextDocumentPurgeStatus::Deleted),
        _ => Err(StoreError::Integrity(
            "stored ContextDocument status is invalid".to_owned(),
        )),
    }
}

fn parse_replica_kind(value: &str) -> Result<ContextDocumentPurgeReplicaKind, StoreError> {
    match value {
        "BLOB" => Ok(ContextDocumentPurgeReplicaKind::Blob),
        "DERIVED_INDEX" => Ok(ContextDocumentPurgeReplicaKind::DerivedIndex),
        "UPLOAD_CHUNK" => Ok(ContextDocumentPurgeReplicaKind::UploadChunk),
        _ => Err(StoreError::Integrity(
            "stored ContextDocument purge replica kind is invalid".to_owned(),
        )),
    }
}

fn validate_local_target(target: &ContextDocumentPurgeTarget) -> Result<(), StoreError> {
    if !storage_core::is_sha256_digest(&target.replica_ref)
        || target.runtime_id.is_some()
        || target.runtime_incarnation_id.is_some()
        || target
            .target_revision_ids
            .iter()
            .any(|revision_id| revision_id.trim().is_empty() || revision_id.contains('\0'))
    {
        return Err(StoreError::Invalid(
            "ContextDocument purge target is not a valid local replica".to_owned(),
        ));
    }
    match target.replica_kind {
        ContextDocumentPurgeReplicaKind::Blob | ContextDocumentPurgeReplicaKind::DerivedIndex => {
            if target.target_revision_ids.is_empty() || !target.target_upload_chunk_refs.is_empty()
            {
                return Err(StoreError::Invalid(
                    "ContextDocument purge Resource target has the wrong reference set".to_owned(),
                ));
            }
        }
        ContextDocumentPurgeReplicaKind::UploadChunk => {
            if !target.target_revision_ids.is_empty() || target.target_upload_chunk_refs.is_empty()
            {
                return Err(StoreError::Invalid(
                    "ContextDocument purge upload target has the wrong reference set".to_owned(),
                ));
            }
            if target.target_upload_chunk_refs.iter().any(|reference| {
                reference.upload_id.trim().is_empty()
                    || reference.upload_id.contains('\0')
                    || reference.chunk_index > i64::MAX as u64
            }) {
                return Err(StoreError::Invalid(
                    "ContextDocument purge upload chunk reference is invalid".to_owned(),
                ));
            }
            let mut sorted_refs = target.target_upload_chunk_refs.clone();
            sorted_refs.sort();
            sorted_refs.dedup();
            if sorted_refs != target.target_upload_chunk_refs {
                return Err(StoreError::Invalid(
                    "ContextDocument purge upload chunk refs are not uniquely sorted".to_owned(),
                ));
            }
        }
    }
    let mut sorted_revision_ids = target.target_revision_ids.clone();
    sorted_revision_ids.sort();
    sorted_revision_ids.dedup();
    if sorted_revision_ids != target.target_revision_ids {
        return Err(StoreError::Invalid(
            "ContextDocument purge target revision IDs are not uniquely sorted".to_owned(),
        ));
    }
    Ok(())
}

include!("../context_document_purge_unit_tests.rs");
