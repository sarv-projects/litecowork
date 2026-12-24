/// Resolve only the one Core-owned bounded replacement operation. The accepted Step
/// remains the authority source; worker-supplied scope is compared field for field.
fn prepare_attempt_file_write_grant(
    connection: &Connection,
    command: &IssueAttemptFileWriteGrantCommit,
) -> Result<(CapabilityGrantRecord, String), StoreError> {
    validate_file_write_grant_issue(command)?;
    let request = &command.request;
    let now = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|_| StoreError::Invalid("file-write grant clock is unavailable".into()))?;
    let live: Option<(String, i64, String, String)> = connection
        .query_row(
            "SELECT a.task_id,s.plan_revision,a.runtime_id,lease.expires_at
               FROM attempts a
               JOIN tasks t ON t.task_id=a.task_id AND t.workspace_id=?1
               JOIN steps s ON s.step_id=a.step_id AND s.task_id=a.task_id
               JOIN plan_revisions p ON p.task_id=s.task_id AND p.revision=s.plan_revision
               JOIN agent_sessions session ON session.agent_session_id=a.agent_session_id
                    AND session.workspace_id=t.workspace_id AND session.scope_kind='ATTEMPT_EXECUTION'
                    AND session.task_id=a.task_id AND session.attempt_id=a.attempt_id
                    AND session.runtime_id=a.runtime_id
                    AND session.runtime_incarnation_id=a.runtime_incarnation_id
               JOIN execution_leases lease ON lease.lease_id=a.execution_lease_id
                    AND lease.task_id=a.task_id AND lease.step_id=a.step_id
                    AND lease.attempt_id=a.attempt_id AND lease.runtime_id=a.runtime_id
                    AND lease.runtime_incarnation_id=a.runtime_incarnation_id
               JOIN runtimes runtime ON runtime.runtime_id=a.runtime_id
               JOIN runtime_workspace_bindings runtime_binding
                    ON runtime_binding.runtime_id=runtime.runtime_id
                    AND runtime_binding.workspace_id=t.workspace_id
                    AND runtime_binding.status='ACTIVE'
                    AND runtime_binding.revoked_at IS NULL
               JOIN runtime_incarnations incarnation ON incarnation.runtime_id=runtime.runtime_id
                    AND incarnation.runtime_incarnation_id=a.runtime_incarnation_id
              WHERE a.attempt_id=?2 AND a.step_id=?3 AND a.status='RUNNING'
                AND t.status='RUNNING' AND t.current_plan_revision=s.plan_revision
                AND s.status='RUNNING' AND s.current_attempt_id=a.attempt_id
                AND session.status='ACTIVE' AND lease.state='ACTIVE' AND lease.expires_at>?4
                AND runtime.availability='ONLINE'
                AND runtime.current_incarnation_id=a.runtime_incarnation_id
                AND incarnation.recovery_state='READY'
                AND EXISTS(SELECT 1 FROM workspaces w WHERE w.workspace_id=t.workspace_id AND w.status='ACTIVE')",
            params![command.workspace_id, request.attempt_id, request.step_id, now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((task_id, plan_revision, runtime_id, lease_expires_at)) = live else {
        return Err(StoreError::Invalid(
            "FILE_WRITE_ATTEMPT_NOT_LIVE_OR_PLAN_NOT_CURRENT".into(),
        ));
    };
    let lease_expires = OffsetDateTime::parse(&lease_expires_at, &Rfc3339)
        .map_err(|_| StoreError::Integrity("active lease expiry is malformed".into()))?;
    let grant_expires = OffsetDateTime::parse(&command.expires_at, &Rfc3339)
        .map_err(|_| StoreError::Invalid("file-write grant expiry is invalid".into()))?;
    if grant_expires > lease_expires {
        return Err(StoreError::Invalid(
            "FILE_WRITE_GRANT_EXCEEDS_LIVE_LEASE".into(),
        ));
    }
    if command.event.origin_runtime_id != runtime_id {
        return Err(StoreError::Invalid(
            "FILE_WRITE_EVENT_RUNTIME_MISMATCH".into(),
        ));
    }

    let root_active: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_roots WHERE workspace_id=?1 AND workspace_root_id=?2 AND status='ACTIVE')",
            params![command.workspace_id, request.workspace_root_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !root_active {
        return Err(StoreError::Invalid(
            "FILE_WRITE_WORKSPACE_ROOT_UNAVAILABLE".into(),
        ));
    }

    let required_capabilities: String = connection
        .query_row(
            "SELECT required_capabilities_json FROM steps WHERE task_id=?1 AND step_id=?2 AND plan_revision=?3",
            params![task_id, request.step_id, plan_revision],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let required: Value = serde_json::from_str(&required_capabilities)
        .map_err(|_| StoreError::Integrity("accepted Step capability scope is malformed".into()))?;
    let capabilities = required.as_array().ok_or_else(|| {
        StoreError::Integrity("accepted Step capability scope is not an array".into())
    })?;
    let mut file_scope = None;
    for capability in capabilities {
        if capability
            .get("semantic_requirement")
            .and_then(Value::as_str)
            == Some("workspace.file.replace")
        {
            if file_scope.is_some() {
                return Err(StoreError::Invalid(
                    "accepted Step contains multiple file-replacement scopes".into(),
                ));
            }
            file_scope = Some(capability);
        }
    }
    let capability = file_scope.ok_or_else(|| {
        StoreError::Invalid("accepted Step does not request file replacement".into())
    })?;
    let operation_ids = json!(["workspace.file.replace"]);
    let scope = capability
        .get("resource_scope")
        .and_then(Value::as_object)
        .ok_or_else(|| StoreError::Invalid("accepted file scope is malformed".into()))?;
    let constraints = scope
        .get("constraints")
        .and_then(Value::as_object)
        .ok_or_else(|| StoreError::Invalid("accepted file constraints are malformed".into()))?;
    let plan_root = constraints.get("workspace_root_id").and_then(Value::as_str);
    let plan_path = constraints
        .get("target_relative_path")
        .and_then(Value::as_str);
    let plan_base = constraints
        .get("base_revision_digest")
        .and_then(Value::as_str);
    let plan_max = constraints.get("max_bytes").and_then(Value::as_u64);
    if capability.get("operation_ids") != Some(&operation_ids)
        || scope.len() != 3
        || scope.get("operation_ids") != Some(&operation_ids)
        || scope
            .get("resource_refs")
            .and_then(Value::as_array)
            .is_none_or(|refs| !refs.is_empty())
        || constraints.len() != 4
        || plan_root != Some(request.workspace_root_id.as_str())
        || plan_path != Some(request.target_relative_path.as_str())
        || plan_base != Some(request.base_revision_digest.as_str())
        || plan_max.is_none_or(|maximum| maximum == 0 || maximum > MAX_FILE_WRITE_BYTES)
        || request.requested_max_bytes > plan_max.unwrap_or_default()
    {
        return Err(StoreError::Invalid(
            "FILE_WRITE_REQUEST_DOES_NOT_MATCH_ACCEPTED_STEP".into(),
        ));
    }
    let effective_max = request.requested_max_bytes;

    let candidate: Option<(String, i64)> = connection
        .query_row(
            "SELECT revision.content_digest,revision.size_bytes
               FROM resources resource
               JOIN resource_revisions revision ON revision.resource_id=resource.resource_id
                    AND revision.resource_revision_id=?3
               WHERE resource.workspace_id=?1 AND resource.resource_id=?2
                 AND json_extract(resource.provenance_json,'$.created_by_attempt')=?4
                 AND (resource.context_document_json IS NULL
                      OR json_extract(resource.context_document_json,'$.status')='ACTIVE')
                 AND EXISTS(SELECT 1 FROM resource_locations location
                      WHERE location.resource_id=resource.resource_id
                        AND location.provider_ref='litecowork.encrypted_blob'
                        AND location.availability='AVAILABLE'
                        AND location.runtime_id IS NULL AND location.environment_id IS NULL
                        AND location.connection_id IS NULL)",
            params![
                request.candidate_resource.workspace_id,
                request.candidate_resource.resource_id,
                request.candidate_resource.revision_id,
                request.attempt_id,
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((content_digest, candidate_size)) = candidate else {
        return Err(StoreError::Invalid(
            "FILE_WRITE_CANDIDATE_NOT_EXACT_MANAGED_RESOURCE".into(),
        ));
    };
    if !valid_sha256(&content_digest) || candidate_size < 0 || candidate_size as u64 > effective_max
    {
        return Err(StoreError::Invalid(
            "FILE_WRITE_CANDIDATE_EXCEEDS_SCOPE".into(),
        ));
    }

    let plan_action_digest = digest(&canonical_json(&json!({
        "workspace_id": command.workspace_id,
        "task_id": task_id,
        "plan_revision": plan_revision,
        "step_id": request.step_id,
        "operation": "workspace.file.replace",
        "workspace_root_id": request.workspace_root_id,
        "target_relative_path": request.target_relative_path,
        "base_revision_digest": request.base_revision_digest,
        "max_bytes": effective_max,
    }))?);
    let resource_scope = json!({
        "resource_refs": [request.candidate_resource],
        "operation_ids": ["workspace.file.replace"],
        "constraints": {
            "workspace_root_id": request.workspace_root_id,
            "target_relative_path": request.target_relative_path,
            "base_revision_digest": request.base_revision_digest,
            "max_bytes": effective_max,
            "candidate_content_digest": content_digest,
            "candidate_size_bytes": candidate_size as u64,
            "plan_action_digest": plan_action_digest,
        }
    });
    let grant = CapabilityGrantRecord {
        capability_grant_id: command.capability_grant_id.clone(),
        scope: CapabilityGrantScope::AttemptExecution {
            task_id,
            attempt_id: request.attempt_id.clone(),
        },
        capability_ref: json!({
            "capability_id": CORE_FILE_REPLACE_CAPABILITY_ID,
            "identity_kind": "CORE_BUILTIN",
            "source": CORE_FILE_REPLACE_CAPABILITY_SOURCE,
            "component": CORE_FILE_REPLACE_CAPABILITY_ID,
            "digest": CORE_FILE_REPLACE_CAPABILITY_DIGEST,
        }),
        allowed_operations: vec!["workspace.file.replace".into()],
        resource_scope,
        secret_refs: Vec::new(),
        granted_by: json!({"kind":"CORE_TRUST","policy_id":"litecowork.standard","policy_revision":1}),
        expires_at: Some(command.expires_at.clone()),
        status: CapabilityGrantStatus::Active,
        created_at: command.event.recorded_at.clone(),
        version: 1,
    };
    Ok((grant, attempt_file_write_grant_request_digest(command)?))
}

fn validate_capability_grant_issue(command: &IssueCapabilityGrantCommit) -> Result<(), StoreError> {
    let event = &command.event;
    let grant = &command.grant;
    if command.workspace_id.trim().is_empty()
        || command.workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.principal_kind != "USER"
        || command.actor.principal_id != command.actor.owner_principal_id
        || !assurance_satisfies(&command.actor.assurance_level, "APPROVE_SAFE")
        || command.request_id.trim().is_empty()
        || command.request_id.len() > MAX_REQUEST_ID_BYTES
        || command.approval_id.is_some()
        || grant.capability_grant_id.trim().is_empty()
        || grant.capability_grant_id.len() > MAX_APPROVAL_ID_BYTES
        || grant.status != CapabilityGrantStatus::Active
        || grant.version != 1
        || grant.allowed_operations.is_empty()
        || grant.allowed_operations.len() > 128
        || grant.allowed_operations.iter().any(|operation| {
            operation.trim().is_empty()
                || operation.len() > 256
                || operation.chars().any(char::is_control)
        })
        || !capability_ref_matches_contract(&grant.capability_ref)
        || grant
            .capability_ref
            .get("identity_kind")
            .and_then(Value::as_str)
            == Some("CORE_BUILTIN")
        || !resource_scope_matches_contract(&grant.resource_scope, Some(&command.workspace_id))
        || !grant.secret_refs.is_empty()
        || grant.expires_at.is_none()
        || grant.granted_by.get("principal_id").and_then(Value::as_str)
            != Some(command.actor.principal_id.as_str())
        || grant.granted_by.get("kind").and_then(Value::as_str) != Some("USER")
        || event.workspace_id != command.workspace_id
        || event.entity_type != "capability_grant"
        || event.entity_id != grant.capability_grant_id
        || event.event_type != "capability.grant.created.v1"
        || event.schema_version != 1
        || event.entity_revision != 1
        || event.event_id.trim().is_empty()
        || event.origin_runtime_id.trim().is_empty()
        || event.hlc_timestamp.trim().is_empty()
        || event.correlation_id.trim().is_empty()
        || grant.created_at != event.recorded_at
        || grant
            .expires_at
            .as_deref()
            .is_some_and(|expires| expires <= grant.created_at.as_str())
    {
        return Err(StoreError::Invalid(
            "CapabilityGrant issue request is malformed or exceeds owner-scoped authority".into(),
        ));
    }
    let allowed = match &grant.scope {
        CapabilityGrantScope::Conversation { .. } => {
            return Err(StoreError::Invalid(
                "Conversation grants require an exact live turn binding, which this storage contract does not yet carry".into(),
            ));
        }
        CapabilityGrantScope::TaskPlanning { task_id } => {
            if task_id.trim().is_empty() || !grant.secret_refs.is_empty() {
                return Err(StoreError::Invalid(
                    "Task-planning grants must be read-only and contain no SecretRefs".into(),
                ));
            }
            true
        }
        CapabilityGrantScope::AttemptExecution { .. } => {
            // Attempt grant IDs are pinned by the Attempt admission transaction.
            // A standalone insert would create authority that no Attempt owns.
            false
        }
    };
    if !allowed {
        return Err(StoreError::Invalid(
            "Attempt grants must be issued atomically by Attempt admission".into(),
        ));
    }
    // This adapter only enables the concrete read capability already served by
    // the local product. Unknown operations remain denied until their own policy
    // evaluator and provider admission path are wired.
    if grant
        .allowed_operations
        .iter()
        .any(|operation| operation != "workspace.resource.read")
        || grant.resource_scope.get("operation_ids") != Some(&json!(grant.allowed_operations))
    {
        return Err(StoreError::Invalid(
            "only the explicitly supported read-only operation may be granted here".into(),
        ));
    }
    if grant
        .resource_scope
        .get("resource_refs")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        return Err(StoreError::Invalid(
            "the supported read grant requires explicit same-Workspace ResourceRefs".into(),
        ));
    }
    let created = time::OffsetDateTime::parse(
        &grant.created_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| StoreError::Invalid("CapabilityGrant creation time is invalid".into()))?;
    let expires_at = grant.expires_at.as_deref().ok_or_else(|| {
        StoreError::Invalid("Conversation and planning grants must expire".into())
    })?;
    let expires =
        time::OffsetDateTime::parse(expires_at, &time::format_description::well_known::Rfc3339)
            .map_err(|_| StoreError::Invalid("CapabilityGrant expiry is invalid".into()))?;
    if expires - created > time::Duration::hours(24) {
        return Err(StoreError::Invalid(
            "Conversation and planning grants are limited to 24 hours".into(),
        ));
    }
    for value in [
        command.workspace_id.as_str(),
        command.actor.principal_id.as_str(),
        command.actor.owner_principal_id.as_str(),
        command.request_id.as_str(),
        grant.capability_grant_id.as_str(),
        event.event_id.as_str(),
        event.origin_runtime_id.as_str(),
        event.hlc_timestamp.as_str(),
        event.correlation_id.as_str(),
    ] {
        if value.chars().any(char::is_control) {
            return Err(StoreError::Invalid(
                "CapabilityGrant identifiers are malformed".into(),
            ));
        }
    }
    Ok(())
}

fn capability_grant_issue_digest(
    command: &IssueCapabilityGrantCommit,
) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id": command.workspace_id,
        // Grant ID, event ID and creation time are generated by Core. A retry
        // after a lost response binds the same requested authority, not those
        // regenerated receipt identifiers.
        "intent": {
            "scope": &command.grant.scope,
            "capability_ref": &command.grant.capability_ref,
            "allowed_operations": &command.grant.allowed_operations,
            "resource_scope": &command.grant.resource_scope,
            "secret_refs": command.grant.secret_refs.iter().map(|secret_ref| json!({
                "secret_ref_id": secret_ref.secret_ref_id,
                "placement": secret_ref.placement,
            })).collect::<Vec<_>>(),
            "granted_by": &command.grant.granted_by,
            "expires_at": &command.grant.expires_at,
        },
    }))?))
}

