fn validate_and_insert_provider_binding(
    tx: &Transaction<'_>,
    record: &EnvironmentRecord,
    binding: &ProviderBindingCommit,
) -> Result<(), StoreError> {
    let now = sqlite_now(tx)?;
    let identity = record.identity();
    if binding.environment_id().as_str() != identity.environment_id.as_str()
        || binding.runtime_id().as_str() != identity.runtime_id.as_str()
        || binding.provider_kind() != record.config().provider_kind
        || canonicalize_utc_timestamp(binding.observed_at())? != binding.observed_at()
        || timestamp_unix_ms(binding.observed_at())? > timestamp_unix_ms(&now)?
        || binding.expires_at().is_some_and(|expiry| {
            canonicalize_utc_timestamp(expiry).ok().as_deref() != Some(expiry)
                || timestamp_unix_ms(expiry).ok() <= timestamp_unix_ms(&now).ok()
        })
    {
        return Err(StoreError::Invalid(
            "ENVIRONMENT_PROVIDER_BINDING_INVALID".to_owned(),
        ));
    }
    let current_incarnation: Option<String> = tx
        .query_row(
            "SELECT current_incarnation_id FROM runtimes WHERE runtime_id = ?1",
            [identity.runtime_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .flatten();
    if current_incarnation.as_deref() != Some(binding.runtime_incarnation_id().as_str()) {
        return Err(StoreError::Invalid(
            "ENVIRONMENT_PROVIDER_BINDING_STALE_INCARNATION".to_owned(),
        ));
    }
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT runtime_id, provider_kind FROM environment_provider_bindings
             WHERE environment_id = ?1 AND runtime_incarnation_id = ?2",
            params![
                binding.environment_id().as_str(),
                binding.runtime_incarnation_id().as_str()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((runtime_id, provider_kind)) = existing {
        if runtime_id != binding.runtime_id().as_str() || provider_kind != binding.provider_kind() {
            return Err(StoreError::Invalid(
                "ENVIRONMENT_PROVIDER_BINDING_IDENTITY_MISMATCH".to_owned(),
            ));
        }
        let changed = tx
            .execute(
                "UPDATE environment_provider_bindings
                 SET opaque_locator_ref = ?1, observed_at = ?2, expires_at = ?3
                 WHERE environment_id = ?4 AND runtime_id = ?5
                   AND runtime_incarnation_id = ?6 AND provider_kind = ?7",
                params![
                    binding.opaque_locator_ref(),
                    binding.observed_at(),
                    binding.expires_at(),
                    binding.environment_id().as_str(),
                    binding.runtime_id().as_str(),
                    binding.runtime_incarnation_id().as_str(),
                    binding.provider_kind(),
                ],
            )
            .map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
    } else {
        tx.execute(
            "INSERT INTO environment_provider_bindings(environment_id,runtime_id,runtime_incarnation_id,provider_kind,opaque_locator_ref,observed_at,expires_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                binding.environment_id().as_str(), binding.runtime_id().as_str(),
                binding.runtime_incarnation_id().as_str(), binding.provider_kind(),
                binding.opaque_locator_ref(), binding.observed_at(), binding.expires_at(),
            ],
        ).map_err(map_database_error)?;
    }
    if !has_current_provider_binding(tx, record, Some(binding.runtime_incarnation_id().as_str()))? {
        return Err(StoreError::Invalid(
            "ENVIRONMENT_PROVIDER_BINDING_NOT_CURRENT".to_owned(),
        ));
    }
    Ok(())
}

fn has_current_provider_binding(
    connection: &Connection,
    record: &EnvironmentRecord,
    expected_incarnation: Option<&str>,
) -> Result<bool, StoreError> {
    let now = sqlite_now(connection)?;
    let (runtime, environment, provider) = (
        record.identity().runtime_id.as_str(),
        record.identity().environment_id.as_str(),
        record.config().provider_kind.as_str(),
    );
    let found: Option<String> = connection.query_row(
        "SELECT b.runtime_incarnation_id FROM environment_provider_bindings b
         JOIN runtimes r ON r.runtime_id = b.runtime_id AND r.current_incarnation_id = b.runtime_incarnation_id
         WHERE b.environment_id = ?1 AND b.runtime_id = ?2 AND b.provider_kind = ?3
           AND (b.expires_at IS NULL OR julianday(b.expires_at) > julianday(?4))
           AND julianday(b.observed_at) <= julianday(?4)
           AND (?5 IS NULL OR b.runtime_incarnation_id = ?5)",
        params![environment, runtime, provider, now, expected_incarnation],
        |row| row.get(0),
    ).optional().map_err(map_database_error)?;
    Ok(found.is_some())
}

fn put_environment_state(
    blobs: &dyn BlobStore,
    record: &EnvironmentRecord,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(&EnvironmentReceipt::from(record))?;
    let blob = blobs.put(
        record.identity().owner_workspace_id.as_str(),
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecowork.environment+json",
    )?;
    if blob.size_bytes != bytes.len() as u64
        || blobs.get(
            record.identity().owner_workspace_id.as_str(),
            BlobPurpose::AggregateState,
            &blob,
        )? != bytes
    {
        return Err(StoreError::Integrity(
            "Environment aggregate state failed blob verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: record.version(),
        record_schema_version: 1,
    })
}

fn read_receipt(
    connection: &Connection,
    principal_id: &str,
    request_id: &str,
    expected_digest: &str,
) -> Result<Option<CommittedEnvironment>, StoreError> {
    let receipt: Option<(String, Option<String>, Option<String>)> = connection.query_row(
        "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![principal_id, request_id],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = receipt else {
        return Ok(None);
    };
    if stored_digest != expected_digest {
        return Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT".to_owned()));
    }
    let response = response
        .ok_or_else(|| StoreError::Integrity("Environment receipt has no response".to_owned()))?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Environment receipt digest mismatch".to_owned(),
        ));
    }
    let value: ReceiptResponse = serde_json::from_str(&response).map_err(|error| {
        StoreError::Integrity(format!("Environment receipt is malformed: {error}"))
    })?;
    let record = value.record.restore()?;
    if record.identity().environment_id.as_str() != value.environment_id {
        return Err(StoreError::Integrity(
            "Environment receipt identity mismatch".to_owned(),
        ));
    }
    Ok(Some(CommittedEnvironment {
        record,
        replayed: true,
    }))
}

