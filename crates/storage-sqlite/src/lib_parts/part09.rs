fn load_workspace_root_revalidation_bindings(
    connection: &Connection,
    runtime_id: &str,
    current_incarnation_id: &str,
    location: &ResourceLocationRecord,
) -> Result<WorkspaceRootRevalidationBindings, StoreError> {
    if location.runtime_id != runtime_id {
        return Ok(WorkspaceRootRevalidationBindings::Unavailable(
            WorkspaceRootRevalidationFailure::BindingMismatch,
        ));
    }
    let source_incarnation: Option<String> = connection
        .query_row(
            "SELECT runtime_incarnation_id FROM (
           SELECT b.runtime_incarnation_id, i.process_started_at
           FROM resource_location_bindings b JOIN runtime_incarnations i
             ON i.runtime_id = b.runtime_id AND i.runtime_incarnation_id = b.runtime_incarnation_id
           WHERE b.location_id = ?1 AND b.runtime_id = ?2
           UNION
           SELECT b.runtime_incarnation_id, i.process_started_at
           FROM file_identity_bindings b JOIN runtime_incarnations i
             ON i.runtime_id = b.runtime_id AND i.runtime_incarnation_id = b.runtime_incarnation_id
           WHERE b.location_id = ?1 AND b.runtime_id = ?2
         ) ORDER BY process_started_at DESC, runtime_incarnation_id DESC LIMIT 1",
            params![location.location_id, runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(source_incarnation) = source_incarnation else {
        return Ok(WorkspaceRootRevalidationBindings::Unavailable(
            WorkspaceRootRevalidationFailure::NoPriorBinding,
        ));
    };
    let locator: Option<(String, String, String, String, String)> = connection.query_row(
        "SELECT locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at
         FROM resource_location_bindings WHERE location_id = ?1 AND runtime_id = ?2 AND runtime_incarnation_id = ?3",
        params![location.location_id, runtime_id, source_incarnation],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(map_database_error)?;
    let identity: Option<RevalidationFileIdentityBindingRow> = connection.query_row(
        "SELECT runtime_id, raw_volume_id, raw_filesystem_instance_id, raw_generation,
                raw_file_id, platform_kind, runtime_incarnation_id, observed_at
         FROM file_identity_bindings WHERE location_id = ?1 AND runtime_id = ?2 AND runtime_incarnation_id = ?3",
        params![location.location_id, runtime_id, source_incarnation],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?)),
    ).optional().map_err(map_database_error)?;
    let Some((
        locator_ref_id,
        locator_runtime_id,
        locator_incarnation,
        private_locator,
        locator_observed_at,
    )) = locator
    else {
        let failure = if identity.is_some() {
            WorkspaceRootRevalidationFailure::LocatorBindingMissing
        } else {
            WorkspaceRootRevalidationFailure::NoPriorBinding
        };
        return Ok(WorkspaceRootRevalidationBindings::Unavailable(failure));
    };
    let Some((
        identity_runtime_id,
        raw_volume_id,
        raw_filesystem_instance_id,
        raw_generation,
        raw_file_id,
        platform_kind,
        identity_incarnation,
        identity_observed_at,
    )) = identity
    else {
        return Ok(WorkspaceRootRevalidationBindings::Unavailable(
            WorkspaceRootRevalidationFailure::FileIdentityBindingMissing,
        ));
    };
    if locator_ref_id != location.locator_ref_id
        || locator_runtime_id != runtime_id
        || locator_incarnation != source_incarnation
        || locator_observed_at.trim().is_empty()
        || identity_runtime_id != runtime_id
        || identity_incarnation != source_incarnation
        || identity_observed_at.trim().is_empty()
        || private_locator.trim().is_empty()
    {
        return Ok(WorkspaceRootRevalidationBindings::Unavailable(
            WorkspaceRootRevalidationFailure::BindingMismatch,
        ));
    }
    let locator = storage_core::LocalResourceLocationBindingRecord {
        location_id: location.location_id.clone(),
        locator_ref_id,
        runtime_id: locator_runtime_id,
        runtime_incarnation_id: locator_incarnation,
        private_locator,
        observed_at: locator_observed_at,
    };
    let file_identity = storage_core::LocalFileIdentityBindingRecord {
        location_id: location.location_id.clone(),
        runtime_id: identity_runtime_id,
        runtime_incarnation_id: identity_incarnation,
        raw_filesystem_instance_id,
        raw_volume_id,
        raw_file_id,
        raw_generation,
        platform_kind,
        observed_at: identity_observed_at,
    };
    if source_incarnation == current_incarnation_id {
        Ok(WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        })
    } else {
        Ok(WorkspaceRootRevalidationBindings::Previous {
            locator,
            file_identity,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn create_resource_transaction(
    connection: &mut Connection,
    request: WorkspaceCreateRequest,
    resource: ResourceRecord,
    revision: ResourceRevisionRecord,
    draft: EventDraft,
    state_ref: AggregateStateRef,
    content_blob: storage_core::BlobRef,
    text_index: Option<PreparedResourceTextIndex>,
    location_id: String,
    upload_commit: Option<UploadCommit>,
    context_document: Option<Value>,
    request_alias: Option<WorkspaceCreateRequest>,
    edge: Option<resource_edges::Write>,
) -> Result<CommittedResource, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if edge.as_ref().is_some_and(|write| {
        write.edge.workspace_id != resource.workspace_id
            || write.edge.to_resource_id != resource.resource_id
            || write.edge.to_revision_id.as_deref() != Some(revision.resource_revision_id.as_str())
            || write.edge.relation != "DERIVED_FROM"
            || write.edge.from_revision_id.is_none()
    }) {
        return Err(StoreError::Invalid(
            "derived Resource edge must pin the same-Workspace source and child revisions"
                .to_owned(),
        ));
    }
    let request_digest = digest(&canonical_json(&request.request_payload)?);
    if let Some(alias) = request_alias.as_ref() {
        if alias.principal_id != request.principal_id
            || alias.request_payload != request.request_payload
            || alias.request_id == request.request_id
        {
            return Err(StoreError::Invalid(
                "Resource upload commit alias is inconsistent".to_owned(),
            ));
        }
        let alias_digest = digest(&canonical_json(&alias.request_payload)?);
        if let Some(committed) = verify_resource_upload_commit_receipt(
            &tx,
            &alias.principal_id,
            &alias.request_id,
            &alias_digest,
        )? {
            tx.commit().map_err(map_database_error)?;
            return Ok(committed);
        }
    }
    let prior_commit = if upload_commit.is_some() {
        verify_resource_upload_commit_receipt(
            &tx,
            &request.principal_id,
            &request.request_id,
            &request_digest,
        )?
    } else {
        verify_request_receipt::<CommittedResource>(
            &tx,
            &request.principal_id,
            &request.request_id,
            &request_digest,
        )?
    };
    if let Some(committed) = prior_commit {
        if let Some(alias) = request_alias.as_ref() {
            let response_json = String::from_utf8(canonical_json(&committed)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                params![alias.principal_id, alias.request_id, request_digest, response_json, digest(response_json.as_bytes()), committed.event.recorded_at],
            )
            .map_err(map_database_error)?;
        }
        tx.commit().map_err(map_database_error)?;
        return Ok(committed);
    }
    track_resource_content_blob_transaction(&tx, &resource.workspace_id, &content_blob)?;
    let upload_id = match request.request_payload.get("upload_id") {
        Some(Value::String(upload_id)) if !upload_id.trim().is_empty() => Some(upload_id.as_str()),
        Some(_) => {
            return Err(StoreError::Invalid(
                "Resource upload commit identity is invalid".to_owned(),
            ));
        }
        None if upload_commit.is_some() => {
            return Err(StoreError::Invalid(
                "Resource upload commit identity is missing".to_owned(),
            ));
        }
        None => None,
    };
    if let Some(upload_id) = upload_id {
        let upload_state: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT state, committed_resource_id FROM resource_upload_sessions WHERE upload_id = ?1 AND workspace_id = ?2",
                params![upload_id, resource.workspace_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_database_error)?;
        if let Some((state, committed_resource_id)) = upload_state
            && state == "COMMITTED"
        {
            return Err(StoreError::LegacyUploadCommitNeedsReview {
                committed_resource_id,
            });
        }
    }
    let workspace_status: Option<String> = tx
        .query_row(
            "SELECT status FROM workspaces WHERE workspace_id = ?1",
            [&resource.workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match workspace_status.as_deref() {
        Some("ACTIVE") => {}
        Some(_) => {
            return Err(StoreError::Invalid(
                "archived Workspace is read-only".to_owned(),
            ));
        }
        None => return Err(StoreError::NotFound),
    }
    let revision_session = upload_commit.as_ref().and_then(|commit| {
        commit
            .committed_session
            .resource_id
            .as_ref()
            .map(|id| (commit, id))
    });
    if let Some(upload_commit) = upload_commit.as_ref() {
        let status_event = &upload_commit.status_event;
        let committed_session = &upload_commit.committed_session;
        let current =
            load_resource_upload(&tx, &resource.workspace_id, &committed_session.upload_id)?
                .ok_or(StoreError::NotFound)?;
        if current.state != ResourceUploadState::ContentReceived
            || current.version != upload_commit.expected_version
            || current.progress_version != upload_commit.expected_progress_version
            || current.workspace_id != resource.workspace_id
            || committed_session.state != ResourceUploadState::Committed
            || committed_session.version != current.version.saturating_add(1)
            || committed_session.progress_version != current.progress_version
            || committed_session.committed_resource_id.as_deref()
                != Some(resource.resource_id.as_str())
            || committed_session.expected_size_bytes != revision.size_bytes.unwrap_or_default()
            || status_event.entity_revision != committed_session.version
            || upload_commit.state_ref.entity_revision != committed_session.version
            || status_event.workspace_id != resource.workspace_id
            || status_event.entity_type != "ResourceUpload"
            || status_event.entity_id != committed_session.upload_id
            || status_event.event_type != "resource.upload.status.changed.v1"
            || status_event
                .payload
                .get("upload_id")
                .and_then(Value::as_str)
                != Some(committed_session.upload_id.as_str())
            || status_event.payload.get("from").and_then(Value::as_str) != Some("CONTENT_RECEIVED")
            || status_event.payload.get("to").and_then(Value::as_str) != Some("COMMITTED")
            || status_event
                .payload
                .get("resource_id")
                .and_then(Value::as_str)
                != Some(resource.resource_id.as_str())
            || status_event
                .payload
                .get("aggregate_version")
                .and_then(Value::as_u64)
                != Some(committed_session.version)
        {
            return Err(StoreError::Conflict {
                expected: Some(upload_commit.expected_progress_version),
                actual: Some(current.progress_version),
            });
        }

        if revision_session.is_some() {
            // The revision-upload SQL guard checks that the pinned Resource version is
            // still current when the upload changes to COMMITTED. Stage this projection
            // first in the same transaction; the revision writes below finish with it
            // or roll the whole transaction back. First-time uploads commit only after
            // their Resource row exists so the committed-resource foreign key is valid.
            mark_resource_upload_committed(&tx, &resource, &revision, upload_commit)?;
        }
    }
    if let Some((upload, revision_resource_id)) = revision_session {
        let session = &upload.committed_session;
        let expected_version = session.expected_resource_version.ok_or_else(|| {
            StoreError::Invalid(
                "revision upload is missing its expected Resource version".to_owned(),
            )
        })?;
        if revision_resource_id != &resource.resource_id
            || resource.version
                != expected_version
                    .checked_add(1)
                    .ok_or_else(|| StoreError::Invalid("Resource version overflow".to_owned()))?
            || revision.parent_revision_ids != session.parent_revision_ids
            || resource.current_revision_id.as_deref()
                != Some(revision.resource_revision_id.as_str())
            || draft.event_type != "resource.revision.created.v1"
            || draft.payload.get("resource_id").and_then(Value::as_str)
                != Some(resource.resource_id.as_str())
            || draft
                .payload
                .get("resource_revision_id")
                .and_then(Value::as_str)
                != Some(revision.resource_revision_id.as_str())
            || draft.payload.get("parent_revision_ids").cloned()
                != Some(json!(revision.parent_revision_ids))
            || draft.payload.get("content_digest").and_then(Value::as_str)
                != revision.content_digest.as_deref()
            || draft.payload.get("size_bytes").and_then(Value::as_u64) != revision.size_bytes
            || draft.payload.get("media_type").and_then(Value::as_str)
                != revision.media_type.as_deref()
            || draft.payload.get("created_by") != Some(&revision.created_by)
            || draft
                .payload
                .get("aggregate_version")
                .and_then(Value::as_u64)
                != Some(resource.version)
        {
            return Err(StoreError::Invalid(
                "revision commit does not match its pinned upload".to_owned(),
            ));
        }
        let current_resource =
            load_resource_record(&tx, &resource.workspace_id, &resource.resource_id)?
                .ok_or(StoreError::NotFound)?;
        if current_resource.version != expected_version {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: Some(current_resource.version),
            });
        }
        if current_resource.kind != resource.kind
            || current_resource.provider_identity != resource.provider_identity
            || current_resource.identity_digest != resource.identity_digest
            || current_resource.display_name != resource.display_name
            || current_resource.sensitivity != resource.sensitivity
            || current_resource.provenance != resource.provenance
            || current_resource.created_at != resource.created_at
            || resource.updated_at != revision.observed_at
        {
            return Err(StoreError::Invalid(
                "revision commit attempted to change immutable Resource metadata".to_owned(),
            ));
        }
        let context_state: Option<String> = tx.query_row(
            "SELECT json_extract(context_document_json, '$.status') FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
            params![resource.workspace_id, resource.resource_id],
            |row| row.get(0),
        ).optional().map_err(map_database_error)?.flatten();
        if context_state
            .as_deref()
            .is_some_and(|status| status != "ACTIVE")
        {
            return Err(StoreError::Invalid(
                "ContextDocument is not active".to_owned(),
            ));
        }
        let mut head_statement = tx.prepare(
            "SELECT candidate.resource_revision_id FROM resource_revisions candidate
             WHERE candidate.resource_id = ?1 AND NOT EXISTS (
               SELECT 1 FROM resource_revision_parents edge
               WHERE edge.resource_id = candidate.resource_id AND edge.parent_revision_id = candidate.resource_revision_id
             ) ORDER BY candidate.resource_revision_id"
        ).map_err(map_database_error)?;
        let heads = head_statement
            .query_map([&resource.resource_id], |row| row.get::<_, String>(0))
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?;
        let mut pinned_heads = session.parent_revision_ids.clone();
        pinned_heads.sort();
        if heads != pinned_heads {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: Some(current_resource.version),
            });
        }
        tx.execute(
            "INSERT INTO resource_revisions(resource_revision_id, resource_id, provider_revision, content_digest, size_bytes, media_type, observed_at, created_by_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![revision.resource_revision_id, revision.resource_id, revision.provider_revision, revision.content_digest, revision.size_bytes.map(|n| to_sql_i64(n, "Resource size")).transpose()?, revision.media_type, revision.observed_at, String::from_utf8(canonical_json(&revision.created_by)?).map_err(|e| StoreError::Invalid(e.to_string()))?],
        ).map_err(map_database_error)?;
        for parent_id in &revision.parent_revision_ids {
            tx.execute(
                "INSERT INTO resource_revision_parents(resource_id, child_revision_id, parent_revision_id) VALUES (?1, ?2, ?3)",
                params![resource.resource_id, revision.resource_revision_id, parent_id],
            ).map_err(map_database_error)?;
        }
        let changed = tx.execute(
            "UPDATE resources SET current_revision_id = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND resource_id = ?5 AND version = ?6",
            params![revision.resource_revision_id, resource.updated_at, to_sql_i64(resource.version, "Resource version")?, resource.workspace_id, resource.resource_id, to_sql_i64(expected_version, "expected Resource version")?],
        ).map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: None,
            });
        }
        let changed_location = tx.execute(
            "UPDATE resource_locations SET locator_ref_id = ?1, observed_revision_id = ?2, observed_digest = ?3, observed_at = ?4, last_checked_at = ?4 WHERE location_id = ?5 AND resource_id = ?6 AND provider_ref = 'litecowork.encrypted_blob' AND availability = 'AVAILABLE' AND runtime_id IS NULL AND environment_id IS NULL AND connection_id IS NULL",
            params![content_blob.digest, revision.resource_revision_id, revision.content_digest, revision.observed_at, location_id, resource.resource_id],
        ).map_err(map_database_error)?;
        if changed_location != 1 {
            return Err(StoreError::Invalid(
                "Resource has no available managed local content location to revise".to_owned(),
            ));
        }
        let invalidation_edges: Vec<String> = {
            let mut statement = tx.prepare(
                "SELECT dependency_edge_id FROM dependency_edges WHERE source_resource_id = ?1 AND source_revision_id <> ?2 ORDER BY dependency_edge_id"
            ).map_err(map_database_error)?;
            let rows = statement
                .query_map(
                    params![resource.resource_id, revision.resource_revision_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_database_error)?
        };
        for dependency_edge_id in invalidation_edges {
            let invalidation_id = format!(
                "invalidation-{}",
                digest(&canonical_json(&json!([
                    dependency_edge_id,
                    revision.resource_revision_id
                ]))?)
                .trim_start_matches("sha256:")
            );
            tx.execute(
                "INSERT OR IGNORE INTO invalidation_records(invalidation_record_id, dependency_edge_id, observed_revision_id, reason_code, created_at) VALUES (?1, ?2, ?3, 'SOURCE_RESOURCE_REVISION_ADVANCED', ?4)",
                params![invalidation_id, dependency_edge_id, revision.resource_revision_id, revision.observed_at],
            ).map_err(map_database_error)?;
        }
    } else {
        tx.execute(
            "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, identity_digest, display_name, current_revision_id, sensitivity, context_document_json, provenance_json, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![resource.resource_id, resource.workspace_id, resource.kind, String::from_utf8(canonical_json(&resource.provider_identity)?).map_err(|e| StoreError::Invalid(e.to_string()))?, resource.identity_digest, resource.display_name, revision.resource_revision_id, resource.sensitivity, context_document.as_ref().map(canonical_json).transpose()?.map(String::from_utf8).transpose().map_err(|error| StoreError::Invalid(error.to_string()))?, String::from_utf8(canonical_json(&resource.provenance)?).map_err(|e| StoreError::Invalid(e.to_string()))?, resource.created_at, resource.updated_at, to_sql_i64(resource.version, "Resource version")?],
        ).map_err(map_database_error)?;
        tx.execute(
            "INSERT INTO resource_revisions(resource_revision_id, resource_id, provider_revision, content_digest, size_bytes, media_type, observed_at, created_by_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![revision.resource_revision_id, revision.resource_id, revision.provider_revision, revision.content_digest, revision.size_bytes.map(|n| to_sql_i64(n, "Resource size")).transpose()?, revision.media_type, revision.observed_at, String::from_utf8(canonical_json(&revision.created_by)?).map_err(|e| StoreError::Invalid(e.to_string()))?],
        ).map_err(map_database_error)?;
        if let Some(upload_commit) = upload_commit.as_ref()
            && revision_session.is_none()
        {
            mark_resource_upload_committed(&tx, &resource, &revision, upload_commit)?;
        }
    }
    if let Some(index) = text_index.as_ref() {
        if index.workspace_id != resource.workspace_id
            || index.resource_id != resource.resource_id
            || index.resource_revision_id != revision.resource_revision_id
            || index.source_content_digest != revision.content_digest.as_deref().unwrap_or_default()
            || index.extracted_text.size_bytes != revision.size_bytes.unwrap_or_default()
        {
            return Err(StoreError::Integrity(
                "prepared Resource index does not match the committed revision".to_owned(),
            ));
        }
        resource_index::insert_prepared(&tx, index)?;
    }
    if revision_session.is_none() {
        tx.execute(
            "INSERT INTO resource_locations(location_id, resource_id, runtime_id, environment_id, connection_id, provider_ref, locator_ref_id, availability, writable, observed_revision_id, observed_digest, observed_at, last_checked_at) VALUES (?1, ?2, NULL, NULL, NULL, 'litecowork.encrypted_blob', ?3, 'AVAILABLE', 0, ?4, ?5, ?6, ?6)",
            params![location_id, resource.resource_id, content_blob.digest, revision.resource_revision_id, revision.content_digest, revision.observed_at],
        ).map_err(map_database_error)?;
    }
    tx.execute(
        "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
        params![draft.workspace_id, draft.origin_runtime_id],
    ).map_err(map_database_error)?;
    let origin_sequence_sql: i64 = tx.query_row("SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2", params![draft.workspace_id, draft.origin_runtime_id], |row| row.get(0)).map_err(map_database_error)?;
    let payload_json = String::from_utf8(canonical_json(&draft.payload)?)
        .map_err(|e| StoreError::Invalid(e.to_string()))?;
    let event = DomainEvent {
        event_id: draft.event_id,
        workspace_id: draft.workspace_id,
        entity_type: draft.entity_type,
        entity_id: draft.entity_id,
        origin_runtime_id: draft.origin_runtime_id,
        origin_sequence: from_sql_i64(origin_sequence_sql, "origin sequence")?,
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
    tx.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![event.event_id, event.workspace_id, event.entity_type, event.entity_id, event.origin_runtime_id, to_sql_i64(event.origin_sequence, "origin sequence")?, to_sql_i64(event.entity_revision, "event revision")?, event.hlc_timestamp, event.correlation_id, event.causation_id, i64::from(event.schema_version), event.event_type, payload_json, String::from_utf8(canonical_json(&event.aggregate_state_ref)?).map_err(|e| StoreError::Invalid(e.to_string()))?, event.recorded_at, event.payload_digest],
    ).map_err(map_database_error)?;
    if let Some(edge) = edge {
        resource_edges::insert(&tx, &edge.edge, edge.event, edge.state_ref)?;
    }
    if let Some(upload_commit) = upload_commit {
        insert_upload_domain_event(&tx, upload_commit.status_event, upload_commit.state_ref)?;
    }
    let committed = CommittedResource {
        resource,
        revision,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|e| StoreError::Invalid(e.to_string()))?;
    let response_digest = digest(response_json.as_bytes());
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![request.principal_id, request.request_id, request_digest, response_json, response_digest, committed.event.recorded_at],
    ).map_err(map_database_error)?;
    if let Some(alias) = request_alias {
        let alias_response_json = String::from_utf8(canonical_json(&committed)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        tx.execute(
            "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![alias.principal_id, alias.request_id, request_digest, alias_response_json, digest(alias_response_json.as_bytes()), committed.event.recorded_at],
        )
        .map_err(map_database_error)?;
    }
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn mark_resource_upload_committed(
    tx: &rusqlite::Transaction<'_>,
    resource: &ResourceRecord,
    revision: &ResourceRevisionRecord,
    upload_commit: &UploadCommit,
) -> Result<(), StoreError> {
    let committed_session = &upload_commit.committed_session;
    let changed = tx.execute(
        "UPDATE resource_upload_sessions SET state = 'COMMITTED', committed_resource_id = ?1, version = ?2 WHERE upload_id = ?3 AND workspace_id = ?4 AND state = 'CONTENT_RECEIVED' AND version = ?5 AND progress_version = ?6 AND expected_size_bytes = ?7",
        params![resource.resource_id, to_sql_i64(committed_session.version, "upload lifecycle version")?, committed_session.upload_id, resource.workspace_id, to_sql_i64(upload_commit.expected_version, "expected upload lifecycle version")?, to_sql_i64(upload_commit.expected_progress_version, "expected upload progress version")?, to_sql_i64(revision.size_bytes.unwrap_or_default(), "Resource size")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let persisted = load_resource_upload(tx, &resource.workspace_id, &committed_session.upload_id)?
        .ok_or(StoreError::NotFound)?;
    if persisted != *committed_session {
        return Err(StoreError::Integrity(
            "committed upload state does not match its aggregate snapshot".to_owned(),
        ));
    }
    Ok(())
}

fn validate_task_create_commit(commit: &TaskCreateCommit) -> Result<(), StoreError> {
    let task = &commit.task;
    let spec = &commit.initial_spec_revision;
    let event = &commit.event;
    let request_object = commit.request.request_payload.as_object().ok_or_else(|| {
        StoreError::Invalid("CreateTask request payload must be an object".to_owned())
    })?;
    match request_object.get("deadline") {
        None | Some(Value::Null) => {}
        Some(Value::String(value)) => {
            canonicalize_utc_timestamp(value)?;
        }
        Some(_) => {
            return Err(StoreError::Invalid(
                "Task deadline must be a timestamp or null".to_owned(),
            ));
        }
    }
    let request_coworker_id = match request_object.get("coworker_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => {
            return Err(StoreError::Invalid(
                "Coworker ID must be a string or null".to_owned(),
            ));
        }
    };
    let request_expected_coworker_version = match request_object.get("expected_coworker_version") {
        None | Some(Value::Null) => None,
        Some(Value::Number(value)) => value.as_u64(),
        Some(_) => None,
    };
    if request_object
        .get("expected_coworker_version")
        .is_some_and(|value| !value.is_null() && request_expected_coworker_version.is_none())
        || request_expected_coworker_version.is_some_and(|version| version == 0)
    {
        return Err(StoreError::Invalid(
            "expected_coworker_version must be a positive integer or null".to_owned(),
        ));
    }
    if matches!(
        request_object.get("lead_failover_policy"),
        Some(Value::Null)
    ) {
        return Err(StoreError::Invalid(
            "lead_failover_policy must be omitted or an object".to_owned(),
        ));
    }
    let request_conversation_id = match request_object.get("conversation_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value))
            if !value.trim().is_empty()
                && value.len() <= 256
                && !value.chars().any(char::is_control) =>
        {
            Some(value.as_str())
        }
        Some(_) => {
            return Err(StoreError::Invalid(
                "Conversation origin must identify one source Conversation".to_owned(),
            ));
        }
    };
    let request_source_refs = match request_object.get("source_message_refs") {
        None => Vec::new(),
        Some(Value::Array(values)) if values.len() <= 2 => values
            .iter()
            .map(|value| match value {
                Value::String(id)
                    if !id.trim().is_empty()
                        && id.len() <= 256
                        && !id.chars().any(char::is_control) =>
                {
                    Ok(id.as_str())
                }
                _ => Err(StoreError::Invalid(
                    "Conversation source message identity is invalid".to_owned(),
                )),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => {
            return Err(StoreError::Invalid(
                "Conversation source must contain exactly the ordered USER and AGENT message IDs"
                    .to_owned(),
            ));
        }
    };
    let conversation_origin_present = request_conversation_id.is_some()
        || !request_source_refs.is_empty()
        || task.conversation_id.is_some()
        || !spec.source_message_refs.is_empty()
        || event.payload.get("conversation_id").is_some();
    if conversation_origin_present {
        if request_conversation_id.is_none()
            || request_source_refs.len() != 2
            || request_source_refs[0] == request_source_refs[1]
            || task.conversation_id.as_deref() != request_conversation_id
            || spec.source_message_refs
                != request_source_refs
                    .iter()
                    .map(|value| (*value).to_owned())
                    .collect::<Vec<_>>()
            || event.payload.get("conversation_id").and_then(Value::as_str)
                != request_conversation_id
        {
            return Err(StoreError::Invalid(
                "Conversation Task origin fields must match the exact ordered source pair"
                    .to_owned(),
            ));
        }
    } else if task.conversation_id.is_some()
        || !spec.source_message_refs.is_empty()
        || event.payload.get("conversation_id").is_some()
    {
        return Err(StoreError::Invalid(
            "Standalone Task cannot carry Conversation origin fields".to_owned(),
        ));
    }
    const CREATE_TASK_FIELDS: &[&str] = &[
        "workspace_id",
        "conversation_id",
        "source_message_refs",
        "objective",
        "task_category",
        "constraints",
        "non_goals",
        "input_refs",
        "required_outputs",
        "acceptance_criteria",
        "approvals_required",
        "budget",
        "delegation_budget_policy",
        "lead_failover_policy",
        "deadline",
        "placement_preference",
        "preferred_lead_agent_binding_id",
        "coworker_id",
        "expected_coworker_version",
        "routine_id",
        "routine_revision",
        "routine_inputs",
        "automation_id",
        "automation_revision",
        "expected_automation_version",
        "trigger_id",
        "occurrence_id",
        "automation_test_run_id",
    ];
    if request_object
        .keys()
        .any(|field| !CREATE_TASK_FIELDS.contains(&field.as_str()))
    {
        return Err(StoreError::Invalid(
            "CreateTask request payload contains an unknown field".to_owned(),
        ));
    }
    let principal = task.created_by.get("principal_id").and_then(Value::as_str);
    let principal_kind = task.created_by.get("kind").and_then(Value::as_str);
    if commit.request.principal_id.trim().is_empty()
        || commit.request.request_id.trim().is_empty()
        || task.task_id.trim().is_empty()
        || task.workspace_id.trim().is_empty()
        || task.lead_agent_binding_id.trim().is_empty()
        || task.status != "READY"
        || task.current_spec_revision != 1
        || task.current_plan_revision.is_some()
        || task.resume_status.is_some()
        || task.routine_id.is_some() != task.routine_revision.is_some()
        || task.automation_id.is_some() != task.automation_occurrence_id.is_some()
        || task.automation_test_run_id.is_some() != commit.automation_test_admission.is_some()
        || (commit.automation_admission.is_some() && commit.automation_test_admission.is_some())
        || task.version != 1
        || !task.blocking_conditions.is_empty()
        || task.priority != "NORMAL"
        || task.created_at != task.updated_at
        || event.recorded_at != task.created_at
        || task.completed_at.is_some()
        || spec.task_id != task.task_id
        || spec.workspace_id != task.workspace_id
        || spec.revision != 1
        || !spec.parent_revisions.is_empty()
        || spec.objective.trim().is_empty()
        || spec.preferred_lead_agent_binding_id.as_deref()
            != Some(task.lead_agent_binding_id.as_str())
        || spec.authored_by != task.created_by
        || spec.created_at != task.created_at
        || principal != Some(commit.request.principal_id.as_str())
        || principal_kind != Some("USER")
        || request_object.get("workspace_id").and_then(Value::as_str)
            != Some(task.workspace_id.as_str())
        || request_object.get("objective").and_then(Value::as_str) != Some(spec.objective.as_str())
        || request_coworker_id != task.origin_coworker_id.as_deref()
        || request_expected_coworker_version != commit.expected_coworker_version
        || event.workspace_id != task.workspace_id
        || event.entity_type != "Task"
        || event.entity_id != task.task_id
        || event.entity_revision != task.version
        || event.schema_version != 1
        || event.event_type != "task.created.v1"
        || event.payload.get("task_id").and_then(Value::as_str) != Some(task.task_id.as_str())
        || event
            .payload
            .get("initial_spec_revision")
            .and_then(Value::as_u64)
            != Some(1)
        || event.payload.get("created_by") != Some(&task.created_by)
        || event
            .payload
            .get("origin_coworker_id")
            .and_then(Value::as_str)
            != task.origin_coworker_id.as_deref()
        || event
            .payload
            .get("origin_coworker_revision")
            .and_then(Value::as_u64)
            != task.origin_coworker_revision
        || event.payload.get("routine_id").and_then(Value::as_str) != task.routine_id.as_deref()
        || event
            .payload
            .get("routine_revision")
            .and_then(Value::as_u64)
            != task.routine_revision
        || event.payload.get("automation_id").and_then(Value::as_str)
            != task.automation_id.as_deref()
        || event
            .payload
            .get("automation_occurrence_id")
            .and_then(Value::as_str)
            != task.automation_occurrence_id.as_deref()
        || event
            .payload
            .get("automation_test_run_id")
            .and_then(Value::as_str)
            != task.automation_test_run_id.as_deref()
    {
        return Err(StoreError::Invalid(
            "Task create payload is inconsistent with the initial Task contract".to_owned(),
        ));
    }
    if let Some(expected_version) = commit.expected_coworker_version
        && (task.origin_coworker_id.is_none() || expected_version == 0)
    {
        return Err(StoreError::Invalid(
            "expected Coworker version requires a selected Coworker".to_owned(),
        ));
    }
    if task.origin_coworker_id.is_some() != task.origin_coworker_revision.is_some() {
        return Err(StoreError::Invalid(
            "Task Coworker identity and revision must be supplied together".to_owned(),
        ));
    }
    if commit.routine_admission.as_ref().is_some_and(|admission| {
        Some(admission.routine_id.as_str()) != task.routine_id.as_deref()
            || Some(admission.routine_revision) != task.routine_revision
    }) || commit.routine_admission.is_none() && task.routine_id.is_some()
    {
        return Err(StoreError::Invalid(
            "Routine provenance requires exact atomic admission".to_owned(),
        ));
    }
    if let Some(test) = &commit.automation_test_admission {
        if commit.automation_admission.is_some()
            || task.automation_id.is_some()
            || task.automation_occurrence_id.is_some()
            || task.automation_test_run_id.as_deref() != Some(test.test_run_id.as_str())
            || test.test_run_id.trim().is_empty()
            || test.command_key.len() != 64
            || !test
                .command_key
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || test.automation_id.trim().is_empty()
            || test.automation_revision == 0
            || test.expected_automation_version == 0
            || test.routine_id != task.routine_id.as_deref().unwrap_or_default()
            || Some(test.routine_revision) != task.routine_revision
            || !test.inputs.is_object()
            || request_object
                .get("automation_test_run_id")
                .and_then(Value::as_str)
                != Some(test.test_run_id.as_str())
            || request_object.get("automation_id").and_then(Value::as_str)
                != Some(test.automation_id.as_str())
            || request_object
                .get("automation_revision")
                .and_then(Value::as_u64)
                != Some(test.automation_revision)
            || request_object
                .get("expected_automation_version")
                .and_then(Value::as_u64)
                != Some(test.expected_automation_version)
            || request_object.get("routine_id").and_then(Value::as_str)
                != Some(test.routine_id.as_str())
            || request_object
                .get("routine_revision")
                .and_then(Value::as_u64)
                != Some(test.routine_revision)
            || event
                .payload
                .get("automation_test_run_id")
                .and_then(Value::as_str)
                != Some(test.test_run_id.as_str())
        {
            return Err(StoreError::Invalid(
                "Automation test-run provenance is inconsistent".to_owned(),
            ));
        }
        return Ok(());
    }
    match (
        &commit.automation_admission,
        task.automation_id.as_deref(),
        task.automation_occurrence_id.as_deref(),
    ) {
        (None, None, None) => {
            if [
                "automation_id",
                "automation_revision",
                "expected_automation_version",
                "trigger_id",
                "occurrence_id",
                "automation_test_run_id",
            ]
            .iter()
            .any(|field| request_object.contains_key(*field))
            {
                return Err(StoreError::Invalid(
                    "Automation provenance requires atomic occurrence admission".to_owned(),
                ));
            }
        }
        (Some(admission), Some(task_automation_id), Some(task_occurrence_id)) => {
            if admission.automation_id != task_automation_id
                || admission.occurrence_id != task_occurrence_id
                || admission.automation_revision == 0
                || admission.routine_id != task.routine_id.as_deref().unwrap_or_default()
                || Some(admission.routine_revision) != task.routine_revision
                || request_object.get("automation_id").and_then(Value::as_str)
                    != Some(admission.automation_id.as_str())
                || request_object
                    .get("automation_revision")
                    .and_then(Value::as_u64)
                    != Some(admission.automation_revision)
                || request_object
                    .get("expected_automation_version")
                    .and_then(Value::as_u64)
                    != Some(admission.expected_automation_version)
                || request_object.get("trigger_id").and_then(Value::as_str)
                    != Some(admission.trigger_id.as_str())
                || request_object.get("occurrence_id").and_then(Value::as_str)
                    != Some(admission.occurrence_id.as_str())
                || admission.trigger_host_runtime_id.trim().is_empty()
                || admission
                    .trigger_host_runtime_incarnation_id
                    .trim()
                    .is_empty()
                || admission.expected_automation_version == 0
                || admission.trigger_host_binding_version == 0
                || admission.occurrence_key.len() != 64
                || !admission
                    .occurrence_key
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(StoreError::Invalid(
                    "Automation occurrence provenance is inconsistent".to_owned(),
                ));
            }
        }
        _ => {
            return Err(StoreError::Invalid(
                "Automation and occurrence identity must be supplied with atomic admission"
                    .to_owned(),
            ));
        }
    }
    Ok(())
}

/// Validates the identity and current read eligibility of every pinned Task input while
/// the caller's Task admission transaction is still open. ContextDocument state may
/// change after this commit, so ResourceResolver must repeat the status check when the
/// pinned bytes are actually requested.
fn validate_task_resource_inputs(
    connection: &Connection,
    workspace_id: &str,
    inputs: &[Value],
) -> Result<(), StoreError> {
    let mut seen = std::collections::HashSet::new();
    for input in inputs {
        let pin: PinnedResourceRef = serde_json::from_value(input.clone()).map_err(|_| {
            StoreError::Invalid(
                "Task inputs must be unique, pinned Resource revisions in this Workspace"
                    .to_owned(),
            )
        })?;
        if pin.workspace_id != workspace_id
            || pin.resource_id.is_empty()
            || pin.revision_id.is_empty()
            || !seen.insert((pin.resource_id.clone(), pin.revision_id.clone()))
        {
            return Err(StoreError::Invalid(
                "Task inputs must be unique, pinned Resource revisions in this Workspace"
                    .to_owned(),
            ));
        }
        let resource_context_document_json: Option<Option<String>> = connection
            .query_row(
                "SELECT r.context_document_json
                 FROM resources r
                 JOIN resource_revisions rr ON rr.resource_id = r.resource_id
                 WHERE r.workspace_id = ?1 AND r.resource_id = ?2
                   AND rr.resource_revision_id = ?3",
                params![workspace_id, pin.resource_id, pin.revision_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?;
        let Some(context_document_json) = resource_context_document_json else {
            return Err(StoreError::NotFound);
        };
        ensure_context_document_content_readable(context_document_json.as_deref())?;
    }
    Ok(())
}

/// Revalidates Conversation promotion provenance inside the same IMMEDIATE
/// transaction that creates Task, TaskSpecRevision, event and idempotency
/// receipt. A UI projection is only a discovery hint; this is the authority
/// check for the exact immutable source pair and its already-pinned inputs.
fn validate_conversation_task_origin(
    connection: &Connection,
    workspace_id: &str,
    conversation_id: &str,
    source_message_refs: &[String],
    input_refs: &[Value],
    principal_id: &str,
) -> Result<(), StoreError> {
    if source_message_refs.len() != 2
        || source_message_refs[0].trim().is_empty()
        || source_message_refs[1].trim().is_empty()
        || source_message_refs[0] == source_message_refs[1]
    {
        return Err(StoreError::Invalid(
            "Conversation Task source must be one ordered USER/AGENT pair".to_owned(),
        ));
    }

    type SourceMessage = (
        String,
        Option<String>,
        String,
        String,
        String,
        Option<String>,
    );
    let load_message = |message_id: &str| -> Result<SourceMessage, StoreError> {
        connection
            .query_row(
                "SELECT m.role,m.turn_id,m.author_json,m.content_json,m.resource_refs_json,m.agent_binding_id
                   FROM conversation_messages m
                   JOIN conversations c ON c.conversation_id=m.conversation_id
                  WHERE m.message_id=?1 AND m.conversation_id=?2 AND c.workspace_id=?3",
                params![message_id, conversation_id, workspace_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(map_database_error)?
            .ok_or(StoreError::NotFound)
    };

    let (user_role, user_turn_id, user_author_json, user_content_json, user_refs_json, _) =
        load_message(&source_message_refs[0])?;
    let (
        agent_role,
        agent_turn_id,
        agent_author_json,
        agent_content_json,
        agent_refs_json,
        agent_binding_id,
    ) = load_message(&source_message_refs[1])?;
    let Some(turn_id) = user_turn_id.as_deref() else {
        return Err(StoreError::Invalid(
            "Conversation Task source messages do not share a completed turn".to_owned(),
        ));
    };
    if user_role != "USER" || agent_role != "AGENT" || agent_turn_id.as_deref() != Some(turn_id) {
        return Err(StoreError::Invalid(
            "Conversation Task source messages are not the ordered USER/AGENT pair from one turn"
                .to_owned(),
        ));
    }

    let user_author: Value = serde_json::from_str(&user_author_json)
        .map_err(|_| StoreError::Integrity("Conversation source author is invalid".to_owned()))?;
    if user_author != json!({"kind":"USER","principal_id":principal_id}) {
        return Err(StoreError::Invalid(
            "Conversation Task source prompt was not authored by this Workspace owner".to_owned(),
        ));
    }
    let agent_author: Value = serde_json::from_str(&agent_author_json)
        .map_err(|_| StoreError::Integrity("Conversation source author is invalid".to_owned()))?;
    if agent_author.get("kind").and_then(Value::as_str) != Some("AGENT")
        || agent_binding_id.as_deref().is_none_or(str::is_empty)
        || agent_author.get("agent_binding_id").and_then(Value::as_str)
            != agent_binding_id.as_deref()
    {
        return Err(StoreError::Invalid(
            "Conversation Task reply does not have a canonical producer identity".to_owned(),
        ));
    }

    let turn: Option<(String, String, Option<String>)> = connection
        .query_row(
            "SELECT t.user_message_id,t.status,t.settled_at
               FROM conversation_turns t
               JOIN conversations c ON c.conversation_id=t.conversation_id
              WHERE c.workspace_id=?1 AND t.conversation_id=?2 AND t.turn_id=?3",
            params![workspace_id, conversation_id, turn_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if turn.as_ref().is_none_or(|(user_id, status, settled_at)| {
        user_id != &source_message_refs[0] || status != "COMPLETED" || settled_at.is_none()
    }) {
        return Err(StoreError::Invalid(
            "Conversation Task promotion requires its exact completed turn".to_owned(),
        ));
    }

    for (message_id, author_json, content_json, refs_json) in [
        (
            &source_message_refs[0],
            &user_author_json,
            &user_content_json,
            &user_refs_json,
        ),
        (
            &source_message_refs[1],
            &agent_author_json,
            &agent_content_json,
            &agent_refs_json,
        ),
    ] {
        let author: Value = serde_json::from_str(author_json).map_err(|_| {
            StoreError::Integrity("Conversation source author is invalid".to_owned())
        })?;
        let content: Value = serde_json::from_str(content_json).map_err(|_| {
            StoreError::Integrity("Conversation source content is invalid".to_owned())
        })?;
        let refs: Value = serde_json::from_str(refs_json).map_err(|_| {
            StoreError::Integrity("Conversation source references are invalid".to_owned())
        })?;
        if !content.is_array() || !refs.is_array() {
            return Err(StoreError::Integrity(
                "Conversation source message content is invalid".to_owned(),
            ));
        }
        let (event_count, payload_json): (i64, Option<String>) = connection
            .query_row(
                "SELECT COUNT(*), MAX(payload_json) FROM domain_events
                  WHERE workspace_id=?1 AND entity_type='Conversation' AND entity_id=?2
                    AND type='conversation.message.added.v1'
                    AND json_extract(payload_json,'$.message_id')=?3
                    AND json_extract(payload_json,'$.conversation_id')=?2",
                params![workspace_id, conversation_id, message_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(map_database_error)?;
        if event_count != 1 {
            return Err(StoreError::Invalid(
                "Conversation Task source message must have exactly one canonical append event"
                    .to_owned(),
            ));
        }
        let Some(payload_json) = payload_json else {
            return Err(StoreError::Invalid(
                "Conversation Task source message has no canonical append event".to_owned(),
            ));
        };
        let payload: Value = serde_json::from_str(&payload_json).map_err(|_| {
            StoreError::Integrity("Conversation source event is invalid".to_owned())
        })?;
        if !payload_has_exact_keys(
            &payload,
            &[
                "message_id",
                "conversation_id",
                "author",
                "content_digest",
                "resource_refs",
            ],
        ) || payload.get("message_id").and_then(Value::as_str) != Some(message_id.as_str())
            || payload.get("conversation_id").and_then(Value::as_str) != Some(conversation_id)
            || payload.get("author") != Some(&author)
            || payload.get("content_digest").and_then(Value::as_str)
                != Some(digest(&canonical_json(&content)?).as_str())
            || payload.get("resource_refs") != Some(&refs)
        {
            return Err(StoreError::Invalid(
                "Conversation Task source message append event does not match its immutable record"
                    .to_owned(),
            ));
        }
    }

    let user_refs: Value = serde_json::from_str(&user_refs_json).map_err(|_| {
        StoreError::Integrity("Conversation source references are invalid".to_owned())
    })?;
    let user_refs = user_refs.as_array().ok_or_else(|| {
        StoreError::Integrity("Conversation source references are not an array".to_owned())
    })?;
    for input in input_refs {
        let pin: PinnedResourceRef = serde_json::from_value(input.clone()).map_err(|_| {
            StoreError::Invalid(
                "Conversation Task inputs must be exact pinned source ResourceRefs".to_owned(),
            )
        })?;
        let exact_source_ref = json!({
            "workspace_id": pin.workspace_id,
            "resource_id": pin.resource_id,
            "revision_id": pin.revision_id,
        });
        if !user_refs
            .iter()
            .any(|reference| reference == &exact_source_ref)
        {
            return Err(StoreError::Invalid(
                "Conversation Task input is not an exact pinned ResourceRef from the source USER message"
                    .to_owned(),
            ));
        }
    }
    Ok(())
}

fn canonicalize_task_timestamps(commit: &mut TaskCreateCommit) -> Result<(), StoreError> {
    commit.task.created_at = canonicalize_utc_timestamp(&commit.task.created_at)?;
    commit.task.updated_at = canonicalize_utc_timestamp(&commit.task.updated_at)?;
    if let Some(value) = commit.task.completed_at.as_mut() {
        *value = canonicalize_utc_timestamp(value)?;
    }
    commit.initial_spec_revision.created_at =
        canonicalize_utc_timestamp(&commit.initial_spec_revision.created_at)?;
    if let Some(value) = commit.initial_spec_revision.deadline.as_mut() {
        *value = canonicalize_utc_timestamp(value)?;
    }
    commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
    Ok(())
}