fn find_capability_grant_issue_replay(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedCapabilityGrant>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
        params![principal_id, request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = prior else {
        return Ok(None);
    };
    if stored_digest != request_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("CapabilityGrant issue receipt has no response".into())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "CapabilityGrant issue receipt digest mismatch".into(),
        ));
    }
    let mut committed: CommittedCapabilityGrant = serde_json::from_str(&response)
        .map_err(|_| StoreError::Integrity("CapabilityGrant issue receipt is malformed".into()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn issue_capability_grant_transaction(
    connection: &mut Connection,
    command: IssueCapabilityGrantCommit,
    state_ref: AggregateStateRef,
    request_digest: String,
) -> Result<CommittedCapabilityGrant, StoreError> {
    validate_capability_grant_issue(&command)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_owner(
        &tx,
        &command.workspace_id,
        &command.actor.owner_principal_id,
    )?;
    if let Some(replay) = find_capability_grant_issue_replay(
        &tx,
        &command.actor.principal_id,
        &command.request_id,
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replay);
    }
    match &command.grant.scope {
        CapabilityGrantScope::Conversation { .. } => unreachable!("validated above"),
        CapabilityGrantScope::TaskPlanning { task_id } => {
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE task_id=?1 AND workspace_id=?2 AND status IN ('READY','RUNNING','WAITING_USER','BLOCKED','VERIFYING','NEEDS_USER','INCOMPLETE','PAUSE_REQUESTED','PAUSED'))",
                params![task_id, command.workspace_id], |row| row.get(0),
            ).map_err(map_database_error)?;
            if !active {
                return Err(StoreError::Invalid(
                    "Task-planning grant requires an active Task in this Workspace".into(),
                ));
            }
            validate_grant_resource_refs(
                &tx,
                &command.workspace_id,
                &command.grant.resource_scope,
            )?;
        }
        CapabilityGrantScope::AttemptExecution { .. } => unreachable!("validated above"),
    }
    let stored = stored_grant_from_record(&command.grant)?;
    let payload = stored.event_payload()?;
    tx.execute(
        "INSERT INTO capability_grants(capability_grant_id,scope_kind,conversation_id,task_id,attempt_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,expires_at,status,created_at,version) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'[]',?9,?10,'ACTIVE',?11,1)",
        params![stored.capability_grant_id, stored.scope_kind, stored.conversation_id, stored.task_id, stored.attempt_id,
            encode(&stored.capability_ref)?, encode(&stored.allowed_operations)?, encode(&stored.resource_scope)?, encode(&stored.granted_by)?, stored.expires_at, stored.created_at],
    ).map_err(map_database_error)?;
    let mut event = command.event.clone();
    event.payload = payload;
    let committed_event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'capability_grant',?2,1,1,?3,?4,?5)",
        params![command.workspace_id, stored.capability_grant_id, state_ref.blob.digest, encode(&state_ref.blob)?, event.recorded_at],
    ).map_err(map_database_error)?;
    let scope_digest = stored.scope_digest()?;
    let principal =
        json!({"principal_id": command.actor.principal_id, "kind": command.actor.principal_kind});
    let audit_digest = digest(&canonical_json(
        &json!({"capability_grant_id": stored.capability_grant_id, "scope_digest": scope_digest}),
    )?);
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'CAPABILITY_GRANT_ISSUED',?4,'ALLOW','OWNER_AUTHORIZED_READ_GRANT',?5,?6,?7)",
        params![format!("{}:audit", event.event_id), command.workspace_id, encode(&principal)?, encode(&json!({"capability_grant_id":stored.capability_grant_id}))?, event.correlation_id, event.recorded_at, audit_digest],
    ).map_err(map_database_error)?;
    let grant = grant_record_from_stored(stored)?;
    let committed = CommittedCapabilityGrant {
        grant,
        event: committed_event,
        replayed: false,
    };
    let response = encode(&committed)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![command.actor.principal_id, command.request_id, request_digest, response, digest(response.as_bytes()), event.recorded_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn issue_attempt_file_write_grant_transaction(
    connection: &mut Connection,
    command: IssueAttemptFileWriteGrantCommit,
    prepared: CapabilityGrantRecord,
    state_ref: AggregateStateRef,
    request_digest: String,
) -> Result<CommittedCapabilityGrant, StoreError> {
    validate_file_write_scope_request(&command)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = find_capability_grant_issue_replay(
        &tx,
        CORE_TRUST_PRINCIPAL_ID,
        &command.request_id,
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replay);
    }
    validate_file_write_grant_issue(&command)?;
    let (current, verified_digest) = prepare_attempt_file_write_grant(&tx, &command)?;
    if verified_digest != request_digest || current != prepared {
        return Err(StoreError::Conflict {
            expected: Some(1),
            actual: None,
        });
    }
    let scope_matches = matches!(
        &current.scope,
        CapabilityGrantScope::AttemptExecution { task_id, attempt_id }
            if !task_id.is_empty() && attempt_id == &command.request.attempt_id
    );
    if !capability_ref_matches_contract(&current.capability_ref)
        || current.allowed_operations != ["workspace.file.replace"]
        || !scope_matches
    {
        return Err(StoreError::Integrity(
            "resolved file-write grant violates its Core capability contract".into(),
        ));
    }

    let stored = stored_grant_from_record(&current)?;
    let payload = stored.event_payload()?;
    tx.execute(
        "INSERT INTO capability_grants(capability_grant_id,scope_kind,conversation_id,task_id,attempt_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,expires_at,status,created_at,version) VALUES (?1,'ATTEMPT_EXECUTION',NULL,?2,?3,?4,?5,?6,'[]',?7,?8,'ACTIVE',?9,1)",
        params![
            stored.capability_grant_id,
            stored.task_id,
            stored.attempt_id,
            encode(&stored.capability_ref)?,
            encode(&stored.allowed_operations)?,
            encode(&stored.resource_scope)?,
            encode(&stored.granted_by)?,
            stored.expires_at,
            stored.created_at,
        ],
    )
    .map_err(map_database_error)?;
    // Bind the issued grant to the Attempt in the same transaction so live pin
    // loads can require the Attempt to list the grant under evaluation.
    let attempts_has_grants_column: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('attempts') WHERE name = 'capability_grant_ids_json')",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if attempts_has_grants_column {
        tx.execute(
            "UPDATE attempts SET capability_grant_ids_json = json_insert(capability_grant_ids_json, '$[#]', ?1), version = version + 1 WHERE task_id = ?2 AND attempt_id = ?3 AND NOT EXISTS (SELECT 1 FROM json_each(capability_grant_ids_json) WHERE value = ?1)",
            params![stored.capability_grant_id, stored.task_id, stored.attempt_id],
        )
        .map_err(map_database_error)?;
    }
    let mut event = command.event.clone();
    event.payload = payload;
    let committed_event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'capability_grant',?2,1,1,?3,?4,?5)",
        params![
            command.workspace_id,
            current.capability_grant_id,
            state_ref.blob.digest,
            encode(&state_ref.blob)?,
            event.recorded_at,
        ],
    )
    .map_err(map_database_error)?;
    let scope_digest = stored.scope_digest()?;
    let principal = json!({"principal_id":CORE_TRUST_PRINCIPAL_ID,"kind":"SYSTEM"});
    let audit_digest = digest(&canonical_json(&json!({
        "capability_grant_id": stored.capability_grant_id,
        "scope_digest": scope_digest,
        "policy_id": "litecowork.standard",
        "policy_revision": 1,
    }))?);
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'CAPABILITY_GRANT_ISSUED',?4,'ALLOW','TRUST_SCOPED_FILE_WRITE_GRANT',?5,?6,?7)",
        params![
            format!("{}:audit", event.event_id),
            command.workspace_id,
            encode(&principal)?,
            encode(&json!({"capability_grant_id":stored.capability_grant_id}))?,
            event.correlation_id,
            event.recorded_at,
            audit_digest,
        ],
    )
    .map_err(map_database_error)?;
    let committed = CommittedCapabilityGrant {
        grant: current,
        event: committed_event,
        replayed: false,
    };
    let response = encode(&committed)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![
            CORE_TRUST_PRINCIPAL_ID,
            command.request_id,
            request_digest,
            response,
            digest(response.as_bytes()),
            event.recorded_at,
        ],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn validate_grant_revocation_command(
    command: &CapabilityGrantRevocationCommit,
) -> Result<(), StoreError> {
    let event = &command.event;
    if command.workspace_id.trim().is_empty()
        || command.workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.principal_id != command.actor.owner_principal_id
        || command.actor.principal_kind != "USER"
        || assurance_level(&command.actor.assurance_level).is_none()
        || command.actor.principal_id.trim().is_empty()
        || command.actor.principal_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.request_id.trim().is_empty()
        || command.request_id.len() > MAX_REQUEST_ID_BYTES
        || command.capability_grant_id.trim().is_empty()
        || command.capability_grant_id.len() > MAX_APPROVAL_ID_BYTES
        || command.expected_version == 0
        || event.workspace_id != command.workspace_id
        || event.entity_type != "capability_grant"
        || event.entity_id != command.capability_grant_id
        || event.event_type != "capability.grant.revoked.v1"
        || event.schema_version != 1
        || event.entity_revision
            != command
                .expected_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("CapabilityGrant version overflow".into()))?
        || event.origin_runtime_id.trim().is_empty()
        || event.hlc_timestamp.trim().is_empty()
        || event.correlation_id.trim().is_empty()
        || [
            command.workspace_id.as_str(),
            command.actor.principal_id.as_str(),
            command.request_id.as_str(),
            command.capability_grant_id.as_str(),
            event.event_id.as_str(),
            event.origin_runtime_id.as_str(),
            event.hlc_timestamp.as_str(),
            event.correlation_id.as_str(),
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "CapabilityGrant revocation command is invalid".into(),
        ));
    }
    Ok(())
}