#[derive(Deserialize, Serialize)]
struct ReceiptResponse {
    environment_id: String,
    record: EnvironmentReceipt,
}

fn save_receipt(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
    committed: &CommittedEnvironment,
    recorded_at: &str,
) -> Result<(), StoreError> {
    let response = ReceiptResponse {
        environment_id: committed
            .record
            .identity()
            .environment_id
            .as_str()
            .to_owned(),
        record: EnvironmentReceipt::from(&committed.record),
    };
    let response_json = String::from_utf8(canonical_json(&response)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![principal_id, request_id, request_digest, response_json, digest(response_json.as_bytes()), recorded_at],
    ).map_err(map_database_error)?;
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct ControlLeaseReceipt {
    lease: EnvironmentControlLeaseRecord,
}

fn acquire_control_lease(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    request: EnvironmentControlLeaseAcquire,
) -> Result<CommittedEnvironmentControlLease, StoreError> {
    validate_control_command_identity(
        &request.identity,
        &request.workspace_id,
        &request.event,
        &request.acquired_at,
    )?;
    validate_control_request_body(
        &request.identity,
        &json!({
            "workspace_id": request.workspace_id,
            "control_lease_id": request.control_lease_id,
            "environment_id": request.environment_id,
            "task_id": request.task_id,
            "attempt_id": request.attempt_id,
            "agent_session_id": request.agent_session_id,
            "runtime_id": request.runtime_id,
            "runtime_incarnation_id": request.runtime_incarnation_id,
            "acquired_at": request.acquired_at,
            "expires_at": request.expires_at,
        }),
    )?;
    if !valid_control_digest(&request.fencing_token_digest) || request.issuer_key_version == 0 {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_FENCING_CREDENTIAL_INVALID".to_owned(),
        ));
    }
    let principal_id = request.identity.principal_id().as_str().to_owned();
    let request_digest =
        control_request_digest("environment.control_lease.acquire", &request.identity)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    validate_workspace_mutation_scope(&tx, &request.workspace_id, &principal_id)?;
    if let Some(replayed) = read_control_lease_receipt(
        &tx,
        &principal_id,
        request.identity.request_id(),
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replayed);
    }
    validate_current_attempt_binding(
        &tx,
        &request.workspace_id,
        &request.environment_id,
        &request.task_id,
        &request.attempt_id,
        &request.agent_session_id,
        &request.runtime_id,
        &request.runtime_incarnation_id,
        &request.acquired_at,
    )?;
    let max_epoch: Option<i64> = tx
        .query_row(
            "SELECT MAX(epoch) FROM environment_control_leases WHERE environment_id = ?1",
            [&request.environment_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let epoch = max_epoch
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("CONTROL_LEASE_EPOCH_EXHAUSTED".to_owned()))?;
    let epoch = u64::try_from(epoch)
        .map_err(|_| StoreError::Integrity("control lease epoch is out of range".to_owned()))?;
    let record = EnvironmentControlLeaseRecord {
        control_lease_id: request.control_lease_id.clone(),
        environment_id: request.environment_id.clone(),
        task_id: request.task_id.clone(),
        attempt_id: request.attempt_id.clone(),
        agent_session_id: request.agent_session_id.clone(),
        runtime_id: request.runtime_id.clone(),
        runtime_incarnation_id: request.runtime_incarnation_id.clone(),
        owner: EnvironmentControlOwner::Agent {
            agent_session_id: request.agent_session_id.clone(),
        },
        epoch,
        issuer_key_version: request.issuer_key_version,
        fencing_token_digest: request.fencing_token_digest.clone(),
        state: EnvironmentControlLeaseState::Active,
        acquired_at: request.acquired_at.clone(),
        expires_at: request.expires_at.clone(),
        version: 1,
    };
    validate_control_lease_record(&record)?;
    validate_control_lease_event(&request.event, &record, None, None)?;
    tx.execute(
        "INSERT INTO environment_control_leases(
            control_lease_id,environment_id,task_id,attempt_id,runtime_id,
            runtime_incarnation_id,owner_kind,owner_ref_json,epoch,issuer_key_version,
            fencing_token_digest,state,acquired_at,expires_at,version
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'ACTIVE',?12,?13,1)",
        params![
            record.control_lease_id,
            record.environment_id,
            record.task_id,
            record.attempt_id,
            record.runtime_id,
            record.runtime_incarnation_id,
            record.owner.kind(),
            json_text(&record.owner.reference_json()?)?,
            to_sql_i64(record.epoch, "control lease epoch")?,
            i64::from(record.issuer_key_version),
            record.fencing_token_digest,
            record.acquired_at,
            record.expires_at,
        ],
    )
    .map_err(map_database_error)?;
    let state_ref = put_control_lease_state(blobs, &request.workspace_id, &record)?;
    insert_domain_event(&tx, &request.event, &state_ref)?;
    let committed = CommittedEnvironmentControlLease {
        lease: record,
        replayed: false,
    };
    save_control_lease_receipt(
        &tx,
        &principal_id,
        request.identity.request_id(),
        &request_digest,
        &committed,
        &request.acquired_at,
    )?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn takeover_control_lease(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    request: EnvironmentControlLeaseTakeover,
) -> Result<CommittedEnvironmentControlLease, StoreError> {
    validate_control_command_identity(
        &request.identity,
        &request.workspace_id,
        &request.event,
        &request.at,
    )?;
    validate_control_request_body(
        &request.identity,
        &json!({
            "workspace_id": request.workspace_id,
            "control_lease_id": request.control_lease_id,
            "environment_id": request.environment_id,
            "task_id": request.task_id,
            "attempt_id": request.attempt_id,
            "agent_session_id": request.agent_session_id,
            "runtime_id": request.runtime_id,
            "runtime_incarnation_id": request.runtime_incarnation_id,
            "expected_version": request.expected_version,
            "expected_epoch": request.expected_epoch,
        }),
    )?;
    if !valid_control_digest(&request.fencing_token_digest) || request.issuer_key_version == 0 {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_FENCING_CREDENTIAL_INVALID".to_owned(),
        ));
    }
    let principal_id = request.identity.principal_id().as_str().to_owned();
    let request_digest =
        control_request_digest("environment.control_lease.takeover", &request.identity)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    validate_workspace_mutation_scope(&tx, &request.workspace_id, &principal_id)?;
    if let Some(replayed) = read_control_lease_receipt(
        &tx,
        &principal_id,
        request.identity.request_id(),
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replayed);
    }
    validate_current_attempt_binding(
        &tx,
        &request.workspace_id,
        &request.environment_id,
        &request.task_id,
        &request.attempt_id,
        &request.agent_session_id,
        &request.runtime_id,
        &request.runtime_incarnation_id,
        &request.at,
    )?;
    let mut current = load_control_lease(&tx, &request.control_lease_id)?;
    validate_control_lease_command_binding(
        &tx,
        &current,
        &request.workspace_id,
        &request.environment_id,
        &request.task_id,
        &request.attempt_id,
        &request.agent_session_id,
        &request.runtime_id,
        &request.runtime_incarnation_id,
    )?;
    if current.version != request.expected_version || current.epoch != request.expected_epoch {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    if current.state != EnvironmentControlLeaseState::Active
        || !matches!(current.owner, EnvironmentControlOwner::Agent { .. })
        || canonicalize_utc_timestamp(&current.expires_at)?
            <= canonicalize_utc_timestamp(&request.at)?
    {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_TAKEOVER_UNAVAILABLE".to_owned(),
        ));
    }
    ensure_no_unsettled_control_invocations(&tx, &request.attempt_id)?;
    let next_epoch = current
        .epoch
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("CONTROL_LEASE_EPOCH_EXHAUSTED".to_owned()))?;
    let next_version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("CONTROL_LEASE_VERSION_EXHAUSTED".to_owned()))?;
    let old_owner = current.owner.clone();
    let next_owner = EnvironmentControlOwner::Human {
        principal_id: principal_id.clone(),
        principal_kind: storage_core::HumanPrincipalKind::User,
    };
    tx.execute(
        "UPDATE environment_control_leases
         SET owner_kind='HUMAN',owner_ref_json=?1,epoch=?2,issuer_key_version=?3,
             fencing_token_digest=?4,version=?5
         WHERE control_lease_id=?6 AND state='ACTIVE' AND epoch=?7 AND version=?8",
        params![
            json_text(&next_owner.reference_json()?)?,
            to_sql_i64(next_epoch, "control lease epoch")?,
            i64::from(request.issuer_key_version),
            request.fencing_token_digest,
            to_sql_i64(next_version, "control lease version")?,
            request.control_lease_id,
            to_sql_i64(request.expected_epoch, "expected control lease epoch")?,
            to_sql_i64(request.expected_version, "expected control lease version")?,
        ],
    )
    .map_err(map_database_error)?;
    if tx.changes() != 1 {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    current.owner = next_owner;
    current.epoch = next_epoch;
    current.issuer_key_version = request.issuer_key_version;
    current.fencing_token_digest = request.fencing_token_digest;
    current.version = next_version;
    validate_control_lease_event(&request.event, &current, Some(&old_owner), Some("ACTIVE"))?;
    let state_ref = put_control_lease_state(blobs, &request.workspace_id, &current)?;
    insert_domain_event(&tx, &request.event, &state_ref)?;
    let committed = CommittedEnvironmentControlLease {
        lease: current,
        replayed: false,
    };
    save_control_lease_receipt(
        &tx,
        &principal_id,
        request.identity.request_id(),
        &request_digest,
        &committed,
        &request.at,
    )?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn end_control_lease(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    request: EnvironmentControlLeaseEnd,
) -> Result<CommittedEnvironmentControlLease, StoreError> {
    validate_control_command_identity(
        &request.identity,
        &request.workspace_id,
        &request.event,
        &request.at,
    )?;
    validate_control_request_body(
        &request.identity,
        &json!({
            "workspace_id": request.workspace_id,
            "control_lease_id": request.control_lease_id,
            "environment_id": request.environment_id,
            "task_id": request.task_id,
            "attempt_id": request.attempt_id,
            "agent_session_id": request.agent_session_id,
            "runtime_id": request.runtime_id,
            "runtime_incarnation_id": request.runtime_incarnation_id,
            "expected_version": request.expected_version,
            "expected_epoch": request.expected_epoch,
            "end_state": request.end_state,
        }),
    )?;
    let principal_id = request.identity.principal_id().as_str().to_owned();
    let request_digest =
        control_request_digest("environment.control_lease.end", &request.identity)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    validate_workspace_mutation_scope(&tx, &request.workspace_id, &principal_id)?;
    if let Some(replayed) = read_control_lease_receipt(
        &tx,
        &principal_id,
        request.identity.request_id(),
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(replayed);
    }
    let mut current = load_control_lease(&tx, &request.control_lease_id)?;
    validate_control_lease_command_binding(
        &tx,
        &current,
        &request.workspace_id,
        &request.environment_id,
        &request.task_id,
        &request.attempt_id,
        &request.agent_session_id,
        &request.runtime_id,
        &request.runtime_incarnation_id,
    )?;
    if current.version != request.expected_version || current.epoch != request.expected_epoch {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    if current.state != EnvironmentControlLeaseState::Active {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_ALREADY_ENDED".to_owned(),
        ));
    }
    let old_owner = current.owner.clone();
    let end_state = match request.end_state {
        EnvironmentControlLeaseEndState::Released => EnvironmentControlLeaseState::Released,
        EnvironmentControlLeaseEndState::Revoked => EnvironmentControlLeaseState::Revoked,
    };
    let next_version = current
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("CONTROL_LEASE_VERSION_EXHAUSTED".to_owned()))?;
    tx.execute(
        "UPDATE environment_control_leases SET state=?1,version=?2
         WHERE control_lease_id=?3 AND state='ACTIVE' AND epoch=?4 AND version=?5",
        params![
            control_lease_state_text(end_state),
            to_sql_i64(next_version, "control lease version")?,
            request.control_lease_id,
            to_sql_i64(request.expected_epoch, "expected control lease epoch")?,
            to_sql_i64(request.expected_version, "expected control lease version")?,
        ],
    )
    .map_err(map_database_error)?;
    if tx.changes() != 1 {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_version),
            actual: Some(current.version),
        });
    }
    current.state = end_state;
    current.version = next_version;
    validate_control_lease_event(&request.event, &current, Some(&old_owner), Some("ACTIVE"))?;
    let state_ref = put_control_lease_state(blobs, &request.workspace_id, &current)?;
    insert_domain_event(&tx, &request.event, &state_ref)?;
    let committed = CommittedEnvironmentControlLease {
        lease: current,
        replayed: false,
    };
    save_control_lease_receipt(
        &tx,
        &principal_id,
        request.identity.request_id(),
        &request_digest,
        &committed,
        &request.at,
    )?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn validate_control_command_identity(
    identity: &EnvironmentRequestIdentity,
    workspace_id: &str,
    event: &EventDraft,
    at: &str,
) -> Result<(), StoreError> {
    validate_request_digest(identity)?;
    if workspace_id.trim().is_empty()
        || identity.principal_id().as_str().trim().is_empty()
        || canonicalize_utc_timestamp(at)? != at
        || event.schema_version != 1
        || event.event_type != "environment.control.lease.changed.v1"
        || event.workspace_id != workspace_id
        || event.entity_type != "EnvironmentControlLease"
        || event.entity_id.trim().is_empty()
        || event.origin_runtime_id.trim().is_empty()
        || canonicalize_utc_timestamp(&event.recorded_at)? != event.recorded_at
        || event.recorded_at != at
    {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_COMMAND_IDENTITY_INVALID".to_owned(),
        ));
    }
    Ok(())
}

