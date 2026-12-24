fn expire_transaction(
    connection: &mut Connection,
    command: ExpireExecutionLease,
    expected: ExpiryMaterial,
    updated: ExpiryCommitMaterial,
    state_refs: ExpiryStateRefs,
) -> Result<storage_core::CommittedExecutionLeaseMutation, StoreError> {
    let ExpiryStateRefs {
        task: task_state,
        step: step_state,
        attempt: attempt_state,
        lease: lease_state,
    } = state_refs;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let runtime_authorized: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspaces w JOIN runtime_workspace_bindings b ON b.workspace_id = w.workspace_id AND b.runtime_id = ?3 AND b.status = 'ACTIVE' AND b.revoked_at IS NULL JOIN runtimes r ON r.runtime_id = b.runtime_id AND r.current_incarnation_id = ?4 AND r.trust_zone = 'PERSONAL_DEVICE' JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE w.workspace_id = ?1 AND w.owner_principal_id = ?2 AND w.status = 'ACTIVE' AND r.runtime_id = ?3 AND ((r.availability = 'ONLINE' AND i.recovery_state = 'READY') OR (r.availability = 'DEGRADED' AND i.recovery_state = 'DEGRADED')) AND EXISTS(SELECT 1 FROM json_each(r.roles_json) rr WHERE rr.value = 'OPERATOR_ENDPOINT') AND EXISTS(SELECT 1 FROM json_each(b.roles_json) br WHERE br.value = 'EXECUTOR'))",
        params![command.workspace_id, command.owner_principal_id, command.recovery_runtime_id, command.recovery_runtime_incarnation_id], |row| row.get(0),
    ).map_err(map_database_error)?;
    if !runtime_authorized {
        return Err(StoreError::Invalid(
            "recovery Runtime is not currently authorized for this Workspace".to_owned(),
        ));
    }
    let request_digest = digest(&canonical_json(&json!({
        "operation":"expire_execution_lease", "workspace_id":command.workspace_id, "owner_principal_id":command.owner_principal_id, "task_id":command.task_id,
        "step_id":command.step_id, "attempt_id":command.attempt_id, "lease_id":command.lease_id,
        "recovery_runtime_id":command.recovery_runtime_id,
        "recovery_runtime_incarnation_id":command.recovery_runtime_incarnation_id,
        "expected_task_version":command.expected_task_version, "expected_step_version":command.expected_step_version,
        "expected_attempt_version":command.expected_attempt_version, "expected_lease_version":command.expected_lease_version,
        "events":command.events,
    }))?);
    let receipt: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![command.recovery_runtime_id, command.request_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((stored_digest, response, response_digest)) = receipt {
        if stored_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response = response.ok_or_else(|| {
            StoreError::Integrity("execution recovery receipt has no response".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "execution recovery receipt digest does not match its response".to_owned(),
            ));
        }
        let mut committed: storage_core::CommittedExecutionLeaseMutation =
            serde_json::from_str(&response)
                .map_err(|error| StoreError::Integrity(error.to_string()))?;
        committed.replayed = true;
        tx.commit().map_err(map_database_error)?;
        return Ok(committed);
    }
    let current = load_expiry_material(&tx, &command)?;
    if current.task.version != command.expected_task_version
        || current.step.version != command.expected_step_version
        || current.attempt.version != command.expected_attempt_version
        || current.lease.version != command.expected_lease_version
        || current.task.version != expected.task.version
        || current.step.version != expected.step.version
        || current.attempt.version != expected.attempt.version
        || current.lease.version != expected.lease.version
        || current.lease.lease_id != command.lease_id
        || current.lease.task_id != command.task_id
        || current.lease.step_id != command.step_id
        || current.lease.attempt_id != command.attempt_id
        || current.step.current_attempt_id.as_deref() != Some(command.attempt_id.as_str())
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_lease_version),
            actual: Some(current.lease.version),
        });
    }
    if !matches!(
        current.lease.state,
        storage_core::ExecutionLeaseState::Active | storage_core::ExecutionLeaseState::Releasing
    ) || !matches!(
        current.attempt.status,
        storage_core::AttemptState::Created
            | storage_core::AttemptState::Preparing
            | storage_core::AttemptState::Running
            | storage_core::AttemptState::WaitingApproval
            | storage_core::AttemptState::WaitingResource
            | storage_core::AttemptState::Checkpointing
    ) || current.task.status != "RUNNING"
        || !matches!(
            current.step.status.as_str(),
            "RUNNING" | "WAITING_USER" | "VERIFYING"
        )
        || current.task.current_plan_revision != Some(current.plan.revision)
        || !accepted_plan_matches_steps(&current.plan, &current.steps)
    {
        return Err(StoreError::Invalid(
            "lease or Task is no longer recoverable".to_owned(),
        ));
    }
    let now = sqlite_now(&tx)?;
    if timestamp_unix_ms(&now)? < timestamp_unix_ms(&current.lease.expires_at)? {
        return Err(StoreError::Invalid(
            "lease has not expired according to the SQLite authority clock".to_owned(),
        ));
    }
    let at = command.events.lease.recorded_at.as_str();
    if updated.task.status != "BLOCKED"
        || updated.step.status != "BLOCKED"
        || updated.lease.state != storage_core::ExecutionLeaseState::Expired
        || task_state.entity_revision != updated.task.version
        || step_state.entity_revision != updated.step.version
        || attempt_state.entity_revision != updated.attempt.version
        || lease_state.entity_revision != updated.lease.version
        || [
            &command.events.lease,
            &command.events.attempt,
            &command.events.step,
            &command.events.task,
        ]
        .iter()
        .any(|e| e.recorded_at != at)
    {
        return Err(StoreError::Invalid(
            "lease expiry snapshots/events are inconsistent".to_owned(),
        ));
    }
    let next_task = to_sql_i64(updated.task.version, "Task version")?;
    let next_step = to_sql_i64(updated.step.version, "Step version")?;
    let next_attempt = to_sql_i64(updated.attempt.version, "Attempt version")?;
    let next_lease = to_sql_i64(updated.lease.version, "lease version")?;
    if tx.execute("UPDATE execution_leases SET state='EXPIRED', version=?1 WHERE lease_id=?2 AND version=?3 AND state IN ('ACTIVE','RELEASING')",
        params![next_lease, command.lease_id, to_sql_i64(command.expected_lease_version, "lease version")?]).map_err(map_database_error)? != 1
        || tx.execute("UPDATE attempts SET status='ABANDONED', failure_json=?1, settled_at=?2, version=?3 WHERE task_id=?4 AND attempt_id=?5 AND version=?6 AND status IN ('CREATED','PREPARING','RUNNING','WAITING_APPROVAL','WAITING_RESOURCE','CHECKPOINTING')",
            params![String::from_utf8(canonical_json(&updated.attempt.failure)?).map_err(|e|StoreError::Invalid(e.to_string()))?, at, next_attempt, command.task_id, command.attempt_id, to_sql_i64(command.expected_attempt_version,"Attempt version")?]).map_err(map_database_error)? != 1
        || tx.execute("UPDATE steps SET status='BLOCKED', updated_at=?1, version=?2 WHERE task_id=?3 AND step_id=?4 AND version=?5 AND current_attempt_id=?6 AND status IN ('RUNNING','WAITING_USER','VERIFYING')",
            params![at, next_step, command.task_id, command.step_id, to_sql_i64(command.expected_step_version,"Step version")?, command.attempt_id]).map_err(map_database_error)? != 1
        || tx.execute("UPDATE tasks SET status='BLOCKED', blocking_conditions_json=?1, updated_at=?2, version=?3 WHERE workspace_id=?4 AND task_id=?5 AND version=?6 AND status='RUNNING'",
            params![String::from_utf8(canonical_json(&updated.task.blocking_conditions)?).map_err(|e|StoreError::Invalid(e.to_string()))?, at, next_task, command.workspace_id, command.task_id, to_sql_i64(command.expected_task_version,"Task version")?]).map_err(map_database_error)? != 1
    { return Err(StoreError::Conflict { expected: Some(command.expected_task_version), actual: None }); }

    let drafts = vec![
        event_draft(
            &command.events.lease,
            &command.workspace_id,
            "ExecutionLease",
            &command.lease_id,
            next_lease as u64,
            "lease.expired.v1",
            json!({"lease_id":command.lease_id,"task_id":command.task_id,"step_id":command.step_id,"attempt_id":command.attempt_id,"runtime_id":current.lease.runtime_id,"runtime_incarnation_id":current.lease.runtime_incarnation_id,"epoch":current.lease.epoch.to_string(),"expires_at":current.lease.expires_at}),
        ),
        event_draft(
            &command.events.attempt,
            &command.workspace_id,
            "Attempt",
            &command.attempt_id,
            next_attempt as u64,
            "attempt.status.changed.v1",
            json!({"attempt_id":command.attempt_id,"from":format!("{:?}",current.attempt.status).to_ascii_uppercase(),"to":"ABANDONED","reason_code":"LEASE_EXPIRED","aggregate_version":updated.attempt.version}),
        ),
        event_draft(
            &command.events.step,
            &command.workspace_id,
            "Step",
            &command.step_id,
            next_step as u64,
            "step.status.changed.v1",
            json!({"step_id":command.step_id,"task_id":command.task_id,"from":current.step.status,"to":"BLOCKED","reason_code":"LEASE_EXPIRED_EFFECT_RECONCILIATION_REQUIRED","aggregate_version":updated.step.version}),
        ),
        event_draft(
            &command.events.task,
            &command.workspace_id,
            "Task",
            &command.task_id,
            next_task as u64,
            "task.status.changed.v1",
            json!({"task_id":command.task_id,"from":current.task.status,"to":"BLOCKED","reason_code":"LEASE_EXPIRED_EFFECT_RECONCILIATION_REQUIRED","actor":{"service_id":"LeaseRecoveryService"},"aggregate_version":updated.task.version,"blocking_conditions":updated.task.blocking_conditions}),
        ),
    ];
    let refs = [&lease_state, &attempt_state, &step_state, &task_state];
    let events = drafts
        .into_iter()
        .zip(refs)
        .map(|(draft, state)| insert_domain_event(&tx, &draft, state))
        .collect::<Result<Vec<_>, _>>()?;
    let mut committed = storage_core::CommittedExecutionLeaseMutation {
        lease: updated.lease.clone(),
        events,
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|e| StoreError::Invalid(e.to_string()))?;
    tx.execute("INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![command.recovery_runtime_id, command.request_id, request_digest, response_json, digest(response_json.as_bytes()), at]).map_err(map_database_error)?;
    let _ = now;
    tx.commit().map_err(map_database_error)?;
    committed.replayed = false;
    Ok(committed)
}

