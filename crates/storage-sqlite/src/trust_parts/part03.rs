fn secret_lease_event_payload(lease: &SecretLeaseRecord) -> Result<Value, StoreError> {
    let scope_digest = digest(&canonical_json(&json!({
        "secret_ref_id":lease.secret_ref.secret_ref_id,
        "task_id":lease.task_id,"attempt_id":lease.attempt_id,"capability_ref":lease.capability_ref,
        "runtime_id":lease.runtime_id,"allowed_usage":lease.allowed_usage,
    }))?);
    Ok(
        json!({"secret_lease_id":lease.secret_lease_id,"task_id":lease.task_id,
        "attempt_id":lease.attempt_id,"runtime_id":lease.runtime_id,
        "scope_digest":scope_digest,"expires_at":lease.expires_at}),
    )
}

fn put_secret_lease_state(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    lease: &SecretLeaseRecord,
) -> Result<AggregateStateRef, StoreError> {
    // Aggregate snapshots can be replicated with their events. Keep the local
    // OS-keychain locator out of that portable state and persist only its opaque
    // reference ID and a one-way digest of the provider locator.
    let bytes = canonical_json(&secret_lease_aggregate_state(lease))?;
    let blob = store.inner.blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecow.secret-lease+json",
    )?;
    if blob.digest != digest(&bytes)
        || blob.size_bytes != bytes.len() as u64
        || store
            .inner
            .blobs
            .get(workspace_id, BlobPurpose::AggregateState, &blob)?
            != bytes
    {
        return Err(StoreError::Integrity(
            "SecretLease aggregate-state blob failed verification".into(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: lease.version,
        record_schema_version: 1,
    })
}

fn secret_lease_aggregate_state(lease: &SecretLeaseRecord) -> Value {
    json!({
        "secret_lease_id": lease.secret_lease_id,
        "secret_ref_id": lease.secret_ref.secret_ref_id,
        "provider_ref_digest": digest(lease.secret_ref.provider_ref.as_bytes()),
        "placement": lease.secret_ref.placement,
        "task_id": lease.task_id,
        "attempt_id": lease.attempt_id,
        "capability_ref": lease.capability_ref,
        "runtime_id": lease.runtime_id,
        "allowed_usage": lease.allowed_usage,
        "status": lease.status,
        "issued_at": lease.issued_at,
        "expires_at": lease.expires_at,
        "version": lease.version,
    })
}

fn validate_approval_page_request(
    owner_principal_id: &str,
    request: &ApprovalPageRequest,
) -> Result<(), StoreError> {
    for (name, value) in [
        ("owner principal ID", owner_principal_id),
        ("Workspace ID", request.workspace_id.as_str()),
    ] {
        if value.trim().is_empty()
            || value.len() > MAX_PRINCIPAL_ID_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(format!("{name} is malformed")));
        }
    }
    if !(1..=200).contains(&request.limit)
        || request.status.as_deref().is_some_and(|status| {
            !matches!(
                status,
                "PENDING" | "APPROVED" | "DENIED" | "EXPIRED" | "CANCELLED"
            )
        })
    {
        return Err(StoreError::Invalid(
            "Approval page filter or limit is invalid".to_owned(),
        ));
    }
    if let Some(cursor) = request.cursor.as_ref() {
        canonicalize_utc_timestamp(&cursor.after_requested_at)
            .map_err(|_| StoreError::Invalid("Approval cursor is invalid".to_owned()))?;
        if cursor.workspace_id != request.workspace_id
            || cursor.status != request.status
            || cursor.limit != request.limit
            || cursor.after_approval_id.trim().is_empty()
            || cursor.after_approval_id.len() > MAX_APPROVAL_ID_BYTES
            || cursor.after_approval_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "Approval cursor does not match its page query".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_request_command(command: &RequestApprovalCommit) -> Result<(), StoreError> {
    let approval = &command.approval;
    for (name, value, max) in [
        (
            "Workspace ID",
            command.workspace_id.as_str(),
            MAX_PRINCIPAL_ID_BYTES,
        ),
        (
            "principal ID",
            command.actor.principal_id.as_str(),
            MAX_PRINCIPAL_ID_BYTES,
        ),
        (
            "owner principal ID",
            command.actor.owner_principal_id.as_str(),
            MAX_PRINCIPAL_ID_BYTES,
        ),
        (
            "request ID",
            command.request_id.as_str(),
            MAX_REQUEST_ID_BYTES,
        ),
        (
            "Approval ID",
            approval.approval_id.as_str(),
            MAX_APPROVAL_ID_BYTES,
        ),
        ("Task ID", approval.task_id.as_str(), MAX_APPROVAL_ID_BYTES),
        ("Approval kind", approval.kind.as_str(), 128),
        (
            "action summary",
            approval.action_summary.as_str(),
            MAX_APPROVAL_TEXT_BYTES,
        ),
        (
            "required assurance",
            approval.required_assurance.as_str(),
            64,
        ),
    ] {
        if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
            return Err(StoreError::Invalid(format!("{name} is malformed")));
        }
    }
    if !matches!(
        command.actor.principal_kind.as_str(),
        "USER" | "AGENT" | "SERVICE" | "RUNTIME"
    ) || command.actor.assurance_level.trim().is_empty()
        || command.actor.assurance_level.len() > 64
        || command.actor.assurance_level.chars().any(char::is_control)
    {
        return Err(StoreError::Invalid(
            "Approval requester identity is malformed".to_owned(),
        ));
    }
    if let Some(attempt_id) = approval.requested_by_attempt.as_deref()
        && (attempt_id.trim().is_empty()
            || attempt_id.len() > MAX_APPROVAL_ID_BYTES
            || attempt_id.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "Approval Attempt ID is malformed".to_owned(),
        ));
    }
    if approval.status != "PENDING"
        || approval.version != 1
        || approval.resolved_by.is_some()
        || approval.resolved_at.is_some()
        || !matches!(approval.risk.as_str(), "SAFE" | "SENSITIVE" | "HIGH_IMPACT")
        || assurance_level(&approval.required_assurance).is_none()
        || !valid_sha256(&approval.scope_digest)
        || !valid_sha256(&approval.action_digest)
    {
        return Err(StoreError::Invalid(
            "Approval request fields are inconsistent".to_owned(),
        ));
    }
    validate_target_ref(&approval.target_ref)?;
    let canonical_action = approval_action_digest(approval)?;
    if canonical_action != approval.action_digest {
        return Err(StoreError::Invalid(
            "Approval action digest does not bind the exact Task, Attempt, action, target, and scope".to_owned(),
        ));
    }
    if command.event.schema_version != 1
        || command.event.workspace_id != command.workspace_id
        || command.event.entity_type != "approval"
        || command.event.entity_id != approval.approval_id
        || command.event.entity_revision != 1
        || command.event.event_type != "approval.requested.v1"
        || command.event.event_id.trim().is_empty()
        || command.event.origin_runtime_id.trim().is_empty()
    {
        return Err(StoreError::Invalid(
            "Approval request event context does not match the requested record".to_owned(),
        ));
    }
    if approval
        .expires_at
        .as_deref()
        .is_some_and(|expires_at| expires_at <= command.event.recorded_at.as_str())
    {
        return Err(StoreError::Invalid(
            "Approval expiry must be after its request time".to_owned(),
        ));
    }
    if approval.requested_at != command.event.recorded_at {
        return Err(StoreError::Invalid(
            "Approval request and event timestamps must match".to_owned(),
        ));
    }
    Ok(())
}

