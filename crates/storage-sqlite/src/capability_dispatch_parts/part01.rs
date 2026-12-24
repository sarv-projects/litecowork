fn attempt_create_transaction(
    connection: &mut Connection,
    commit: CreateAttemptCapabilityInvocationCommit,
    principal: String,
    fingerprint: String,
    authority: AttemptCreateAuthority,
    record: CapabilityInvocationRecord,
    invocation_state: AggregateStateRef,
) -> Result<CommittedCapabilityInvocation, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_runtime(
        &transaction,
        &commit.workspace_id,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
    )?;
    if let Some(prior) =
        load_effect_free_replay(&transaction, &principal, &commit.request_id, &fingerprint)?
    {
        transaction.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    let resolved = resolve_attempt_create_authority(&transaction, &commit)?;
    if resolved.agent_session_id != authority.agent_session_id
        || resolved.activation_id != authority.activation_id
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let capability_ref_json = encode(&record.capability_ref)?;
    let changed = transaction
        .execute(
            "INSERT INTO capability_invocations(
                invocation_id,workspace_id,scope_kind,task_id,attempt_id,agent_session_id,
                activation_id,capability_ref_json,operation,request_digest,execution_method,
                capability_grant_id,status,partial_result_refs_json,result_refs_json,
                created_at,updated_at,version
             ) VALUES (?1,?2,'ATTEMPT_EXECUTION',?3,?4,?5,?6,?7,?8,?9,?10,?11,'CREATED','[]','[]',?12,?12,1)",
            params![
                record.invocation_id,
                record.workspace_id,
                record.task_id,
                record.attempt_id,
                record.agent_session_id,
                record.activation_id,
                capability_ref_json,
                record.operation,
                record.request_digest,
                record.execution_method,
                record.capability_grant_id,
                record.created_at,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Integrity(
            "Attempt Invocation create did not insert exactly one row".to_owned(),
        ));
    }
    let draft = effect_free_invocation_created_event(&commit.event, &record)?;
    let event = insert_domain_event(&transaction, &draft, &invocation_state)?;
    transaction
        .execute(
            "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at)
             VALUES(?1,'capability_invocation',?2,?3,1,?4,?5,?6)",
            params![
                commit.workspace_id,
                record.invocation_id,
                to_sql_i64(record.version, "CapabilityInvocation version")?,
                invocation_state.blob.digest,
                encode(&invocation_state.blob)?,
                record.created_at,
            ],
        )
        .map_err(map_database_error)?;
    let principal_json = json!({
        "principal_id": commit.runtime_id,
        "kind": "RUNTIME",
    });
    let audit_digest = digest(&canonical_json(&json!({
        "kind": "attempt_invocation_create",
        "invocation_id": record.invocation_id,
        "capability_grant_id": record.capability_grant_id,
        "operation": record.operation,
        "request_digest": record.request_digest,
        "attempt_id": record.attempt_id,
    }))?);
    transaction
        .execute(
            "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest)
             VALUES(?1,?2,?3,'ATTEMPT_INVOCATION_CREATED',?4,'ALLOW','ATTEMPT_EXECUTION',?5,?6,?7)",
            params![
                format!("{}:audit", commit.event.event_id),
                commit.workspace_id,
                encode(&principal_json)?,
                encode(&json!({
                    "invocation_id": record.invocation_id,
                    "attempt_id": record.attempt_id,
                    "effect_id": Value::Null,
                }))?,
                commit.event.correlation_id,
                commit.event.recorded_at,
                audit_digest,
            ],
        )
        .map_err(map_database_error)?;
    let result = CommittedCapabilityInvocation {
        invocation: record,
        event,
        replayed: false,
    };
    let response = encode(&result)?;
    transaction
        .execute(
            "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![
                principal,
                commit.request_id,
                fingerprint,
                response,
                digest(response.as_bytes()),
                commit.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn validate_effect_free_create_commit(
    commit: &CreateEffectFreeCapabilityInvocationCommit,
) -> Result<(), StoreError> {
    let texts = [
        commit.workspace_id.as_str(),
        commit.runtime_id.as_str(),
        commit.runtime_incarnation_id.as_str(),
        commit.request_id.as_str(),
        commit.invocation_id.as_str(),
        commit.capability_grant_id.as_str(),
        commit.scope_kind.as_str(),
        commit.operation.as_str(),
        commit.request_digest.as_str(),
        commit.execution_method.as_str(),
    ];
    if texts.iter().any(|value| {
        value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
    }) || !valid_digest(&commit.request_digest)
        || !commit.capability_ref.is_object()
        || commit.capability_ref.is_null()
    {
        return Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_CREATE_COMMAND_INVALID".to_owned(),
        ));
    }
    match commit.scope_kind.as_str() {
        "CONVERSATION" => {
            if commit.conversation_id.as_ref().is_none_or(|value| {
                value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
            }) || commit.task_id.is_some()
            {
                return Err(StoreError::Invalid(
                    "EFFECT_FREE_INVOCATION_CREATE_SCOPE_INVALID".to_owned(),
                ));
            }
        }
        "TASK_PLANNING" => {
            if commit.task_id.as_ref().is_none_or(|value| {
                value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
            }) || commit.conversation_id.is_some()
            {
                return Err(StoreError::Invalid(
                    "EFFECT_FREE_INVOCATION_CREATE_SCOPE_INVALID".to_owned(),
                ));
            }
        }
        "ATTEMPT_EXECUTION" => {
            return Err(StoreError::Invalid(
                "EFFECT_FREE_INVOCATION_CREATE_ATTEMPT_SCOPE_REFUSED".to_owned(),
            ));
        }
        _ => {
            return Err(StoreError::Invalid(
                "EFFECT_FREE_INVOCATION_CREATE_SCOPE_INVALID".to_owned(),
            ));
        }
    }
    if commit.execution_method != "STRUCTURED_API" {
        return Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_CREATE_EXECUTION_METHOD_INVALID".to_owned(),
        ));
    }
    validate_invocation_event_context(&commit.event)
}