fn event_draft(
    context: &storage_core::ExecutionEventContext,
    workspace: &str,
    entity_type: &str,
    entity_id: &str,
    revision: u64,
    event_type: &str,
    payload: Value,
) -> EventDraft {
    EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: workspace.to_owned(),
        entity_type: entity_type.to_owned(),
        entity_id: entity_id.to_owned(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: revision,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        recorded_at: context.recorded_at.clone(),
    }
}

enum AdmitPreview {
    Replayed(storage_core::CommittedStepAttempt),
    Fresh {
        snapshot: StepAttemptAdmissionSnapshot,
        request_digest: String,
        now: String,
    },
}

struct LeadAdmissionCommit {
    task: storage_core::TaskRecord,
    step: storage_core::StepRecord,
    attempt: storage_core::AttemptRecord,
    lease: storage_core::ExecutionLeaseRecord,
    prior_task_status: String,
    prior_step_status: String,
}

struct LeadAdmissionStateRefs {
    attempt: AggregateStateRef,
    lease: AggregateStateRef,
    step: AggregateStateRef,
    task: AggregateStateRef,
}

fn admit_request_digest(command: &AdmitStepAttempt) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "operation": "admit_step_attempt",
        "workspace_id": command.workspace_id,
        "owner_principal_id": command.owner_principal_id,
        "task_id": command.task_id,
        "step_id": command.step_id,
        "expected_task_version": command.expected_task_version,
        "expected_step_version": command.expected_step_version,
        "expected_plan_revision": command.expected_plan_revision,
        "expected_task_spec_revision": command.expected_task_spec_revision,
        "expected_previous_epoch": command.expected_previous_epoch,
        "attempt_id": command.attempt_id,
        "lease_id": command.lease_id,
        "parent_attempt_id": command.parent_attempt_id,
        "delegation_profile_id": command.delegation_profile_id,
        "delegation_profile_revision": command.delegation_profile_revision,
        "capability_grant_ids": command.capability_grant_ids,
        "failover_class": command.failover_class,
        "agent_binding_id": command.agent_binding_id,
        "runtime_id": command.runtime_id,
        "runtime_incarnation_id": command.runtime_incarnation_id,
        "environment_id": command.environment_id,
        "agent_session_id": command.agent_session_id,
        "endpoint_id": command.endpoint_id,
        "dependency_plan_digest": command.dependency_plan_digest,
        "fencing_token_digest": command.fencing_token_digest,
        "issuer_key_version": command.issuer_key_version,
        "lease_duration_ms": command.lease_duration_ms,
        "budget_admission_decision_ref": command.budget_admission_decision_ref,
        "expected_budget_reservation_ids": command.expected_budget_reservation_ids,
        "events": command.events,
    }))?))
}