fn grant_revocation_request_digest(
    command: &CapabilityGrantRevocationCommit,
) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id": command.workspace_id,
        "capability_grant_id": command.capability_grant_id,
        "expected_version": command.expected_version,
    }))?))
}

fn find_grant_revocation_replay(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedCapabilityGrantRevocation>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
        params![principal_id, request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = prior else {
        return Ok(None);
    };
    if stored_digest != request_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response
        .ok_or_else(|| StoreError::Integrity("CapabilityGrant receipt has no response".into()))?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "CapabilityGrant receipt digest mismatch".into(),
        ));
    }
    let mut committed: CommittedCapabilityGrantRevocation = serde_json::from_str(&response)
        .map_err(|_| StoreError::Integrity("CapabilityGrant receipt is malformed".into()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn revoke_capability_grant_transaction(
    connection: &mut Connection,
    command: CapabilityGrantRevocationCommit,
    current: StoredCapabilityGrant,
    state_ref: AggregateStateRef,
    request_digest: String,
) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_owner(
        &tx,
        &command.workspace_id,
        &command.actor.owner_principal_id,
    )?;
    let principal_id = command.actor.principal_id.clone();
    if let Some(prior) =
        find_grant_revocation_replay(&tx, &principal_id, &command.request_id, &request_digest)?
    {
        tx.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    let actual = load_capability_grant(&tx, &command.workspace_id, &command.capability_grant_id)?
        .ok_or(StoreError::NotFound)?;
    if actual != current || actual.version != command.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(actual.version),
        });
    }
    if actual.status != "ACTIVE" {
        return Err(StoreError::Invalid(
            "only an active CapabilityGrant can be revoked".into(),
        ));
    }
    let next_version = actual
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("CapabilityGrant version overflow".into()))?;
    let changed = tx.execute(
        "UPDATE capability_grants SET status='REVOKED',version=?1 WHERE capability_grant_id=?2 AND status='ACTIVE' AND version=?3",
        params![to_sql_i64(next_version, "CapabilityGrant version")?, command.capability_grant_id, to_sql_i64(command.expected_version, "CapabilityGrant version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: None,
        });
    }
    let mut event = command.event.clone();
    event.entity_revision = next_version;
    event.payload = actual.event_payload()?;
    let committed_event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'capability_grant',?2,?3,1,?4,?5,?6)",
        params![command.workspace_id, command.capability_grant_id, to_sql_i64(next_version, "CapabilityGrant version")?, state_ref.blob.digest, encode(&state_ref.blob)?, event.recorded_at],
    ).map_err(map_database_error)?;
    let audit_digest = digest(&canonical_json(&json!({
        "capability_grant_id": command.capability_grant_id,
        "version": next_version,
        "scope_digest": actual.scope_digest()?,
    }))?);
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'CAPABILITY_GRANT_REVOKED',?4,'ALLOW','OWNER_REVOKED_GRANT',?5,?6,?7)",
        params![format!("{}:audit", event.event_id), command.workspace_id, encode(&json!({"principal_id":command.actor.principal_id,"kind":command.actor.principal_kind}))?, encode(&json!({"capability_grant_id":command.capability_grant_id}))?, event.correlation_id, event.recorded_at, audit_digest],
    ).map_err(map_database_error)?;
    let committed = CommittedCapabilityGrantRevocation {
        capability_grant_id: command.capability_grant_id.clone(),
        status: CapabilityGrantStatus::Revoked,
        version: next_version,
        event: committed_event,
        replayed: false,
    };
    let response = encode(&committed)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![command.actor.principal_id, command.request_id, request_digest, response, digest(response.as_bytes()), event.recorded_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn validate_secret_lease_issue(command: &IssueSecretLeaseCommit) -> Result<(), StoreError> {
    let lease = &command.lease;
    validate_nonempty(&[
        &command.workspace_id,
        &command.actor.principal_id,
        &command.actor.owner_principal_id,
        &command.request_id,
        &lease.secret_lease_id,
        &lease.secret_ref.secret_ref_id,
        &lease.secret_ref.provider_ref,
        &lease.task_id,
        &lease.attempt_id,
        &lease.runtime_id,
    ])?;
    if [
        command.workspace_id.as_str(),
        command.actor.principal_id.as_str(),
        command.actor.owner_principal_id.as_str(),
        command.request_id.as_str(),
        lease.secret_lease_id.as_str(),
        lease.secret_ref.secret_ref_id.as_str(),
        lease.secret_ref.provider_ref.as_str(),
        lease.task_id.as_str(),
        lease.attempt_id.as_str(),
        lease.runtime_id.as_str(),
        command.actor.assurance_level.as_str(),
    ]
    .iter()
    .any(|value| value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "SecretLease identifiers contain control characters".into(),
        ));
    }
    if command.workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.principal_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.owner_principal_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.request_id.len() > MAX_REQUEST_ID_BYTES
        || lease.secret_lease_id.len() > MAX_APPROVAL_ID_BYTES
        || lease.secret_ref.secret_ref_id.len() > MAX_APPROVAL_ID_BYTES
        || lease.secret_ref.provider_ref.len() > MAX_APPROVAL_TEXT_BYTES
        || lease.task_id.len() > MAX_APPROVAL_ID_BYTES
        || lease.attempt_id.len() > MAX_APPROVAL_ID_BYTES
        || lease.runtime_id.len() > MAX_APPROVAL_ID_BYTES
        || lease.allowed_usage.is_empty()
        || lease.allowed_usage.len() > 32
        || lease.allowed_usage.iter().any(|usage| {
            usage.trim().is_empty() || usage.len() > 128 || usage.chars().any(char::is_control)
        })
        || canonical_json(&lease.capability_ref)?.len() > MAX_APPROVAL_TEXT_BYTES
        || lease.status != "ACTIVE"
        || lease.version != 1
        || lease.secret_ref.placement == SecretPlacement::ExternalAgentOwned
        || !lease.capability_ref.is_object()
        || command.actor.principal_kind != "USER"
        || command.actor.principal_id != command.actor.owner_principal_id
        || !assurance_satisfies(&command.actor.assurance_level, "APPROVE_SENSITIVE")
        || command.event.workspace_id != command.workspace_id
        || command.event.entity_type != "secret_lease"
        || command.event.entity_id != lease.secret_lease_id
        || command.event.event_type != "secret.lease.issued.v1"
        || command.event.schema_version != 1
        || command.event.entity_revision != 1
        || lease.issued_at != command.event.recorded_at
        || lease.expires_at <= lease.issued_at
    {
        return Err(StoreError::Invalid(
            "SecretLease issue request is malformed".into(),
        ));
    }
    Ok(())
}

