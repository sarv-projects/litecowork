fn validate_observation_evidence(
    connection: &Connection,
    workspace: &str,
    effect: &EffectRecord,
    evidence_id: &str,
) -> Result<(), StoreError> {
    let valid: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM evidence e JOIN tasks t ON t.task_id=e.task_id WHERE t.workspace_id=?1 AND e.task_id=?2 AND e.evidence_id=?3 AND e.level IN ('OBSERVED','VERIFIED') AND e.subject_ref=?4)", params![workspace, effect.task_id, evidence_id, format!("effect:{}", effect.effect_id)], |row| row.get(0)).map_err(map_database_error)?;
    if valid {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            "OBSERVED Effect requires same-Task OBSERVED/VERIFIED Evidence about this exact Effect"
                .to_owned(),
        ))
    }
}

fn validate_verification_evidence(
    connection: &Connection,
    workspace: &str,
    effect: &EffectRecord,
    evidence_id: &str,
) -> Result<(), StoreError> {
    let valid: bool = connection.query_row(
        "SELECT EXISTS(
            SELECT 1
            FROM evidence e
            JOIN tasks t ON t.task_id=e.task_id
            WHERE t.workspace_id=?1
              AND e.task_id=?2
              AND e.evidence_id=?3
              AND e.level='VERIFIED'
              AND e.subject_ref=?4
              AND json_extract(e.producer_json,'$.service_id') IS NOT NULL
              AND EXISTS(
                SELECT 1
                FROM verification_runs v
                WHERE v.task_id=e.task_id
                  AND v.status='PASSED'
                  AND v.task_spec_revision=t.current_spec_revision
                  AND v.verifier_kind=json_extract(e.producer_json,'$.service_id')
                  AND e.verification_run_id=v.verification_run_id
                  AND EXISTS(
                    SELECT 1
                    FROM json_each(v.evidence_refs_json) ref
                    WHERE ref.value=e.evidence_id
                  )
                  AND NOT EXISTS(
                    SELECT 1
                    FROM json_each(v.subject_refs_json) pinned_subject
                    LEFT JOIN resources subject_resource
                      ON subject_resource.workspace_id=?1
                     AND subject_resource.resource_id=json_extract(pinned_subject.value,'$.resource_id')
                    WHERE json_extract(pinned_subject.value,'$.workspace_id') IS NOT ?1
                       OR subject_resource.current_revision_id IS NULL
                       OR subject_resource.current_revision_id IS NOT json_extract(pinned_subject.value,'$.revision_id')
                       OR NOT EXISTS(
                         SELECT 1
                         FROM resource_revisions subject_revision
                         WHERE subject_revision.resource_id=subject_resource.resource_id
                           AND subject_revision.resource_revision_id=json_extract(pinned_subject.value,'$.revision_id')
                       )
                       OR EXISTS(
                         SELECT 1
                         FROM resource_revisions other_subject_head
                         WHERE other_subject_head.resource_id=subject_resource.resource_id
                           AND NOT EXISTS(
                             SELECT 1 FROM resource_revision_parents child
                             WHERE child.resource_id=other_subject_head.resource_id
                               AND child.parent_revision_id=other_subject_head.resource_revision_id
                           )
                           AND other_subject_head.resource_revision_id<>json_extract(pinned_subject.value,'$.revision_id')
                       )
                  )
                  AND NOT EXISTS(
                    SELECT 1
                    FROM json_each(v.inputs_json) pinned_input
                    LEFT JOIN resources resource
                      ON resource.workspace_id=?1
                     AND resource.resource_id=json_extract(pinned_input.value,'$.resource_ref.resource_id')
                    WHERE json_extract(pinned_input.value,'$.resource_ref.workspace_id') IS NOT ?1
                       OR resource.current_revision_id IS NULL
                       OR resource.current_revision_id IS NOT json_extract(pinned_input.value,'$.resource_ref.revision_id')
                       OR NOT EXISTS(
                         SELECT 1
                         FROM resource_revisions pinned_revision
                         WHERE pinned_revision.resource_id=resource.resource_id
                           AND pinned_revision.resource_revision_id=json_extract(pinned_input.value,'$.resource_ref.revision_id')
                       )
                       OR NOT EXISTS(
                         SELECT 1
                         FROM resource_revisions head
                         WHERE head.resource_id=resource.resource_id
                           AND NOT EXISTS(
                             SELECT 1 FROM resource_revision_parents child
                             WHERE child.resource_id=head.resource_id
                               AND child.parent_revision_id=head.resource_revision_id
                           )
                           AND head.resource_revision_id=json_extract(pinned_input.value,'$.resource_ref.revision_id')
                       )
                       OR EXISTS(
                         SELECT 1
                         FROM resource_revisions other_head
                         WHERE other_head.resource_id=resource.resource_id
                           AND NOT EXISTS(
                             SELECT 1 FROM resource_revision_parents child
                             WHERE child.resource_id=other_head.resource_id
                               AND child.parent_revision_id=other_head.resource_revision_id
                           )
                           AND other_head.resource_revision_id<>json_extract(pinned_input.value,'$.resource_ref.revision_id')
                       )
                  )
              )
        )",
        params![
            workspace,
            effect.task_id,
            evidence_id,
            format!("effect:{}", effect.effect_id)
        ],
        |row| row.get(0),
    )
    .map_err(map_database_error)?;
    if valid {
        Ok(())
    } else {
        Err(StoreError::Invalid("Effect verification requires exact subject-bound VERIFIED Evidence referenced by a passing VerificationRun".to_owned()))
    }
}