fn control_request_digest(
    operation: &str,
    identity: &EnvironmentRequestIdentity,
) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "operation": operation,
        "request_digest": identity.canonical_request_digest(),
    }))?))
}

fn validate_control_request_body(
    identity: &EnvironmentRequestIdentity,
    expected: &Value,
) -> Result<(), StoreError> {
    let actual: Value = serde_json::from_slice(identity.canonical_request_body())
        .map_err(|_| StoreError::Invalid("CONTROL_LEASE_REQUEST_BODY_INVALID".to_owned()))?;
    if canonical_json(&actual)? != canonical_json(expected)? {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_REQUEST_BODY_MISMATCH".to_owned(),
        ));
    }
    Ok(())
}

fn ensure_no_unsettled_control_invocations(
    connection: &Connection,
    attempt_id: &str,
) -> Result<(), StoreError> {
    let unsettled: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM capability_invocations
             WHERE attempt_id=?1 AND status NOT IN ('SUCCEEDED','FAILED','CANCELLED')",
            [attempt_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if unsettled != 0 {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_ACTIONS_NOT_DRAINED".to_owned(),
        ));
    }
    Ok(())
}

fn read_control_lease_receipt(
    connection: &Connection,
    principal_id: &str,
    request_id: &str,
    expected_digest: &str,
) -> Result<Option<CommittedEnvironmentControlLease>, StoreError> {
    let receipt: Option<(String, Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT request_digest,response_json,response_digest FROM request_dedup
             WHERE principal_id=?1 AND request_id=?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((request_digest, response, response_digest)) = receipt else {
        return Ok(None);
    };
    if request_digest != expected_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("Environment control receipt has no response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Environment control receipt digest mismatch".to_owned(),
        ));
    }
    let decoded: ControlLeaseReceipt = serde_json::from_str(&response).map_err(|error| {
        StoreError::Integrity(format!("Environment control receipt is malformed: {error}"))
    })?;
    validate_control_lease_record(&decoded.lease).map_err(|error| {
        StoreError::Integrity(format!("Environment control receipt is invalid: {error}"))
    })?;
    Ok(Some(CommittedEnvironmentControlLease {
        lease: decoded.lease,
        replayed: true,
    }))
}