fn validate_secret_lease_revoke(command: &RevokeSecretLeaseCommit) -> Result<(), StoreError> {
    validate_nonempty(&[
        &command.workspace_id,
        &command.actor.principal_id,
        &command.actor.owner_principal_id,
        &command.request_id,
        &command.secret_lease_id,
    ])?;
    if [
        command.workspace_id.as_str(),
        command.actor.principal_id.as_str(),
        command.actor.owner_principal_id.as_str(),
        command.request_id.as_str(),
        command.secret_lease_id.as_str(),
        command.actor.assurance_level.as_str(),
    ]
    .iter()
    .any(|value| value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "SecretLease identifiers contain control characters".into(),
        ));
    }
    if command.workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.principal_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.owner_principal_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.actor.principal_kind != "USER"
        || command.actor.principal_id != command.actor.owner_principal_id
        || assurance_level(&command.actor.assurance_level).is_none()
        || command.request_id.len() > MAX_REQUEST_ID_BYTES
        || command.secret_lease_id.len() > MAX_APPROVAL_ID_BYTES
        || command.expected_version == 0
        || command.event.workspace_id != command.workspace_id
        || command.event.entity_type != "secret_lease"
        || command.event.entity_id != command.secret_lease_id
        || command.event.event_type != "secret.lease.revoked.v1"
        || command.event.schema_version != 1
    {
        return Err(StoreError::Invalid(
            "SecretLease revoke request is malformed".into(),
        ));
    }
    Ok(())
}