fn load_admit_receipt(
    tx: &rusqlite::Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<storage_core::CommittedStepAttempt>, StoreError> {
    let receipt: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = receipt else {
        return Ok(None);
    };
    if stored_digest != request_digest {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("Attempt admission receipt has no response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Attempt admission receipt digest does not match its response".to_owned(),
        ));
    }
    let mut committed: storage_core::CommittedStepAttempt = serde_json::from_str(&response)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn prepare_lead_admission_commit(
    command: &AdmitStepAttempt,
    snapshot: &StepAttemptAdmissionSnapshot,
    now: &str,
) -> Result<LeadAdmissionCommit, StoreError> {
    let next_epoch = snapshot
        .latest_step_epoch
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("ExecutionLease epoch overflow".to_owned()))?;
    if next_epoch != command.expected_previous_epoch.saturating_add(1)
        || snapshot.latest_step_epoch != command.expected_previous_epoch
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_previous_epoch),
            actual: Some(snapshot.latest_step_epoch),
        });
    }
    let acquired_ms = timestamp_unix_ms(now)?;
    let expires_ms = acquired_ms
        .checked_add(command.lease_duration_ms)
        .ok_or_else(|| StoreError::Invalid("lease duration overflows clock".to_owned()))?;
    let renew_ms = acquired_ms
        .checked_add(command.lease_duration_ms / 2)
        .unwrap_or(expires_ms);
    let expires_at = format_unix_ms(expires_ms)?;
    let renew_by = format_unix_ms(renew_ms.min(expires_ms))?;
    let mut task = snapshot.task.clone();
    let prior_task_status = task.status.clone();
    if task.status == "READY" {
        if command.events.task_status.is_none() {
            return Err(StoreError::Invalid(
                "READY Task admission requires a task_status event".to_owned(),
            ));
        }
        task.status = "RUNNING".to_owned();
        task.updated_at = now.to_owned();
        task.version = task
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Task version overflow".to_owned()))?;
    } else if command.events.task_status.is_some() {
        return Err(StoreError::Invalid(
            "task_status event is only valid when admitting from READY".to_owned(),
        ));
    }
    let mut step = snapshot.step.clone();
    let prior_step_status = step.status.clone();
    step.status = "RUNNING".to_owned();
    step.current_attempt_id = Some(command.attempt_id.clone());
    step.updated_at = now.to_owned();
    step.version = step
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Step version overflow".to_owned()))?;
    let attempt = storage_core::AttemptRecord {
        attempt_id: command.attempt_id.clone(),
        task_id: command.task_id.clone(),
        step_id: command.step_id.clone(),
        parent_attempt_id: None,
        agent_binding_id: command.agent_binding_id.clone(),
        delegation_profile_id: None,
        delegation_profile_revision: None,
        agent_session_id: command.agent_session_id.clone(),
        runtime_id: command.runtime_id.clone(),
        runtime_incarnation_id: command.runtime_incarnation_id.clone(),
        environment_id: command.environment_id.clone(),
        capability_grant_ids: vec![],
        execution_lease_id: Some(command.lease_id.clone()),
        failover_class: command.failover_class.clone(),
        checkpoint_ref: None,
        status: storage_core::AttemptState::Preparing,
        failure: None,
        started_at: Some(now.to_owned()),
        settled_at: None,
        created_at: now.to_owned(),
        version: 1,
    };
    let lease = storage_core::ExecutionLeaseRecord {
        lease_id: command.lease_id.clone(),
        task_id: command.task_id.clone(),
        step_id: command.step_id.clone(),
        attempt_id: command.attempt_id.clone(),
        runtime_id: command.runtime_id.clone(),
        runtime_incarnation_id: command.runtime_incarnation_id.clone(),
        epoch: next_epoch,
        issuer_key_version: command.issuer_key_version,
        fencing_token_digest: command.fencing_token_digest.clone(),
        state: storage_core::ExecutionLeaseState::Active,
        checkpoint_ref: None,
        acquired_at: now.to_owned(),
        renew_by,
        expires_at,
        version: 1,
    };
    Ok(LeadAdmissionCommit {
        task,
        step,
        attempt,
        lease,
        prior_task_status,
        prior_step_status,
    })
}