fn resolve_effect_free_create_authority(
    transaction: &Transaction<'_>,
    commit: &CreateEffectFreeCapabilityInvocationCommit,
) -> Result<EffectFreeCreateAuthority, StoreError> {
    let capability_ref_json = encode(&commit.capability_ref)?;
    let row: Option<(String, String)> = match commit.scope_kind.as_str() {
        "CONVERSATION" => transaction
            .query_row(
                "SELECT s.agent_session_id, a.activation_id
                 FROM agent_sessions s
                 JOIN live_agent_session_invocation_authority live
                   ON live.agent_session_id = s.agent_session_id
                 JOIN capability_grants g
                   ON g.capability_grant_id = ?1
                 JOIN capability_activations a
                   ON a.workspace_id = s.workspace_id
                 WHERE s.workspace_id = ?2
                   AND s.scope_kind = 'CONVERSATION'
                   AND s.conversation_id = ?3
                   AND s.task_id IS NULL
                   AND s.attempt_id IS NULL
                   AND s.status = 'ACTIVE'
                   AND s.runtime_id = ?4
                   AND s.runtime_incarnation_id = ?5
                   AND g.scope_kind = 'CONVERSATION'
                   AND g.conversation_id = ?3
                   AND g.task_id IS NULL
                   AND g.attempt_id IS NULL
                   AND g.capability_ref_json = ?6
                   AND g.status = 'ACTIVE'
                   AND (g.expires_at IS NULL OR julianday(g.expires_at) > julianday('now'))
                   AND EXISTS (
                         SELECT 1 FROM json_each(g.allowed_operations_json) op
                         WHERE op.value = ?7
                   )
                   AND a.workspace_id = s.workspace_id
                   AND a.scope_kind = 'CONVERSATION'
                   AND a.conversation_id = s.conversation_id
                   AND a.task_id IS NULL
                   AND a.attempt_id IS NULL
                   AND a.capability_ref_json = g.capability_ref_json
                   AND a.runtime_id = s.runtime_id
                   AND a.runtime_incarnation_id = s.runtime_incarnation_id
                   AND a.status = 'ACTIVE'
                 ORDER BY s.agent_session_id COLLATE BINARY, a.activation_id COLLATE BINARY
                 LIMIT 1",
                params![
                    commit.capability_grant_id,
                    commit.workspace_id,
                    commit.conversation_id.as_deref().unwrap_or(""),
                    commit.runtime_id,
                    commit.runtime_incarnation_id,
                    capability_ref_json,
                    commit.operation,
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_database_error)?,
        "TASK_PLANNING" => transaction
            .query_row(
                "SELECT s.agent_session_id, a.activation_id
                 FROM agent_sessions s
                 JOIN live_agent_session_invocation_authority live
                   ON live.agent_session_id = s.agent_session_id
                 JOIN capability_grants g
                   ON g.capability_grant_id = ?1
                 JOIN capability_activations a
                   ON a.workspace_id = s.workspace_id
                 WHERE s.workspace_id = ?2
                   AND s.scope_kind = 'TASK_PLANNING'
                   AND s.task_id = ?3
                   AND s.conversation_id IS NULL
                   AND s.attempt_id IS NULL
                   AND s.status = 'ACTIVE'
                   AND s.runtime_id = ?4
                   AND s.runtime_incarnation_id = ?5
                   AND g.scope_kind = 'TASK_PLANNING'
                   AND g.task_id = ?3
                   AND g.conversation_id IS NULL
                   AND g.attempt_id IS NULL
                   AND g.capability_ref_json = ?6
                   AND g.status = 'ACTIVE'
                   AND (g.expires_at IS NULL OR julianday(g.expires_at) > julianday('now'))
                   AND EXISTS (
                         SELECT 1 FROM json_each(g.allowed_operations_json) op
                         WHERE op.value = ?7
                   )
                   AND a.workspace_id = s.workspace_id
                   AND a.scope_kind = 'TASK_PLANNING'
                   AND a.task_id = s.task_id
                   AND a.conversation_id IS NULL
                   AND a.attempt_id IS NULL
                   AND a.capability_ref_json = g.capability_ref_json
                   AND a.runtime_id = s.runtime_id
                   AND a.runtime_incarnation_id = s.runtime_incarnation_id
                   AND a.status = 'ACTIVE'
                 ORDER BY s.agent_session_id COLLATE BINARY, a.activation_id COLLATE BINARY
                 LIMIT 1",
                params![
                    commit.capability_grant_id,
                    commit.workspace_id,
                    commit.task_id.as_deref().unwrap_or(""),
                    commit.runtime_id,
                    commit.runtime_incarnation_id,
                    capability_ref_json,
                    commit.operation,
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_database_error)?,
        _ => {
            return Err(StoreError::Invalid(
                "EFFECT_FREE_INVOCATION_CREATE_SCOPE_INVALID".to_owned(),
            ));
        }
    };
    let Some((agent_session_id, activation_id)) = row else {
        return Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_CREATE_AUTHORITY_MISSING".to_owned(),
        ));
    };
    Ok(EffectFreeCreateAuthority {
        agent_session_id,
        activation_id,
    })
}