fn issue_secret_lease_transaction(
    connection: &mut Connection,
    command: IssueSecretLeaseCommit,
    state_ref: AggregateStateRef,
) -> Result<CommittedSecretLease, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_owner(
        &tx,
        &command.workspace_id,
        &command.actor.owner_principal_id,
    )?;
    if let Some(replay) = find_secret_lease_replay(
        &tx,
        &command.actor.principal_id,
        &command.request_id,
        &secret_lease_issue_digest(&command)?,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replay);
    }
    let lease = &command.lease;
    let authority: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM capability_grants g
           JOIN tasks t ON t.task_id=g.task_id AND t.workspace_id=?1
           JOIN attempts a ON a.attempt_id=g.attempt_id AND a.task_id=t.task_id
           JOIN runtimes r ON r.runtime_id=a.runtime_id
           JOIN runtime_workspace_bindings rwb ON rwb.runtime_id=r.runtime_id
                AND rwb.workspace_id=t.workspace_id AND rwb.status='ACTIVE'
                AND rwb.revoked_at IS NULL
           JOIN runtime_incarnations ri ON ri.runtime_id=r.runtime_id AND ri.runtime_incarnation_id=a.runtime_incarnation_id
           WHERE g.capability_grant_id IN (SELECT value FROM json_each(a.capability_grant_ids_json))
             AND g.scope_kind='ATTEMPT_EXECUTION' AND g.status='ACTIVE'
             AND g.task_id=?2 AND g.attempt_id=?3
             AND a.runtime_id=?4 AND r.runtime_id=?4 AND r.availability='ONLINE'
             AND r.current_incarnation_id=a.runtime_incarnation_id AND ri.recovery_state='READY'
             AND EXISTS (SELECT 1 FROM execution_leases el
               WHERE el.task_id=t.task_id AND el.attempt_id=a.attempt_id
                 AND el.runtime_id=a.runtime_id
                 AND el.runtime_incarnation_id=a.runtime_incarnation_id
                 AND el.state='ACTIVE' AND el.expires_at>=?5)
             AND a.status IN ('PREPARING','RUNNING','WAITING_APPROVAL','WAITING_RESOURCE','CHECKPOINTING')
             AND t.status NOT IN ('CANCEL_REQUESTED','CANCELLED','COMPLETED','FAILED')
             AND (g.expires_at IS NULL OR g.expires_at>=?5)
             AND ?10 <= strftime('%Y-%m-%dT%H:%M:%fZ','now')
             AND ?11 > strftime('%Y-%m-%dT%H:%M:%fZ','now')
             AND EXISTS (SELECT 1 FROM json_each(g.secret_refs_json) sr
                         WHERE json_extract(sr.value,'$.secret_ref_id')=?6
                           AND json_extract(sr.value,'$.provider_ref')=?7
                           AND json_extract(sr.value,'$.placement')=?8)
             AND json(g.capability_ref_json)=json(?9)
             AND NOT EXISTS (SELECT 1 FROM json_each(?12) usage
               WHERE NOT EXISTS (SELECT 1 FROM json_each(g.allowed_operations_json) op
                                 WHERE op.value=usage.value))
         )",
        params![command.workspace_id, lease.task_id, lease.attempt_id, lease.runtime_id,
            lease.expires_at, lease.secret_ref.secret_ref_id, lease.secret_ref.provider_ref,
            secret_placement_name(lease.secret_ref.placement),
            encode(&lease.capability_ref)?, lease.issued_at, lease.expires_at, encode(&lease.allowed_usage)?],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !authority {
        return Err(StoreError::Invalid(
            "SecretLease requires an active Attempt grant containing this secret and capability"
                .into(),
        ));
    }
    let payload = secret_lease_event_payload(lease)?;
    let mut event = command.event.clone();
    event.payload = payload;
    tx.execute(
        "INSERT INTO secret_leases(secret_lease_id,secret_ref_json,task_id,attempt_id,capability_ref_json,runtime_id,allowed_usage_json,status,issued_at,expires_at,version) VALUES (?1,?2,?3,?4,?5,?6,?7,'ACTIVE',?8,?9,1)",
        params![lease.secret_lease_id, encode(&lease.secret_ref)?, lease.task_id, lease.attempt_id,
            encode(&lease.capability_ref)?, lease.runtime_id, encode(&lease.allowed_usage)?, lease.issued_at, lease.expires_at],
    ).map_err(map_database_error)?;
    let event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'secret_lease',?2,1,1,?3,?4,?5)",
        params![command.workspace_id, lease.secret_lease_id, state_ref.blob.digest, encode(&state_ref.blob)?, event.recorded_at],
    ).map_err(map_database_error)?;
    let scope_digest = event
        .payload
        .get("scope_digest")
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Integrity("SecretLease event omitted scope digest".into()))?;
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'SECRET_LEASE_ISSUED',?4,'ALLOW','ACTIVE_ATTEMPT_GRANT',?5,?6,?7)",
        params![format!("{}:audit", command.event.event_id), command.workspace_id,
            encode(&json!({"principal_id":command.actor.principal_id,"kind":command.actor.principal_kind}))?,
            encode(&json!({"secret_lease_id":lease.secret_lease_id,"task_id":lease.task_id,"attempt_id":lease.attempt_id,"runtime_id":lease.runtime_id}))?,
            command.event.correlation_id, event.recorded_at, scope_digest],
    ).map_err(map_database_error)?;
    let committed = CommittedSecretLease {
        lease: lease.clone(),
        event,
        replayed: false,
    };
    insert_secret_lease_receipt(
        &tx,
        &command.actor.principal_id,
        &command.request_id,
        &secret_lease_issue_digest(&command)?,
        &committed,
        &command.event.recorded_at,
    )?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn secret_placement_name(placement: SecretPlacement) -> &'static str {
    match placement {
        SecretPlacement::LocalOnly => "LOCAL_ONLY",
        SecretPlacement::CloudAvailable => "CLOUD_AVAILABLE",
        SecretPlacement::RuntimeBound => "RUNTIME_BOUND",
        SecretPlacement::ExternalAgentOwned => "EXTERNAL_AGENT_OWNED",
    }
}