fn effect_event_payload(
    effect: &EffectRecord,
    from: Option<EffectState>,
    to: EffectState,
    metadata: Option<&EffectTransitionMetadata>,
) -> Value {
    let target_digest = canonical_json(&effect.target)
        .map(|bytes| digest(&bytes))
        .unwrap_or_else(|_| "sha256:invalid".to_owned());
    let mut payload = json!({"effect_id":effect.effect_id,"task_id":effect.task_id,"attempt_id":effect.attempt_id,"to":to.as_str(),"operation":effect.operation,"target_digest":target_digest,"dispatch_ordinal":effect.dispatch_ordinal});
    if let Some(from) = from {
        payload["from"] = Value::String(from.as_str().to_owned());
    }
    if to == EffectState::Proposed {
        payload["capability_invocation_id"] =
            Value::String(effect.capability_invocation_id.clone());
        payload["execution_method"] = Value::String(effect.execution_method.as_str().to_owned());
    }
    if let Some(metadata) = metadata {
        if let Some(evidence_id) = &metadata.observation_evidence_ref {
            payload["observation_evidence_id"] = Value::String(evidence_id.clone());
        }
        if let Some(code) = &metadata.failure_code {
            payload["failure_code"] = Value::String(code.clone());
        }
        if let Some(retryable) = metadata.failure_retryable {
            payload["failure_retryable"] = Value::Bool(retryable);
        }
        if let Some(digest) = &metadata.failure_digest {
            payload["failure_digest"] = Value::String(digest.clone());
        }
        if let Some(digest) = &metadata.ambiguity_reason_digest {
            payload["ambiguity_reason_digest"] = Value::String(digest.clone());
        }
        if let Some(retry) = &metadata.retry_authorization {
            payload["retry_evidence_id"] = Value::String(retry.evidence_id.clone());
            payload["retry_basis"] = Value::String(
                match retry.basis {
                    EffectRetryBasis::ConfirmedNotOccurred => "CONFIRMED_NOT_OCCURRED",
                    EffectRetryBasis::SameKeyIdempotent => "SAME_KEY_IDEMPOTENT",
                }
                .to_owned(),
            );
        }
    }
    payload
}

fn transition_event(from: &EffectState, to: &EffectState) -> Result<&'static str, StoreError> {
    Ok(match (from, to) {
        (EffectState::Proposed, EffectState::Started) => "effect.started.v1",
        (EffectState::Reconciling, EffectState::Started) => "effect.retry.authorized.v1",
        (EffectState::Proposed, EffectState::Failed)
        | (EffectState::Started, EffectState::Failed)
        | (EffectState::Acknowledged, EffectState::Failed)
        | (EffectState::Reconciling, EffectState::Failed) => "effect.failed.v1",
        (EffectState::Started, EffectState::Acknowledged) => "effect.acknowledged.v1",
        (EffectState::Acknowledged, EffectState::Observed)
        | (EffectState::Reconciling, EffectState::Observed) => "effect.observed.v1",
        (EffectState::Observed, EffectState::Verified) => "effect.verified.v1",
        (EffectState::Started, EffectState::Ambiguous)
        | (EffectState::Acknowledged, EffectState::Ambiguous)
        | (EffectState::Observed, EffectState::Ambiguous)
        | (EffectState::Reconciling, EffectState::Ambiguous) => "effect.ambiguous.v1",
        (EffectState::Ambiguous, EffectState::Reconciling) => "effect.reconciliation.started.v1",
        _ => {
            return Err(StoreError::Invalid(
                "Effect transition has no canonical event type".to_owned(),
            ));
        }
    })
}