fn effect_free_invocation_created_event(
    context: &CapabilityInvocationEventContext,
    record: &CapabilityInvocationRecord,
) -> Result<EventDraft, StoreError> {
    Ok(EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: record.workspace_id.clone(),
        entity_type: "CapabilityInvocation".to_owned(),
        entity_id: record.invocation_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: record.version,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: "capability.invocation.created.v1".to_owned(),
        payload: json!({
            "invocation_id": record.invocation_id,
            "scope": invocation_scope_value(record),
            "agent_session_id": record.agent_session_id,
            "capability_grant_id": record.capability_grant_id,
            "activation_id": record.activation_id,
            "operation": record.operation,
            "request_digest": record.request_digest,
            "execution_method": record.execution_method,
            "aggregate_version": record.version,
        }),
        recorded_at: context.recorded_at.clone(),
    })
}

fn effect_free_create_transaction(
    connection: &mut Connection,
    commit: CreateEffectFreeCapabilityInvocationCommit,
    principal: String,
    fingerprint: String,
    authority: EffectFreeCreateAuthority,
    record: CapabilityInvocationRecord,
    invocation_state: AggregateStateRef,
) -> Result<CommittedCapabilityInvocation, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_runtime(
        &transaction,
        &commit.workspace_id,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
    )?;
    if let Some(prior) =
        load_effect_free_replay(&transaction, &principal, &commit.request_id, &fingerprint)?
    {
        transaction.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    let resolved = resolve_effect_free_create_authority(&transaction, &commit)?;
    if resolved.agent_session_id != authority.agent_session_id
        || resolved.activation_id != authority.activation_id
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let capability_ref_json = encode(&record.capability_ref)?;
    let changed = match record.scope_kind.as_str() {
        "CONVERSATION" => transaction
            .execute(
                "INSERT INTO capability_invocations(
                    invocation_id,workspace_id,scope_kind,conversation_id,agent_session_id,
                    activation_id,capability_ref_json,operation,request_digest,execution_method,
                    capability_grant_id,status,partial_result_refs_json,result_refs_json,
                    created_at,updated_at,version
                 ) VALUES (?1,?2,'CONVERSATION',?3,?4,?5,?6,?7,?8,?9,?10,'CREATED','[]','[]',?11,?11,1)",
                params![
                    record.invocation_id,
                    record.workspace_id,
                    record.conversation_id,
                    record.agent_session_id,
                    record.activation_id,
                    capability_ref_json,
                    record.operation,
                    record.request_digest,
                    record.execution_method,
                    record.capability_grant_id,
                    record.created_at,
                ],
            )
            .map_err(map_database_error)?,
        "TASK_PLANNING" => transaction
            .execute(
                "INSERT INTO capability_invocations(
                    invocation_id,workspace_id,scope_kind,task_id,agent_session_id,
                    activation_id,capability_ref_json,operation,request_digest,execution_method,
                    capability_grant_id,status,partial_result_refs_json,result_refs_json,
                    created_at,updated_at,version
                 ) VALUES (?1,?2,'TASK_PLANNING',?3,?4,?5,?6,?7,?8,?9,?10,'CREATED','[]','[]',?11,?11,1)",
                params![
                    record.invocation_id,
                    record.workspace_id,
                    record.task_id,
                    record.agent_session_id,
                    record.activation_id,
                    capability_ref_json,
                    record.operation,
                    record.request_digest,
                    record.execution_method,
                    record.capability_grant_id,
                    record.created_at,
                ],
            )
            .map_err(map_database_error)?,
        _ => {
            return Err(StoreError::Invalid(
                "EFFECT_FREE_INVOCATION_CREATE_SCOPE_INVALID".to_owned(),
            ));
        }
    };
    if changed != 1 {
        return Err(StoreError::Integrity(
            "Effect-free Invocation create did not insert exactly one row".to_owned(),
        ));
    }
    let draft = effect_free_invocation_created_event(&commit.event, &record)?;
    let event = insert_domain_event(&transaction, &draft, &invocation_state)?;
    transaction
        .execute(
            "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at)
             VALUES(?1,'capability_invocation',?2,?3,1,?4,?5,?6)",
            params![
                commit.workspace_id,
                record.invocation_id,
                to_sql_i64(record.version, "CapabilityInvocation version")?,
                invocation_state.blob.digest,
                encode(&invocation_state.blob)?,
                commit.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    let principal_json = json!({
        "principal_id": commit.runtime_id,
        "kind": "RUNTIME",
    });
    let audit_digest = digest(&canonical_json(&json!({
        "kind": "effect_free_invocation_create",
        "invocation_id": record.invocation_id,
        "capability_grant_id": record.capability_grant_id,
        "operation": record.operation,
        "request_digest": record.request_digest,
    }))?);
    transaction
        .execute(
            "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest)
             VALUES(?1,?2,?3,'EFFECT_FREE_INVOCATION_CREATED',?4,'ALLOW','EFFECT_FREE_READ',?5,?6,?7)",
            params![
                format!("{}:audit", commit.event.event_id),
                commit.workspace_id,
                encode(&principal_json)?,
                encode(&json!({
                    "invocation_id": record.invocation_id,
                    "effect_id": Value::Null,
                }))?,
                commit.event.correlation_id,
                commit.event.recorded_at,
                audit_digest,
            ],
        )
        .map_err(map_database_error)?;
    let result = CommittedCapabilityInvocation {
        invocation: record,
        event,
        replayed: false,
    };
    let response = encode(&result)?;
    transaction
        .execute(
            "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![
                principal,
                commit.request_id,
                fingerprint,
                response,
                digest(response.as_bytes()),
                commit.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn verify_effect_free_dispatch(
    transaction: &Transaction<'_>,
    commit: &AdmitEffectFreeInvocationDispatchCommit,
) -> Result<CapabilityInvocationRecord, StoreError> {
    let invocation = load_invocation(transaction, &commit.workspace_id, &commit.invocation_id)?;
    if invocation.version != commit.expected_invocation_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_invocation_version),
            actual: Some(invocation.version),
        });
    }
    if invocation.status != InvocationStatus::Created {
        return Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_DISPATCH_STATUS_INVALID".to_owned(),
        ));
    }
    if invocation.effect_id.is_some() {
        return Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_DISPATCH_EFFECT_BOUND".to_owned(),
        ));
    }
    match invocation.scope_kind.as_str() {
        "CONVERSATION" | "TASK_PLANNING" => Ok(invocation),
        "ATTEMPT_EXECUTION" => Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_DISPATCH_ATTEMPT_SCOPE_REFUSED".to_owned(),
        )),
        _ => Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_DISPATCH_SCOPE_INVALID".to_owned(),
        )),
    }
}