fn save_control_lease_receipt(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
    committed: &CommittedEnvironmentControlLease,
    at: &str,
) -> Result<(), StoreError> {
    let response = String::from_utf8(canonical_json(&ControlLeaseReceipt {
        lease: committed.lease.clone(),
    })?)
    .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![principal_id, request_id, request_digest, response, digest(response.as_bytes()), at],
    )
    .map_err(map_database_error)?;
    Ok(())
}

/// The `attempts`/`agent_sessions` status columns read by `validate_current_attempt_binding`.
type AttemptBindingRow = (String, String, String, String, String, String, String, bool);

// Distinct persisted identities; a refactor would pass a control-lease binding value.
#[allow(clippy::too_many_arguments)]
fn validate_current_attempt_binding(
    connection: &Connection,
    workspace_id: &str,
    environment_id: &str,
    task_id: &str,
    attempt_id: &str,
    agent_session_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    now: &str,
) -> Result<(), StoreError> {
    if [
        workspace_id,
        environment_id,
        task_id,
        attempt_id,
        agent_session_id,
        runtime_id,
        runtime_incarnation_id,
    ]
    .iter()
    .any(|value| value.trim().is_empty())
    {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_BINDING_INVALID".to_owned(),
        ));
    }
    let valid: Option<AttemptBindingRow> = connection
        .query_row(
            "SELECT a.status,s.status,e.status,r.current_incarnation_id,r.availability,
                    i.recovery_state,t.status,
                    EXISTS (
                      SELECT 1 FROM environment_provider_bindings pb
                      WHERE pb.environment_id=e.environment_id
                        AND pb.runtime_id=r.runtime_id
                        AND pb.runtime_incarnation_id=r.current_incarnation_id
                        AND (pb.expires_at IS NULL OR julianday(pb.expires_at)>julianday(?8))
                    )
             FROM attempts a
             JOIN tasks t ON t.task_id=a.task_id
             JOIN environments e ON e.environment_id=a.environment_id
             JOIN runtimes r ON r.runtime_id=a.runtime_id
             JOIN runtime_incarnations i ON i.runtime_id=r.runtime_id
                AND i.runtime_incarnation_id=r.current_incarnation_id
             JOIN agent_sessions s ON s.agent_session_id=a.agent_session_id
             WHERE t.workspace_id=?1 AND e.environment_id=?2 AND a.task_id=?3
               AND a.attempt_id=?4 AND a.agent_session_id=?5 AND a.runtime_id=?6
               AND a.runtime_incarnation_id=?7 AND a.environment_id=?2
               AND s.workspace_id=?1 AND s.scope_kind='ATTEMPT_EXECUTION'
               AND s.task_id=a.task_id AND s.attempt_id=a.attempt_id
               AND s.agent_binding_id=a.agent_binding_id
               AND s.runtime_id=a.runtime_id AND s.runtime_incarnation_id=a.runtime_incarnation_id
               AND e.owner_workspace_id=?1 AND (e.owner_task_id IS NULL OR e.owner_task_id=a.task_id)
               AND (e.sharing_scope <> 'ATTEMPT_PRIVATE' OR e.owner_attempt_id=a.attempt_id)
               AND EXISTS (
                 SELECT 1 FROM runtime_workspace_bindings b
                 WHERE b.runtime_id=r.runtime_id AND b.workspace_id=?1 AND b.status='ACTIVE'
                   AND b.revoked_at IS NULL
                   AND EXISTS (SELECT 1 FROM json_each(b.roles_json) role WHERE role.value='EXECUTOR')
               )",
            params![workspace_id, environment_id, task_id, attempt_id, agent_session_id, runtime_id, runtime_incarnation_id, now],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        attempt_status,
        session_status,
        environment_status,
        current_incarnation,
        availability,
        recovery,
        task_status,
        provider_binding_current,
    )) = valid
    else {
        return Err(StoreError::NotFound);
    };
    let runtime_usable = current_incarnation == runtime_incarnation_id
        && matches!(
            (availability.as_str(), recovery.as_str()),
            ("ONLINE", "READY") | ("DEGRADED", "DEGRADED")
        );
    // Browser/desktop input is admitted only for a live execution, never while an
    // Attempt is merely preparing, waiting, checkpointing, or cancelling.
    let attempt_active = attempt_status == "RUNNING";
    let task_active = task_status == "RUNNING";
    let session_active = session_status == "ACTIVE";
    let environment_usable = matches!(environment_status.as_str(), "READY" | "BUSY");
    if !runtime_usable
        || !provider_binding_current
        || !attempt_active
        || !task_active
        || !session_active
        || !environment_usable
    {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_ATTEMPT_NOT_CURRENT".to_owned(),
        ));
    }
    if canonicalize_utc_timestamp(now)? != now {
        return Err(StoreError::Invalid("CONTROL_LEASE_TIME_INVALID".to_owned()));
    }
    Ok(())
}

