/// Revalidate the exact, Trust-issued file-write scope at the last durable
/// boundary before the filesystem call. A Trust decision and Approval bind the
/// proposed Effect, but neither can widen the immutable Attempt grant.
fn validate_file_replacement_grant_scope(
    workspace_id: &str,
    invocation: &CapabilityInvocationRecord,
    effect: &EffectRecord,
    capability_ref: &serde_json::Value,
    grant_resource_scope_json: &str,
    grant_secret_refs_json: &str,
    grant_issued_by_json: &str,
) -> Result<(), StoreError> {
    let expected_capability_ref = serde_json::json!({
        "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
        "identity_kind": "CORE_BUILTIN",
        "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
        "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
        "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
    });
    let is_file_target = effect
        .target
        .get("kind")
        .and_then(serde_json::Value::as_str)
        == Some("FILE_REPLACEMENT");
    let is_file_operation = invocation.operation == storage_core::CORE_FILE_REPLACE_CAPABILITY_ID;
    let is_file_capability = capability_ref == &expected_capability_ref;
    if !(is_file_target || is_file_operation || is_file_capability) {
        return Ok(());
    }

    let invalid_scope =
        || StoreError::Invalid("CAPABILITY_DISPATCH_FILE_REPLACEMENT_SCOPE_MISMATCH".to_owned());
    if !is_file_target
        || !is_file_operation
        || !is_file_capability
        || effect.execution_method != ExecutionMethod::DeterministicLocal
    {
        return Err(invalid_scope());
    }

    let target = effect.target.as_object().ok_or_else(invalid_scope)?;
    let content = target.get("content").ok_or_else(invalid_scope)?;
    if content
        .get("workspace_id")
        .and_then(serde_json::Value::as_str)
        != Some(workspace_id)
    {
        return Err(invalid_scope());
    }

    let resource_scope: serde_json::Value = serde_json::from_str(grant_resource_scope_json)
        .map_err(|_| {
            StoreError::Integrity("CapabilityGrant resource scope JSON is corrupt".to_owned())
        })?;
    let scope = resource_scope.as_object().ok_or_else(invalid_scope)?;
    let operation_ids = serde_json::json!([storage_core::CORE_FILE_REPLACE_CAPABILITY_ID]);
    let resource_refs = serde_json::json!([content]);
    if scope.len() != 3
        || !scope
            .keys()
            .all(|key| ["resource_refs", "operation_ids", "constraints"].contains(&key.as_str()))
        || scope.get("resource_refs") != Some(&resource_refs)
        || scope.get("operation_ids") != Some(&operation_ids)
    {
        return Err(invalid_scope());
    }

    let constraints = scope
        .get("constraints")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(invalid_scope)?;
    const CONSTRAINT_KEYS: [&str; 7] = [
        "workspace_root_id",
        "target_relative_path",
        "base_revision_digest",
        "max_bytes",
        "candidate_content_digest",
        "candidate_size_bytes",
        "plan_action_digest",
    ];
    let max_bytes = constraints
        .get("max_bytes")
        .and_then(serde_json::Value::as_u64);
    let candidate_size = constraints
        .get("candidate_size_bytes")
        .and_then(serde_json::Value::as_u64);
    let content_bytes = target
        .get("content_bytes")
        .and_then(serde_json::Value::as_u64);
    if constraints.len() != CONSTRAINT_KEYS.len()
        || !constraints
            .keys()
            .all(|key| CONSTRAINT_KEYS.contains(&key.as_str()))
        || constraints.get("workspace_root_id") != target.get("workspace_root_id")
        || constraints.get("target_relative_path") != target.get("target_relative_path")
        || constraints.get("base_revision_digest") != target.get("base_revision_digest")
        || constraints.get("candidate_content_digest") != target.get("content_digest")
        || constraints.get("plan_action_digest") != target.get("plan_action_digest")
        || max_bytes.is_none_or(|value| value == 0 || value > 1_048_576)
        || candidate_size != content_bytes
        || content_bytes
            .zip(max_bytes)
            .is_none_or(|(size, bound)| size > bound)
    {
        return Err(invalid_scope());
    }

    let secret_refs: serde_json::Value =
        serde_json::from_str(grant_secret_refs_json).map_err(|_| {
            StoreError::Integrity("CapabilityGrant secret refs JSON is corrupt".to_owned())
        })?;
    let issued_by: serde_json::Value = serde_json::from_str(grant_issued_by_json)
        .map_err(|_| StoreError::Integrity("CapabilityGrant issuer JSON is corrupt".to_owned()))?;
    if secret_refs != serde_json::json!([])
        || issued_by
            != serde_json::json!({
                "kind": "CORE_TRUST",
                "policy_id": "litecowork.standard",
                "policy_revision": 1,
            })
    {
        return Err(invalid_scope());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn admit_transaction(
    connection: &mut Connection,
    commit: AdmitCapabilityDispatchCommit,
    principal: String,
    fingerprint: String,
    admission: AdmissionState,
    invocation_state: AggregateStateRef,
    effect_state: AggregateStateRef,
    approval_use_state: AggregateStateRef,
) -> Result<CommittedCapabilityDispatch, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_runtime(
        &transaction,
        &commit.workspace_id,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
    )?;
    if let Some(prior) = load_replay(&transaction, &principal, &commit.request_id, &fingerprint)? {
        transaction.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    // Re-run every admission check against the current rows inside the write
    // transaction. A concurrent revocation, expiry or replacement fails here
    // before any row is written.
    verify_admission(&transaction, &commit)?;

    // The ApprovalUse is recorded before the Invocation advances to DISPATCHED so the
    // database guard that refuses a dispatch without a consumed approval for the exact
    // Effect observes it inside this transaction.
    transaction
        .execute(
            "INSERT INTO approval_uses(approval_use_id,approval_id,effect_id,capability_grant_id,request_digest,consumed_at)
             VALUES(?1,?2,?3,NULL,?4,?5)",
            params![
                commit.approval_use_id,
                commit.approval_id,
                admission.next_effect.effect_id,
                admission.next_invocation.request_digest,
                commit.events.approval_use.recorded_at,
            ],
        )
        .map_err(map_database_error)?;

    let changed = transaction
        .execute(
            "UPDATE capability_invocations SET status='DISPATCHED',effect_id=?1,updated_at=?2,version=?3
             WHERE workspace_id=?4 AND invocation_id=?5 AND status='CREATED' AND version=?6 AND effect_id IS NULL",
            params![
                admission.next_effect.effect_id,
                admission.next_invocation.updated_at,
                to_sql_i64(admission.next_invocation.version, "CapabilityInvocation version")?,
                commit.workspace_id,
                admission.next_invocation.invocation_id,
                to_sql_i64(admission.invocation.version, "CapabilityInvocation version")?,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(admission.invocation.version),
            actual: None,
        });
    }
    let started = transaction
        .execute(
            "UPDATE effects SET state='STARTED',dispatch_ordinal=?1,updated_at=?2,version=?3
             WHERE task_id=?4 AND effect_id=?5 AND state='PROPOSED' AND version=?6",
            params![
                to_sql_i64(
                    u64::from(admission.next_effect.dispatch_ordinal),
                    "Effect dispatch ordinal",
                )?,
                admission.next_effect.updated_at,
                to_sql_i64(admission.next_effect.version, "Effect version")?,
                admission.next_effect.task_id,
                admission.next_effect.effect_id,
                to_sql_i64(admission.effect.version, "Effect version")?,
            ],
        )
        .map_err(map_database_error)?;
    if started != 1 {
        return Err(StoreError::Conflict {
            expected: Some(admission.effect.version),
            actual: None,
        });
    }

    let invocation_event = invocation_dispatch_event(&commit.events.invocation, &admission)?;
    let effect_event =
        effect_started_event(&commit.events.effect, &commit.workspace_id, &admission)?;
    let approval_event = approval_use_event(&commit.events.approval_use, &commit, &admission)?;
    let invocation_event = insert_domain_event(&transaction, &invocation_event, &invocation_state)?;
    let effect_event = insert_domain_event(&transaction, &effect_event, &effect_state)?;
    let approval_event = insert_domain_event(&transaction, &approval_event, &approval_use_state)?;

    transaction
        .execute(
            "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at)
             VALUES(?1,'capability_invocation',?2,?3,1,?4,?5,?6)",
            params![
                commit.workspace_id,
                admission.next_invocation.invocation_id,
                to_sql_i64(admission.next_invocation.version, "CapabilityInvocation version")?,
                invocation_state.blob.digest,
                encode(&invocation_state.blob)?,
                commit.events.invocation.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction
        .execute(
            "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at)
             VALUES(?1,'effect',?2,?3,1,?4,?5,?6)",
            params![
                commit.workspace_id,
                admission.next_effect.effect_id,
                to_sql_i64(admission.next_effect.version, "Effect version")?,
                effect_state.blob.digest,
                encode(&effect_state.blob)?,
                commit.events.effect.recorded_at,
            ],
        )
        .map_err(map_database_error)?;

    let principal_json = json!({
        "principal_id": commit.runtime_id,
        "kind": "RUNTIME",
    });
    let audit_digest = digest(&canonical_json(&json!({
        "invocation_id": admission.next_invocation.invocation_id,
        "effect_id": admission.next_effect.effect_id,
        "approval_id": commit.approval_id,
        "action_digest": admission.approval_action_digest,
        "scope_digest": admission.approval_scope_digest,
    }))?);
    transaction
        .execute(
            "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest)
             VALUES(?1,?2,?3,'CAPABILITY_DISPATCH_ADMITTED',?4,?5,?6,?7,?8,?9)",
            params![
                format!("{}:audit", commit.events.effect.event_id),
                commit.workspace_id,
                encode(&principal_json)?,
                encode(&json!({
                    "invocation_id": admission.next_invocation.invocation_id,
                    "effect_id": admission.next_effect.effect_id,
                }))?,
                commit.trust_decision.decision,
                commit.trust_decision.reason_code,
                commit.events.effect.correlation_id,
                commit.events.effect.recorded_at,
                audit_digest,
            ],
        )
        .map_err(map_database_error)?;

    let committed = CommittedCapabilityDispatch {
        invocation_id: admission.next_invocation.invocation_id.clone(),
        invocation_version: admission.next_invocation.version,
        effect_id: admission.next_effect.effect_id.clone(),
        effect_version: admission.next_effect.version,
        effect_state: admission.next_effect.state.as_str().to_owned(),
        dispatch_ordinal: admission.next_effect.dispatch_ordinal,
        approval_use_id: commit.approval_use_id.clone(),
        approval_id: commit.approval_id.clone(),
        events: vec![invocation_event, effect_event, approval_event],
        replayed: false,
    };
    let response = encode(&committed)?;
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
                commit.events.effect.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(committed)
}

/// The immutable single-use ApprovalUse record committed with the admission.
fn approval_use_record(
    commit: &AdmitCapabilityDispatchCommit,
    admission: &AdmissionState,
) -> Value {
    json!({
        "approval_use_id": commit.approval_use_id,
        "approval_id": commit.approval_id,
        "effect_id": admission.next_effect.effect_id,
        "capability_grant_id": Value::Null,
        "request_digest": admission.next_invocation.request_digest,
        "consumed_at": commit.events.approval_use.recorded_at,
    })
}

fn invocation_dispatch_event(
    context: &storage_core::CapabilityInvocationEventContext,
    admission: &AdmissionState,
) -> Result<EventDraft, StoreError> {
    Ok(EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: admission.next_invocation.workspace_id.clone(),
        entity_type: "CapabilityInvocation".to_owned(),
        entity_id: admission.next_invocation.invocation_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: admission.next_invocation.version,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: "capability.invocation.status.changed.v1".to_owned(),
        payload: json!({
            "invocation_id": admission.next_invocation.invocation_id,
            "from": admission.invocation.status.as_str(),
            "to": admission.next_invocation.status.as_str(),
            "result_refs": admission.next_invocation.result_refs,
            "effect_id": admission.next_effect.effect_id,
            "aggregate_version": admission.next_invocation.version,
        }),
        recorded_at: context.recorded_at.clone(),
    })
}

fn effect_started_event(
    context: &EffectEvidenceEventContext,
    workspace_id: &str,
    admission: &AdmissionState,
) -> Result<EventDraft, StoreError> {
    let target_digest = digest(&canonical_json(&admission.next_effect.target)?);
    Ok(EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: workspace_id.to_owned(),
        entity_type: "effect".to_owned(),
        entity_id: admission.next_effect.effect_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: admission.next_effect.version,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: "effect.started.v1".to_owned(),
        payload: json!({
            "effect_id": admission.next_effect.effect_id,
            "task_id": admission.next_effect.task_id,
            "attempt_id": admission.next_effect.attempt_id,
            "from": admission.effect.state.as_str(),
            "to": admission.next_effect.state.as_str(),
            "operation": admission.next_effect.operation,
            "target_digest": target_digest,
            "dispatch_ordinal": admission.next_effect.dispatch_ordinal,
        }),
        recorded_at: context.recorded_at.clone(),
    })
}

fn approval_use_event(
    context: &EffectEvidenceEventContext,
    commit: &AdmitCapabilityDispatchCommit,
    admission: &AdmissionState,
) -> Result<EventDraft, StoreError> {
    Ok(EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: commit.workspace_id.clone(),
        entity_type: "approval_use".to_owned(),
        entity_id: commit.approval_use_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: 1,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: "approval.use.consumed.v1".to_owned(),
        payload: json!({
            "approval_use_id": commit.approval_use_id,
            "approval_id": commit.approval_id,
            "effect_id": admission.next_effect.effect_id,
            "request_digest": admission.next_invocation.request_digest,
            "consumed_at": context.recorded_at,
        }),
        recorded_at: context.recorded_at.clone(),
    })
}