// Event identity, aggregate revision, and the event payload are distinct durable fields.
#[allow(clippy::too_many_arguments)]
fn write_event(
    tx: &Transaction<'_>,
    workspace: &str,
    entity: &str,
    entity_type: &str,
    revision: u64,
    context: &EffectEvidenceEventContext,
    event_type: &str,
    payload: Value,
    state_ref: AggregateStateRef,
) -> Result<storage_core::DomainEvent, StoreError> {
    tx.execute("INSERT INTO workspace_origin_sequences(workspace_id,origin_runtime_id,last_sequence) VALUES (?1,?2,1) ON CONFLICT(workspace_id,origin_runtime_id) DO UPDATE SET last_sequence=last_sequence+1", params![workspace, context.origin_runtime_id]).map_err(map_database_error)?;
    let sequence: i64 = tx.query_row("SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id=?1 AND origin_runtime_id=?2", params![workspace, context.origin_runtime_id], |row| row.get(0)).map_err(map_database_error)?;
    let payload_json = encode(&payload)?;
    let state_json = encode(&state_ref)?;
    let payload_digest = digest(payload_json.as_bytes());
    tx.execute("INSERT INTO domain_events(event_id,workspace_id,entity_type,entity_id,origin_runtime_id,origin_sequence,entity_revision,hlc_timestamp,correlation_id,causation_id,schema_version,type,payload_json,aggregate_state_ref_json,recorded_at,payload_digest) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,1,?11,?12,?13,?14,?15)", params![context.event_id, workspace, entity_type, entity, context.origin_runtime_id, sequence, to_sql_i64(revision, "domain event revision")?, context.hlc_timestamp, context.correlation_id, context.causation_id, event_type, payload_json, state_json, context.recorded_at, payload_digest]).map_err(map_database_error)?;
    Ok(storage_core::DomainEvent {
        event_id: context.event_id.clone(),
        workspace_id: workspace.to_owned(),
        entity_type: entity_type.to_owned(),
        entity_id: entity.to_owned(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        origin_sequence: from_sql_i64(sequence, "origin sequence")?,
        entity_revision: revision,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        aggregate_state_ref: state_ref,
        recorded_at: context.recorded_at.clone(),
        payload_digest,
    })
}

fn put_state<T: Serialize>(
    store: &SqliteWorkspaceStore,
    workspace: &str,
    value: &T,
    media_type: &str,
    revision: u64,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(value)?;
    let blob = store
        .inner
        .blobs
        .put(workspace, BlobPurpose::AggregateState, &bytes, media_type)?;
    if blob.digest != digest(&bytes)
        || blob.size_bytes != bytes.len() as u64
        || store
            .inner
            .blobs
            .get(workspace, BlobPurpose::AggregateState, &blob)?
            != bytes
    {
        return Err(StoreError::Integrity(
            "Effect/Evidence aggregate-state blob failed verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: revision,
        record_schema_version: 1,
    })
}

fn replay<T: serde::de::DeserializeOwned + Replayable>(
    tx: &Transaction<'_>,
    principal: &str,
    request_id: &str,
    fingerprint: &str,
) -> Result<Option<T>, StoreError> {
    let prior: Option<(String, Option<String>)> = tx.query_row("SELECT request_digest,response_json FROM request_dedup WHERE principal_id=?1 AND request_id=?2", params![principal, request_id], |row| Ok((row.get(0)?, row.get(1)?))).optional().map_err(map_database_error)?;
    match prior {
        None => Ok(None),
        Some((digest_value, response)) if digest_value == fingerprint => response
            .map(|value| {
                let mut result: T = serde_json::from_str(&value).map_err(|error| {
                    StoreError::Integrity(format!(
                        "Effect/Evidence idempotency receipt is corrupt: {error}"
                    ))
                })?;
                result.set_replayed();
                Ok(result)
            })
            .transpose(),
        Some(_) => Err(StoreError::Invalid(
            "request ID was reused with different Effect/Evidence content".to_owned(),
        )),
    }
}

fn save_replay<T: Serialize>(
    tx: &Transaction<'_>,
    principal: &str,
    request: &str,
    fingerprint: &str,
    response: &T,
    at: &str,
) -> Result<(), StoreError> {
    let response = encode(response)?;
    tx.execute("INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)", params![principal, request, fingerprint, response, digest(response.as_bytes()), at]).map_err(map_database_error)?;
    Ok(())
}

fn load_effect(
    connection: &Connection,
    workspace: &str,
    id: &str,
) -> Result<Option<EffectRecord>, StoreError> {
    let row: Option<RawEffect> = connection.query_row(
        "SELECT e.effect_id,e.task_id,e.attempt_id,e.capability_ref_json,e.operation,e.target_json,e.idempotency_key,e.state,e.request_digest,e.capability_invocation_id,e.execution_method,e.result_ref_json,e.observed_state_json,e.verification_ref,e.dispatch_ordinal,e.created_at,e.updated_at,e.version FROM effects e JOIN tasks t ON t.task_id=e.task_id WHERE t.workspace_id=?1 AND e.effect_id=?2",
        params![workspace,id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?,row.get(9)?,row.get(10)?,row.get(11)?,row.get(12)?,row.get(13)?,row.get(14)?,row.get(15)?,row.get(16)?,row.get(17)?)),
    ).optional().map_err(map_database_error)?;
    row.map(parse_effect_row).transpose()
}

type RawEffect = (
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
    i64,
    String,
    String,
    i64,
);
fn parse_effect_row(row: RawEffect) -> Result<EffectRecord, StoreError> {
    let (
        effect_id,
        task_id,
        attempt_id,
        capability_ref,
        operation,
        target,
        idempotency_key,
        state,
        request_digest,
        capability_invocation_id,
        execution_method,
        result_ref,
        observed_state,
        verification_ref,
        dispatch_ordinal,
        created_at,
        updated_at,
        version,
    ) = row;
    let effect = EffectRecord {
        effect_id,
        task_id,
        attempt_id,
        capability_ref: decode_optional(capability_ref)?,
        operation,
        target: decode(&target)?,
        idempotency_key,
        state: parse_effect_state(&state)?,
        request_digest,
        capability_invocation_id,
        execution_method: parse_execution_method(&execution_method)?,
        dispatch_ordinal: u32::try_from(dispatch_ordinal)
            .map_err(|_| StoreError::Integrity("negative Effect dispatch ordinal".to_owned()))?,
        result_ref: decode_optional(result_ref)?,
        observed_state: decode_optional(observed_state)?,
        verification_ref,
        created_at,
        updated_at,
        version: from_sql_i64(version, "Effect version")?,
    };
    effect.validate().map_err(map_effect_error)?;
    Ok(effect)
}
fn parse_effect_state(value: &str) -> Result<EffectState, StoreError> {
    match value {
        "PROPOSED" => Ok(EffectState::Proposed),
        "STARTED" => Ok(EffectState::Started),
        "ACKNOWLEDGED" => Ok(EffectState::Acknowledged),
        "RECONCILING" => Ok(EffectState::Reconciling),
        "OBSERVED" => Ok(EffectState::Observed),
        "VERIFIED" => Ok(EffectState::Verified),
        "FAILED" => Ok(EffectState::Failed),
        "AMBIGUOUS" => Ok(EffectState::Ambiguous),
        _ => Err(StoreError::Integrity("unknown Effect state".to_owned())),
    }
}
fn parse_execution_method(value: &str) -> Result<domain_effects::ExecutionMethod, StoreError> {
    match value {
        "STRUCTURED_API" => Ok(domain_effects::ExecutionMethod::StructuredApi),
        "STRUCTURED_BROWSER" => Ok(domain_effects::ExecutionMethod::StructuredBrowser),
        "ACCESSIBILITY_BROWSER" => Ok(domain_effects::ExecutionMethod::AccessibilityBrowser),
        "SCREEN_COMPUTER_USE" => Ok(domain_effects::ExecutionMethod::ScreenComputerUse),
        "DETERMINISTIC_LOCAL" => Ok(domain_effects::ExecutionMethod::DeterministicLocal),
        "NATIVE_AGENT_TOOL" => Ok(domain_effects::ExecutionMethod::NativeAgentTool),
        "UNKNOWN" => Ok(domain_effects::ExecutionMethod::Unknown),
        _ => Err(StoreError::Integrity(
            "unknown Effect execution method".to_owned(),
        )),
    }
}
fn parse_evidence_level(value: &str) -> Result<EvidenceLevel, StoreError> {
    match value {
        "REPORTED" => Ok(EvidenceLevel::Reported),
        "OBSERVED" => Ok(EvidenceLevel::Observed),
        "VERIFIED" => Ok(EvidenceLevel::Verified),
        _ => Err(StoreError::Integrity("unknown Evidence level".to_owned())),
    }
}
fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, StoreError> {
    serde_json::from_str(value).map_err(|error| {
        StoreError::Integrity(format!("stored Effect/Evidence JSON is invalid: {error}"))
    })
}
fn decode_optional<T: serde::de::DeserializeOwned>(
    value: Option<String>,
) -> Result<Option<T>, StoreError> {
    value.map(|value| decode(&value)).transpose()
}
fn encode<T: Serialize>(value: &T) -> Result<String, StoreError> {
    String::from_utf8(canonical_json(value)?)
        .map_err(|_| StoreError::Integrity("canonical JSON was not UTF-8".to_owned()))
}
fn map_effect_error(error: EffectError) -> StoreError {
    StoreError::Invalid(format!("invalid Effect/Evidence domain value: {error}"))
}
fn is_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn valid_error_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_uppercase()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

fn sqlite_now(connection: &Connection) -> Result<String, StoreError> {
    let value: String = connection
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
            row.get(0)
        })
        .map_err(map_database_error)?;
    canonicalize_utc_timestamp(&value)
}