/// The `environment_control_leases` columns read by `load_control_lease`.
type ControlLeaseRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    String,
    String,
    String,
    i64,
    String,
);

// Distinct persisted identities compared against the lease; a refactor would pass the command binding.
#[allow(clippy::too_many_arguments)]
fn validate_control_lease_command_binding(
    connection: &Connection,
    lease: &EnvironmentControlLeaseRecord,
    workspace_id: &str,
    environment_id: &str,
    task_id: &str,
    attempt_id: &str,
    agent_session_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Result<(), StoreError> {
    if lease.environment_id != environment_id
        || lease.task_id != task_id
        || lease.attempt_id != attempt_id
        || lease.agent_session_id != agent_session_id
        || lease.runtime_id != runtime_id
        || lease.runtime_incarnation_id != runtime_incarnation_id
    {
        return Err(StoreError::NotFound);
    }
    let workspace: Option<String> = connection
        .query_row(
            "SELECT owner_workspace_id FROM environments WHERE environment_id=?1",
            [&lease.environment_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if workspace.as_deref() != Some(workspace_id) {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

fn load_control_lease(
    connection: &Connection,
    control_lease_id: &str,
) -> Result<EnvironmentControlLeaseRecord, StoreError> {
    let row: Option<ControlLeaseRow> = connection.query_row(
        "SELECT c.control_lease_id,c.environment_id,c.task_id,c.attempt_id,a.agent_session_id,
                c.runtime_id,c.runtime_incarnation_id,c.owner_kind,c.epoch,c.issuer_key_version,
                c.fencing_token_digest,c.state,c.acquired_at,c.version,c.expires_at
         FROM environment_control_leases c JOIN attempts a ON a.task_id=c.task_id AND a.attempt_id=c.attempt_id
         WHERE c.control_lease_id=?1",
        [control_lease_id],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?,row.get(9)?,row.get(10)?,row.get(11)?,row.get(12)?,row.get(13)?,row.get(14)?)),
    ).optional().map_err(map_database_error)?;
    let Some((
        control_lease_id,
        environment_id,
        task_id,
        attempt_id,
        agent_session_id,
        runtime_id,
        runtime_incarnation_id,
        owner_kind,
        epoch,
        issuer_key_version,
        fencing_token_digest,
        state,
        acquired_at,
        version,
        expires_at,
    )) = row
    else {
        return Err(StoreError::NotFound);
    };
    let owner_ref: String = connection
        .query_row(
            "SELECT owner_ref_json FROM environment_control_leases WHERE control_lease_id=?1",
            [control_lease_id.as_str()],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let owner_value: Value = serde_json::from_str(&owner_ref).map_err(|error| {
        StoreError::Integrity(format!(
            "control lease owner reference is malformed: {error}"
        ))
    })?;
    let owner = match owner_kind.as_str() {
        "AGENT" => EnvironmentControlOwner::Agent {
            agent_session_id: owner_value
                .as_str()
                .ok_or_else(|| {
                    StoreError::Integrity(
                        "AGENT control lease owner is not a session string".to_owned(),
                    )
                })?
                .to_owned(),
        },
        "HUMAN" => {
            let principal_id = owner_value
                .get("principal_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    StoreError::Integrity("HUMAN control lease owner lacks principal_id".to_owned())
                })?
                .to_owned();
            let principal_kind =
                owner_value
                    .get("kind")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        StoreError::Integrity("HUMAN control lease owner lacks kind".to_owned())
                    })?;
            let principal_kind = serde_json::from_value::<storage_core::HumanPrincipalKind>(
                Value::String(principal_kind.to_owned()),
            )
            .map_err(|error| {
                StoreError::Integrity(format!(
                    "HUMAN control lease owner kind is invalid: {error}"
                ))
            })?;
            EnvironmentControlOwner::Human {
                principal_id,
                principal_kind,
            }
        }
        _ => {
            return Err(StoreError::Integrity(
                "control lease owner kind is invalid".to_owned(),
            ));
        }
    };
    let record = EnvironmentControlLeaseRecord {
        control_lease_id,
        environment_id,
        task_id,
        attempt_id,
        agent_session_id,
        runtime_id,
        runtime_incarnation_id,
        owner,
        epoch: from_sql_i64(epoch, "control lease epoch")?,
        issuer_key_version: u32::try_from(issuer_key_version).map_err(|_| {
            StoreError::Integrity("control lease key version is out of range".to_owned())
        })?,
        fencing_token_digest,
        state: serde_json::from_value(Value::String(state)).map_err(|error| {
            StoreError::Integrity(format!("control lease state is invalid: {error}"))
        })?,
        acquired_at,
        expires_at,
        version: from_sql_i64(version, "control lease version")?,
    };
    validate_control_lease_record(&record).map_err(integrity_error)?;
    Ok(record)
}

fn validate_control_lease_record(lease: &EnvironmentControlLeaseRecord) -> Result<(), StoreError> {
    if [
        lease.control_lease_id.as_str(),
        lease.environment_id.as_str(),
        lease.task_id.as_str(),
        lease.attempt_id.as_str(),
        lease.agent_session_id.as_str(),
        lease.runtime_id.as_str(),
        lease.runtime_incarnation_id.as_str(),
    ]
    .iter()
    .any(|value| value.trim().is_empty())
        || lease.epoch == 0
        || lease.version == 0
        || lease.issuer_key_version == 0
        || !valid_control_digest(&lease.fencing_token_digest)
        || canonicalize_utc_timestamp(&lease.acquired_at)? != lease.acquired_at
        || canonicalize_utc_timestamp(&lease.expires_at)? != lease.expires_at
        || canonicalize_utc_timestamp(&lease.expires_at)?
            <= canonicalize_utc_timestamp(&lease.acquired_at)?
    {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_RECORD_INVALID".to_owned(),
        ));
    }
    let owner_ref = lease.owner.reference_json()?;
    match &lease.owner {
        EnvironmentControlOwner::Agent { agent_session_id }
            if agent_session_id != &lease.agent_session_id =>
        {
            return Err(StoreError::Invalid(
                "CONTROL_LEASE_AGENT_OWNER_MISMATCH".to_owned(),
            ));
        }
        EnvironmentControlOwner::Human { .. } => {
            let _ = owner_ref;
        }
        _ => {
            let _ = owner_ref;
        }
    }
    Ok(())
}