fn revoke_secret_lease_transaction(
    connection: &mut Connection,
    command: RevokeSecretLeaseCommit,
    next: SecretLeaseRecord,
    state_ref: AggregateStateRef,
) -> Result<CommittedSecretLease, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_owner(
        &tx,
        &command.workspace_id,
        &command.actor.owner_principal_id,
    )?;
    if let Some(replay) = find_secret_lease_replay(
        &tx,
        &command.actor.principal_id,
        &command.request_id,
        &secret_lease_revoke_digest(&command)?,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replay);
    }
    let current = load_secret_lease(&tx, &command.workspace_id, &command.secret_lease_id)?
        .ok_or(StoreError::NotFound)?;
    if current.version != command.expected_version || current.status != "ACTIVE" {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current.version),
        });
    }
    let mut expected_next = current.clone();
    expected_next.status = "REVOKED".into();
    expected_next.version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("SecretLease version exhausted".into()))?;
    if next != expected_next {
        return Err(StoreError::Invalid(
            "SecretLease revocation cannot change its immutable authority scope".into(),
        ));
    }
    let changed = tx.execute(
        "UPDATE secret_leases SET status='REVOKED',version=?1 WHERE secret_lease_id=?2 AND status='ACTIVE' AND version=?3",
        params![to_sql_i64(next.version, "SecretLease version")?, command.secret_lease_id, to_sql_i64(command.expected_version, "SecretLease version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: None,
        });
    }
    let mut event = command.event.clone();
    event.entity_revision = next.version;
    event.payload = secret_lease_event_payload(&next)?;
    let event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'secret_lease',?2,?3,1,?4,?5,?6)",
        params![command.workspace_id, next.secret_lease_id, to_sql_i64(next.version, "SecretLease version")?, state_ref.blob.digest, encode(&state_ref.blob)?, event.recorded_at],
    ).map_err(map_database_error)?;
    let scope_digest = event
        .payload
        .get("scope_digest")
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Integrity("SecretLease event omitted scope digest".into()))?;
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'SECRET_LEASE_REVOKED',?4,'ALLOW','OWNER_REVOKED',?5,?6,?7)",
        params![format!("{}:audit", command.event.event_id), command.workspace_id,
            encode(&json!({"principal_id":command.actor.principal_id,"kind":command.actor.principal_kind}))?,
            encode(&json!({"secret_lease_id":next.secret_lease_id,"task_id":next.task_id,"attempt_id":next.attempt_id,"runtime_id":next.runtime_id}))?,
            command.event.correlation_id, event.recorded_at, scope_digest],
    ).map_err(map_database_error)?;
    let committed = CommittedSecretLease {
        lease: next,
        event,
        replayed: false,
    };
    insert_secret_lease_receipt(
        &tx,
        &command.actor.principal_id,
        &command.request_id,
        &secret_lease_revoke_digest(&command)?,
        &committed,
        &command.event.recorded_at,
    )?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn find_secret_lease_replay(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedSecretLease>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = prior else {
        return Ok(None);
    };
    if stored_digest != request_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response
        .ok_or_else(|| StoreError::Integrity("SecretLease receipt omitted response".into()))?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "SecretLease receipt digest mismatch".into(),
        ));
    }
    let mut committed: CommittedSecretLease = serde_json::from_str(&response)
        .map_err(|_| StoreError::Integrity("SecretLease receipt is malformed".into()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn insert_secret_lease_receipt(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
    committed: &CommittedSecretLease,
    recorded_at: &str,
) -> Result<(), StoreError> {
    let response = encode(committed)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![principal_id,request_id,request_digest,response,digest(response.as_bytes()),recorded_at],
    ).map_err(map_database_error)?;
    Ok(())
}

fn secret_lease_issue_digest(command: &IssueSecretLeaseCommit) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id":command.workspace_id,
        "secret_ref_id":command.lease.secret_ref.secret_ref_id,
        "provider_ref_digest":digest(command.lease.secret_ref.provider_ref.as_bytes()),
        "placement":command.lease.secret_ref.placement,
        "task_id":command.lease.task_id,
        "attempt_id":command.lease.attempt_id,
        "capability_ref":command.lease.capability_ref,
        "runtime_id":command.lease.runtime_id,
        "allowed_usage":command.lease.allowed_usage,
    }))?))
}