#[derive(Serialize)]
struct ApprovalActionBinding<'a> {
    task_id: &'a str,
    attempt_id: Option<&'a str>,
    action: &'a str,
    target: &'a Value,
    scope_digest: &'a str,
}

fn approval_action_digest(approval: &ApprovalRecord) -> Result<String, StoreError> {
    let binding = ApprovalActionBinding {
        task_id: &approval.task_id,
        attempt_id: approval.requested_by_attempt.as_deref(),
        action: &approval.kind,
        target: &approval.target_ref,
        scope_digest: &approval.scope_digest,
    };
    Ok(digest(&canonical_json(&binding)?))
}

fn validate_target_ref(target: &Value) -> Result<(), StoreError> {
    let bytes = canonical_json(target)?;
    if bytes.len() > MAX_APPROVAL_TEXT_BYTES
        || !target_ref_is_safe(target)
        || !approval_target_ref_matches_contract(target)
    {
        return Err(StoreError::Invalid(
            "Approval target reference is oversized or does not match the credential-free contract"
                .to_owned(),
        ));
    }
    Ok(())
}

fn approval_target_ref_matches_contract(target: &Value) -> bool {
    let Some(object) = target.as_object() else {
        return false;
    };
    if object.len() != 4
        || ![
            "capability_ref",
            "target_digest",
            "execution_method",
            "effect_id",
        ]
        .iter()
        .all(|key| object.contains_key(*key))
    {
        return false;
    }
    let capability_valid = match object.get("capability_ref") {
        Some(Value::Null) => true,
        Some(Value::Object(capability)) => {
            let base = ["capability_id", "identity_kind", "source", "digest"];
            if !base.iter().all(|key| capability.contains_key(*key))
                || capability.keys().any(|key| {
                    ![
                        "capability_id",
                        "identity_kind",
                        "source",
                        "digest",
                        "package_version",
                        "component",
                    ]
                    .contains(&key.as_str())
                })
                || !capability
                    .get("capability_id")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty() && value.len() <= 256)
                || !capability
                    .get("source")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty() && value.len() <= 1024)
                || !capability
                    .get("digest")
                    .and_then(Value::as_str)
                    .is_some_and(valid_sha256)
            {
                false
            } else {
                match capability.get("identity_kind").and_then(Value::as_str) {
                    Some("PACKAGE_COMPONENT") => {
                        capability
                            .get("package_version")
                            .and_then(Value::as_str)
                            .is_some_and(|value| !value.trim().is_empty() && value.len() <= 256)
                            && capability.get("component").is_none_or(|value| {
                                value.as_str().is_some_and(|component| {
                                    !component.trim().is_empty() && component.len() <= 1024
                                })
                            })
                    }
                    Some("MCP_SKILL") => {
                        !capability.contains_key("package_version")
                            && capability
                                .get("component")
                                .and_then(Value::as_str)
                                .is_some_and(|value| {
                                    !value.trim().is_empty() && value.len() <= 2048
                                })
                    }
                    Some("CORE_BUILTIN") => {
                        capability.len() == 5
                            && capability.get("capability_id").and_then(Value::as_str)
                                == Some(CORE_FILE_REPLACE_CAPABILITY_ID)
                            && capability.get("source").and_then(Value::as_str)
                                == Some(CORE_FILE_REPLACE_CAPABILITY_SOURCE)
                            && capability.get("component").and_then(Value::as_str)
                                == Some(CORE_FILE_REPLACE_CAPABILITY_ID)
                            && capability.get("digest").and_then(Value::as_str)
                                == Some(CORE_FILE_REPLACE_CAPABILITY_DIGEST)
                    }
                    _ => false,
                }
            }
        }
        _ => false,
    };
    let digest_valid = match object.get("target_digest") {
        Some(Value::Null) => true,
        Some(Value::String(digest)) => valid_sha256(digest),
        _ => false,
    };
    let method_valid = match object.get("execution_method") {
        Some(Value::Null) => true,
        Some(Value::String(method)) => matches!(
            method.as_str(),
            "STRUCTURED_API"
                | "STRUCTURED_BROWSER"
                | "ACCESSIBILITY_BROWSER"
                | "SCREEN_COMPUTER_USE"
                | "DETERMINISTIC_LOCAL"
                | "NATIVE_AGENT_TOOL"
                | "UNKNOWN"
        ),
        _ => false,
    };
    let effect_valid = match object.get("effect_id") {
        Some(Value::Null) => true,
        Some(Value::String(effect_id)) => !effect_id.trim().is_empty() && effect_id.len() <= 256,
        _ => false,
    };
    capability_valid && digest_valid && method_valid && effect_valid
}