fn validate_control_lease_event(
    event: &EventDraft,
    lease: &EnvironmentControlLeaseRecord,
    previous_owner: Option<&EnvironmentControlOwner>,
    previous_state: Option<&str>,
) -> Result<(), StoreError> {
    let mut payload = json!({
        "control_lease_id": lease.control_lease_id,
        "environment_id": lease.environment_id,
        "task_id": lease.task_id,
        "attempt_id": lease.attempt_id,
        "owner_kind": lease.owner.kind(),
        "owner_ref": lease.owner.reference_json()?,
        "epoch": lease.epoch.to_string(),
        "to": control_lease_state_text(lease.state),
        "aggregate_version": lease.version,
        "runtime_id": lease.runtime_id,
        "runtime_incarnation_id": lease.runtime_incarnation_id,
    });
    if let Some(owner) = previous_owner {
        payload["from_owner_kind"] = json!(owner.kind());
        payload["to_owner_kind"] = json!(lease.owner.kind());
    }
    if let Some(state) = previous_state {
        payload["from"] = json!(state);
    }
    if event.schema_version != 1
        || event.event_type != "environment.control.lease.changed.v1"
        || event.entity_type != "EnvironmentControlLease"
        || event.entity_id != lease.control_lease_id
        || event.workspace_id.trim().is_empty()
        || event.origin_runtime_id != lease.runtime_id
        || event.entity_revision != lease.version
        || event.payload != payload
        || canonicalize_utc_timestamp(&event.recorded_at)? != event.recorded_at
    {
        return Err(StoreError::Invalid(
            "CONTROL_LEASE_EVENT_INVALID".to_owned(),
        ));
    }
    Ok(())
}

