fn create_resource_upload_transaction(
    connection: &mut Connection,
    request: WorkspaceCreateRequest,
    session: ResourceUploadSessionRecord,
    draft: EventDraft,
    state_ref: AggregateStateRef,
) -> Result<ResourceUploadSessionRecord, StoreError> {
    if request.principal_id.trim().is_empty()
        || request.request_id.trim().is_empty()
        || session.upload_id.trim().is_empty()
        || session.workspace_id.trim().is_empty()
        || session.display_name.trim().is_empty()
        || !session.expected_digest.as_deref().is_some_and(|value| {
            value.len() == 71
                && value.starts_with("sha256:")
                && value[7..]
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
    {
        return Err(StoreError::Invalid("upload identity is invalid".to_owned()));
    }
    if let Some(resource_id) = session.resource_id.as_deref()
        && (request
            .request_payload
            .get("operation")
            .and_then(Value::as_str)
            != Some("resource.revision.upload.create.v1")
            || request
                .request_payload
                .get("workspace_id")
                .and_then(Value::as_str)
                != Some(session.workspace_id.as_str())
            || request
                .request_payload
                .get("resource_id")
                .and_then(Value::as_str)
                != Some(resource_id)
            || request
                .request_payload
                .get("expected_resource_version")
                .and_then(Value::as_u64)
                != session.expected_resource_version
            || request.request_payload.get("parent_revision_ids").cloned()
                != Some(json!(session.parent_revision_ids))
            || request
                .request_payload
                .get("media_type")
                .and_then(Value::as_str)
                != Some(session.media_type.as_str())
            || request
                .request_payload
                .get("size_bytes")
                .and_then(Value::as_u64)
                != Some(session.expected_size_bytes)
            || request
                .request_payload
                .get("expected_digest")
                .and_then(Value::as_str)
                != session.expected_digest.as_deref())
    {
        return Err(StoreError::Invalid(
            "revision upload idempotency payload does not match its pinned session".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&request.request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![request.principal_id, request.request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((prior_digest, response, response_digest)) = prior {
        if prior_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response = response.ok_or_else(|| {
            StoreError::Integrity("upload idempotency receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "upload idempotency receipt digest is invalid".to_owned(),
            ));
        }
        return serde_json::from_str(&response)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }
    let active: Option<String> = tx
        .query_row(
            "SELECT status FROM workspaces WHERE workspace_id = ?1",
            [&session.workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match active.as_deref() {
        Some("ACTIVE") => {}
        Some(_) => {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        None => return Err(StoreError::NotFound),
    }
    if let (Some(resource_id), Some(expected_version)) = (
        session.resource_id.as_deref(),
        session.expected_resource_version,
    ) {
        let current: Option<(i64, Option<String>)> = tx.query_row(
            "SELECT version, json_extract(context_document_json, '$.status') FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
            params![session.workspace_id, resource_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(map_database_error)?;
        let Some((actual_version, context_status)) = current else {
            return Err(StoreError::NotFound);
        };
        let actual_version = from_sql_i64(actual_version, "Resource version")?;
        if actual_version != expected_version {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: Some(actual_version),
            });
        }
        if context_status
            .as_deref()
            .is_some_and(|status| status != "ACTIVE")
        {
            return Err(StoreError::Invalid(
                "ContextDocument is not active".to_owned(),
            ));
        }
        let mut statement = tx.prepare(
            "SELECT candidate.resource_revision_id FROM resource_revisions candidate
             WHERE candidate.resource_id = ?1 AND NOT EXISTS (
               SELECT 1 FROM resource_revision_parents edge
               WHERE edge.resource_id = candidate.resource_id AND edge.parent_revision_id = candidate.resource_revision_id
             ) ORDER BY candidate.resource_revision_id"
        ).map_err(map_database_error)?;
        let heads = statement
            .query_map([resource_id], |row| row.get::<_, String>(0))
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?;
        let mut parents = session.parent_revision_ids.clone();
        parents.sort();
        if parents != heads {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: Some(actual_version),
            });
        }
    }
    let state = if session.expected_size_bytes == 0 {
        "CONTENT_RECEIVED"
    } else {
        "OPEN"
    };
    if session
        .folder_import
        .as_ref()
        .is_some_and(|origin| origin.relative_path != session.display_name)
    {
        return Err(StoreError::Invalid(
            "folder import path does not match Resource display name".to_owned(),
        ));
    }
    let folder_import_json = session
        .folder_import
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let parent_ids_json = String::from_utf8(canonical_json(&session.parent_revision_ids)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO resource_upload_sessions(upload_id, workspace_id, display_name, media_type, expected_size_bytes, expected_digest, context_document_json, folder_import_json, chunk_size_bytes, state, expires_at, resource_id, committed_resource_id, expected_resource_version, parent_revision_ids_json, created_at, version, progress_version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, ?13, ?14, ?15, 1, 1)",
        params![session.upload_id, session.workspace_id, session.display_name, session.media_type, to_sql_i64(session.expected_size_bytes, "upload size")?, session.expected_digest, session.context_document.as_ref().map(canonical_json).transpose()?.map(String::from_utf8).transpose().map_err(|error| StoreError::Invalid(error.to_string()))?, folder_import_json, to_sql_i64(session.chunk_size_bytes, "chunk size")?, state, session.expires_at, session.resource_id, session.expected_resource_version.map(|value| to_sql_i64(value, "Resource version")).transpose()?, parent_ids_json, session.created_at],
    ).map_err(map_database_error)?;
    let mut created = session;
    created.state = if created.expected_size_bytes == 0 {
        ResourceUploadState::ContentReceived
    } else {
        ResourceUploadState::Open
    };
    if draft.workspace_id != created.workspace_id
        || draft.entity_type != "ResourceUpload"
        || draft.entity_id != created.upload_id
        || draft.entity_revision != created.version
        || draft.event_type != "resource.upload.created.v1"
        || draft.payload.get("upload_id").and_then(Value::as_str)
            != Some(created.upload_id.as_str())
        || draft.payload.get("workspace_id").and_then(Value::as_str)
            != Some(created.workspace_id.as_str())
        || draft
            .payload
            .get("expected_size_bytes")
            .and_then(Value::as_u64)
            != Some(created.expected_size_bytes)
        || draft
            .payload
            .get("chunk_size_bytes")
            .and_then(Value::as_u64)
            != Some(created.chunk_size_bytes)
        || draft.payload.get("expires_at").and_then(Value::as_str)
            != Some(created.expires_at.as_str())
        || draft
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(created.version)
        || state_ref.entity_revision != created.version
    {
        return Err(StoreError::Invalid(
            "Resource upload creation event does not match its session".to_owned(),
        ));
    }
    if created.expected_digest.as_deref()
        != draft.payload.get("expected_digest").and_then(Value::as_str)
    {
        return Err(StoreError::Invalid(
            "Resource upload creation digest does not match".to_owned(),
        ));
    }
    if draft.payload.get("resource_id").and_then(Value::as_str) != created.resource_id.as_deref()
        || draft
            .payload
            .get("expected_resource_version")
            .and_then(Value::as_u64)
            != created.expected_resource_version
        || draft
            .payload
            .get("parent_revision_ids")
            .cloned()
            .unwrap_or_else(|| json!([]))
            != json!(created.parent_revision_ids)
    {
        return Err(StoreError::Invalid(
            "Resource upload revision pin does not match its session".to_owned(),
        ));
    }
    insert_upload_domain_event(&tx, draft, state_ref)?;
    let response = String::from_utf8(canonical_json(&created)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![request.principal_id, request.request_id, request_digest, response, digest(response.as_bytes()), created.created_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(created)
}

fn load_resource_upload(
    connection: &Connection,
    workspace_id: &str,
    upload_id: &str,
) -> Result<Option<ResourceUploadSessionRecord>, StoreError> {
    let row: Option<ResourceUploadSessionRow> = connection.query_row(
        "SELECT workspace_id, display_name, media_type, expected_size_bytes, expected_digest, context_document_json, folder_import_json, resource_id, committed_resource_id, expected_resource_version, parent_revision_ids_json, state, expires_at, created_at, version, progress_version, chunk_size_bytes FROM resource_upload_sessions WHERE upload_id = ?1 AND (?2 = '' OR workspace_id = ?2)",
        params![upload_id, workspace_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?, row.get(12)?, row.get(13)?, row.get(14)?, row.get(15)?, row.get(16)?)),
    ).optional().map_err(map_database_error)?;
    let Some((
        workspace_id,
        display_name,
        media_type,
        expected_size,
        expected_digest,
        context_document,
        folder_import,
        resource_id,
        committed_resource_id,
        expected_resource_version,
        parents,
        state,
        expires_at,
        created_at,
        version,
        progress_version,
        chunk_size,
    )) = row
    else {
        return Ok(None);
    };
    let chunks = load_resource_upload_ranges(connection, upload_id)?;
    let size = from_sql_i64(expected_size, "upload size")?;
    let mut next_missing_offset = 0_u64;
    for range in &chunks {
        if range.start_offset != next_missing_offset {
            break;
        }
        next_missing_offset = range.end_offset_inclusive.saturating_add(1);
    }
    let state = match state.as_str() {
        "OPEN" => ResourceUploadState::Open,
        "CONTENT_RECEIVED" => ResourceUploadState::ContentReceived,
        "COMMITTED" => ResourceUploadState::Committed,
        "FAILED" => ResourceUploadState::Failed,
        "EXPIRED" => ResourceUploadState::Expired,
        _ => {
            return Err(StoreError::CorruptSchema(
                "unknown Resource upload state".to_owned(),
            ));
        }
    };
    Ok(Some(ResourceUploadSessionRecord {
        upload_id: upload_id.to_owned(),
        workspace_id,
        display_name,
        media_type,
        expected_size_bytes: size,
        expected_digest,
        context_document: context_document
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(|error| StoreError::CorruptSchema(error.to_string()))?,
        folder_import: folder_import
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(|error| StoreError::CorruptSchema(error.to_string()))?,
        resource_id,
        committed_resource_id,
        expected_resource_version: expected_resource_version
            .map(|value| from_sql_i64(value, "Resource version"))
            .transpose()?,
        parent_revision_ids: serde_json::from_str(&parents)
            .map_err(|error| StoreError::CorruptSchema(error.to_string()))?,
        chunk_size_bytes: from_sql_i64(chunk_size, "upload chunk size")?,
        received_ranges: chunks,
        next_missing_offset,
        state,
        expires_at,
        created_at,
        version: from_sql_i64(version, "upload lifecycle version")?,
        progress_version: from_sql_i64(progress_version, "upload progress version")?,
    }))
}

fn load_resource_upload_commit_receipt(
    connection: &Connection,
    principal_id: &str,
    upload_id: &str,
) -> Result<Option<CommittedResource>, StoreError> {
    let request_id = format!("resource-upload-commit:{upload_id}");
    let row: Option<(Option<String>, Option<String>)> = connection.query_row(
        "SELECT response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![principal_id, request_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(map_database_error)?;
    let Some((response, response_digest)) = row else {
        return Ok(None);
    };
    let response = response.ok_or_else(|| {
        StoreError::Integrity("Resource upload commit receipt is incomplete".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Resource upload commit receipt digest is invalid".to_owned(),
        ));
    }
    serde_json::from_str(&response)
        .map(Some)
        .map_err(|error| StoreError::Integrity(error.to_string()))
}

fn resource_upload_commit_request_payload(
    session: &ResourceUploadSessionRecord,
) -> Result<Value, StoreError> {
    if let Some(resource_id) = session.resource_id.as_deref() {
        let expected_resource_version = session.expected_resource_version.ok_or_else(|| {
            StoreError::Integrity("revision upload has no pinned Resource version".to_owned())
        })?;
        Ok(json!({
            "operation": "resource.revision.upload.commit.v1",
            "upload_id": session.upload_id,
            "resource_id": resource_id,
            "expected_resource_version": expected_resource_version,
            "parent_revision_ids": session.parent_revision_ids,
        }))
    } else {
        Ok(json!({
            "operation": "resource.upload.commit.v1",
            "upload_id": session.upload_id,
        }))
    }
}

fn resolve_resource_upload_commit_receipt_transaction(
    connection: &mut Connection,
    principal_id: &str,
    request_id: &str,
    requested_session: &ResourceUploadSessionRecord,
) -> Result<Option<CommittedResource>, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let session = load_resource_upload(
        &tx,
        &requested_session.workspace_id,
        &requested_session.upload_id,
    )?
    .ok_or(StoreError::NotFound)?;
    let request_payload = resource_upload_commit_request_payload(&session)?;
    let request_digest = digest(&canonical_json(&request_payload)?);
    let caller_receipt =
        verify_resource_upload_commit_receipt(&tx, principal_id, request_id, &request_digest)?;
    let deterministic_request_id = format!("resource-upload-commit:{}", session.upload_id);
    let committed = match caller_receipt {
        Some(committed) => Some(committed),
        None => verify_resource_upload_commit_receipt(
            &tx,
            principal_id,
            &deterministic_request_id,
            &request_digest,
        )?,
    };
    let Some(committed) = committed else {
        tx.commit().map_err(map_database_error)?;
        return Ok(None);
    };
    if session.state != ResourceUploadState::Committed
        || session.committed_resource_id.as_deref() != Some(committed.resource.resource_id.as_str())
        || committed.resource.workspace_id != session.workspace_id
    {
        return Err(StoreError::Integrity(
            "Resource upload commit receipt does not match its committed session".to_owned(),
        ));
    }
    if request_id != deterministic_request_id
        && caller_receipt_is_missing(&tx, principal_id, request_id)?
    {
        let response_json = String::from_utf8(canonical_json(&committed)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        tx.execute(
            "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![principal_id, request_id, request_digest, response_json, digest(response_json.as_bytes()), committed.event.recorded_at],
        )
        .map_err(map_database_error)?;
    }
    tx.commit().map_err(map_database_error)?;
    Ok(Some(committed))
}

fn caller_receipt_is_missing(
    connection: &Connection,
    principal_id: &str,
    request_id: &str,
) -> Result<bool, StoreError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2)",
            params![principal_id, request_id],
            |row| row.get(0),
        )
        .map(|exists: i64| exists == 0)
        .map_err(map_database_error)
}

fn list_expired_resource_uploads(
    connection: &Connection,
    now: &str,
    limit: usize,
) -> Result<Vec<ResourceUploadSessionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT upload_id FROM resource_upload_sessions WHERE state IN ('OPEN', 'CONTENT_RECEIVED') AND expires_at <= ?1 ORDER BY expires_at, upload_id LIMIT ?2",
    ).map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![now, to_sql_i64(limit as u64, "upload page size")?],
            |row| row.get::<_, String>(0),
        )
        .map_err(map_database_error)?;
    let mut sessions = Vec::new();
    for row in rows {
        let upload_id = row.map_err(map_database_error)?;
        if let Some(session) = load_resource_upload(connection, "", &upload_id)? {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

fn insert_upload_domain_event(
    transaction: &Transaction<'_>,
    draft: EventDraft,
    state_ref: AggregateStateRef,
) -> Result<DomainEvent, StoreError> {
    if draft.workspace_id.trim().is_empty()
        || draft.event_id.trim().is_empty()
        || draft.origin_runtime_id.trim().is_empty()
        || draft.entity_revision != state_ref.entity_revision
    {
        return Err(StoreError::Invalid(
            "upload lifecycle event is invalid".to_owned(),
        ));
    }
    transaction.execute(
        "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
        params![draft.workspace_id, draft.origin_runtime_id],
    ).map_err(map_database_error)?;
    let origin_sequence: i64 = transaction.query_row(
        "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
        params![draft.workspace_id, draft.origin_runtime_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    let payload_json = String::from_utf8(canonical_json(&draft.payload)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let event = DomainEvent {
        event_id: draft.event_id,
        workspace_id: draft.workspace_id,
        entity_type: draft.entity_type,
        entity_id: draft.entity_id,
        origin_runtime_id: draft.origin_runtime_id,
        origin_sequence: from_sql_i64(origin_sequence, "origin sequence")?,
        entity_revision: draft.entity_revision,
        hlc_timestamp: draft.hlc_timestamp,
        correlation_id: draft.correlation_id,
        causation_id: draft.causation_id,
        schema_version: draft.schema_version,
        event_type: draft.event_type,
        payload: draft.payload,
        aggregate_state_ref: state_ref,
        recorded_at: draft.recorded_at,
        payload_digest: digest(payload_json.as_bytes()),
    };
    transaction.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![event.event_id, event.workspace_id, event.entity_type, event.entity_id, event.origin_runtime_id, to_sql_i64(event.origin_sequence, "origin sequence")?, to_sql_i64(event.entity_revision, "event revision")?, event.hlc_timestamp, event.correlation_id, event.causation_id, i64::from(event.schema_version), event.event_type, payload_json, String::from_utf8(canonical_json(&event.aggregate_state_ref)?).map_err(|error| StoreError::Invalid(error.to_string()))?, event.recorded_at, event.payload_digest],
    ).map_err(map_database_error)?;
    Ok(event)
}

fn expire_resource_upload_transaction(
    connection: &mut Connection,
    expected_progress_version: u64,
    expired: ResourceUploadSessionRecord,
    draft: EventDraft,
    state_ref: AggregateStateRef,
) -> Result<ResourceUploadSessionRecord, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current = load_resource_upload(&transaction, &expired.workspace_id, &expired.upload_id)?
        .ok_or(StoreError::NotFound)?;
    if matches!(
        current.state,
        ResourceUploadState::Expired | ResourceUploadState::Committed | ResourceUploadState::Failed
    ) {
        transaction.commit().map_err(map_database_error)?;
        return Ok(current);
    }
    if current.progress_version != expected_progress_version
        || !matches!(
            current.state,
            ResourceUploadState::Open | ResourceUploadState::ContentReceived
        )
        || expired.version != current.version.saturating_add(1)
        || expired.progress_version != current.progress_version
        || expired.state != ResourceUploadState::Expired
        || current.workspace_id != expired.workspace_id
        || current.display_name != expired.display_name
        || current.media_type != expired.media_type
        || current.expected_size_bytes != expired.expected_size_bytes
        || current.expected_digest != expired.expected_digest
        || current.context_document != expired.context_document
        || current.folder_import != expired.folder_import
        || current.expires_at != expired.expires_at
        || current.received_ranges != expired.received_ranges
        || current.expires_at > draft.recorded_at
        || draft.entity_type != "ResourceUpload"
        || draft.entity_id != expired.upload_id
        || draft.workspace_id != expired.workspace_id
        || draft.entity_revision != expired.version
        || draft.event_type != "resource.upload.status.changed.v1"
        || draft.payload.get("upload_id").and_then(Value::as_str)
            != Some(expired.upload_id.as_str())
        || draft.payload.get("from").and_then(Value::as_str)
            != Some(match current.state {
                ResourceUploadState::Open => "OPEN",
                ResourceUploadState::ContentReceived => "CONTENT_RECEIVED",
                _ => "",
            })
        || draft.payload.get("to").and_then(Value::as_str) != Some("EXPIRED")
        || draft
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(expired.version)
        || state_ref.entity_revision != expired.version
    {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: Some(current.progress_version),
        });
    }
    let changed = transaction.execute(
        "UPDATE resource_upload_sessions SET state = 'EXPIRED', version = version + 1 WHERE upload_id = ?1 AND workspace_id = ?2 AND progress_version = ?3 AND version = ?4 AND state IN ('OPEN', 'CONTENT_RECEIVED')",
        params![expired.upload_id, expired.workspace_id, to_sql_i64(expected_progress_version, "expected upload progress version")?, to_sql_i64(current.version, "upload lifecycle version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: None,
        });
    }
    transaction
        .execute(
            "UPDATE resource_upload_blob_reservations
             SET state = 'DELETING'
             WHERE workspace_id = ?1 AND upload_id = ?2 AND state = 'RESERVED'",
            params![expired.workspace_id, expired.upload_id],
        )
        .map_err(map_database_error)?;
    insert_upload_domain_event(&transaction, draft, state_ref)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(expired)
}

fn fail_resource_upload_transaction(
    connection: &mut Connection,
    expected_version: u64,
    expected_progress_version: u64,
    failed: ResourceUploadSessionRecord,
    draft: EventDraft,
    state_ref: AggregateStateRef,
) -> Result<ResourceUploadSessionRecord, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current = load_resource_upload(&transaction, &failed.workspace_id, &failed.upload_id)?
        .ok_or(StoreError::NotFound)?;
    if current.state != ResourceUploadState::ContentReceived
        || current.version != expected_version
        || current.progress_version != expected_progress_version
    {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: Some(current.progress_version),
        });
    }
    let mut expected_failed = current.clone();
    expected_failed.state = ResourceUploadState::Failed;
    expected_failed.version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("upload lifecycle version overflow".to_owned()))?;
    if failed != expected_failed
        || draft.workspace_id != failed.workspace_id
        || draft.entity_type != "ResourceUpload"
        || draft.entity_id != failed.upload_id
        || draft.entity_revision != failed.version
        || draft.event_type != "resource.upload.status.changed.v1"
        || draft.payload.get("upload_id").and_then(Value::as_str) != Some(failed.upload_id.as_str())
        || draft.payload.get("from").and_then(Value::as_str) != Some("CONTENT_RECEIVED")
        || draft.payload.get("to").and_then(Value::as_str) != Some("FAILED")
        || draft.payload.get("reason_code").and_then(Value::as_str)
            != Some("UPLOAD_CONTENT_INTEGRITY_FAILED")
        || draft
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(failed.version)
        || state_ref.entity_revision != failed.version
        || state_ref.record_schema_version != 1
    {
        return Err(StoreError::Invalid(
            "Resource upload failure transition is inconsistent".to_owned(),
        ));
    }
    let changed = transaction.execute(
        "UPDATE resource_upload_sessions SET state = 'FAILED', version = ?1 WHERE upload_id = ?2 AND workspace_id = ?3 AND state = 'CONTENT_RECEIVED' AND version = ?4 AND progress_version = ?5",
        params![to_sql_i64(failed.version, "upload lifecycle version")?, failed.upload_id, failed.workspace_id, to_sql_i64(expected_version, "expected upload lifecycle version")?, to_sql_i64(expected_progress_version, "expected upload progress version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: None,
        });
    }
    let persisted = load_resource_upload(&transaction, &failed.workspace_id, &failed.upload_id)?
        .ok_or(StoreError::NotFound)?;
    if persisted != failed {
        return Err(StoreError::Integrity(
            "failed upload state does not match its aggregate snapshot".to_owned(),
        ));
    }
    insert_upload_domain_event(&transaction, draft, state_ref)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(failed)
}

#[allow(clippy::too_many_arguments)]
fn reserve_resource_index_blob_transaction(
    connection: &mut Connection,
    workspace_id: &str,
    blob: &BlobRef,
    created_at: &str,
    expires_at: &str,
) -> Result<(), StoreError> {
    if workspace_id.trim().is_empty()
        || blob.media_type != resource_index::INDEX_MEDIA_TYPE
        || blob.size_bytes > resource_index::MAX_INDEXABLE_RESOURCE_BYTES
        || blob.digest.len() != 71
        || !blob.digest.starts_with("sha256:")
        || !blob.digest[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(StoreError::Invalid(
            "ResourceIndex blob reservation is invalid".to_owned(),
        ));
    }
    let created = OffsetDateTime::parse(created_at, &Rfc3339)
        .map_err(|_| StoreError::Invalid("ResourceIndex reservation time is invalid".to_owned()))?;
    let expires = OffsetDateTime::parse(expires_at, &Rfc3339).map_err(|_| {
        StoreError::Invalid("ResourceIndex reservation expiry is invalid".to_owned())
    })?;
    if expires <= created {
        return Err(StoreError::Invalid(
            "ResourceIndex reservation expiry must follow creation".to_owned(),
        ));
    }

    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let existing: Option<(i64, String)> = transaction
        .query_row(
            "SELECT size_bytes, state FROM resource_index_blob_registry WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, blob.digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((existing_size, state)) = existing {
        if from_sql_i64(existing_size, "ResourceIndex blob size")? != blob.size_bytes {
            return Err(StoreError::Integrity(
                "ResourceIndex digest has conflicting registered sizes".to_owned(),
            ));
        }
        if state == "DELETING" {
            return Err(StoreError::Busy);
        }
        if state != "RESERVED" && state != "TRACKED" {
            return Err(StoreError::Integrity(
                "ResourceIndex blob registry state is invalid".to_owned(),
            ));
        }
        transaction
            .execute(
                "UPDATE resource_index_blob_registry SET created_at = ?1, expires_at = ?2, state = 'RESERVED', claimed_at = NULL WHERE workspace_id = ?3 AND digest = ?4 AND state IN ('RESERVED', 'TRACKED')",
                params![created_at, expires_at, workspace_id, blob.digest],
            )
            .map_err(map_database_error)?;
    } else {
        transaction
            .execute(
                "INSERT INTO resource_index_blob_registry(workspace_id, digest, size_bytes, created_at, expires_at, state, claimed_at) VALUES (?1, ?2, ?3, ?4, ?5, 'RESERVED', NULL)",
                params![
                    workspace_id,
                    blob.digest,
                    to_sql_i64(blob.size_bytes, "ResourceIndex blob size")?,
                    created_at,
                    expires_at,
                ],
            )
            .map_err(map_database_error)?;
    }
    transaction.commit().map_err(map_database_error)
}

fn reserve_resource_content_blob_transaction(
    connection: &mut Connection,
    workspace_id: &str,
    blob: &BlobRef,
    created_at: &str,
    expires_at: &str,
) -> Result<(), StoreError> {
    if workspace_id.trim().is_empty()
        || blob.media_type.trim().is_empty()
        || blob.size_bytes > i64::MAX as u64
        || blob.digest.len() != 71
        || !blob.digest.starts_with("sha256:")
        || !blob.digest[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(StoreError::Invalid(
            "Resource content blob reservation is invalid".to_owned(),
        ));
    }
    let created = OffsetDateTime::parse(created_at, &Rfc3339).map_err(|_| {
        StoreError::Invalid("Resource content reservation time is invalid".to_owned())
    })?;
    let expires = OffsetDateTime::parse(expires_at, &Rfc3339).map_err(|_| {
        StoreError::Invalid("Resource content reservation expiry is invalid".to_owned())
    })?;
    if expires <= created {
        return Err(StoreError::Invalid(
            "Resource content reservation expiry must follow creation".to_owned(),
        ));
    }

    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let existing: Option<(i64, String, String)> = transaction
        .query_row(
            "SELECT size_bytes, media_type, state FROM resource_content_blob_registry WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, blob.digest],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((existing_size, existing_media_type, state)) = existing {
        if from_sql_i64(existing_size, "Resource content blob size")? != blob.size_bytes
            || existing_media_type != blob.media_type
        {
            return Err(StoreError::Integrity(
                "Resource digest has conflicting registered content metadata".to_owned(),
            ));
        }
        if state == "DELETING" {
            return Err(StoreError::Busy);
        }
        if state != "RESERVED" && state != "TRACKED" {
            return Err(StoreError::Integrity(
                "Resource content blob registry state is invalid".to_owned(),
            ));
        }
        transaction
            .execute(
                "UPDATE resource_content_blob_registry
                 SET created_at = ?1, expires_at = ?2, state = 'RESERVED', claimed_at = NULL
                 WHERE workspace_id = ?3 AND digest = ?4 AND state IN ('RESERVED', 'TRACKED')",
                params![created_at, expires_at, workspace_id, blob.digest],
            )
            .map_err(map_database_error)?;
    } else {
        transaction
            .execute(
                "INSERT INTO resource_content_blob_registry(workspace_id, digest, size_bytes, media_type, created_at, expires_at, state, claimed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'RESERVED', NULL)",
                params![
                    workspace_id,
                    blob.digest,
                    to_sql_i64(blob.size_bytes, "Resource content blob size")?,
                    blob.media_type,
                    created_at,
                    expires_at,
                ],
            )
            .map_err(map_database_error)?;
    }
    transaction.commit().map_err(map_database_error)
}

fn track_resource_content_blob_transaction(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    blob: &BlobRef,
) -> Result<(), StoreError> {
    let registered: Option<(i64, String, String)> = transaction
        .query_row(
            "SELECT size_bytes, media_type, state FROM resource_content_blob_registry
             WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, blob.digest],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((size_bytes, media_type, state)) = registered else {
        return Err(StoreError::Integrity(
            "Resource content blob has no durable reservation".to_owned(),
        ));
    };
    if from_sql_i64(size_bytes, "Resource content blob size")? != blob.size_bytes
        || media_type != blob.media_type
    {
        return Err(StoreError::Integrity(
            "Resource content blob reservation does not match the published object".to_owned(),
        ));
    }
    match state.as_str() {
        "TRACKED" => Ok(()),
        "RESERVED" => {
            let changed = transaction
                .execute(
                    "UPDATE resource_content_blob_registry
                     SET state = 'TRACKED', expires_at = NULL, claimed_at = NULL
                     WHERE workspace_id = ?1 AND digest = ?2 AND size_bytes = ?3
                       AND media_type = ?4 AND state = 'RESERVED'",
                    params![
                        workspace_id,
                        blob.digest,
                        to_sql_i64(blob.size_bytes, "Resource content blob size")?,
                        blob.media_type,
                    ],
                )
                .map_err(map_database_error)?;
            if changed != 1 {
                return Err(StoreError::Busy);
            }
            Ok(())
        }
        "DELETING" => Err(StoreError::Busy),
        _ => Err(StoreError::Integrity(
            "Resource content blob registry state is invalid".to_owned(),
        )),
    }
}

fn claim_orphan_resource_index_blobs_transaction(
    connection: &mut Connection,
    now: &str,
    limit: usize,
) -> Result<Vec<(String, BlobRef)>, StoreError> {
    if limit == 0 || limit > 100 || OffsetDateTime::parse(now, &Rfc3339).is_err() {
        return Err(StoreError::Invalid(
            "ResourceIndex blob sweep request is invalid".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let mut statement = transaction
        .prepare(
            "SELECT registry.workspace_id, registry.digest, registry.size_bytes
             FROM resource_index_blob_registry registry
             WHERE (registry.state = 'DELETING'
                    OR registry.state = 'TRACKED'
                    OR (registry.state = 'RESERVED' AND registry.expires_at <= ?1))
               AND NOT EXISTS (
                 SELECT 1 FROM resource_text_indexes idx
                 WHERE idx.workspace_id = registry.workspace_id
                   AND idx.extracted_blob_digest = registry.digest
               )
             ORDER BY COALESCE(registry.claimed_at, registry.created_at), registry.workspace_id, registry.digest
             LIMIT ?2",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                now,
                to_sql_i64(limit as u64, "ResourceIndex blob sweep limit")?
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    let mut candidates = Vec::new();
    for row in rows {
        let (workspace_id, digest, size_bytes) = row.map_err(map_database_error)?;
        candidates.push((
            workspace_id,
            digest,
            from_sql_i64(size_bytes, "ResourceIndex blob size")?,
        ));
    }
    drop(statement);

    let mut claimed = Vec::with_capacity(candidates.len());
    for (workspace_id, digest, size_bytes) in candidates {
        let updated = transaction
            .execute(
                "UPDATE resource_index_blob_registry
                 SET state = 'DELETING', expires_at = NULL, claimed_at = ?1
                 WHERE workspace_id = ?2 AND digest = ?3
                   AND (state = 'DELETING' OR state = 'TRACKED' OR (state = 'RESERVED' AND expires_at <= ?1))
                   AND NOT EXISTS (
                     SELECT 1 FROM resource_text_indexes idx
                     WHERE idx.workspace_id = ?2 AND idx.extracted_blob_digest = ?3
                   )",
                params![now, workspace_id, digest],
            )
            .map_err(map_database_error)?;
        if updated == 1 {
            claimed.push((
                workspace_id,
                BlobRef {
                    digest,
                    size_bytes,
                    media_type: resource_index::INDEX_MEDIA_TYPE.to_owned(),
                },
            ));
        }
    }
    transaction.commit().map_err(map_database_error)?;
    Ok(claimed)
}

fn finish_orphan_resource_index_blob_transaction(
    connection: &mut Connection,
    workspace_id: &str,
    digest: &str,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let state: Option<String> = transaction
        .query_row(
            "SELECT state FROM resource_index_blob_registry WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, digest],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if state.as_deref() != Some("DELETING") {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let referenced: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resource_text_indexes WHERE workspace_id = ?1 AND extracted_blob_digest = ?2)",
            params![workspace_id, digest],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if referenced {
        return Err(StoreError::Integrity(
            "refusing to clear a referenced ResourceIndex blob fence".to_owned(),
        ));
    }
    let removed = transaction
        .execute(
            "DELETE FROM resource_index_blob_registry WHERE workspace_id = ?1 AND digest = ?2 AND state = 'DELETING'",
            params![workspace_id, digest],
        )
        .map_err(map_database_error)?;
    if removed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    transaction.commit().map_err(map_database_error)
}

fn claim_orphan_resource_content_blobs_transaction(
    connection: &mut Connection,
    now: &str,
    limit: usize,
) -> Result<Vec<(String, BlobRef)>, StoreError> {
    if limit == 0 || limit > 100 || OffsetDateTime::parse(now, &Rfc3339).is_err() {
        return Err(StoreError::Invalid(
            "Resource content blob sweep request is invalid".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let candidates: Vec<(String, String, u64, String)> = {
        let mut statement = transaction
            .prepare(
                "SELECT registry.workspace_id, registry.digest, registry.size_bytes, registry.media_type
                 FROM resource_content_blob_registry registry
                 WHERE (registry.state = 'DELETING'
                        OR registry.state = 'TRACKED'
                        OR (registry.state = 'RESERVED' AND registry.expires_at <= ?1))
                   AND NOT EXISTS (
                     SELECT 1 FROM resources resource
                     JOIN resource_revisions revision ON revision.resource_id = resource.resource_id
                     WHERE resource.workspace_id = registry.workspace_id
                       AND revision.content_digest = registry.digest
                       AND EXISTS (
                         SELECT 1 FROM resource_locations location
                         WHERE location.resource_id = resource.resource_id
                           AND location.provider_ref = 'litecowork.encrypted_blob'
                           AND location.runtime_id IS NULL
                           AND location.environment_id IS NULL
                           AND location.connection_id IS NULL
                       )
                   )
                 ORDER BY COALESCE(registry.claimed_at, registry.created_at),
                          registry.workspace_id, registry.digest
                 LIMIT ?2",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(
                params![
                    now,
                    to_sql_i64(limit as u64, "Resource content sweep limit")?
                ],
                |row| {
                    let size_bytes: i64 = row.get(2)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        u64::try_from(size_bytes)
                            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(2, size_bytes))?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(map_database_error)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };
    let mut claimed = Vec::with_capacity(candidates.len());
    for (workspace_id, digest, size_bytes, media_type) in candidates {
        let updated = transaction
            .execute(
                "UPDATE resource_content_blob_registry
                 SET state = 'DELETING', expires_at = NULL, claimed_at = ?1
                 WHERE workspace_id = ?2 AND digest = ?3
                   AND (state = 'DELETING' OR state = 'TRACKED'
                        OR (state = 'RESERVED' AND expires_at <= ?1))
                   AND NOT EXISTS (
                     SELECT 1 FROM resources resource
                     JOIN resource_revisions revision ON revision.resource_id = resource.resource_id
                     WHERE resource.workspace_id = ?2
                       AND revision.content_digest = ?3
                       AND EXISTS (
                         SELECT 1 FROM resource_locations location
                         WHERE location.resource_id = resource.resource_id
                           AND location.provider_ref = 'litecowork.encrypted_blob'
                           AND location.runtime_id IS NULL
                           AND location.environment_id IS NULL
                           AND location.connection_id IS NULL
                       )
                   )",
                params![now, workspace_id, digest],
            )
            .map_err(map_database_error)?;
        if updated == 1 {
            claimed.push((
                workspace_id,
                BlobRef {
                    digest,
                    size_bytes,
                    media_type,
                },
            ));
        }
    }
    transaction.commit().map_err(map_database_error)?;
    Ok(claimed)
}

fn finish_orphan_resource_content_blob_transaction(
    connection: &mut Connection,
    workspace_id: &str,
    digest: &str,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let state: Option<String> = transaction
        .query_row(
            "SELECT state FROM resource_content_blob_registry
             WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, digest],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if state.as_deref() != Some("DELETING") {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let referenced: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resources resource
               JOIN resource_revisions revision ON revision.resource_id = resource.resource_id
               WHERE resource.workspace_id = ?1
                 AND revision.content_digest = ?2
                 AND EXISTS (
                   SELECT 1 FROM resource_locations location
                   WHERE location.resource_id = resource.resource_id
                     AND location.provider_ref = 'litecowork.encrypted_blob'
                     AND location.runtime_id IS NULL
                     AND location.environment_id IS NULL
                     AND location.connection_id IS NULL
                 )
             )",
            params![workspace_id, digest],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if referenced {
        return Err(StoreError::Integrity(
            "refusing to clear a referenced Resource content blob fence".to_owned(),
        ));
    }
    let removed = transaction
        .execute(
            "DELETE FROM resource_content_blob_registry
             WHERE workspace_id = ?1 AND digest = ?2 AND state = 'DELETING'",
            params![workspace_id, digest],
        )
        .map_err(map_database_error)?;
    if removed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    transaction.commit().map_err(map_database_error)
}

struct ResourceUploadBlobReservation<'a> {
    workspace_id: &'a str,
    upload_id: &'a str,
    request_id: &'a str,
    chunk_index: u64,
    chunk_digest: &'a str,
    size_bytes: u64,
    created_at: &'a str,
    expires_at: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResourceUploadBlobReservationOutcome {
    WriteObject,
    ExistingRequest,
    ExistingChunk,
}