fn target_ref_is_safe(target: &Value) -> bool {
    fn visit(value: &Value, depth: usize) -> bool {
        if depth > MAX_APPROVAL_TARGET_DEPTH {
            return false;
        }
        match value {
            Value::Object(object) => {
                !object.is_empty()
                    && object.len() <= MAX_APPROVAL_TARGET_COLLECTION_ITEMS
                    && object.iter().all(|(key, value)| {
                        !key.trim().is_empty()
                            && key.len() <= 128
                            && !key.chars().any(char::is_control)
                            && !is_credential_field_name(key)
                            && visit(value, depth + 1)
                    })
            }
            Value::Array(values) => {
                values.len() <= MAX_APPROVAL_TARGET_COLLECTION_ITEMS
                    && values.iter().all(|value| visit(value, depth + 1))
            }
            Value::String(value) => value.len() <= 4096 && !value.chars().any(char::is_control),
            Value::Number(_) | Value::Bool(_) | Value::Null => true,
        }
    }
    visit(target, 0)
}

fn is_credential_field_name(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect();
    [
        "secret",
        "password",
        "passwd",
        "token",
        "credential",
        "authorization",
        "privatekey",
        "apikey",
        "cookie",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

// Produced and consumed inside one resolve call; boxing would allocate per resolve.
#[allow(clippy::large_enum_variant)]
enum ReadApproval {
    Current(ApprovalRecord),
    Replay(CommittedApproval),
}

fn validate_command(command: &ResolveApprovalCommit) -> Result<(), StoreError> {
    for (name, value, max) in [
        (
            "Workspace ID",
            command.workspace_id.as_str(),
            MAX_PRINCIPAL_ID_BYTES,
        ),
        (
            "Approval ID",
            command.approval_id.as_str(),
            MAX_APPROVAL_ID_BYTES,
        ),
        (
            "principal ID",
            command.actor.principal_id.as_str(),
            MAX_PRINCIPAL_ID_BYTES,
        ),
        (
            "owner principal ID",
            command.actor.owner_principal_id.as_str(),
            MAX_PRINCIPAL_ID_BYTES,
        ),
        (
            "request ID",
            command.request_id.as_str(),
            MAX_REQUEST_ID_BYTES,
        ),
    ] {
        if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
            return Err(StoreError::Invalid(format!("{name} is malformed")));
        }
    }
    if command.actor.principal_kind != "USER"
        || command.actor.principal_id != command.actor.owner_principal_id
        || !assurance_level(&command.actor.assurance_level).is_some()
    {
        return Err(StoreError::Invalid(
            "only the authenticated Workspace owner can resolve an Approval".to_owned(),
        ));
    }
    if command.expected_version == 0
        || command.event.schema_version != 1
        || command.event.workspace_id != command.workspace_id
        || command.event.entity_type != "approval"
        || command.event.entity_id != command.approval_id
        || command.event.entity_revision != command.expected_version.saturating_add(1)
        || command.event.event_type != "approval.resolved.v1"
        || command.event.event_id.trim().is_empty()
        || command.event.origin_runtime_id.trim().is_empty()
    {
        return Err(StoreError::Invalid(
            "Approval event context does not match the requested transition".to_owned(),
        ));
    }
    if let Some(digest) = command.confirmation_digest.as_deref()
        && !valid_sha256(digest)
    {
        return Err(StoreError::Invalid(
            "Approval confirmation digest is malformed".to_owned(),
        ));
    }
    Ok(())
}

fn authorize_owner(
    tx: &Transaction<'_>,
    workspace_id: &str,
    owner_principal_id: &str,
) -> Result<(), StoreError> {
    let active: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
            params![workspace_id, owner_principal_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if active {
        Ok(())
    } else {
        Err(StoreError::NotFound)
    }
}

fn load_approval(
    connection: &Connection,
    workspace_id: &str,
    approval_id: &str,
) -> Result<Option<ApprovalRecord>, StoreError> {
    let row = connection
        .query_row(
            "SELECT a.approval_id,a.task_id,a.requested_by_attempt,a.kind,a.action_summary,a.target_ref_json,a.scope_digest,a.action_digest,a.risk,a.required_assurance,a.status,a.requested_at,a.expires_at,a.resolved_by_json,a.resolved_at,a.version FROM approvals a JOIN tasks t ON t.task_id=a.task_id WHERE t.workspace_id=?1 AND a.approval_id=?2",
            params![workspace_id, approval_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?, row.get::<_, String>(10)?, row.get::<_, String>(11)?,
                    row.get::<_, Option<String>>(12)?, row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?, row.get::<_, i64>(15)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        id,
        task_id,
        attempt,
        kind,
        summary,
        target,
        scope,
        action,
        risk,
        assurance,
        status,
        requested,
        expires,
        resolved_by,
        resolved_at,
        version,
    )) = row
    else {
        return Ok(None);
    };
    if summary.len() > MAX_APPROVAL_TEXT_BYTES
        || !valid_sha256(&scope)
        || !valid_sha256(&action)
        || !matches!(risk.as_str(), "SAFE" | "SENSITIVE" | "HIGH_IMPACT")
        || !matches!(
            status.as_str(),
            "PENDING" | "APPROVED" | "DENIED" | "EXPIRED" | "CANCELLED"
        )
    {
        return Err(StoreError::Integrity(
            "stored Approval fields are invalid".to_owned(),
        ));
    }
    let target_ref: Value = serde_json::from_str(&target)
        .map_err(|_| StoreError::Integrity("Approval target is invalid JSON".to_owned()))?;
    if !target_ref_is_safe(&target_ref) || !approval_target_ref_matches_contract(&target_ref) {
        return Err(StoreError::Integrity(
            "stored Approval target violates the credential-free contract".to_owned(),
        ));
    }
    let resolved_by: Option<Value> = resolved_by
        .map(|value| {
            serde_json::from_str(&value).map_err(|_| {
                StoreError::Integrity("Approval resolver identity is invalid JSON".to_owned())
            })
        })
        .transpose()?;
    Ok(Some(ApprovalRecord {
        approval_id: id,
        task_id,
        requested_by_attempt: attempt,
        kind,
        action_summary: summary,
        target_ref,
        scope_digest: scope,
        action_digest: action,
        risk,
        required_assurance: assurance,
        status,
        requested_at: stored_timestamp(&requested, "Approval requested_at")?,
        expires_at: expires
            .as_deref()
            .map(|value| stored_timestamp(value, "Approval expires_at"))
            .transpose()?,
        resolved_by,
        resolved_at: resolved_at
            .as_deref()
            .map(|value| stored_timestamp(value, "Approval resolved_at"))
            .transpose()?,
        version: from_sql_i64(version, "Approval version")?,
    }))
}

fn resolve_transaction(
    connection: &mut Connection,
    command: ResolveApprovalCommit,
    next: ApprovalRecord,
    state_ref: AggregateStateRef,
) -> Result<CommittedApproval, StoreError> {
    validate_command(&command)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_owner(
        &tx,
        &command.workspace_id,
        &command.actor.owner_principal_id,
    )?;
    if let Some(prior) = find_replay(&tx, &command)? {
        return Ok(prior);
    }
    let current = load_approval(&tx, &command.workspace_id, &command.approval_id)?
        .ok_or(StoreError::NotFound)?;
    if current.version != command.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current.version),
        });
    }
    if current.status != "PENDING"
        || next.version != current.version.saturating_add(1)
        || next.action_digest != current.action_digest
        || next.scope_digest != current.scope_digest
        || next.task_id != current.task_id
        || next.status != command.decision.status()
        || next.resolved_at.as_deref() != Some(command.event.recorded_at.as_str())
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current.version),
        });
    }
    if current
        .expires_at
        .as_deref()
        .is_some_and(|expires_at| expires_at <= command.event.recorded_at.as_str())
    {
        return Err(StoreError::Invalid(
            "expired Approval cannot be resolved".to_owned(),
        ));
    }
    if command
        .confirmation_digest
        .as_deref()
        .is_some_and(|digest| digest != current.action_digest)
    {
        return Err(StoreError::Invalid(
            "Approval confirmation does not match its exact action".to_owned(),
        ));
    }
    if !assurance_satisfies(&command.actor.assurance_level, &current.required_assurance) {
        return Err(StoreError::Invalid(
            "authenticated actor assurance is insufficient for this Approval".to_owned(),
        ));
    }
    let task_active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE task_id=?1 AND workspace_id=?2 AND status NOT IN ('CANCEL_REQUESTED','CANCELLED','COMPLETED','FAILED'))",
        params![current.task_id, command.workspace_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !task_active {
        return Err(StoreError::Invalid(
            "Approval Task is no longer active".to_owned(),
        ));
    }
    let resolved_by =
        json!({"principal_id":command.actor.principal_id,"kind":command.actor.principal_kind});
    let expected_payload = json!({
        "approval_id": current.approval_id,
        "task_id": current.task_id,
        "action_digest": current.action_digest,
        "required_assurance": current.required_assurance,
        "from": "PENDING",
        "to": next.status,
        "resolved_by": resolved_by,
    });
    let mut event = command.event.clone();
    event.payload = expected_payload;
    event.entity_revision = next.version;
    let updated = tx.execute(
        "UPDATE approvals SET status=?1,resolved_by_json=?2,resolved_at=?3,version=?4 WHERE approval_id=?5 AND status='PENDING' AND version=?6",
        params![next.status, encode(&resolved_by)?, command.event.recorded_at, to_sql_i64(next.version, "Approval version")?, command.approval_id, to_sql_i64(command.expected_version, "Approval version")?],
    ).map_err(map_database_error)?;
    if updated != 1 {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: None,
        });
    }
    let committed_event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'approval',?2,?3,1,?4,?5,?6)",
        params![command.workspace_id, command.approval_id, to_sql_i64(next.version, "Approval version")?, state_ref.blob.digest, encode(&state_ref.blob)?, command.event.recorded_at],
    ).map_err(map_database_error)?;
    let committed = CommittedApproval {
        approval: next,
        event: committed_event,
        replayed: false,
    };
    let response = encode(&committed)?;
    let request_digest = resolve_request_digest(&command)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![command.actor.principal_id, command.request_id, request_digest, response, digest(response.as_bytes()), command.event.recorded_at],
    ).map_err(map_database_error)?;
    let decision = if command.decision == ApprovalDecision::Approve {
        "ALLOW"
    } else {
        "DENY"
    };
    let audit_digest = digest(&canonical_json(&json!({
        "approval_id":current.approval_id,
        "action_digest":current.action_digest,
        "decision":command.decision,
        "resolved_by":resolved_by,
    }))?);
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'APPROVAL_RESOLVED',?4,?5,?6,?7,?8,?9)",
        params![format!("{}:audit", command.event.event_id), command.workspace_id, encode(&resolved_by)?, encode(&current.target_ref)?, decision, if decision == "ALLOW" { "OWNER_APPROVED" } else { "OWNER_DENIED" }, command.event.correlation_id, command.event.recorded_at, audit_digest],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn request_transaction(
    connection: &mut Connection,
    command: RequestApprovalCommit,
    state_ref: AggregateStateRef,
) -> Result<CommittedApproval, StoreError> {
    validate_request_command(&command)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_owner(
        &tx,
        &command.workspace_id,
        &command.actor.owner_principal_id,
    )?;
    if let Some(prior) = find_request_replay(&tx, &command)? {
        return Ok(prior);
    }
    let task_status: Option<String> = tx
        .query_row(
            "SELECT status FROM tasks WHERE task_id=?1 AND workspace_id=?2",
            params![command.approval.task_id, command.workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if !task_status.is_some_and(|status| {
        matches!(
            status.as_str(),
            "READY"
                | "RUNNING"
                | "WAITING_USER"
                | "BLOCKED"
                | "VERIFYING"
                | "NEEDS_USER"
                | "INCOMPLETE"
                | "PAUSE_REQUESTED"
                | "PAUSED"
        )
    }) {
        return Err(StoreError::Invalid(
            "Approval must be requested for an active Task in its Workspace".to_owned(),
        ));
    }
    if let Some(attempt_id) = command.approval.requested_by_attempt.as_deref() {
        let active_attempt: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1 AND attempt_id=?2 AND status IN ('CREATED','PREPARING','RUNNING','WAITING_APPROVAL','WAITING_RESOURCE','CHECKPOINTING'))",
                params![command.approval.task_id, attempt_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?
            .unwrap_or(false);
        if !active_attempt {
            return Err(StoreError::Invalid(
                "Approval Attempt must belong to the active Task".to_owned(),
            ));
        }
    }
    let existing: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM approvals WHERE approval_id=?1)",
            params![command.approval.approval_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if existing {
        return Err(StoreError::Conflict {
            expected: None,
            actual: Some(1),
        });
    }

    let approval = &command.approval;
    tx.execute(
        "INSERT INTO approvals(approval_id,task_id,requested_by_attempt,kind,action_summary,target_ref_json,scope_digest,action_digest,risk,required_assurance,status,requested_at,expires_at,resolved_by_json,resolved_at,version) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'PENDING',?11,?12,NULL,NULL,1)",
        params![approval.approval_id, approval.task_id, approval.requested_by_attempt, approval.kind, approval.action_summary, encode(&approval.target_ref)?, approval.scope_digest, approval.action_digest, approval.risk, approval.required_assurance, approval.requested_at, approval.expires_at],
    )
    .map_err(map_database_error)?;

    let mut event = command.event.clone();
    event.payload = json!({
        "approval_id": approval.approval_id,
        "task_id": approval.task_id,
        "action_digest": approval.action_digest,
        "required_assurance": approval.required_assurance,
        "to": "PENDING",
    });
    let committed_event = insert_domain_event(&tx, &event, &state_ref)?;
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,'approval',?2,1,1,?3,?4,?5)",
        params![command.workspace_id, approval.approval_id, state_ref.blob.digest, encode(&state_ref.blob)?, command.event.recorded_at],
    )
    .map_err(map_database_error)?;
    let committed = CommittedApproval {
        approval: approval.clone(),
        event: committed_event,
        replayed: false,
    };
    let response = encode(&committed)?;
    let request_digest = request_approval_digest(&command)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![command.actor.principal_id, command.request_id, request_digest, response, digest(response.as_bytes()), command.event.recorded_at],
    )
    .map_err(map_database_error)?;
    let principal = json!({
        "principal_id": command.actor.principal_id,
        "kind": command.actor.principal_kind,
    });
    let audit_digest = digest(&canonical_json(&json!({
        "approval_id": approval.approval_id,
        "task_id": approval.task_id,
        "attempt_id": approval.requested_by_attempt,
        "action_digest": approval.action_digest,
        "scope_digest": approval.scope_digest,
    }))?);
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,'APPROVAL_REQUESTED',?4,'REQUIRE_APPROVAL','ACTION_REQUIRES_OWNER_APPROVAL',?5,?6,?7)",
        params![format!("{}:audit", command.event.event_id), command.workspace_id, encode(&principal)?, encode(&approval.target_ref)?, command.event.correlation_id, command.event.recorded_at, audit_digest],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn find_replay(
    tx: &Transaction<'_>,
    command: &ResolveApprovalCommit,
) -> Result<Option<CommittedApproval>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
            params![command.actor.principal_id, command.request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((stored_request_digest, response, response_digest)) = prior else {
        return Ok(None);
    };
    let request_digest = resolve_request_digest(command)?;
    if stored_request_digest != request_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("Approval idempotency receipt has no response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Approval idempotency response digest does not match".to_owned(),
        ));
    }
    let mut committed: CommittedApproval = serde_json::from_str(&response).map_err(|_| {
        StoreError::Integrity("Approval idempotency response is invalid".to_owned())
    })?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn find_request_replay(
    tx: &Transaction<'_>,
    command: &RequestApprovalCommit,
) -> Result<Option<CommittedApproval>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
            params![command.actor.principal_id, command.request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((stored_request_digest, response, response_digest)) = prior else {
        return Ok(None);
    };
    if stored_request_digest != request_approval_digest(command)? {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("Approval request receipt has no response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Approval request response digest does not match".to_owned(),
        ));
    }
    let mut committed: CommittedApproval = serde_json::from_str(&response)
        .map_err(|_| StoreError::Integrity("Approval request receipt is invalid".to_owned()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn request_approval_digest(command: &RequestApprovalCommit) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id": command.workspace_id,
        // Approval identity, event identity, and timestamps are generated by
        // Core while handling the request. A retry may regenerate them after a
        // lost response; deduplicate on the stable requested action instead and
        // return the original committed receipt.
        "intent": {
            "task_id": command.approval.task_id,
            "requested_by_attempt": command.approval.requested_by_attempt,
            "kind": command.approval.kind,
            "action_summary": command.approval.action_summary,
            "target_ref": command.approval.target_ref,
            "scope_digest": command.approval.scope_digest,
            "action_digest": command.approval.action_digest,
            "risk": command.approval.risk,
            "required_assurance": command.approval.required_assurance,
        },
    }))?))
}