fn read_evidence_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvidenceStorageRow> {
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
}
fn parse_evidence_row(row: EvidenceStorageRow) -> Result<EvidenceRecord, StoreError> {
    let (
        evidence_id,
        task_id,
        subject_ref,
        level,
        kind,
        producer,
        payload_ref,
        payload_digest,
        created_at,
        verification_run_id,
    ) = row;
    let evidence = EvidenceRecord {
        evidence_id,
        task_id,
        subject_ref,
        level: parse_evidence_level(&level)?,
        kind,
        producer: decode(&producer)?,
        payload_ref: decode_optional(payload_ref)?,
        payload_digest,
        created_at,
        verification_run_id,
    };
    evidence.validate().map_err(map_effect_error)?;
    Ok(evidence)
}

fn mark_inflight_effects_ambiguous_on_connection(
    connection: &mut Connection,
    runtime_id: &str,
    observed_at: &str,
) -> Result<usize, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let updated = tx
        .execute(
            "UPDATE effects
             SET state = 'AMBIGUOUS',
                 updated_at = ?1,
                 version = version + 1
             WHERE state IN ('STARTED', 'ACKNOWLEDGED')
               AND attempt_id IN (
                   SELECT attempt_id FROM attempts WHERE runtime_id = ?2
               )",
            params![observed_at, runtime_id],
        )
        .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(updated)
}

impl SqliteWorkspaceStore {
    /// Crash recovery gate: transitions any prior-incarnation in-flight effects
    /// (`STARTED` or `ACKNOWLEDGED`) belonging to `runtime_id` into `AMBIGUOUS`
    /// inside an atomic `BEGIN IMMEDIATE` transaction so interrupted side effects
    /// are never silently assumed completed or auto-replayed without reconciliation.
    pub fn mark_prior_incarnation_inflight_effects_ambiguous(
        &self,
        runtime_id: &str,
        observed_at: &str,
    ) -> Result<usize, StoreError> {
        let runtime_id = runtime_id.to_owned();
        let observed_at = observed_at.to_owned();
        SqliteEffectEvidenceStore::new(self.clone()).run(move |connection| {
            mark_inflight_effects_ambiguous_on_connection(connection, &runtime_id, &observed_at)
        })
    }
}

include!("../effect_evidence_tests.rs");
