fn admission_snapshot(
    connection: &Connection,
    command: &AdmitStepAttempt,
) -> Result<StepAttemptAdmissionSnapshot, StoreError> {
    let tx = connection;
    let (owner, workspace_status): (String, String) = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&command.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    if owner != command.owner_principal_id {
        return Err(StoreError::Invalid(
            "Workspace owner authorization failed".to_owned(),
        ));
    }
    let task = load_task_view(tx, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?
        .task;
    let plan_revision = task
        .current_plan_revision
        .ok_or_else(|| StoreError::Invalid("Task has no accepted PlanRevision".to_owned()))?;
    let plan = list_plan_revisions(tx, &command.workspace_id, &command.task_id)?
        .into_iter()
        .find(|plan| plan.revision == plan_revision)
        .ok_or_else(|| StoreError::Integrity("current PlanRevision is missing".to_owned()))?;
    let steps = list_steps(
        tx,
        &command.workspace_id,
        &command.task_id,
        Some(plan_revision),
    )?;
    if !accepted_plan_matches_steps(&plan, &steps) {
        return Err(StoreError::Integrity(
            "materialized Steps do not match the exact accepted PlanRevision".to_owned(),
        ));
    }
    let step = steps
        .iter()
        .find(|step| step.step_id == command.step_id)
        .cloned()
        .ok_or(StoreError::NotFound)?;
    let dependency_steps = step
        .dependencies
        .iter()
        .map(|dependency| {
            steps
                .iter()
                .find(|candidate| candidate.step_id == *dependency)
                .cloned()
                .ok_or_else(|| {
                    StoreError::Integrity(
                        "Step dependency is not in the accepted PlanRevision".to_owned(),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let current_epoch: u64 = tx
        .query_row(
            "SELECT COALESCE(MAX(epoch), 0) FROM execution_leases WHERE step_id = ?1",
            [&command.step_id],
            |row| from_row_u64(row, 0),
        )
        .map_err(map_database_error)?;
    let conflicting_lease = tx.query_row(
        "SELECT lease_id, task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id, epoch, issuer_key_version, fencing_token_digest, state, checkpoint_ref_json, acquired_at, renew_by, expires_at, version FROM execution_leases WHERE step_id = ?1 AND state IN ('ACTIVE','RELEASING') ORDER BY epoch DESC LIMIT 1",
        [&command.step_id], lease_from_row,
    ).optional().map_err(map_database_error)?;
    let creating_attempt_private = matches!(
        (&command.agent_session_id, &command.endpoint_id),
        (Some(_), Some(_))
    );
    let environment: Option<(String, String, String)> = tx.query_row(
        "SELECT e.runtime_id, r.current_incarnation_id, e.status FROM environments e JOIN runtimes r ON r.runtime_id = e.runtime_id WHERE e.environment_id = ?1 AND e.owner_workspace_id = ?2",
        params![command.environment_id, command.workspace_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let (environment_runtime_id, environment_incarnation, environment_status) =
        match environment {
            Some(row) => row,
            None if creating_attempt_private => (
                command.runtime_id.clone(),
                command.runtime_incarnation_id.clone(),
                "PENDING_CREATE".to_owned(),
            ),
            None => return Err(StoreError::NotFound),
        };
    let runtime_ready: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtimes r JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id JOIN runtime_workspace_bindings b ON b.runtime_id = r.runtime_id AND b.workspace_id = ?1 AND b.status = 'ACTIVE' WHERE r.runtime_id = ?2 AND r.current_incarnation_id = ?3 AND r.availability = 'ONLINE' AND i.recovery_state = 'READY' AND EXISTS(SELECT 1 FROM json_each(b.roles_json) role WHERE role.value = 'EXECUTOR'))",
        params![command.workspace_id, command.runtime_id, command.runtime_incarnation_id], |row| row.get(0),
    ).map_err(map_database_error)?;
    let binding_enabled: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2 AND enabled = 1 AND (?3 IS NOT NULL OR lead_eligible = 1))",
        params![command.workspace_id, command.agent_binding_id, command.parent_attempt_id], |row| row.get(0),
    ).map_err(map_database_error)?;
    let dependency_digest = digest(&canonical_json(&plan.steps)?);
    let checks = AttemptAdmissionChecks {
        owner_authorized: ExecutionCheck::Confirmed,
        workspace_active: if workspace_status == "ACTIVE" {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        runtime_ready: if runtime_ready {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        runtime_executor_binding: if runtime_ready {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        // Enabled/READY catalog state alone does not prove adapter compatibility,
        // an owned Environment control lease, or the required mounted inputs.
        agent_compatible: if binding_enabled {
            ExecutionCheck::Unsupported
        } else {
            ExecutionCheck::Denied
        },
        environment_available: if (environment_status == "READY"
            || (creating_attempt_private && environment_status == "PENDING_CREATE"))
            && environment_runtime_id == command.runtime_id
        {
            ExecutionCheck::Unsupported
        } else {
            ExecutionCheck::Denied
        },
        inputs_available: ExecutionCheck::Unsupported,
        policy_grants_budget: ExecutionCheck::Unsupported,
        dependency_plan_current: if task.current_plan_revision == Some(plan.revision)
            && task.current_spec_revision == plan.task_spec_revision
        {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        effects_reconciled: ExecutionCheck::Unsupported,
        mutation_fencing: ExecutionCheck::Unsupported,
        process_containment: ExecutionCheck::Unsupported,
        private_credential_delivery: ExecutionCheck::Unsupported,
        prior_attempt_settled: if step.current_attempt_id.is_none() {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Unknown
        },
        explicit_recovery_authorized: ExecutionCheck::Unsupported,
    };
    Ok(StepAttemptAdmissionSnapshot {
        task,
        plan,
        step,
        dependency_steps,
        latest_step_epoch: current_epoch,
        conflicting_lease,
        checks,
        environment_runtime_id,
        environment_runtime_incarnation_id: environment_incarnation,
        environment_id: command.environment_id.clone(),
        selected_agent_binding_id: command.agent_binding_id.clone(),
        dependency_plan_digest: dependency_digest,
        budget_admission: AttemptBudgetAdmission::Unsupported,
    })
}

fn validate_admission_rows(
    connection: &Connection,
    command: &AdmitStepAttempt,
    snapshot: &StepAttemptAdmissionSnapshot,
) -> Result<(), StoreError> {
    validate_parent_profile_tuple(
        command.parent_attempt_id.as_deref(),
        command.delegation_profile_id.as_deref(),
        command.delegation_profile_revision,
    )?;
    match (&command.agent_session_id, &command.endpoint_id) {
        (None, None) => {}
        (Some(session_id), Some(endpoint_id)) => {
            if session_id.trim().is_empty() || endpoint_id.trim().is_empty() {
                return Err(StoreError::Invalid(
                    "Attempt AgentSession identity fields must be non-empty when set".to_owned(),
                ));
            }
        }
        _ => {
            return Err(StoreError::Invalid(
                "agent_session_id and endpoint_id must both be set or both be omitted".to_owned(),
            ));
        }
    }
    if snapshot.task.version != command.expected_task_version
        || snapshot.step.version != command.expected_step_version
        || snapshot.plan.revision != command.expected_plan_revision
        || snapshot.plan.task_spec_revision != command.expected_task_spec_revision
        || snapshot.latest_step_epoch != command.expected_previous_epoch
        || snapshot.dependency_plan_digest != command.dependency_plan_digest
        || snapshot.environment_id != command.environment_id
        || snapshot.environment_runtime_id != command.runtime_id
        || snapshot.environment_runtime_incarnation_id != command.runtime_incarnation_id
        || snapshot.selected_agent_binding_id != command.agent_binding_id
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_task_version),
            actual: Some(snapshot.task.version),
        });
    }
    if snapshot.conflicting_lease.is_some() {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if !matches!(snapshot.task.status.as_str(), "READY" | "RUNNING")
        || snapshot.step.status != "READY"
    {
        return Err(StoreError::Invalid(
            "Task or Step is not currently admissible".to_owned(),
        ));
    }
    if !command.capability_grant_ids.is_empty() {
        return Err(StoreError::Invalid(
            "Attempt scoped Grants are not part of the atomic admission transaction yet".to_owned(),
        ));
    }
    if let Some(parent_id) = &command.parent_attempt_id {
        let (Some(profile_id), Some(profile_revision)) = (
            &command.delegation_profile_id,
            command.delegation_profile_revision,
        ) else {
            return Err(StoreError::Invalid(
                "delegated child Attempt requires a complete parent/profile revision tuple"
                    .to_owned(),
            ));
        };
        let parent_eligible: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts p JOIN execution_leases l ON l.lease_id = p.execution_lease_id JOIN delegation_profiles dp ON dp.delegation_profile_id = ?4 AND dp.workspace_id = ?1 AND dp.agent_binding_id = ?5 AND dp.status = 'ENABLED' AND dp.current_revision = ?6 JOIN agent_bindings b ON b.workspace_id = dp.workspace_id AND b.agent_binding_id = dp.agent_binding_id AND b.enabled = 1 JOIN delegation_profile_revisions dpr ON dpr.delegation_profile_id = dp.delegation_profile_id AND dpr.revision = ?6 AND dpr.workspace_id = ?1 JOIN tasks t ON t.task_id = p.task_id WHERE t.workspace_id = ?1 AND p.task_id = ?2 AND p.attempt_id = ?3 AND p.status = 'RUNNING' AND l.state = 'ACTIVE' AND l.expires_at > strftime('%Y-%m-%dT%H:%M:%fZ','now') AND (t.origin_coworker_id IS NULL OR EXISTS(SELECT 1 FROM coworker_revisions cr, json_each(cr.enabled_delegation_profile_ids_json) allowed WHERE cr.coworker_id = t.origin_coworker_id AND cr.revision = t.origin_coworker_revision AND allowed.value = ?4)))",
            params![command.workspace_id, command.task_id, parent_id, profile_id, command.agent_binding_id,
                to_sql_i64(profile_revision, "DelegationProfile revision")?], |row| row.get(0),
        ).map_err(map_database_error)?;
        if !parent_eligible {
            return Err(StoreError::Invalid(
                "delegated parent or pinned worker profile is no longer eligible".to_owned(),
            ));
        }
        return Ok(());
    }
    if snapshot.task.lead_agent_binding_id != command.agent_binding_id {
        return Err(StoreError::Invalid("selected lead differs from the Task's durably selected lead; perform an authorized lead handoff first".to_owned()));
    }
    if !matches!(
        command.failover_class.as_str(),
        "SAFE_PORTABLE" | "REPLAYABLE" | "HANDOFF_REQUIRED" | "LOCAL_BOUND"
    ) {
        return Err(StoreError::Invalid(
            "Attempt failover class is invalid".to_owned(),
        ));
    }
    validate_admission_event_contexts(&command.events, &command.runtime_id)?;
    // There is no durable process-containment or private-credential-delivery evidence
    // in the current schema, so no database facts can authorize starting a provider.
    let _ = connection;
    Ok(())
}

fn validate_parent_profile_tuple(
    parent_attempt_id: Option<&str>,
    profile_id: Option<&str>,
    profile_revision: Option<u64>,
) -> Result<(), StoreError> {
    match (parent_attempt_id, profile_id, profile_revision) {
        (None, None, None) | (Some(_), Some(_), Some(_)) => Ok(()),
        _ => Err(StoreError::Invalid(
            "parent Attempt and DelegationProfile ID/revision must be supplied together".to_owned(),
        )),
    }
}

fn accepted_plan_matches_steps(
    plan: &storage_core::PlanRevisionRecord,
    steps: &[storage_core::StepRecord],
) -> bool {
    if plan.steps.len() != steps.len() {
        return false;
    }
    let by_key = steps
        .iter()
        .filter_map(|step| step.logical_key.as_deref().map(|key| (key, step)))
        .collect::<std::collections::HashMap<_, _>>();
    if by_key.len() != plan.steps.len() {
        return false;
    }
    plan.steps.iter().all(|planned| {
        let Some(step) = by_key.get(planned.logical_key.as_str()) else {
            return false;
        };
        let expected_dependencies = planned
            .depends_on_logical_keys
            .iter()
            .map(|key| by_key.get(key.as_str()).map(|step| step.step_id.as_str()))
            .collect::<Option<Vec<_>>>();
        expected_dependencies.as_ref().is_some_and(|dependencies| {
            step.task_id == plan.task_id
                && step.plan_revision == plan.revision
                && step.title == planned.title
                && step.objective == planned.objective
                && step.required_capabilities == planned.required_capabilities
                && step.acceptance_criteria == planned.acceptance_criteria
                && step
                    .dependencies
                    .iter()
                    .map(String::as_str)
                    .eq(dependencies.iter().copied())
        })
    })
}

fn validate_admission_event_contexts(
    events: &storage_core::AttemptAdmissionEvents,
    runtime_id: &str,
) -> Result<(), StoreError> {
    let all = [&events.attempt, &events.lease, &events.step]
        .into_iter()
        .chain(events.task_status.iter())
        .chain(events.budget.iter())
        .collect::<Vec<_>>();
    if all.len() < 3 || all.len() > 36 {
        return Err(StoreError::Invalid(
            "Attempt event set is incomplete or oversized".to_owned(),
        ));
    }
    let first = all[0];
    let mut ids = std::collections::HashSet::new();
    for event in all {
        if event.origin_runtime_id != runtime_id
            || !ids.insert(event.event_id.as_str())
            || event.correlation_id != first.correlation_id
            || event.hlc_timestamp != first.hlc_timestamp
            || canonicalize_utc_timestamp(&event.recorded_at)? != event.recorded_at
        {
            return Err(StoreError::Invalid(
                "Attempt event contexts are not canonical and mutually bound".to_owned(),
            ));
        }
        validate_timestamp(&event.hlc_timestamp)?;
        if event.causation_id.as_ref().is_some_and(|value| {
            value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control)
        }) {
            return Err(StoreError::Invalid(
                "Attempt event causation ID is invalid".to_owned(),
            ));
        }
    }
    Ok(())
}

fn lease_snapshot(
    connection: &Connection,
    command: &ExecutionLeaseCommand,
) -> Result<ExecutionLeaseMutationSnapshot, StoreError> {
    let task = load_task_view(connection, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?
        .task;
    let step = list_steps(connection, &command.workspace_id, &command.task_id, None)?
        .into_iter()
        .find(|step| step.step_id == command.step_id)
        .ok_or(StoreError::NotFound)?;
    let attempt = load_attempt(connection, &command.task_id, &command.attempt_id)?
        .ok_or(StoreError::NotFound)?;
    let lease = load_lease(connection, &command.lease_id)?.ok_or(StoreError::NotFound)?;
    let latest_step_epoch: u64 = connection
        .query_row(
            "SELECT COALESCE(MAX(epoch),0) FROM execution_leases WHERE step_id = ?1",
            [&command.step_id],
            |row| from_row_u64(row, 0),
        )
        .map_err(map_database_error)?;
    let now = sqlite_now(connection)?;
    let now_unix_ms = timestamp_unix_ms(&now)?;
    let expires_at_unix_ms = timestamp_unix_ms(&lease.expires_at)?;
    let renew_by_unix_ms = timestamp_unix_ms(&lease.renew_by)?;
    Ok(ExecutionLeaseMutationSnapshot {
        task,
        step,
        attempt,
        lease,
        latest_step_epoch,
        now_unix_ms,
        expires_at_unix_ms,
        renew_by_unix_ms,
        authenticated_runtime: ExecutionCheck::Unsupported,
        credential_verified: ExecutionCheck::Unsupported,
        runtime_current: ExecutionCheck::Unsupported,
        mutation_fencing: ExecutionCheck::Unsupported,
        writer_quiescence: ExecutionCheck::Unsupported,
        invocations_settled: ExecutionCheck::Unsupported,
        effects_reconciled: ExecutionCheck::Unsupported,
    })
}
fn validate_lease_identity(
    command: &ExecutionLeaseCommand,
    snapshot: &ExecutionLeaseMutationSnapshot,
) -> Result<(), StoreError> {
    if snapshot.task.workspace_id != command.workspace_id
        || snapshot.task.task_id != command.task_id
        || snapshot.step.step_id != command.step_id
        || snapshot.step.current_attempt_id.as_deref() != Some(command.attempt_id.as_str())
        || snapshot.attempt.attempt_id != command.attempt_id
        || snapshot.lease.lease_id != command.lease_id
        || snapshot.lease.attempt_id != command.attempt_id
        || snapshot.lease.runtime_id != command.runtime_id
        || snapshot.lease.runtime_incarnation_id != command.runtime_incarnation_id
        || snapshot.lease.epoch != command.expected_epoch
    {
        return Err(StoreError::Invalid(
            "lease identity or fencing epoch does not match".to_owned(),
        ));
    }
    if snapshot.task.version != command.expected_task_version
        || snapshot.attempt.version != command.expected_attempt_version
        || snapshot.lease.version != command.expected_lease_version
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_lease_version),
            actual: Some(snapshot.lease.version),
        });
    }
    Err(StoreError::Invalid(
        "private Runtime control authorization receipt is absent from SQLite".to_owned(),
    ))
}

