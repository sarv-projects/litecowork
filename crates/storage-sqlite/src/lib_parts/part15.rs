fn has_fresh_compatible_endpoint(
    connection: &Connection,
    binding: &AgentBindingRecord,
    now: &str,
) -> Result<bool, StoreError> {
    let policy = &binding.endpoint_selection_policy;
    let pinned_id = policy.get("endpoint_id").and_then(Value::as_str);
    let preferred = policy
        .get("preferred_topologies")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut statement = connection.prepare("SELECT e.endpoint_id, e.agent_profile_id, e.protocol, e.topology, e.protocol_version, e.capabilities_json, o.observed_at, o.expires_at FROM agent_endpoints e JOIN runtime_offers o ON o.offer_kind = 'AGENT_ENDPOINT' AND o.offer_ref = e.endpoint_id AND o.compatible = 1 JOIN runtimes r ON r.runtime_id = o.runtime_id AND r.current_incarnation_id = o.runtime_incarnation_id AND r.availability IN ('ONLINE', 'DEGRADED') JOIN runtime_incarnations i ON i.runtime_id = o.runtime_id AND i.runtime_incarnation_id = o.runtime_incarnation_id AND i.recovery_state IN ('READY', 'DEGRADED') JOIN runtime_workspace_bindings rwb ON rwb.runtime_id = o.runtime_id AND rwb.workspace_id = ?1 AND rwb.status = 'ACTIVE' AND EXISTS (SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR') JOIN agent_endpoint_bindings eb ON eb.endpoint_id = e.endpoint_id AND eb.runtime_id = o.runtime_id AND eb.runtime_incarnation_id = o.runtime_incarnation_id WHERE e.agent_profile_id = ?2 AND (?3 IS NULL OR e.endpoint_id = ?3) AND (?4 IS NULL OR o.runtime_id = ?4) AND o.readiness IN ('AVAILABLE', 'STARTABLE', 'READY') AND julianday(o.observed_at) <= julianday(?5) AND julianday(o.expires_at) > julianday(?5) AND (eb.expires_at IS NULL OR julianday(eb.expires_at) > julianday(?5)) ORDER BY o.readiness = 'READY' DESC, o.observed_at DESC")
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                binding.workspace_id,
                binding.agent_profile_id,
                pinned_id,
                binding.runtime_id,
                now
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    for row in rows {
        let (
            endpoint_id,
            agent_profile_id,
            protocol,
            topology,
            protocol_version,
            capabilities_json,
            observed_at,
            expires_at,
        ) = row.map_err(map_database_error)?;
        if parse_timestamp(&expires_at)? <= parse_timestamp(now)?
            || parse_timestamp(&observed_at)? > parse_timestamp(now)?
        {
            continue;
        }
        if !preferred.is_empty()
            && !preferred
                .iter()
                .any(|item| item.as_str() == Some(topology.as_str()))
        {
            continue;
        }
        let capabilities: Value = serde_json::from_str(&capabilities_json)
            .map_err(|error| StoreError::Integrity(error.to_string()))?;
        let endpoint = AgentEndpointRecord {
            endpoint_id,
            agent_profile_id,
            protocol,
            topology,
            protocol_version,
            capabilities,
        };
        if endpoint_supports_features(&endpoint, policy) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_agent_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentBindingRecord> {
    let policy: String = row.get(4)?;
    let configuration: String = row.get(6)?;
    Ok(AgentBindingRecord {
        agent_binding_id: row.get(0)?,
        workspace_id: row.get(1)?,
        agent_profile_id: row.get(2)?,
        runtime_id: row.get(3)?,
        endpoint_selection_policy: serde_json::from_str(&policy)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        auth_ref: row
            .get::<_, Option<String>>(5)?
            .map(|value| serde_json::from_str(&value).map_err(|_| rusqlite::Error::InvalidQuery))
            .transpose()?,
        configuration: serde_json::from_str(&configuration)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        enabled: row.get::<_, i64>(7)? != 0,
        lead_eligible: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        version: row.get::<_, i64>(10)? as u64,
    })
}

const AGENT_BINDING_COLUMNS: &str = "agent_binding_id, workspace_id, agent_profile_id, runtime_id, endpoint_selection_policy_json, auth_ref, configuration_json, enabled, lead_eligible, created_at, version";

fn get_agent_binding(
    connection: &Connection,
    owner: &str,
    workspace_id: &str,
    binding_id: &str,
) -> Result<Option<AgentBindingRecord>, StoreError> {
    workspace_owner_active(connection, owner, workspace_id)?;
    let sql = format!(
        "SELECT {AGENT_BINDING_COLUMNS} FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2"
    );
    connection
        .query_row(&sql, params![workspace_id, binding_id], parse_agent_binding)
        .optional()
        .map_err(map_database_error)
}

fn list_agent_bindings(
    connection: &Connection,
    owner: &str,
    workspace_id: &str,
) -> Result<Vec<AgentBindingRecord>, StoreError> {
    workspace_owner_active(connection, owner, workspace_id)?;
    let sql = format!(
        "SELECT {AGENT_BINDING_COLUMNS} FROM agent_bindings WHERE workspace_id = ?1 ORDER BY created_at, agent_binding_id"
    );
    let mut statement = connection.prepare(&sql).map_err(map_database_error)?;
    statement
        .query_map([workspace_id], parse_agent_binding)
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn verify_resource_upload_commit_receipt(
    connection: &Connection,
    principal: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedResource>, StoreError> {
    verify_request_receipt::<CommittedResource>(connection, principal, request_id, request_digest)
        .map_err(|error| match error {
            StoreError::Conflict {
                expected: None,
                actual: None,
            } => StoreError::IdempotencyConflict,
            other => other,
        })
}

fn verify_request_receipt<T: serde::de::DeserializeOwned>(
    connection: &Connection,
    principal: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<T>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = connection.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![principal, request_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((prior_digest, response_json, response_digest)) = prior else {
        return Ok(None);
    };
    if prior_digest != request_digest {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let response_json = response_json.ok_or_else(|| {
        StoreError::Integrity("idempotency receipt has no committed response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "idempotency response digest does not match".to_owned(),
        ));
    }
    serde_json::from_str(&response_json)
        .map(Some)
        .map_err(|error| StoreError::Integrity(error.to_string()))
}

fn load_current_resource_summary(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<Option<ResourceSummary>, StoreError> {
    connection
        .query_row(
            "SELECT r.resource_id, r.workspace_id, rev.resource_revision_id, r.display_name,
                COALESCE(rev.media_type, 'application/octet-stream'),
                rev.content_digest, rev.size_bytes, r.created_at,
                r.context_document_json
         FROM resources r
         JOIN resource_revisions rev
           ON rev.resource_id = r.resource_id AND rev.resource_revision_id = r.current_revision_id
         WHERE r.workspace_id = ?1 AND r.resource_id = ?2
           AND rev.content_digest IS NOT NULL AND rev.size_bytes IS NOT NULL",
            params![workspace_id, resource_id],
            |row| {
                let size: i64 = row.get(6)?;
                Ok((
                    ResourceSummary {
                        resource_id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        resource_revision_id: row.get(2)?,
                        display_name: row.get(3)?,
                        media_type: row.get(4)?,
                        content_digest: row.get(5)?,
                        size_bytes: u64::try_from(size)
                            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, size))?,
                        created_at: row.get(7)?,
                    },
                    row.get::<_, Option<String>>(8)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)
        .and_then(|row| {
            let Some((summary, context_document)) = row else {
                return Ok(None);
            };
            ensure_context_document_content_readable(context_document.as_deref())?;
            Ok(Some(summary))
        })
}

fn commit_resource_text_index_rebuild_transaction(
    connection: &mut Connection,
    request: ResourceTextIndexRebuildRequest,
    request_digest: String,
    result: ResourceTextIndexRebuildResult,
    index: Option<PreparedResourceTextIndex>,
) -> Result<ResourceTextIndexRebuildResult, StoreError> {
    if result.workspace_id != request.workspace_id
        || result.request_id != request.request_id
        || result.correlation_id != request.correlation_id
        || result.resource_id != request.resource_id
        || result.resource_revision_id != request.resource_revision_id
        || result.content_digest != request.content_digest
        || (result.outcome == ResourceTextIndexRebuildOutcome::Indexed) != index.is_some()
        || (result.outcome == ResourceTextIndexRebuildOutcome::Indexed && result.reason.is_some())
        || (result.outcome == ResourceTextIndexRebuildOutcome::NotIndexable
            && result.reason.is_none())
    {
        return Err(StoreError::Invalid(
            "Resource text-index rebuild result does not match its request".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = verify_request_receipt::<ResourceTextIndexRebuildResult>(
        &tx,
        &request.principal_id,
        &request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(&tx, &request.principal_id, &request.workspace_id)?;
    let current: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM resources r JOIN resource_revisions rev
           ON rev.resource_id = r.resource_id AND rev.resource_revision_id = r.current_revision_id
           WHERE r.workspace_id = ?1 AND r.resource_id = ?2
             AND rev.resource_revision_id = ?3 AND rev.content_digest = ?4
             AND (r.context_document_json IS NULL OR json_extract(r.context_document_json, '$.status') = 'ACTIVE'))",
        params![request.workspace_id, request.resource_id, request.resource_revision_id, request.content_digest],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !current {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let committed = resource_index::replace_current_in_transaction(
        &tx,
        &request.workspace_id,
        &request.resource_id,
        &request.resource_revision_id,
        &request.content_digest,
        index.as_ref(),
    )?;
    if !committed {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let response = String::from_utf8(canonical_json(&result)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![request.principal_id, request.request_id, request_digest, response, digest(response.as_bytes()), request.indexed_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(result)
}

fn set_context_document_status_transaction(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    command: ContextDocumentStatusCommand,
) -> Result<CommittedContextDocumentStatus, StoreError> {
    let request_payload = json!({
        "workspace_id": &command.workspace_id,
        "resource_id": &command.resource_id,
        "status": context_document_owner_status_str(command.target_status),
        "expected_version": command.expected_version,
    });
    if command.request_payload != request_payload {
        return Err(StoreError::Invalid(
            "ContextDocument status request payload is inconsistent".to_owned(),
        ));
    }
    let request_digest = digest(&canonical_json(&command.request_payload)?);
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = verify_request_receipt::<CommittedContextDocumentStatus>(
        &tx,
        &command.principal_id,
        &command.request_id,
        &request_digest,
    )? {
        if replay.resource.resource.workspace_id != command.workspace_id
            || replay.resource.resource.resource_id != command.resource_id
            || replay.event.entity_id != command.resource_id
            || replay.event.entity_type != "Resource"
        {
            return Err(StoreError::Integrity(
                "ContextDocument status receipt identity does not match its request".to_owned(),
            ));
        }
        return Ok(replay);
    }

    let workspace_status: Option<String> = tx
        .query_row(
            "SELECT status FROM workspaces WHERE workspace_id = ?1 AND owner_principal_id = ?2",
            params![command.workspace_id, command.principal_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match workspace_status.as_deref() {
        Some("ACTIVE") => {}
        Some(_) => {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        None => return Err(StoreError::NotFound),
    }
    let mut resource =
        load_resource_detail_record(&tx, &command.workspace_id, &command.resource_id)?
            .ok_or(StoreError::NotFound)?;
    let mut metadata = resource
        .context_document
        .take()
        .ok_or(StoreError::NotFound)?;
    if resource.resource.version != command.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(resource.resource.version),
        });
    }
    let metadata_object = metadata.as_object_mut().ok_or_else(|| {
        StoreError::Integrity("ContextDocument metadata is not an object".to_owned())
    })?;
    let current_status = metadata_object
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Integrity("ContextDocument status is missing".to_owned()))?;
    let target_status = context_document_owner_status_str(command.target_status);
    if !context_document_owner_transition_allowed(current_status, command.target_status) {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(resource.resource.version),
        });
    }
    if command.event.recorded_at <= resource.resource.updated_at {
        return Err(StoreError::Invalid(
            "ContextDocument status timestamp must advance the Resource".to_owned(),
        ));
    }
    if metadata_object
        .get("purge_manifest_digest")
        .is_some_and(|value| !value.is_null())
        || metadata_object
            .get("purge_target_count")
            .is_some_and(|value| !value.is_null())
    {
        return Err(StoreError::Integrity(
            "owner status transition cannot modify purge state".to_owned(),
        ));
    }
    let from_status = current_status.to_owned();
    metadata_object.insert("status".to_owned(), Value::String(target_status.to_owned()));
    resource.resource.version = resource
        .resource
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Resource version overflow".to_owned()))?;
    resource.resource.updated_at = command.event.recorded_at.clone();
    resource.context_document = Some(metadata);

    let payload = json!({
        "resource_id": command.resource_id,
        "from": from_status,
        "to": target_status,
        "changed_by": {"kind": "USER", "principal_id": &command.principal_id},
        "aggregate_version": resource.resource.version,
    });
    let recorded_at = command.event.recorded_at.clone();
    let event_draft = EventDraft {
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
        payload,
        recorded_at: recorded_at.clone(),
    };
    let state_bytes = canonical_json(&resource)?;
    let state_blob = blobs.put(
        &command.workspace_id,
        BlobPurpose::AggregateState,
        &state_bytes,
        "application/vnd.litecowork.resource+json",
    )?;
    if blobs.get(
        &command.workspace_id,
        BlobPurpose::AggregateState,
        &state_blob,
    )? != state_bytes
    {
        return Err(StoreError::Integrity(
            "ContextDocument status snapshot failed verification".to_owned(),
        ));
    }
    let state_ref = AggregateStateRef {
        blob: state_blob,
        entity_revision: resource.resource.version,
        record_schema_version: 1,
    };
    let metadata_json = String::from_utf8(canonical_json(&resource.context_document)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let changed = tx
        .execute(
            "UPDATE resources SET context_document_json = ?1, updated_at = ?2, version = ?3
         WHERE workspace_id = ?4 AND resource_id = ?5 AND version = ?6",
            params![
                metadata_json,
                resource.resource.updated_at,
                to_sql_i64(resource.resource.version, "Resource version")?,
                command.workspace_id,
                command.resource_id,
                to_sql_i64(command.expected_version, "expected Resource version")?
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: None,
        });
    }
    let event = insert_domain_event(&tx, &event_draft, &state_ref)?;
    let committed = CommittedContextDocumentStatus { resource, event };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![command.principal_id, command.request_id, request_digest, response_json, digest(response_json.as_bytes()), recorded_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn context_document_owner_transition_allowed(
    current: &str,
    target: ContextDocumentOwnerStatus,
) -> bool {
    matches!(
        (current, target),
        ("ACTIVE", ContextDocumentOwnerStatus::Revoked)
            | ("REVOKED", ContextDocumentOwnerStatus::Active)
    )
}

fn context_document_owner_status_str(status: ContextDocumentOwnerStatus) -> &'static str {
    match status {
        ContextDocumentOwnerStatus::Active => "ACTIVE",
        ContextDocumentOwnerStatus::Revoked => "REVOKED",
    }
}

fn agent_binding_state_ref(
    blobs: &dyn BlobStore,
    binding: &AgentBindingRecord,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(binding)?;
    let blob = blobs.put(
        &binding.workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecowork.agent-binding+json",
    )?;
    if blob.size_bytes != bytes.len() as u64
        || blobs.get(&binding.workspace_id, BlobPurpose::AggregateState, &blob)? != bytes
    {
        return Err(StoreError::Integrity(
            "BlobStore did not durably verify AgentBinding state".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: binding.version,
        record_schema_version: 1,
    })
}

fn ensure_agent_binding_event_id_available(
    connection: &Connection,
    event: &EventDraft,
) -> Result<(), StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM domain_events WHERE event_id = ?1)",
            [&event.event_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if exists {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    Ok(())
}

fn create_agent_binding_transaction(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    request: AgentBindingCreateRequest,
) -> Result<CommittedAgentBinding, StoreError> {
    let request_digest = digest(&canonical_json(&request.request.request_payload)?);
    // This read-only preflight avoids publishing a known-rejected candidate snapshot.
    // BlobStore I/O must stay outside SQLite transactions; the serialized commit below
    // repeats these checks and remains authoritative if state changes after this read.
    if let Some(replay) = verify_request_receipt::<CommittedAgentBinding>(
        connection,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(
        connection,
        &request.request.principal_id,
        &request.binding.workspace_id,
    )?;
    let profile_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_profiles WHERE agent_profile_id = ?1)",
            [&request.binding.agent_profile_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !profile_exists {
        return Err(StoreError::NotFound);
    }
    if !has_fresh_compatible_endpoint(connection, &request.binding, &request.now)? {
        return Err(StoreError::Invalid(
            "no fresh compatible endpoint offer is available for this AgentBinding".to_owned(),
        ));
    }
    let binding_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2)",
            params![request.binding.workspace_id, request.binding.agent_binding_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if binding_exists {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    ensure_agent_binding_event_id_available(connection, &request.event)?;
    let policy_json =
        String::from_utf8(canonical_json(&request.binding.endpoint_selection_policy)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let configuration_json = String::from_utf8(canonical_json(&request.binding.configuration)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let auth_ref_json = request
        .binding
        .auth_ref
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let state_ref = agent_binding_state_ref(blobs, &request.binding)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = verify_request_receipt::<CommittedAgentBinding>(
        &tx,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(
        &tx,
        &request.request.principal_id,
        &request.binding.workspace_id,
    )?;
    let profile_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_profiles WHERE agent_profile_id = ?1)",
            [&request.binding.agent_profile_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !profile_exists {
        return Err(StoreError::NotFound);
    }
    if !has_fresh_compatible_endpoint(&tx, &request.binding, &request.now)? {
        return Err(StoreError::Invalid(
            "no fresh compatible endpoint offer is available for this AgentBinding".to_owned(),
        ));
    }
    let binding_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2)",
            params![request.binding.workspace_id, request.binding.agent_binding_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if binding_exists {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    ensure_agent_binding_event_id_available(&tx, &request.event)?;
    tx.execute("INSERT INTO agent_bindings(agent_binding_id, workspace_id, agent_profile_id, runtime_id, endpoint_selection_policy_json, auth_ref, configuration_json, enabled, lead_eligible, created_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, 1)", params![request.binding.agent_binding_id, request.binding.workspace_id, request.binding.agent_profile_id, request.binding.runtime_id, policy_json, auth_ref_json, configuration_json, if request.binding.lead_eligible { 1_i64 } else { 0_i64 }, request.binding.created_at]).map_err(map_database_error)?;
    let event = insert_domain_event(&tx, request.event, state_ref)?;
    let committed = CommittedAgentBinding {
        binding: request.binding,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute("INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)", params![request.request.principal_id, request.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), request.now]).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn enable_agent_binding_transaction(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    request: AgentBindingEnableRequest,
) -> Result<CommittedAgentBinding, StoreError> {
    let request_digest = digest(&canonical_json(&request.request.request_payload)?);
    // Publish the snapshot only after a read-only admission preflight. The transaction
    // below repeats the checks so an intervening change still fails closed.
    if let Some(replay) = verify_request_receipt::<CommittedAgentBinding>(
        connection,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(
        connection,
        &request.request.principal_id,
        &request.workspace_id,
    )?;
    let sql = format!(
        "SELECT {AGENT_BINDING_COLUMNS} FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2"
    );
    let current = connection
        .query_row(
            &sql,
            params![request.workspace_id, request.agent_binding_id],
            parse_agent_binding,
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    if current.version != request.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    if current.enabled {
        return Err(StoreError::Invalid(
            "AgentBinding is already enabled".to_owned(),
        ));
    }
    let mut next = current.clone();
    next.enabled = true;
    next.version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("AgentBinding version exhausted".to_owned()))?;
    if !has_fresh_compatible_endpoint(connection, &current, &request.now)? {
        return Err(StoreError::Invalid(
            "no fresh compatible endpoint offer is available to enable this AgentBinding"
                .to_owned(),
        ));
    }
    if let Some(gate) = &request.require_descriptor {
        let current_revision = request
            .descriptor_revision
            .as_deref()
            .is_some_and(|revision| {
                agent_control_descriptors::descriptor_revision_is_current(
                    connection,
                    gate,
                    revision,
                    &request.now,
                )
                .unwrap_or(false)
            });
        if !current_revision {
            return Err(StoreError::Invalid(
                "DESCRIPTOR_STALE: the AgentControlDescriptor is missing, stale or does not match the current revision"
                    .to_owned(),
            ));
        }
    }
    let payload = agent_binding_enabled_payload(&next, &request.request.principal_id);
    validate_binding_event(
        &request.event,
        &next,
        next.version,
        "agent.binding.changed.v1",
        &payload,
    )?;
    ensure_agent_binding_event_id_available(connection, &request.event)?;
    let policy_json = String::from_utf8(canonical_json(&next.endpoint_selection_policy)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let config_json = String::from_utf8(canonical_json(&next.configuration)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let auth_ref_json = next
        .auth_ref
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let state_ref = agent_binding_state_ref(blobs, &next)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = verify_request_receipt::<CommittedAgentBinding>(
        &tx,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(&tx, &request.request.principal_id, &request.workspace_id)?;
    let current = tx
        .query_row(
            &sql,
            params![request.workspace_id, request.agent_binding_id],
            parse_agent_binding,
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    if current.version != request.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    if current.enabled {
        return Err(StoreError::Invalid(
            "AgentBinding is already enabled".to_owned(),
        ));
    }
    if !has_fresh_compatible_endpoint(&tx, &current, &request.now)? {
        return Err(StoreError::Invalid(
            "no fresh compatible endpoint offer is available to enable this AgentBinding"
                .to_owned(),
        ));
    }
    let mut next = current.clone();
    next.enabled = true;
    next.version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("AgentBinding version exhausted".to_owned()))?;
    let payload = agent_binding_enabled_payload(&next, &request.request.principal_id);
    validate_binding_event(
        &request.event,
        &next,
        next.version,
        "agent.binding.changed.v1",
        &payload,
    )?;
    ensure_agent_binding_event_id_available(&tx, &request.event)?;
    let updated = tx.execute("UPDATE agent_bindings SET endpoint_selection_policy_json = ?1, auth_ref = ?2, configuration_json = ?3, enabled = 1, lead_eligible = ?4, created_at = ?5, version = ?6 WHERE workspace_id = ?7 AND agent_binding_id = ?8 AND version = ?9 AND enabled = 0", params![policy_json, auth_ref_json, config_json, if next.lead_eligible { 1_i64 } else { 0_i64 }, next.created_at, to_sql_i64(next.version, "AgentBinding version")?, next.workspace_id, next.agent_binding_id, to_sql_i64(request.expected_version, "expected AgentBinding version")?]).map_err(map_database_error)?;
    if updated != 1 {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: None,
        });
    }
    insert_agent_binding_transition_audit_record(
        &tx,
        &request.request.principal_id,
        &request.request.request_id,
        &current,
        &next,
        "enable",
        "OWNER_REQUESTED_AGENT_BINDING_ENABLE",
        &request.now,
        &request.event.correlation_id,
    )?;
    let event = insert_domain_event(&tx, request.event, state_ref)?;
    let committed = CommittedAgentBinding {
        binding: next,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute("INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)", params![request.request.principal_id, request.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), request.now]).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

// Audit facts are distinct persisted values; a refactor would pass an audit-record request.
#[allow(clippy::too_many_arguments)]
fn insert_agent_binding_transition_audit_record(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    current: &AgentBindingRecord,
    next: &AgentBindingRecord,
    operation: &str,
    reason_code: &str,
    occurred_at: &str,
    correlation_id: &str,
) -> Result<(), StoreError> {
    let principal_json = String::from_utf8(canonical_json(&json!({
        "principal_id": principal_id,
        "kind": "USER",
    }))?)
    .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let resource_ref_json = String::from_utf8(canonical_json(&json!({
        "kind": "AGENT_BINDING",
        "workspace_id": next.workspace_id,
        "agent_binding_id": next.agent_binding_id,
        "agent_profile_id": next.agent_profile_id,
    }))?)
    .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let audit_identity = json!({
        "operation": format!("agent.binding.{operation}"),
        "workspace_id": next.workspace_id,
        "agent_binding_id": next.agent_binding_id,
        "agent_profile_id": next.agent_profile_id,
        "principal_id": principal_id,
        "request_id": request_id,
        "from_enabled": current.enabled,
        "to_enabled": next.enabled,
        "expected_version": current.version,
        "aggregate_version": next.version,
    });
    let audit_digest = digest(&canonical_json(&audit_identity)?);
    let audit_record_id = format!("audit_agent_binding_{operation}_{}", &audit_digest[7..]);
    let action = format!("agent.binding.{operation}");
    tx.execute(
        "INSERT INTO audit_records(audit_record_id, workspace_id, principal_json, action, resource_ref_json, decision, reason_code, correlation_id, occurred_at, payload_digest) VALUES (?1, ?2, ?3, ?4, ?5, 'ALLOW', ?6, ?7, ?8, ?9)",
        params![
            audit_record_id,
            next.workspace_id,
            principal_json,
            action,
            resource_ref_json,
            reason_code,
            correlation_id,
            occurred_at,
            audit_digest,
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

fn disable_agent_binding_transaction(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    request: AgentBindingDisableRequest,
) -> Result<CommittedAgentBinding, StoreError> {
    let request_digest = digest(&canonical_json(&request.request.request_payload)?);
    // Publish the snapshot only after a read-only admission preflight. The transaction
    // below repeats the checks so an intervening change still fails closed.
    if let Some(replay) = verify_request_receipt::<CommittedAgentBinding>(
        connection,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(
        connection,
        &request.request.principal_id,
        &request.workspace_id,
    )?;
    let sql = format!(
        "SELECT {AGENT_BINDING_COLUMNS} FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2"
    );
    let current = connection
        .query_row(
            &sql,
            params![request.workspace_id, request.agent_binding_id],
            parse_agent_binding,
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    if current.version != request.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    if !current.enabled {
        return Err(StoreError::Invalid(
            "AgentBinding is already disabled".to_owned(),
        ));
    }
    let current_default: Option<String> = connection
        .query_row(
            "SELECT default_agent_binding_id FROM workspaces WHERE workspace_id = ?1",
            [&request.workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if current_default.as_deref() == Some(request.agent_binding_id.as_str()) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let mut next = current.clone();
    next.enabled = false;
    next.version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("AgentBinding version exhausted".to_owned()))?;
    let payload = agent_binding_disabled_payload(&next, &request.request.principal_id);
    validate_binding_event(
        &request.event,
        &next,
        next.version,
        "agent.binding.changed.v1",
        &payload,
    )?;
    ensure_agent_binding_event_id_available(connection, &request.event)?;
    let state_ref = agent_binding_state_ref(blobs, &next)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = verify_request_receipt::<CommittedAgentBinding>(
        &tx,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }
    workspace_owner_active(&tx, &request.request.principal_id, &request.workspace_id)?;
    let current = tx
        .query_row(
            &sql,
            params![request.workspace_id, request.agent_binding_id],
            parse_agent_binding,
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    if current.version != request.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    if !current.enabled {
        return Err(StoreError::Invalid(
            "AgentBinding is already disabled".to_owned(),
        ));
    }
    let current_default: Option<String> = tx
        .query_row(
            "SELECT default_agent_binding_id FROM workspaces WHERE workspace_id = ?1",
            [&request.workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if current_default.as_deref() == Some(request.agent_binding_id.as_str()) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let mut next = current.clone();
    next.enabled = false;
    next.version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("AgentBinding version exhausted".to_owned()))?;
    let payload = agent_binding_disabled_payload(&next, &request.request.principal_id);
    validate_binding_event(
        &request.event,
        &next,
        next.version,
        "agent.binding.changed.v1",
        &payload,
    )?;
    ensure_agent_binding_event_id_available(&tx, &request.event)?;
    let updated = tx
        .execute(
            "UPDATE agent_bindings SET enabled = 0, version = ?1
             WHERE workspace_id = ?2 AND agent_binding_id = ?3
               AND version = ?4 AND enabled = 1",
            params![
                to_sql_i64(next.version, "AgentBinding version")?,
                next.workspace_id,
                next.agent_binding_id,
                to_sql_i64(request.expected_version, "expected AgentBinding version")?,
            ],
        )
        .map_err(map_database_error)?;
    if updated != 1 {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: None,
        });
    }
    insert_agent_binding_transition_audit_record(
        &tx,
        &request.request.principal_id,
        &request.request.request_id,
        &current,
        &next,
        "disable",
        "OWNER_REQUESTED_AGENT_BINDING_DISABLE",
        &request.now,
        &request.event.correlation_id,
    )?;
    let event = insert_domain_event(&tx, request.event, state_ref)?;
    let committed = CommittedAgentBinding {
        binding: next,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![
            request.request.principal_id,
            request.request.request_id,
            request_digest,
            response_json,
            digest(response_json.as_bytes()),
            request.now,
        ],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn register_local_runtime_incarnation_transaction(
    connection: &mut Connection,
    runtime: RuntimeRecord,
    incarnation: RuntimeIncarnationRecord,
    observation: RuntimeIncarnationLocalObservationRecord,
) -> Result<RuntimeIncarnationRecord, StoreError> {
    validate_local_runtime_registration(&runtime, &incarnation, &observation)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let existing_identity = transaction
        .query_row(
            "SELECT device_identity_json, availability FROM runtimes WHERE runtime_id = ?1",
            [&runtime.runtime_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match existing_identity {
        Some((value, availability)) => {
            if availability == "REVOKED" {
                return Err(StoreError::Integrity(
                    "a revoked Runtime identity cannot be reactivated by local startup".to_owned(),
                ));
            }
            let existing: DeviceIdentityRecord = serde_json::from_str(&value).map_err(|_| {
                StoreError::Integrity("stored Runtime device identity is malformed".to_owned())
            })?;
            if existing != runtime.device_identity {
                return Err(StoreError::Integrity(
                    "bootstrap Runtime identity does not match the durable Runtime identity"
                        .to_owned(),
                ));
            }
            let conflict: Option<String> = transaction
                .query_row(
                    "SELECT runtime_id FROM runtimes WHERE runtime_id <> ?1 AND json_extract(device_identity_json, '$.device_id') = ?2 LIMIT 1",
                    params![runtime.runtime_id, runtime.device_identity.device_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            if conflict.is_some() {
                return Err(StoreError::Integrity(
                    "device identity is already bound to another Runtime".to_owned(),
                ));
            }
        }
        None => {
            let conflict: Option<String> = transaction
                .query_row(
                    "SELECT runtime_id FROM runtimes WHERE json_extract(device_identity_json, '$.device_id') = ?1 LIMIT 1",
                    [&runtime.device_identity.device_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            if conflict.is_some() {
                return Err(StoreError::Integrity(
                    "device identity is already bound to another Runtime".to_owned(),
                ));
            }
        }
    }

    let identity_json = String::from_utf8(canonical_json(&runtime.device_identity)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let roles_json = String::from_utf8(canonical_json(&runtime.roles)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let capacity_json = String::from_utf8(canonical_json(&runtime.resource_capacity)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO runtimes(runtime_id, device_identity_json, runtime_version, platform, architecture, roles_json, trust_zone, availability, startup_policy, current_incarnation_id, resource_capacity_json, last_seen, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'RECOVERING', ?8, ?9, ?10, ?11, 1) ON CONFLICT(runtime_id) DO UPDATE SET runtime_version = excluded.runtime_version, platform = excluded.platform, architecture = excluded.architecture, roles_json = excluded.roles_json, trust_zone = excluded.trust_zone, availability = excluded.availability, startup_policy = excluded.startup_policy, current_incarnation_id = excluded.current_incarnation_id, resource_capacity_json = excluded.resource_capacity_json, last_seen = excluded.last_seen, version = runtimes.version + 1",
        params![runtime.runtime_id, identity_json, runtime.runtime_version, runtime.platform, runtime.architecture, roles_json, runtime.trust_zone, runtime.startup_policy, runtime.current_incarnation_id, capacity_json, runtime.last_seen],
    ).map_err(map_database_error)?;
    transaction.execute(
        "INSERT INTO runtime_incarnations(runtime_incarnation_id, runtime_id, process_started_at, litecowork_version, recovered_from_unclean_shutdown, recovery_state, ready_at, stopped_at, version) VALUES (?1, ?2, ?3, ?4, ?5, 'RECOVERING', NULL, NULL, 1)",
        params![incarnation.runtime_incarnation_id, incarnation.runtime_id, incarnation.process_started_at, incarnation.litecowork_version, if incarnation.recovered_from_unclean_shutdown { 1_i64 } else { 0_i64 }],
    ).map_err(map_database_error)?;
    transaction.execute(
        "INSERT INTO runtime_incarnation_local_observations(runtime_incarnation_id, os_boot_id, observed_at, diagnostic_ref_json) VALUES (?1, ?2, ?3, NULL)",
        params![observation.runtime_incarnation_id, observation.os_boot_id, observation.observed_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(incarnation)
}