fn put_control_lease_state(
    blobs: &dyn BlobStore,
    workspace_id: &str,
    lease: &EnvironmentControlLeaseRecord,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(lease)?;
    let blob = blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecowork.environment-control-lease+json",
    )?;
    if blob.size_bytes != bytes.len() as u64
        || blobs.get(workspace_id, BlobPurpose::AggregateState, &blob)? != bytes
    {
        return Err(StoreError::Integrity(
            "control lease aggregate state failed blob verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: lease.version,
        record_schema_version: 1,
    })
}

fn valid_control_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn control_lease_state_text(state: EnvironmentControlLeaseState) -> &'static str {
    match state {
        EnvironmentControlLeaseState::Active => "ACTIVE",
        EnvironmentControlLeaseState::Releasing => "RELEASING",
        EnvironmentControlLeaseState::Released => "RELEASED",
        EnvironmentControlLeaseState::Expired => "EXPIRED",
        EnvironmentControlLeaseState::Revoked => "REVOKED",
    }
}

fn enum_text<T: Serialize>(value: T) -> Result<String, StoreError> {
    serde_json::to_value(value)
        .map_err(|error| StoreError::Invalid(error.to_string()))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| StoreError::Invalid("Environment enum did not serialize as text".to_owned()))
}

fn parse_enum<T: DeserializeOwned>(value: String) -> Result<T, StoreError> {
    serde_json::from_value(Value::String(value)).map_err(|error| {
        StoreError::Integrity(format!("stored Environment enum is invalid: {error}"))
    })
}

fn json_text<T: Serialize>(value: &T) -> Result<String, StoreError> {
    String::from_utf8(canonical_json(value)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))
}

fn parse_json<T: DeserializeOwned>(value: String) -> Result<T, StoreError> {
    serde_json::from_str(&value).map_err(|error| {
        StoreError::Integrity(format!("stored Environment JSON is invalid: {error}"))
    })
}

fn integrity_error(error: StoreError) -> StoreError {
    StoreError::Integrity(format!(
        "persisted Environment identity is invalid: {error}"
    ))
}

fn sqlite_now(connection: &Connection) -> Result<String, StoreError> {
    connection
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
            row.get(0)
        })
        .map_err(map_database_error)
}

fn timestamp_unix_ms(value: &str) -> Result<u64, StoreError> {
    let parsed = OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| StoreError::Invalid("Environment timestamp is invalid".to_owned()))?;
    u64::try_from(parsed.unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| StoreError::Invalid("Environment timestamp precedes Unix epoch".to_owned()))
}

include!("../environments_tests.rs");