fn load_effect_free_replay(
    transaction: &Transaction<'_>,
    principal: &str,
    request_id: &str,
    fingerprint: &str,
) -> Result<Option<CommittedCapabilityInvocation>, StoreError> {
    let prior: Option<(String, Option<String>)> = transaction
        .query_row(
            "SELECT request_digest,response_json FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
            params![principal, request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match prior {
        None => Ok(None),
        Some((digest, response)) if digest == fingerprint => response
            .map(|value| {
                let mut committed: CommittedCapabilityInvocation = serde_json::from_str(&value)
                    .map_err(|_| {
                        StoreError::Integrity(
                            "Effect-free Invocation dispatch receipt is corrupt".to_owned(),
                        )
                    })?;
                committed.replayed = true;
                Ok(committed)
            })
            .transpose(),
        Some(_) => Err(StoreError::IdempotencyConflict),
    }
}

fn effect_free_invocation_dispatch_event(
    context: &CapabilityInvocationEventContext,
    current: &CapabilityInvocationRecord,
    next: &CapabilityInvocationRecord,
) -> Result<EventDraft, StoreError> {
    Ok(EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: next.workspace_id.clone(),
        entity_type: "CapabilityInvocation".to_owned(),
        entity_id: next.invocation_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: next.version,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: "capability.invocation.status.changed.v1".to_owned(),
        payload: json!({
            "invocation_id": next.invocation_id,
            "from": current.status.as_str(),
            "to": next.status.as_str(),
            "result_refs": next.result_refs,
            "effect_id": Value::Null,
            "aggregate_version": next.version,
        }),
        recorded_at: context.recorded_at.clone(),
    })
}

fn effect_free_dispatch_transaction(
    connection: &mut Connection,
    commit: AdmitEffectFreeInvocationDispatchCommit,
    principal: String,
    fingerprint: String,
    current: CapabilityInvocationRecord,
    next: CapabilityInvocationRecord,
    invocation_state: AggregateStateRef,
) -> Result<CommittedCapabilityInvocation, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_runtime(
        &transaction,
        &commit.workspace_id,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
    )?;
    if let Some(prior) =
        load_effect_free_replay(&transaction, &principal, &commit.request_id, &fingerprint)?
    {
        transaction.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    verify_effect_free_dispatch(&transaction, &commit)?;
    let changed = transaction
        .execute(
            "UPDATE capability_invocations SET status='DISPATCHED',updated_at=?1,version=?2
             WHERE workspace_id=?3 AND invocation_id=?4 AND status='CREATED' AND version=?5
               AND effect_id IS NULL
               AND scope_kind IN ('CONVERSATION','TASK_PLANNING')",
            params![
                next.updated_at,
                to_sql_i64(next.version, "CapabilityInvocation version")?,
                commit.workspace_id,
                next.invocation_id,
                to_sql_i64(current.version, "CapabilityInvocation version")?,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(current.version),
            actual: None,
        });
    }
    let draft = effect_free_invocation_dispatch_event(&commit.event, &current, &next)?;
    let event = insert_domain_event(&transaction, &draft, &invocation_state)?;
    transaction
        .execute(
            "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at)
             VALUES(?1,'capability_invocation',?2,?3,1,?4,?5,?6)",
            params![
                commit.workspace_id,
                next.invocation_id,
                to_sql_i64(next.version, "CapabilityInvocation version")?,
                invocation_state.blob.digest,
                encode(&invocation_state.blob)?,
                commit.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    let principal_json = json!({
        "principal_id": commit.runtime_id,
        "kind": "RUNTIME",
    });
    let audit_digest = digest(&canonical_json(&json!({
        "kind": "effect_free_invocation_dispatch",
        "invocation_id": next.invocation_id,
        "from": current.status.as_str(),
        "to": next.status.as_str(),
        "request_digest": next.request_digest,
    }))?);
    transaction
        .execute(
            "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest)
             VALUES(?1,?2,?3,'EFFECT_FREE_INVOCATION_DISPATCH_ADMITTED',?4,'ALLOW','EFFECT_FREE_READ',?5,?6,?7)",
            params![
                format!("{}:audit", commit.event.event_id),
                commit.workspace_id,
                encode(&principal_json)?,
                encode(&json!({
                    "invocation_id": next.invocation_id,
                    "effect_id": Value::Null,
                }))?,
                commit.event.correlation_id,
                commit.event.recorded_at,
                audit_digest,
            ],
        )
        .map_err(map_database_error)?;
    let result = CommittedCapabilityInvocation {
        invocation: next,
        event,
        replayed: false,
    };
    let response = encode(&result)?;
    transaction
        .execute(
            "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![
                principal,
                commit.request_id,
                fingerprint,
                response,
                digest(response.as_bytes()),
                commit.event.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

/// The exact persisted facts one admission decision was based on, plus the
/// records the admitted transition produces.
struct AdmissionState {
    invocation: CapabilityInvocationRecord,
    effect: EffectRecord,
    next_invocation: CapabilityInvocationRecord,
    next_effect: EffectRecord,
    approval_action_digest: String,
    approval_scope_digest: String,
}

fn validate_commit(commit: &AdmitCapabilityDispatchCommit) -> Result<(), StoreError> {
    let texts = [
        commit.workspace_id.as_str(),
        commit.runtime_id.as_str(),
        commit.runtime_incarnation_id.as_str(),
        commit.request_id.as_str(),
        commit.invocation_id.as_str(),
        commit.effect_id.as_str(),
        commit.approval_id.as_str(),
        commit.approval_use_id.as_str(),
    ];
    if texts.iter().any(|value| {
        value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
    }) || commit.expected_invocation_version == 0
        || commit.expected_effect_version == 0
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_COMMAND_INVALID".to_owned(),
        ));
    }
    for context in [&commit.events.effect, &commit.events.approval_use] {
        validate_dispatch_event_context(context)?;
    }
    validate_invocation_event_context(&commit.events.invocation)?;
    let decision = &commit.trust_decision;
    if decision.decision != "ALLOW" && decision.decision != "REQUIRE_APPROVAL" {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_TRUST_DECISION_DENIED".to_owned(),
        ));
    }
    if decision.reason_code.trim().is_empty()
        || decision.reason_code.len() > 256
        || decision.policy_id.trim().is_empty()
        || decision.policy_id.len() > 256
        || decision.policy_revision == 0
        || !valid_digest(&decision.policy_content_digest)
        || !valid_digest(&decision.request_digest)
        || !valid_digest(&decision.action_digest)
        || !valid_digest(&decision.scope_digest)
        || decision.invocation_id != commit.invocation_id
        || decision.effect_id != commit.effect_id
        || decision.capability_grant_id.trim().is_empty()
        || decision.activation_id.trim().is_empty()
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_TRUST_DECISION_INVALID".to_owned(),
        ));
    }
    Ok(())
}