fn resolve_request_digest(command: &ResolveApprovalCommit) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id":command.workspace_id,
        "approval_id":command.approval_id,
        "expected_version":command.expected_version,
        "decision":command.decision,
        "confirmation_digest":command.confirmation_digest,
    }))?))
}

fn put_approval_state(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    approval: &ApprovalRecord,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(approval)?;
    let blob = store.inner.blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecow.approval+json",
    )?;
    if blob.digest != digest(&bytes)
        || blob.size_bytes != bytes.len() as u64
        || store
            .inner
            .blobs
            .get(workspace_id, BlobPurpose::AggregateState, &blob)?
            != bytes
    {
        return Err(StoreError::Integrity(
            "Approval aggregate-state blob failed verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: approval.version,
        record_schema_version: 1,
    })
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn stored_timestamp(value: &str, field: &str) -> Result<String, StoreError> {
    canonicalize_utc_timestamp(value)
        .map_err(|_| StoreError::Integrity(format!("stored {field} timestamp is invalid")))
}

fn assurance_level(value: &str) -> Option<u8> {
    match value {
        "VIEW_ONLY" => Some(0),
        "STEER_SAFE" => Some(1),
        "APPROVE_SAFE" => Some(2),
        "APPROVE_SENSITIVE" => Some(3),
        "LOCAL_STRONG" => Some(4),
        _ => None,
    }
}

fn assurance_satisfies(actor: &str, required: &str) -> bool {
    assurance_level(actor)
        .zip(assurance_level(required))
        .is_some_and(|(actor, required)| actor >= required)
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn encode<T: Serialize>(value: &T) -> Result<String, StoreError> {
    String::from_utf8(canonical_json(value)?)
        .map_err(|error| StoreError::Integrity(error.to_string()))
}

#[path = "../trust_tests/mod.rs"]
#[cfg(test)]
mod tests;
include!("../trust_tail_tests.rs");