fn format_unix_ms(unix_ms: u64) -> Result<String, StoreError> {
    let seconds = i64::try_from(unix_ms / 1_000)
        .map_err(|_| StoreError::Invalid("lease timestamp out of range".to_owned()))?;
    let nanos = ((unix_ms % 1_000) * 1_000_000) as u32;
    let parsed = OffsetDateTime::from_unix_timestamp(seconds)
        .map_err(|_| StoreError::Invalid("lease timestamp out of range".to_owned()))?
        .replace_nanosecond(nanos)
        .map_err(|_| StoreError::Invalid("lease timestamp nanos invalid".to_owned()))?;
    parsed
        .format(&Rfc3339)
        .map_err(|_| StoreError::Invalid("lease timestamp format failed".to_owned()))
}

fn commit_lead_attempt_admission(
    connection: &mut Connection,
    command: AdmitStepAttempt,
    snapshot: StepAttemptAdmissionSnapshot,
    prepared: LeadAdmissionCommit,
    request_digest: String,
    states: LeadAdmissionStateRefs,
) -> Result<storage_core::CommittedStepAttempt, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(committed) = load_admit_receipt(
        &tx,
        &command.owner_principal_id,
        &command.request_id,
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(committed);
    }
    let current = admission_snapshot(&tx, &command)?;
    validate_admission_rows(&tx, &command, &current)?;
    if current.task.version != snapshot.task.version
        || current.step.version != snapshot.step.version
        || current.latest_step_epoch != snapshot.latest_step_epoch
        || current.environment_id != snapshot.environment_id
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_task_version),
            actual: Some(current.task.version),
        });
    }
    let _authority_now = sqlite_now(&tx)?;
    let at = command.events.attempt.recorded_at.as_str();
    if [
        &command.events.attempt,
        &command.events.lease,
        &command.events.step,
    ]
    .iter()
    .any(|event| event.recorded_at != at)
        || command
            .events
            .task_status
            .as_ref()
            .is_some_and(|event| event.recorded_at != at)
    {
        return Err(StoreError::Invalid(
            "Attempt admission events must share one recorded_at".to_owned(),
        ));
    }
    if command.agent_session_id.is_some() && command.endpoint_id.is_some() {
        // Same-txn ATTEMPT_PRIVATE Environment metadata before Attempt (non-deferred env FK).
        // owner_attempt_id FK is deferred until commit; AgentSession is inserted after Attempt.
        // Reuse a READY ATTEMPT_PRIVATE row prepared outside this transaction when it already
        // matches this Attempt identity (held-scope prep may insert it first).
        let existing: Option<(String, String, Option<String>, String, String)> = tx
            .query_row(
                "SELECT status, sharing_scope, owner_attempt_id, owner_task_id, runtime_id
                 FROM environments WHERE environment_id = ?1",
                params![command.environment_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(map_database_error)?;
        match existing {
            Some((status, sharing, owner_attempt, owner_task, runtime_id))
                if status == "READY"
                    && sharing == "ATTEMPT_PRIVATE"
                    && owner_attempt.as_deref() == Some(command.attempt_id.as_str())
                    && owner_task == command.task_id
                    && runtime_id == command.runtime_id =>
            {
                // Reuse the pre-prepared Attempt-private Environment.
            }
            Some(_) => {
                return Err(StoreError::Invalid(
                    "Environment already exists and is not a reusable READY ATTEMPT_PRIVATE row for this Attempt"
                        .to_owned(),
                ));
            }
            None => {
                let limits = json!({
                    "cpu_millis": 1000,
                    "memory_bytes": 268435456,
                    "storage_bytes": 67108864,
                    "max_processes": 32,
                    "max_lifetime_seconds": 300
                });
                let network = json!({
                    "mode": "NONE",
                    "allowed_domains": [],
                    "max_response_bytes": 0,
                    "max_download_bytes": 0,
                    "deny_private_networks": true
                });
                let budget = json!({
                    "max_wall_time_ms": 300000,
                    "max_cost_minor_units": null,
                    "currency": null,
                    "max_tokens": null,
                    "max_child_attempts": 0,
                    "max_concurrency": 1
                });
                let isolation = json!({
                    "filesystem": "PRIVATE_COPY",
                    "process": "NAMESPACE",
                    "network": "NONE",
                    "write_scope": {
                        "workspace_id": command.workspace_id,
                        "resource_ids": []
                    }
                });
                tx.execute(
                    "INSERT INTO environments(
                        environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                        owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                        status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                        resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                        isolation_json,created_at,updated_at,version
                     ) VALUES (
                        ?1,?2,?3,'LOCAL_WORKSPACE','ATTEMPT',?4,?5,?6,'ATTEMPT_PRIVATE',?7,?8,
                        'READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',?9,?10,?11,'EXCLUDED',
                        ?12,?13,?13,1
                     )",
                    params![
                        command.environment_id,
                        command.runtime_id,
                        attempt_private_provider_kind(),
                        command.workspace_id,
                        command.task_id,
                        command.attempt_id,
                        format!("attempt-{}-environment", command.attempt_id),
                        command.runtime_incarnation_id,
                        limits.to_string(),
                        network.to_string(),
                        budget.to_string(),
                        isolation.to_string(),
                        at,
                    ],
                )
                .map_err(map_database_error)?;
            }
        }
    }
    tx.execute(
        "INSERT INTO attempts(attempt_id,task_id,step_id,parent_attempt_id,agent_binding_id,delegation_profile_id,delegation_profile_revision,agent_session_id,runtime_id,runtime_incarnation_id,environment_id,capability_grant_ids_json,execution_lease_id,failover_class,checkpoint_ref_json,status,failure_json,started_at,settled_at,created_at,version)
         VALUES (?1,?2,?3,NULL,?4,NULL,NULL,?5,?6,?7,?8,'[]',NULL,?9,NULL,'CREATED',NULL,NULL,NULL,?10,1)",
        params![
            command.attempt_id,
            command.task_id,
            command.step_id,
            command.agent_binding_id,
            command.agent_session_id,
            command.runtime_id,
            command.runtime_incarnation_id,
            command.environment_id,
            command.failover_class,
            prepared.attempt.created_at,
        ],
    )
    .map_err(map_database_error)?;
    if let (Some(agent_session_id), Some(endpoint_id)) =
        (&command.agent_session_id, &command.endpoint_id)
    {
        tx.execute(
            "INSERT INTO agent_sessions(
                agent_session_id,workspace_id,scope_kind,conversation_id,conversation_turn_id,
                task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,
                runtime_incarnation_id,environment_id,status,started_at,last_event_at,version
             ) VALUES (
                ?1,?2,'ATTEMPT_EXECUTION',NULL,NULL,?3,?4,?5,?6,?7,?8,?9,?10,'STARTING',?11,?11,1
             )",
            params![
                agent_session_id,
                command.workspace_id,
                command.task_id,
                to_sql_i64(command.expected_task_spec_revision, "task_spec_revision")?,
                command.attempt_id,
                command.agent_binding_id,
                endpoint_id,
                command.runtime_id,
                command.runtime_incarnation_id,
                command.environment_id,
                at,
            ],
        )
        .map_err(map_database_error)?;
    }
    tx.execute(
        "INSERT INTO execution_leases(lease_id,task_id,step_id,attempt_id,runtime_id,runtime_incarnation_id,epoch,issuer_key_version,fencing_token_digest,state,checkpoint_ref_json,acquired_at,renew_by,expires_at,version)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'ACTIVE',NULL,?10,?11,?12,1)",
        params![
            command.lease_id,
            command.task_id,
            command.step_id,
            command.attempt_id,
            command.runtime_id,
            command.runtime_incarnation_id,
            to_sql_i64(prepared.lease.epoch, "lease epoch")?,
            to_sql_i64(u64::from(command.issuer_key_version), "issuer key version")?,
            command.fencing_token_digest,
            prepared.lease.acquired_at,
            prepared.lease.renew_by,
            prepared.lease.expires_at,
        ],
    )
    .map_err(map_database_error)?;
    if tx
        .execute(
            "UPDATE attempts SET execution_lease_id=?1, status='PREPARING', started_at=?2, version=1
             WHERE task_id=?3 AND attempt_id=?4 AND status='CREATED' AND execution_lease_id IS NULL",
            params![
                command.lease_id,
                prepared.attempt.started_at,
                command.task_id,
                command.attempt_id,
            ],
        )
        .map_err(map_database_error)?
        != 1
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if tx
        .execute(
            "UPDATE steps SET status='RUNNING', current_attempt_id=?1, updated_at=?2, version=?3
             WHERE task_id=?4 AND step_id=?5 AND version=?6 AND status='READY' AND current_attempt_id IS NULL",
            params![
                command.attempt_id,
                at,
                to_sql_i64(prepared.step.version, "Step version")?,
                command.task_id,
                command.step_id,
                to_sql_i64(command.expected_step_version, "Step version")?,
            ],
        )
        .map_err(map_database_error)?
        != 1
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_step_version),
            actual: None,
        });
    }
    if prepared.prior_task_status == "READY" {
        if tx
            .execute(
                "UPDATE tasks SET status='RUNNING', updated_at=?1, version=?2
                 WHERE workspace_id=?3 AND task_id=?4 AND version=?5 AND status='READY'",
                params![
                    at,
                    to_sql_i64(prepared.task.version, "Task version")?,
                    command.workspace_id,
                    command.task_id,
                    to_sql_i64(command.expected_task_version, "Task version")?,
                ],
            )
            .map_err(map_database_error)?
            != 1
        {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_task_version),
                actual: None,
            });
        }
    }
    let mut drafts = vec![
        event_draft(
            &command.events.attempt,
            &command.workspace_id,
            "Attempt",
            &command.attempt_id,
            1,
            "attempt.created.v1",
            json!({
                "attempt_id": command.attempt_id,
                "task_id": command.task_id,
                "step_id": command.step_id,
                "parent_attempt_id": Value::Null,
                "agent_binding_id": command.agent_binding_id,
                "delegation_profile_id": Value::Null,
                "delegation_profile_revision": Value::Null,
                "runtime_id": command.runtime_id,
                "runtime_incarnation_id": command.runtime_incarnation_id,
                "environment_id": command.environment_id,
                "lease_id": command.lease_id,
            }),
        ),
        event_draft(
            &command.events.lease,
            &command.workspace_id,
            "ExecutionLease",
            &command.lease_id,
            1,
            "lease.acquired.v1",
            json!({
                "lease_id": command.lease_id,
                "task_id": command.task_id,
                "step_id": command.step_id,
                "attempt_id": command.attempt_id,
                "runtime_id": command.runtime_id,
                "runtime_incarnation_id": command.runtime_incarnation_id,
                "epoch": prepared.lease.epoch.to_string(),
                "expires_at": prepared.lease.expires_at,
            }),
        ),
        event_draft(
            &command.events.step,
            &command.workspace_id,
            "Step",
            &command.step_id,
            prepared.step.version,
            "step.status.changed.v1",
            json!({
                "step_id": command.step_id,
                "task_id": command.task_id,
                "from": prepared.prior_step_status,
                "to": "RUNNING",
                "reason_code": "ATTEMPT_ADMITTED",
                "aggregate_version": prepared.step.version,
            }),
        ),
    ];
    let mut refs: Vec<&AggregateStateRef> =
        vec![&states.attempt, &states.lease, &states.step];
    if let Some(task_event) = &command.events.task_status {
        drafts.push(event_draft(
            task_event,
            &command.workspace_id,
            "Task",
            &command.task_id,
            prepared.task.version,
            "task.status.changed.v1",
            json!({
                "task_id": command.task_id,
                "from": prepared.prior_task_status,
                "to": "RUNNING",
                "reason_code": "ATTEMPT_ADMITTED",
                "actor": {"service_id": "StepAttemptCoordinator"},
                "aggregate_version": prepared.task.version,
                "blocking_conditions": prepared.task.blocking_conditions,
            }),
        ));
        refs.push(&states.task);
    }
    let events = drafts
        .into_iter()
        .zip(refs)
        .map(|(draft, state)| insert_domain_event(&tx, &draft, state))
        .collect::<Result<Vec<_>, _>>()?;
    let mut committed = storage_core::CommittedStepAttempt {
        task: prepared.task,
        step: prepared.step,
        attempt: prepared.attempt,
        lease: prepared.lease,
        budget_reservations: vec![],
        events,
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![
            command.owner_principal_id,
            command.request_id,
            request_digest,
            response_json,
            digest(response_json.as_bytes()),
            at,
        ],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    committed.replayed = false;
    Ok(committed)
}