fn validate_dispatch_event_context(context: &EffectEvidenceEventContext) -> Result<(), StoreError> {
    if context.event_id.trim().is_empty()
        || context.origin_runtime_id.trim().is_empty()
        || context.origin_runtime_incarnation_id.trim().is_empty()
        || context.hlc_timestamp.trim().is_empty()
        || context.correlation_id.trim().is_empty()
        || context
            .causation_id
            .as_ref()
            .is_some_and(|value| value.trim().is_empty())
        || [
            context.event_id.as_str(),
            context.origin_runtime_id.as_str(),
            context.origin_runtime_incarnation_id.as_str(),
            context.hlc_timestamp.as_str(),
            context.correlation_id.as_str(),
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_EVENT_CONTEXT_INVALID".to_owned(),
        ));
    }
    Ok(())
}

/// The Invocation event context carries the same identity fields as the Effect
/// context, so it is validated through the same closed shape.
fn validate_invocation_event_context(
    context: &storage_core::CapabilityInvocationEventContext,
) -> Result<(), StoreError> {
    validate_dispatch_event_context(&EffectEvidenceEventContext {
        event_id: context.event_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        origin_runtime_incarnation_id: context.origin_runtime_incarnation_id.clone(),
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        recorded_at: context.recorded_at.clone(),
    })
}