fn secret_lease_revoke_digest(command: &RevokeSecretLeaseCommit) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id":command.workspace_id,
        "secret_lease_id":command.secret_lease_id,
        "expected_version":command.expected_version,
    }))?))
}

fn load_secret_lease(
    tx: &Transaction<'_>,
    workspace_id: &str,
    lease_id: &str,
) -> Result<Option<SecretLeaseRecord>, StoreError> {
    let raw = tx.query_row(
        "SELECT l.secret_lease_id,l.secret_ref_json,l.task_id,l.attempt_id,l.capability_ref_json,l.runtime_id,l.allowed_usage_json,l.status,l.issued_at,l.expires_at,l.version FROM secret_leases l JOIN tasks t ON t.task_id=l.task_id WHERE t.workspace_id=?1 AND l.secret_lease_id=?2",
        params![workspace_id, lease_id],
        |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,Option<String>>(3)?,row.get::<_,Option<String>>(4)?,row.get::<_,String>(5)?,row.get::<_,String>(6)?,row.get::<_,String>(7)?,row.get::<_,String>(8)?,row.get::<_,String>(9)?,row.get::<_,i64>(10)?)),
    ).optional().map_err(map_database_error)?;
    raw.map(|r| {
        let attempt_id = r.3.ok_or_else(|| {
            StoreError::Integrity("SecretLease is missing its Attempt binding".into())
        })?;
        let capability_ref = r.4.ok_or_else(|| {
            StoreError::Integrity("SecretLease is missing its capability binding".into())
        })?;
        Ok(SecretLeaseRecord {
            secret_lease_id: r.0,
            secret_ref: serde_json::from_str(&r.1)
                .map_err(|e| StoreError::Integrity(e.to_string()))?,
            task_id: r.2,
            attempt_id,
            capability_ref: serde_json::from_str(&capability_ref)
                .map_err(|e| StoreError::Integrity(e.to_string()))?,
            runtime_id: r.5,
            allowed_usage: serde_json::from_str(&r.6)
                .map_err(|e| StoreError::Integrity(e.to_string()))?,
            status: r.7,
            issued_at: r.8,
            expires_at: r.9,
            version: from_sql_i64(r.10, "SecretLease version")?,
        })
    })
    .transpose()
}