/// Project durable child-admission facts under one SQLite read transaction. This does
/// not authorize a child or establish the external proofs below; the final writer must
/// repeat these reads when it eventually commits an admitted Attempt.
fn child_attempt_admission_snapshot(
    connection: &Connection,
    command: &AdmitStepAttempt,
) -> Result<ChildAttemptAdmissionSnapshot, StoreError> {
    let (Some(parent_id), Some(profile_id), Some(profile_revision)) = (
        command.parent_attempt_id.as_deref(),
        command.delegation_profile_id.as_deref(),
        command.delegation_profile_revision,
    ) else {
        return Err(StoreError::Invalid(
            "child-admission projection requires a parent Attempt and pinned profile revision"
                .to_owned(),
        ));
    };
    let base = admission_snapshot(connection, command)?;
    let task_view = load_task_view(connection, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?;
    let parent_attempt =
        load_attempt(connection, &command.task_id, parent_id)?.ok_or(StoreError::NotFound)?;
    let current_plan_steps = list_steps(
        connection,
        &command.workspace_id,
        &command.task_id,
        task_view.task.current_plan_revision,
    )?;
    let parent_step = current_plan_steps
        .iter()
        .find(|step| step.step_id == parent_attempt.step_id)
        .cloned();
    let parent_session = parent_attempt
        .agent_session_id
        .as_deref()
        .map(|session_id| load_agent_session(connection, &command.workspace_id, session_id))
        .transpose()?
        .flatten();
    let parent_lease = parent_attempt
        .execution_lease_id
        .as_deref()
        .map(|lease_id| load_lease(connection, lease_id))
        .transpose()?
        .flatten();
    let sqlite_now = sqlite_now(connection)?;
    let parent_lease_current = parent_lease.as_ref().is_some_and(|lease| {
        lease.state == storage_core::ExecutionLeaseState::Active
            && timestamp_unix_ms(&lease.expires_at)
                .ok()
                .zip(timestamp_unix_ms(&sqlite_now).ok())
                .is_some_and(|(expires, now)| expires > now)
    });

    // The lineage is bounded by the platform's maximum depth. Reject cycles and
    // missing ancestors as integrity errors rather than returning a partial path.
    let mut parent_ancestry = Vec::new();
    let mut current = Some(parent_attempt.clone());
    let mut seen = std::collections::HashSet::new();
    while let Some(attempt) = current {
        if !seen.insert(attempt.attempt_id.clone()) || parent_ancestry.len() > 2 {
            return Err(StoreError::Integrity(
                "child Attempt ancestry is cyclic or exceeds the platform bound".to_owned(),
            ));
        }
        parent_ancestry.push(attempt.attempt_id.clone());
        current = match attempt.parent_attempt_id.as_deref() {
            Some(ancestor_id) => Some(
                load_attempt(connection, &command.task_id, ancestor_id)?.ok_or_else(|| {
                    StoreError::Integrity("parent Attempt ancestry has a missing row".to_owned())
                })?,
            ),
            None => None,
        };
    }
    parent_ancestry.reverse();
    if parent_ancestry.len() > 3 {
        return Err(StoreError::Invalid(
            "host delegation depth exceeds the platform maximum".to_owned(),
        ));
    }

    let profile_row: Option<(String, String, i64, String, i64, i64, bool)> = connection
        .query_row(
            "SELECT p.agent_binding_id, p.status, p.current_revision, r.workspace_id,
                    r.max_concurrency, r.max_host_delegation_depth, b.enabled
             FROM delegation_profiles p
             JOIN agent_bindings b ON b.workspace_id = p.workspace_id AND b.agent_binding_id = p.agent_binding_id
             JOIN delegation_profile_revisions r
               ON r.delegation_profile_id = p.delegation_profile_id
              AND r.revision = ?3 AND r.workspace_id = p.workspace_id
             WHERE p.workspace_id = ?1 AND p.delegation_profile_id = ?2",
            params![
                command.workspace_id,
                profile_id,
                to_sql_i64(profile_revision, "DelegationProfile revision")?
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get::<_, i64>(6)? == 1,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        profile_binding,
        profile_status,
        current_revision,
        profile_workspace,
        profile_concurrency,
        profile_depth,
        binding_enabled,
    )) = profile_row
    else {
        return Err(StoreError::NotFound);
    };

    let (coworker_enabled_profile_ids, coworker_policy_json): (Vec<String>, Option<String>) =
        if let (Some(coworker_id), Some(coworker_revision)) = (
            task_view.task.origin_coworker_id.as_deref(),
            task_view.task.origin_coworker_revision,
        ) {
            let row: Option<(String, Option<String>)> = connection
                .query_row(
                    "SELECT enabled_delegation_profile_ids_json, delegation_budget_policy_json
                     FROM coworker_revisions WHERE workspace_id = ?1 AND coworker_id = ?2 AND revision = ?3",
                    params![
                        command.workspace_id,
                        coworker_id,
                        to_sql_i64(coworker_revision, "Coworker revision")?
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let (profiles_json, budget_policy) = row.ok_or_else(|| {
                StoreError::Integrity("Task's pinned Coworker revision is missing".to_owned())
            })?;
            (
                serde_json::from_str(&profiles_json)
                    .map_err(|error| StoreError::Integrity(error.to_string()))?,
                budget_policy,
            )
        } else {
            (Vec::new(), None)
        };
    let task_max_concurrency = policy_max_concurrency(
        task_view
            .current_spec_revision
            .delegation_budget_policy
            .as_ref(),
    )?;
    let coworker_max_concurrency = policy_json_max_concurrency(coworker_policy_json.as_deref())?;
    let active_task_children =
        count_active_children(connection, &command.workspace_id, &command.task_id, None)?;
    let active_profile_attempts = count_active_children(
        connection,
        &command.workspace_id,
        &command.task_id,
        Some(profile_id),
    )?;
    let parent_profile_max_delegation_depth = match (
        parent_attempt.delegation_profile_id.as_deref(),
        parent_attempt.delegation_profile_revision,
    ) {
        (Some(parent_profile_id), Some(parent_profile_revision)) => {
            let value: Option<i64> = connection
                .query_row(
                    "SELECT max_host_delegation_depth FROM delegation_profile_revisions
                     WHERE workspace_id = ?1 AND delegation_profile_id = ?2 AND revision = ?3",
                    params![
                        command.workspace_id,
                        parent_profile_id,
                        to_sql_i64(parent_profile_revision, "parent profile revision")?
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            Some(
                u8::try_from(value.ok_or_else(|| {
                    StoreError::Integrity("parent profile revision is missing".to_owned())
                })?)
                .map_err(|_| StoreError::Integrity("parent profile depth is invalid".to_owned()))?,
            )
        }
        (None, None) => None,
        _ => {
            return Err(StoreError::Integrity(
                "parent Attempt has a partial profile pin".to_owned(),
            ));
        }
    };

    Ok(ChildAttemptAdmissionSnapshot {
        task: task_view.task,
        task_spec: task_view.current_spec_revision,
        plan: base.plan,
        step: base.step,
        dependency_steps: base.dependency_steps,
        parent_attempt,
        parent_step,
        parent_session,
        parent_lease,
        parent_lease_current,
        parent_ancestry,
        parent_profile_max_delegation_depth,
        candidate_profile: DelegationProfileAdmissionProjection {
            profile_id: profile_id.to_owned(),
            workspace_id: profile_workspace,
            agent_binding_id: profile_binding,
            current_revision: from_sql_i64(current_revision, "current profile revision")?,
            requested_revision: profile_revision,
            status: profile_status,
            binding_enabled,
            max_concurrency: u8::try_from(profile_concurrency)
                .map_err(|_| StoreError::Integrity("profile concurrency is invalid".to_owned()))?,
            max_host_delegation_depth: u8::try_from(profile_depth)
                .map_err(|_| StoreError::Integrity("profile depth is invalid".to_owned()))?,
        },
        coworker_enabled_profile_ids,
        task_max_concurrency,
        coworker_max_concurrency,
        active_task_child_attempts: active_task_children,
        active_profile_attempts,
        // No durable producer currently proves any of these authority checks.
        proofs: ChildAttemptAdmissionProofs::default(),
    })
}

fn policy_max_concurrency(policy: Option<&Value>) -> Result<Option<u8>, StoreError> {
    let Some(policy) = policy else {
        return Ok(None);
    };
    parse_optional_concurrency(policy.get("max_concurrent_children"))
}

fn policy_json_max_concurrency(policy_json: Option<&str>) -> Result<Option<u8>, StoreError> {
    let Some(policy_json) = policy_json else {
        return Ok(None);
    };
    let policy: Value = serde_json::from_str(policy_json).map_err(|error| {
        StoreError::Integrity(format!("Coworker budget policy JSON is invalid: {error}"))
    })?;
    parse_optional_concurrency(policy.get("max_concurrent_children"))
}

fn parse_optional_concurrency(value: Option<&Value>) -> Result<Option<u8>, StoreError> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let Some(value) = value.as_u64() else {
        return Err(StoreError::Integrity(
            "max_concurrent_children is not an unsigned integer".to_owned(),
        ));
    };
    if !(1..=8).contains(&value) {
        return Err(StoreError::Integrity(
            "max_concurrent_children is outside the supported range".to_owned(),
        ));
    }
    Ok(Some(value as u8))
}

fn count_active_children(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
    profile_id: Option<&str>,
) -> Result<u8, StoreError> {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id
             WHERE t.workspace_id = ?1 AND a.task_id = ?2 AND a.parent_attempt_id IS NOT NULL
               AND a.status NOT IN ('COMPLETED','FAILED','ABANDONED','CANCELLED')
               AND (?3 IS NULL OR a.delegation_profile_id = ?3)",
            params![workspace_id, task_id, profile_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    u8::try_from(count).map_err(|_| {
        StoreError::Invalid(
            "active child Attempt count exceeds the bounded platform limit".to_owned(),
        )
    })
}