/// The `capability_grants` columns an admission reads for its grant, including
/// the durable resource scope needed to revalidate Core file-write targets.
type GrantRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
);

/// Every admission precondition. A failure here writes nothing.
fn verify_admission(
    transaction: &Transaction<'_>,
    commit: &AdmitCapabilityDispatchCommit,
) -> Result<AdmissionState, StoreError> {
    let invocation = load_invocation(transaction, &commit.workspace_id, &commit.invocation_id)?;
    if invocation.status != InvocationStatus::Created
        || invocation.version != commit.expected_invocation_version
        || invocation.effect_id.is_some()
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_invocation_version),
            actual: Some(invocation.version),
        });
    }
    if invocation.scope_kind != "ATTEMPT_EXECUTION"
        || invocation.task_id.is_none()
        || invocation.attempt_id.is_none()
    {
        // An Effect is admissible only inside an admitted Attempt scope.
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_SCOPE_NOT_ATTEMPT_EXECUTION".to_owned(),
        ));
    }

    let effect = load_effect(transaction, &commit.workspace_id, &commit.effect_id)?;
    if effect.state != EffectState::Proposed
        || effect.version != commit.expected_effect_version
        || effect.capability_invocation_id != invocation.invocation_id
        || effect.task_id != invocation.task_id.clone().unwrap_or_default()
        || effect.attempt_id != invocation.attempt_id.clone().unwrap_or_default()
        || effect.request_digest != invocation.request_digest
        || effect.operation != invocation.operation
        || effect.execution_method.as_str() != invocation.execution_method
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_EFFECT_PROVENANCE_MISMATCH".to_owned(),
        ));
    }

    // Live owner/lease authority for the originating AgentSession.
    let live: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM live_agent_session_invocation_authority WHERE agent_session_id=?1)",
            params![invocation.agent_session_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !live {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_SESSION_NOT_LIVE".to_owned(),
        ));
    }

    // The grant that authorizes this exact operation and capability identity.
    let grant: Option<GrantRow> = transaction
        .query_row(
            "SELECT scope_kind,COALESCE(task_id,''),COALESCE(attempt_id,''),capability_ref_json,
                    allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,
                    expires_at,status
             FROM capability_grants WHERE capability_grant_id=?1",
            params![invocation.capability_grant_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        grant_scope_kind,
        grant_task_id,
        grant_attempt_id,
        grant_capability_ref,
        grant_operations,
        grant_resource_scope,
        grant_secret_refs,
        grant_issued_by,
        grant_expires_at,
        grant_status,
    )) = grant
    else {
        return Err(StoreError::NotFound);
    };
    if grant_status != "ACTIVE"
        || grant_scope_kind != invocation.scope_kind
        || grant_task_id != invocation.task_id.clone().unwrap_or_default()
        || grant_attempt_id != invocation.attempt_id.clone().unwrap_or_default()
        || grant_capability_ref
            != invocation_capability_ref_json(
                transaction,
                &commit.workspace_id,
                &commit.invocation_id,
            )?
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_GRANT_MISMATCH".to_owned(),
        ));
    }
    let operations: Vec<String> = serde_json::from_str(&grant_operations).map_err(|_| {
        StoreError::Integrity("CapabilityGrant operations JSON is corrupt".to_owned())
    })?;
    if !operations
        .iter()
        .any(|operation| operation == &invocation.operation)
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_OPERATION_NOT_GRANTED".to_owned(),
        ));
    }
    let capability_ref =
        invocation_capability_ref(transaction, &commit.workspace_id, &commit.invocation_id)?;
    validate_file_replacement_grant_scope(
        &commit.workspace_id,
        &invocation,
        &effect,
        &capability_ref,
        &grant_resource_scope,
        &grant_secret_refs,
        &grant_issued_by,
    )?;
    if grant_expires_at
        .as_deref()
        .is_some_and(|expires| !timestamp_is_future(expires))
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_GRANT_EXPIRED".to_owned(),
        ));
    }

    // The activation that makes the capability available on this Runtime.
    let activation: Option<(String, String, String, String, String, String)> = transaction
        .query_row(
            "SELECT a.scope_kind,COALESCE(a.task_id,''),COALESCE(a.attempt_id,''),
                    a.capability_ref_json,a.runtime_id,a.status
             FROM capability_activations a WHERE a.activation_id=?1",
            params![invocation.activation_id],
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
        .map_err(map_database_error)?;
    let Some((
        activation_scope_kind,
        activation_task_id,
        activation_attempt_id,
        activation_capability_ref,
        activation_runtime,
        activation_status,
    )) = activation
    else {
        return Err(StoreError::NotFound);
    };
    if activation_status != "ACTIVE"
        || activation_scope_kind != invocation.scope_kind
        || activation_task_id != invocation.task_id.clone().unwrap_or_default()
        || activation_attempt_id != invocation.attempt_id.clone().unwrap_or_default()
        || activation_capability_ref
            != invocation_capability_ref_json(
                transaction,
                &commit.workspace_id,
                &commit.invocation_id,
            )?
        || activation_runtime != commit.runtime_id
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_ACTIVATION_MISMATCH".to_owned(),
        ));
    }

    // The exact Trust decision must name this request, grant, activation, scope
    // and action binding.
    let decision = &commit.trust_decision;
    if decision.request_digest != invocation.request_digest
        || decision.capability_grant_id != invocation.capability_grant_id
        || decision.activation_id != invocation.activation_id
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_TRUST_DECISION_BINDING_MISMATCH".to_owned(),
        ));
    }
    let scope_digest = invocation_scope_digest(&commit.workspace_id, &invocation)?;
    if decision.scope_digest != scope_digest {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_TRUST_SCOPE_MISMATCH".to_owned(),
        ));
    }
    let target_digest = digest(&canonical_json(&effect.target)?);
    let action_digest = digest(&canonical_json(&json!({
        "capability_ref": invocation_capability_ref(transaction, &commit.workspace_id, &commit.invocation_id)?,
        "operation": invocation.operation,
        "target_digest": target_digest,
        "execution_method": invocation.execution_method,
        "effect_id": effect.effect_id,
    }))?);
    if decision.action_digest != action_digest {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_TRUST_ACTION_MISMATCH".to_owned(),
        ));
    }

    // The exact Approval that authorizes this Effect, and its single use.
    let approval = load_approval(transaction, &commit.workspace_id, &commit.approval_id)?;
    if approval.status != "APPROVED"
        || approval.task_id != effect.task_id
        || approval.requested_by_attempt.as_deref() != Some(effect.attempt_id.as_str())
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_APPROVAL_NOT_APPROVED".to_owned(),
        ));
    }
    if approval
        .expires_at
        .as_deref()
        .is_some_and(|expires| !timestamp_is_future(expires))
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_APPROVAL_EXPIRED".to_owned(),
        ));
    }
    let expected_target = json!({
        "capability_ref": invocation_capability_ref(transaction, &commit.workspace_id, &commit.invocation_id)?,
        "target_digest": target_digest,
        "execution_method": invocation.execution_method,
        "effect_id": effect.effect_id,
    });
    if approval.kind != invocation.operation
        || approval.scope_digest != scope_digest
        || approval.target_ref != expected_target
    {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_APPROVAL_BINDING_MISMATCH".to_owned(),
        ));
    }
    let expected_action_digest = digest(&canonical_json(&json!({
        "task_id": approval.task_id,
        "attempt_id": approval.requested_by_attempt,
        "action": approval.kind,
        "target": approval.target_ref,
        "scope_digest": approval.scope_digest,
    }))?);
    if approval.action_digest != expected_action_digest {
        return Err(StoreError::Invalid(
            "CAPABILITY_DISPATCH_APPROVAL_ACTION_DIGEST_MISMATCH".to_owned(),
        ));
    }
    let consumed: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM approval_uses WHERE approval_id=?1)",
            params![commit.approval_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if consumed {
        return Err(StoreError::Invalid("APPROVAL_ALREADY_CONSUMED".to_owned()));
    }

    let mut next_invocation = invocation.clone();
    next_invocation.status = InvocationStatus::Dispatched;
    next_invocation.effect_id = Some(effect.effect_id.clone());
    next_invocation.updated_at = commit.events.invocation.recorded_at.clone();
    next_invocation.version = invocation
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("CapabilityInvocation version overflow".to_owned()))?;
    let mut next_effect = effect.clone();
    next_effect.state = EffectState::Started;
    next_effect.dispatch_ordinal = effect
        .dispatch_ordinal
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Effect dispatch ordinal overflow".to_owned()))?;
    next_effect.updated_at = commit.events.effect.recorded_at.clone();
    next_effect.version = effect
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Effect version overflow".to_owned()))?;

    Ok(AdmissionState {
        invocation,
        effect,
        next_invocation,
        next_effect,
        approval_action_digest: approval.action_digest,
        approval_scope_digest: approval.scope_digest,
    })
}