pub(crate) fn load_attempt(
    connection: &Connection,
    task_id: &str,
    attempt_id: &str,
) -> Result<Option<storage_core::AttemptRecord>, StoreError> {
    connection.query_row("SELECT attempt_id, task_id, step_id, parent_attempt_id, agent_binding_id, delegation_profile_id, delegation_profile_revision, agent_session_id, runtime_id, runtime_incarnation_id, environment_id, capability_grant_ids_json, execution_lease_id, failover_class, checkpoint_ref_json, status, failure_json, started_at, settled_at, created_at, version FROM attempts WHERE task_id = ?1 AND attempt_id = ?2",
        params![task_id,attempt_id], attempt_from_row).optional().map_err(map_database_error)
}
fn load_lease(
    connection: &Connection,
    lease_id: &str,
) -> Result<Option<storage_core::ExecutionLeaseRecord>, StoreError> {
    connection.query_row("SELECT lease_id, task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id, epoch, issuer_key_version, fencing_token_digest, state, checkpoint_ref_json, acquired_at, renew_by, expires_at, version FROM execution_leases WHERE lease_id = ?1", [lease_id], lease_from_row).optional().map_err(map_database_error)
}
fn attempt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<storage_core::AttemptRecord> {
    let grants: String = row.get(11)?;
    let checkpoint: Option<String> = row.get(14)?;
    let failure: Option<String> = row.get(16)?;
    let status: String = row.get(15)?;
    Ok(storage_core::AttemptRecord {
        attempt_id: row.get(0)?,
        task_id: row.get(1)?,
        step_id: row.get(2)?,
        parent_attempt_id: row.get(3)?,
        agent_binding_id: row.get(4)?,
        delegation_profile_id: row.get(5)?,
        delegation_profile_revision: row_u64_opt(row, 6)?,
        agent_session_id: row.get(7)?,
        runtime_id: row.get(8)?,
        runtime_incarnation_id: row.get(9)?,
        environment_id: row.get(10)?,
        capability_grant_ids: serde_json::from_str(&grants).map_err(|e| decode_error(11, e))?,
        execution_lease_id: row.get(12)?,
        failover_class: row.get(13)?,
        checkpoint_ref: checkpoint
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| decode_error(14, e))?,
        status: serde_json::from_str(&format!("\"{status}\"")).map_err(|e| decode_error(15, e))?,
        failure: failure
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| decode_error(16, e))?,
        started_at: row.get(17)?,
        settled_at: row.get(18)?,
        created_at: row.get(19)?,
        version: from_row_u64(row, 20)?,
    })
}
fn lease_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<storage_core::ExecutionLeaseRecord> {
    let checkpoint: Option<String> = row.get(10)?;
    let state: String = row.get(9)?;
    Ok(storage_core::ExecutionLeaseRecord {
        lease_id: row.get(0)?,
        task_id: row.get(1)?,
        step_id: row.get(2)?,
        attempt_id: row.get(3)?,
        runtime_id: row.get(4)?,
        runtime_incarnation_id: row.get(5)?,
        epoch: from_row_u64(row, 6)?,
        issuer_key_version: u32::try_from(from_row_u64(row, 7)?).map_err(|e| decode_error(7, e))?,
        fencing_token_digest: row.get(8)?,
        state: serde_json::from_str(&format!("\"{state}\"")).map_err(|e| decode_error(9, e))?,
        checkpoint_ref: checkpoint
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| decode_error(10, e))?,
        acquired_at: row.get(11)?,
        renew_by: row.get(12)?,
        expires_at: row.get(13)?,
        version: from_row_u64(row, 14)?,
    })
}
fn decode_error(
    index: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(error))
}
fn sqlite_now(connection: &Connection) -> Result<String, StoreError> {
    let value: String = connection
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
            row.get(0)
        })
        .map_err(map_database_error)?;
    canonicalize_utc_timestamp(&value)
}
fn timestamp_unix_ms(value: &str) -> Result<u64, StoreError> {
    let parsed = OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| StoreError::Integrity("invalid stored execution timestamp".to_owned()))?;
    u64::try_from(parsed.unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| StoreError::Integrity("execution timestamp predates epoch".to_owned()))
}

include!("../execution_tests.rs");