/// The Workspace-scoped digest of the Invocation scope, matching the canonical
/// Trust scope binding used when the Approval was requested.
fn invocation_scope_digest(
    workspace_id: &str,
    invocation: &CapabilityInvocationRecord,
) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id": workspace_id,
        "scope": invocation_scope_value(invocation),
    }))?))
}

fn invocation_scope_value(invocation: &CapabilityInvocationRecord) -> Value {
    match invocation.scope_kind.as_str() {
        "CONVERSATION" => {
            json!({"kind": "CONVERSATION", "conversation_id": invocation.conversation_id})
        }
        "TASK_PLANNING" => json!({"kind": "TASK_PLANNING", "task_id": invocation.task_id}),
        _ => json!({
            "kind": "ATTEMPT_EXECUTION",
            "task_id": invocation.task_id,
            "attempt_id": invocation.attempt_id,
        }),
    }
}

fn invocation_capability_ref(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    invocation_id: &str,
) -> Result<Value, StoreError> {
    let raw: String = transaction
        .query_row(
            "SELECT capability_ref_json FROM capability_invocations WHERE workspace_id=?1 AND invocation_id=?2",
            params![workspace_id, invocation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    serde_json::from_str(&raw).map_err(|_| {
        StoreError::Integrity("CapabilityInvocation CapabilityRef JSON is corrupt".to_owned())
    })
}

fn invocation_capability_ref_json(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    invocation_id: &str,
) -> Result<String, StoreError> {
    transaction
        .query_row(
            "SELECT capability_ref_json FROM capability_invocations WHERE workspace_id=?1 AND invocation_id=?2",
            params![workspace_id, invocation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)
}

/// The `capability_invocations` columns read by `load_invocation`.
type InvocationRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    i64,
);

fn load_invocation(
    connection: &Connection,
    workspace: &str,
    invocation_id: &str,
) -> Result<CapabilityInvocationRecord, StoreError> {
    let raw: Option<InvocationRow> = connection
        .query_row(
            "SELECT invocation_id,workspace_id,scope_kind,conversation_id,task_id,attempt_id,
             agent_session_id,capability_grant_id,activation_id,capability_ref_json,operation,
             request_digest,execution_method,idempotency_key,status,
             provider_task_status,provider_task_created_at,provider_task_expires_at,
             provider_task_ttl_ms,provider_poll_after_ms,provider_updated_at,
             partial_result_refs_json,result_refs_json,effect_id,failure_json,created_at,
             updated_at,completed_at,version
             FROM capability_invocations WHERE workspace_id=?1 AND invocation_id=?2",
            params![workspace, invocation_id],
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
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                    row.get(14)?,
                    row.get(15)?,
                    row.get(16)?,
                    row.get(17)?,
                    row.get(18)?,
                    row.get(19)?,
                    row.get(20)?,
                    row.get(21)?,
                    row.get(22)?,
                    row.get(23)?,
                    row.get(24)?,
                    row.get(25)?,
                    row.get(26)?,
                    row.get(27)?,
                    row.get(28)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(raw) = raw else {
        return Err(StoreError::NotFound);
    };
    let parse_json = |value: String, field: &str| {
        serde_json::from_str(&value).map_err(|_| {
            StoreError::Integrity(format!("CapabilityInvocation {field} JSON is corrupt"))
        })
    };
    let record = CapabilityInvocationRecord {
        invocation_id: raw.0,
        workspace_id: raw.1,
        scope_kind: raw.2,
        conversation_id: raw.3,
        task_id: raw.4,
        attempt_id: raw.5,
        agent_session_id: raw.6,
        capability_grant_id: raw.7,
        activation_id: raw.8,
        capability_ref: parse_json(raw.9, "CapabilityRef")?,
        operation: raw.10,
        request_digest: raw.11,
        execution_method: raw.12,
        action_batch_id: None,
        action_batch_ordinal: None,
        action_batch_operation_count: None,
        action_batch_digest: None,
        idempotency_key: raw.13,
        status: InvocationStatus::parse(&raw.14).map_err(|error| {
            StoreError::Invalid(format!("CapabilityInvocation status is invalid: {error:?}"))
        })?,
        provider_task_status: raw.15,
        provider_task_created_at: raw.16,
        provider_task_expires_at: raw.17,
        provider_task_ttl_ms: raw
            .18
            .map(|value| {
                u64::try_from(value)
                    .map_err(|_| StoreError::Integrity("Invocation TTL is out of range".to_owned()))
            })
            .transpose()?,
        provider_poll_after_ms: raw
            .19
            .map(|value| {
                u64::try_from(value).map_err(|_| {
                    StoreError::Integrity("Invocation poll delay is out of range".to_owned())
                })
            })
            .transpose()?,
        provider_updated_at: raw.20,
        partial_result_refs: parse_json(raw.21, "partial-result refs")?,
        result_refs: parse_json(raw.22, "result refs")?,
        effect_id: raw.23,
        failure: raw
            .24
            .map(|value| parse_json(value, "failure"))
            .transpose()?,
        created_at: raw.25,
        updated_at: raw.26,
        completed_at: raw.27,
        version: u64::try_from(raw.28)
            .map_err(|_| StoreError::Integrity("Invocation version is out of range".to_owned()))?,
    };
    Ok(record)
}

/// The `effects` columns read by `load_effect`.
type EffectRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    i64,
    i64,
);

fn load_effect(
    connection: &Connection,
    workspace_id: &str,
    effect_id: &str,
) -> Result<EffectRecord, StoreError> {
    let raw: Option<EffectRow> = connection
        .query_row(
            "SELECT effect_id,task_id,attempt_id,capability_ref_json,operation,target_json,
             idempotency_key,state,request_digest,capability_invocation_id,execution_method,
             result_ref_json,observed_state_json,verification_ref,created_at,updated_at,
             dispatch_ordinal,version
             FROM effects WHERE effect_id=?1 AND task_id IN (SELECT task_id FROM tasks WHERE workspace_id=?2)",
            params![effect_id, workspace_id],
            |row| {
                Ok((
                    row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?,
                    row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?,
                    row.get(12)?, row.get(13)?, row.get(14)?, row.get(15)?, row.get(16)?, row.get(17)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(raw) = raw else {
        return Err(StoreError::NotFound);
    };
    let parse_json = |value: String, field: &str| {
        serde_json::from_str(&value)
            .map_err(|_| StoreError::Integrity(format!("Effect {field} JSON is corrupt")))
    };
    let record = EffectRecord {
        effect_id: raw.0,
        task_id: raw.1,
        attempt_id: raw.2,
        capability_ref: raw
            .3
            .map(|value| parse_json(value, "CapabilityRef"))
            .transpose()?,
        operation: raw.4,
        target: parse_json(raw.5, "target")?,
        idempotency_key: raw.6,
        state: match raw.7.as_str() {
            "PROPOSED" => EffectState::Proposed,
            "STARTED" => EffectState::Started,
            "ACKNOWLEDGED" => EffectState::Acknowledged,
            "RECONCILING" => EffectState::Reconciling,
            "OBSERVED" => EffectState::Observed,
            "VERIFIED" => EffectState::Verified,
            "FAILED" => EffectState::Failed,
            "AMBIGUOUS" => EffectState::Ambiguous,
            _ => return Err(StoreError::Integrity("Effect state is invalid".to_owned())),
        },
        request_digest: raw.8,
        capability_invocation_id: raw.9,
        execution_method: match raw.10.as_str() {
            "STRUCTURED_API" => ExecutionMethod::StructuredApi,
            "STRUCTURED_BROWSER" => ExecutionMethod::StructuredBrowser,
            "ACCESSIBILITY_BROWSER" => ExecutionMethod::AccessibilityBrowser,
            "SCREEN_COMPUTER_USE" => ExecutionMethod::ScreenComputerUse,
            "DETERMINISTIC_LOCAL" => ExecutionMethod::DeterministicLocal,
            "NATIVE_AGENT_TOOL" => ExecutionMethod::NativeAgentTool,
            "UNKNOWN" => ExecutionMethod::Unknown,
            _ => {
                return Err(StoreError::Integrity(
                    "Effect execution method is invalid".to_owned(),
                ));
            }
        },
        dispatch_ordinal: u32::try_from(raw.16).map_err(|_| {
            StoreError::Integrity("Effect dispatch ordinal is out of range".to_owned())
        })?,
        result_ref: raw
            .11
            .map(|value| parse_json(value, "result ref"))
            .transpose()?,
        observed_state: raw
            .12
            .map(|value| parse_json(value, "observed state"))
            .transpose()?,
        verification_ref: raw.13,
        created_at: raw.14,
        updated_at: raw.15,
        version: u64::try_from(raw.17)
            .map_err(|_| StoreError::Integrity("Effect version is out of range".to_owned()))?,
    };
    record.validate().map_err(|error| {
        StoreError::Invalid(format!("invalid Effect record at dispatch: {error}"))
    })?;
    Ok(record)
}

struct StoredApproval {
    task_id: String,
    requested_by_attempt: Option<String>,
    kind: String,
    target_ref: Value,
    scope_digest: String,
    action_digest: String,
    status: String,
    expires_at: Option<String>,
}

/// The `approvals` columns read by `load_approval`.
type ApprovalRow = (
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
);

fn load_approval(
    connection: &Connection,
    workspace_id: &str,
    approval_id: &str,
) -> Result<StoredApproval, StoreError> {
    let raw: Option<ApprovalRow> = connection
        .query_row(
            "SELECT a.approval_id,a.task_id,a.requested_by_attempt,a.kind,a.target_ref_json,
                    a.scope_digest,a.action_digest,a.status,a.expires_at
             FROM approvals a JOIN tasks t ON t.task_id=a.task_id
             WHERE a.approval_id=?1 AND t.workspace_id=?2",
            params![approval_id, workspace_id],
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
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(raw) = raw else {
        return Err(StoreError::NotFound);
    };
    let target_ref = serde_json::from_str(&raw.4).map_err(|_| {
        StoreError::Integrity("Approval target reference JSON is corrupt".to_owned())
    })?;
    Ok(StoredApproval {
        task_id: raw.1,
        requested_by_attempt: raw.2,
        kind: raw.3,
        target_ref,
        scope_digest: raw.5,
        action_digest: raw.6,
        status: raw.7,
        expires_at: raw.8,
    })
}

fn put_aggregate_state<T: Serialize>(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    record: &T,
    content_type: &str,
    revision: u64,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(record)?;
    let blob = store.inner.blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        content_type,
    )?;
    if blob.digest != digest(&bytes) || blob.size_bytes != bytes.len() as u64 {
        return Err(StoreError::Integrity(
            "Capability dispatch aggregate-state blob failed verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: revision,
        record_schema_version: 1,
    })
}

fn runtime_principal(runtime: &str, incarnation: &str) -> String {
    format!("runtime:{runtime}:{incarnation}")
}

fn encode<T: Serialize>(value: &T) -> Result<String, StoreError> {
    let bytes = canonical_json(value)?;
    String::from_utf8(bytes).map_err(|error| StoreError::Invalid(error.to_string()))
}

fn authorize_runtime(
    connection: &Connection,
    workspace: &str,
    runtime: &str,
    incarnation: &str,
) -> Result<(), StoreError> {
    let authorized: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces w JOIN runtimes r ON r.runtime_id=?2
               JOIN runtime_incarnations i ON i.runtime_id=r.runtime_id AND i.runtime_incarnation_id=?3
                 AND i.recovery_state IN ('READY','DEGRADED')
               JOIN runtime_workspace_bindings b ON b.runtime_id=r.runtime_id AND b.workspace_id=w.workspace_id
                 AND b.status='ACTIVE' AND b.revoked_at IS NULL
               WHERE w.workspace_id=?1 AND w.status='ACTIVE' AND r.current_incarnation_id=i.runtime_incarnation_id
                 AND r.availability IN ('ONLINE','DEGRADED')
                 AND EXISTS(SELECT 1 FROM json_each(b.roles_json) role WHERE role.value='EXECUTOR'))",
            params![workspace, runtime, incarnation],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if authorized {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            "Runtime incarnation is not authorized to dispatch CapabilityInvocations in this Workspace"
                .to_owned(),
        ))
    }
}

fn load_replay(
    transaction: &Transaction<'_>,
    principal: &str,
    request_id: &str,
    fingerprint: &str,
) -> Result<Option<CommittedCapabilityDispatch>, StoreError> {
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
                let mut committed: CommittedCapabilityDispatch = serde_json::from_str(&value)
                    .map_err(|_| {
                        StoreError::Integrity("Capability dispatch receipt is corrupt".to_owned())
                    })?;
                committed.replayed = true;
                Ok(committed)
            })
            .transpose(),
        Some(_) => Err(StoreError::IdempotencyConflict),
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Compare an RFC3339 timestamp against the store clock. An unparsable
/// timestamp is treated as not in the future and therefore fails closed.
fn timestamp_is_future(value: &str) -> bool {
    let Ok(parsed) =
        time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
    else {
        return false;
    };
    parsed > time::OffsetDateTime::now_utc()
}

include!("../capability_dispatch_tests.rs");
