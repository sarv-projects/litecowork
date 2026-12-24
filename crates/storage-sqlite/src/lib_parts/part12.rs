fn validate_task_spec_revision_commit(commit: &TaskSpecRevisionCommit) -> Result<(), StoreError> {
    let revision = &commit.task_spec_revision;
    let next_task_version = commit
        .expected_task_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
    let spec_digest = digest(&canonical_json(revision)?);
    if commit.request.principal_id.trim().is_empty()
        || commit.request.request_id.trim().is_empty()
        || commit.expected_task_version == 0
        || commit.task.task_id != revision.task_id
        || commit.task.workspace_id != revision.workspace_id
        || commit.task.current_spec_revision != revision.revision
        || commit.task.current_plan_revision.is_some()
        || commit.task.status != "READY"
        || commit.task.version != next_task_version
        || commit.task.updated_at != commit.event.recorded_at
        || revision.revision <= 1
        || revision.parent_revisions.len() != 1
        || revision.parent_revisions.first().copied() != Some(revision.revision - 1)
        || revision.objective.trim().is_empty()
        || revision.objective.len() > 32 * 1024
        || revision.created_at != commit.event.recorded_at
        || revision.authored_by.get("kind").and_then(Value::as_str) != Some("USER")
        || revision
            .authored_by
            .get("principal_id")
            .and_then(Value::as_str)
            != Some(commit.request.principal_id.as_str())
        || commit.event.workspace_id != revision.workspace_id
        || commit.event.entity_type != "Task"
        || commit.event.entity_id != revision.task_id
        || commit.event.entity_revision != next_task_version
        || commit.event.event_type != "task.spec.revised.v1"
        || !payload_has_exact_keys(
            &commit.event.payload,
            &[
                "task_id",
                "revision",
                "parent_revisions",
                "spec_digest",
                "authored_by",
            ],
        )
        || commit.event.payload.get("task_id").and_then(Value::as_str)
            != Some(revision.task_id.as_str())
        || commit.event.payload.get("revision").and_then(Value::as_u64) != Some(revision.revision)
        || commit
            .event
            .payload
            .get("parent_revisions")
            .and_then(Value::as_array)
            != Some(
                &revision
                    .parent_revisions
                    .iter()
                    .map(|parent| Value::from(*parent))
                    .collect::<Vec<_>>(),
            )
        || commit
            .event
            .payload
            .get("spec_digest")
            .and_then(Value::as_str)
            != Some(spec_digest.as_str())
        || commit.event.payload.get("authored_by") != Some(&revision.authored_by)
    {
        return Err(StoreError::Invalid(
            "TaskSpec revision commit identity or event is inconsistent".to_owned(),
        ));
    }
    for values in [
        &revision.required_outputs,
        &revision.acceptance_criteria,
        &revision.approvals_required,
    ] {
        if values.len() > 100 || values.iter().any(|value| !value.is_object()) {
            return Err(StoreError::Invalid(
                "TaskSpec revision contains an invalid structured requirement".to_owned(),
            ));
        }
    }
    if revision.constraints.len() > 100
        || revision.non_goals.len() > 100
        || revision
            .constraints
            .iter()
            .chain(&revision.non_goals)
            .any(|value| value.len() > 8192 || value.chars().any(char::is_control))
        || revision.input_refs.len() > 100
    {
        return Err(StoreError::Invalid(
            "TaskSpec revision contains an oversized field".to_owned(),
        ));
    }
    Ok(())
}

fn load_task_lead_handoff_receipt(
    connection: &Connection,
    request_scope_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedTaskLeadHandoff>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![request_scope_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((prior_digest, response_json, response_digest)) = prior else {
        return Ok(None);
    };
    if prior_digest != request_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response_json = response_json.ok_or_else(|| {
        StoreError::Integrity("Task lead handoff receipt is incomplete".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Task lead handoff receipt digest does not match".to_owned(),
        ));
    }
    serde_json::from_str(&response_json)
        .map(Some)
        .map_err(|error| StoreError::Integrity(error.to_string()))
}

fn commit_task_lead_handoff_transaction(
    connection: &mut Connection,
    commit: TaskLeadHandoffCommit,
    state_ref: AggregateStateRef,
) -> Result<CommittedTaskLeadHandoff, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&commit.request_payload)?);
    if let Some(mut receipt) = load_task_lead_handoff_receipt(
        &transaction,
        &commit.request_scope_id,
        &commit.request_id,
        &request_digest,
    )? {
        receipt.replayed = true;
        return Ok(receipt);
    }

    let policy_observation = if commit.cause == delegation_failover::POLICY_FAILOVER_CAUSE {
        let value = commit.trigger_observation.as_ref().ok_or_else(|| {
            StoreError::Invalid("policy failover requires a trigger observation".to_owned())
        })?;
        Some(delegation_failover::StoredFailoverObservation::parse(
            value,
        )?)
    } else {
        None
    };
    let request_is_canonical = commit.request_payload
        == json!({
            "workspace_id": commit.workspace_id,
            "task_id": commit.task_id,
            "request_scope_id": commit.request_scope_id,
            "expected_task_version": commit.expected_task_version,
            "expected_task_spec_revision": commit.expected_task_spec_revision,
            "target_agent_binding_id": commit.target_agent_binding_id,
            "cause": commit.cause,
            "trigger_observation": commit.trigger_observation,
        });
    let next_version = commit.expected_task_version.checked_add(1);
    let expected_event_payload = json!({
        "task_id": commit.task_id,
        "to_agent_binding_id": commit.target_agent_binding_id,
        "cause": commit.cause,
        "actor": commit.actor,
        "task_spec_revision": commit.expected_task_spec_revision,
        "aggregate_version": next_version,
        "trigger_observation": commit.trigger_observation,
    });
    let mut expected_payload_keys = vec![
        "task_id",
        "to_agent_binding_id",
        "cause",
        "actor",
        "task_spec_revision",
        "aggregate_version",
    ];
    if commit.trigger_observation.is_some() {
        expected_payload_keys.push("trigger_observation");
    }
    let event_payload_is_template =
        payload_has_exact_keys(&commit.event.payload, &expected_payload_keys)
            && expected_payload_keys
                .iter()
                .all(|key| commit.event.payload.get(*key) == expected_event_payload.get(*key));
    let expected_actor = if policy_observation.is_some() {
        json!({"service_id": commit.request_scope_id})
    } else {
        json!({"principal_id": commit.request_scope_id, "kind": "USER"})
    };
    let observation_matches_cause = match commit.cause.as_str() {
        "OWNER_REQUEST" => commit.trigger_observation.is_none(),
        delegation_failover::POLICY_FAILOVER_CAUSE => policy_observation.is_some(),
        _ => false,
    };
    let observation_source_matches_scope = policy_observation
        .as_ref()
        .is_none_or(|observation| observation.source_service_id() == commit.request_scope_id);
    if !request_is_canonical
        || commit.workspace_id.trim().is_empty()
        || commit.task_id.trim().is_empty()
        || commit.request_scope_id.trim().is_empty()
        || commit.request_id.trim().is_empty()
        || commit.expected_task_version == 0
        || commit.expected_task_spec_revision == 0
        || commit.target_agent_binding_id.trim().is_empty()
        || !observation_matches_cause
        || !observation_source_matches_scope
        || commit.actor != expected_actor
        || !event_payload_is_template
        || commit.event.workspace_id != commit.workspace_id
        || commit.event.entity_type != "Task"
        || commit.event.entity_id != commit.task_id
        || commit.event.entity_revision != next_version.unwrap_or_default()
        || commit.event.schema_version != 1
        || commit.event.event_type != "task.lead_agent.changed.v1"
        || state_ref.entity_revision != next_version.unwrap_or_default()
        || state_ref.record_schema_version != 1
    {
        return Err(StoreError::Invalid(
            "Task lead handoff commit contract is inconsistent".to_owned(),
        ));
    }

    let workspace: Option<(String, String)> = transaction
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&commit.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match workspace {
        Some((owner, status))
            if status == "ACTIVE"
                && (policy_observation.is_some() || owner == commit.request_scope_id) => {}
        Some(_) | None => return Err(StoreError::NotFound),
    }

    let current = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
        .ok_or(StoreError::NotFound)?;
    if current.task.version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(current.task.version),
        });
    }
    if current.task.current_spec_revision != commit.expected_task_spec_revision {
        return Err(StoreError::Invalid("STALE_SPEC_REVISION".to_owned()));
    }
    let previous_lead_agent_binding_id = current.task.lead_agent_binding_id.clone();
    let cause = if policy_observation.is_some() {
        lead_handoff_boundary::LeadHandoffCause::PolicyFailover
    } else {
        lead_handoff_boundary::LeadHandoffCause::OwnerRequest
    };
    lead_handoff_boundary::validate_lead_handoff_boundary(
        &transaction,
        &commit.workspace_id,
        &commit.task_id,
        &current.task.status,
        current.task.current_plan_revision,
        current.task.completed_at.as_deref(),
        &previous_lead_agent_binding_id,
        &commit.target_agent_binding_id,
        cause,
    )?;

    if let Some(observation) = policy_observation.as_ref() {
        let ordered_target = delegation_failover::validate_policy_failover_admission(
            &transaction,
            &commit.workspace_id,
            &commit.task_id,
            commit.expected_task_spec_revision,
            &previous_lead_agent_binding_id,
            &commit.event.recorded_at,
            observation,
        )?;
        if ordered_target != commit.target_agent_binding_id {
            return Err(StoreError::Invalid(
                "LEAD_FAILOVER_TARGET_NOT_NEXT_ELIGIBLE_FALLBACK".to_owned(),
            ));
        }
    }

    let target_eligible: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2 AND enabled = 1 AND lead_eligible = 1)",
        params![commit.workspace_id, commit.target_agent_binding_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !target_eligible {
        return Err(StoreError::Invalid(
            "target AgentBinding is not enabled and lead-eligible in this Workspace".to_owned(),
        ));
    }

    let next_version =
        next_version.ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
    // An owner-requested handoff applies to a Task that has not started work. An
    // automatic failover may replace the lead of a Task that is already running; its
    // active Attempts keep their own AgentBinding and ExecutionLease.
    let status_predicate = if policy_observation.is_some() {
        "status IN ('READY', 'RUNNING')"
    } else {
        "status = 'READY' AND current_plan_revision IS NULL"
    };
    let changed = transaction.execute(
        &format!(
            "UPDATE tasks SET lead_agent_binding_id = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND task_id = ?5 AND version = ?6 AND current_spec_revision = ?7 AND {status_predicate}"
        ),
        params![commit.target_agent_binding_id, commit.event.recorded_at,
            to_sql_i64(next_version, "Task version")?, commit.workspace_id, commit.task_id,
            to_sql_i64(commit.expected_task_version, "Task version")?,
            to_sql_i64(commit.expected_task_spec_revision, "TaskSpec revision")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: None,
        });
    }

    let mut task = current.task;
    task.lead_agent_binding_id = commit.target_agent_binding_id.clone();
    task.updated_at = commit.event.recorded_at.clone();
    task.version = next_version;
    let recorded_at = commit.event.recorded_at.clone();
    let mut event = commit.event;
    event.payload["from_agent_binding_id"] = Value::String(previous_lead_agent_binding_id.clone());
    let _event = insert_domain_event(&transaction, &event, &state_ref)?;
    let committed = CommittedTaskLeadHandoff {
        task,
        previous_lead_agent_binding_id,
        target_agent_binding_id: commit.target_agent_binding_id,
        task_spec_revision: commit.expected_task_spec_revision,
        aggregate_version: next_version,
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request_scope_id, commit.request_id, request_digest, response_json,
            digest(response_json.as_bytes()), recorded_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn load_task_spec_revision_receipt(
    connection: &Connection,
    principal_id: &str,
    request_id: &str,
    request_payload: &Value,
) -> Result<Option<CommittedTaskSpecRevision>, StoreError> {
    let request_digest = digest(&canonical_json(request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = connection.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![principal_id, request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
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
        StoreError::Integrity("TaskSpec idempotency receipt is incomplete".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "TaskSpec idempotency response digest does not match".to_owned(),
        ));
    }
    serde_json::from_str(&response_json)
        .map(Some)
        .map_err(|error| StoreError::Integrity(error.to_string()))
}

fn revise_task_spec_transaction(
    connection: &mut Connection,
    commit: TaskSpecRevisionCommit,
    state_ref: AggregateStateRef,
) -> Result<CommittedTaskSpecRevision, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(receipt) = load_task_spec_revision_receipt(
        &transaction,
        &commit.request.principal_id,
        &commit.request.request_id,
        &commit.request.request_payload,
    )? {
        return Ok(receipt);
    }

    let revision = &commit.task_spec_revision;
    if state_ref.entity_revision != commit.task.version || state_ref.record_schema_version != 1 {
        return Err(StoreError::Integrity(
            "TaskSpec revision aggregate-state reference is inconsistent".to_owned(),
        ));
    }
    let workspace: Option<(String, String)> = transaction
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&revision.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != commit.request.principal_id {
        return Err(StoreError::Invalid(
            "authenticated Principal does not own this Workspace".to_owned(),
        ));
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::Invalid(
            "archived Workspace is read-only".to_owned(),
        ));
    }
    let current = load_task_view(&transaction, &revision.workspace_id, &revision.task_id)?
        .ok_or(StoreError::NotFound)?;
    let resolved_policy = resolve_task_delegation_policy_snapshot(
        &transaction,
        &revision.workspace_id,
        current.task.origin_coworker_id.as_deref(),
        current.task.origin_coworker_revision,
        &revision.created_at,
        None,
        true,
    )?;
    if revision.delegation_policy_snapshot.as_ref() != Some(&resolved_policy) {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(current.task.version),
        });
    }
    if current.task.version != commit.expected_task_version
        || current.task.current_spec_revision.checked_add(1) != Some(revision.revision)
        || revision.parent_revisions.len() != 1
        || revision.parent_revisions.first().copied() != Some(current.task.current_spec_revision)
        || current.task.status != "READY"
        || current.task.current_plan_revision.is_some()
        || commit.task.lead_agent_binding_id != current.task.lead_agent_binding_id
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(current.task.version),
        });
    }
    let live_planner: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE workspace_id = ?1 AND task_id = ?2 AND scope_kind = 'TASK_PLANNING' AND status IN ('STARTING', 'ACTIVE', 'INTERRUPTING', 'CLOSING'))",
        params![revision.workspace_id, revision.task_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if live_planner {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(current.task.version),
        });
    }
    let parent_exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_spec_revisions WHERE task_id = ?1 AND workspace_id = ?2 AND revision = ?3)",
        params![revision.task_id, revision.workspace_id, to_sql_i64(current.task.current_spec_revision, "TaskSpec parent revision")?],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !parent_exists {
        return Err(StoreError::Integrity(
            "TaskSpec parent revision is missing".to_owned(),
        ));
    }

    validate_task_resource_inputs(&transaction, &revision.workspace_id, &revision.input_refs)?;
    if let Some(binding_id) = revision.preferred_lead_agent_binding_id.as_deref() {
        let eligible: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2 AND enabled = 1 AND lead_eligible = 1)",
            params![revision.workspace_id, binding_id],
            |row| row.get(0),
        ).map_err(map_database_error)?;
        if !eligible {
            return Err(StoreError::Invalid(
                "preferred lead AgentBinding is not eligible".to_owned(),
            ));
        }
    }

    insert_task_spec_revision_row(&transaction, revision)?;
    let next_task_version = commit
        .expected_task_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
    let changed = transaction.execute(
        "UPDATE tasks SET current_spec_revision = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND task_id = ?5 AND version = ?6 AND current_spec_revision = ?7 AND current_plan_revision IS NULL AND status = 'READY'",
        params![to_sql_i64(revision.revision, "TaskSpec revision")?, revision.created_at,
            to_sql_i64(next_task_version, "Task version")?, revision.workspace_id, revision.task_id,
            to_sql_i64(commit.expected_task_version, "Task version")?,
            to_sql_i64(current.task.current_spec_revision, "TaskSpec revision")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: None,
        });
    }

    let event = insert_domain_event(&transaction, &commit.event, &state_ref)?;
    let committed = CommittedTaskSpecRevision {
        revision: revision.clone(),
        task_version: next_task_version,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id,
            digest(&canonical_json(&commit.request.request_payload)?), response_json,
            digest(response_json.as_bytes()), commit.event.recorded_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn insert_task_spec_revision_row(
    transaction: &rusqlite::Transaction<'_>,
    revision: &TaskSpecRevisionRecord,
) -> Result<(), StoreError> {
    let encode = |value: &Value| -> Result<String, StoreError> {
        String::from_utf8(canonical_json(value)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))
    };
    let encode_strings = |value: &[String]| -> Result<String, StoreError> {
        let value =
            serde_json::to_value(value).map_err(|error| StoreError::Invalid(error.to_string()))?;
        String::from_utf8(canonical_json(&value)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))
    };
    let parent_json = encode(
        &serde_json::to_value(&revision.parent_revisions)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
    )?;
    let constraints_json = encode_strings(&revision.constraints)?;
    let non_goals_json = encode_strings(&revision.non_goals)?;
    let inputs_json = encode(
        &serde_json::to_value(&revision.input_refs)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
    )?;
    let outputs_json = encode(
        &serde_json::to_value(&revision.required_outputs)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
    )?;
    let criteria_json = encode(
        &serde_json::to_value(&revision.acceptance_criteria)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
    )?;
    let approvals_json = encode(
        &serde_json::to_value(&revision.approvals_required)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
    )?;
    let budget_json = revision.budget.as_ref().map(encode).transpose()?;
    let delegation_budget_json = revision
        .delegation_budget_policy
        .as_ref()
        .map(encode)
        .transpose()?;
    let failover_json = encode(&revision.lead_failover_policy)?;
    let source_refs_json = encode_strings(&revision.source_message_refs)?;
    let placement_json = encode(&revision.placement_preference)?;
    let authored_by_json = encode(&revision.authored_by)?;
    transaction.execute(
        "INSERT INTO task_spec_revisions(task_id, workspace_id, revision, parent_revisions_json, objective, task_category, constraints_json, non_goals_json, input_refs_json, workspace_instruction_revision, required_outputs_json, acceptance_criteria_json, approvals_required_json, budget_json, delegation_budget_policy_json, lead_failover_policy_json, deadline, source_message_refs_json, placement_preference, preferred_lead_agent_binding_id, authored_by_json, created_at, delegation_policy_snapshot_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![revision.task_id, revision.workspace_id, to_sql_i64(revision.revision, "TaskSpec revision")?,
            parent_json, revision.objective, revision.task_category, constraints_json, non_goals_json,
            inputs_json, revision.workspace_instruction_revision.map(|value| to_sql_i64(value, "Workspace instruction revision")).transpose()?,
            outputs_json, criteria_json, approvals_json, budget_json, delegation_budget_json, failover_json,
            revision.deadline, source_refs_json, placement_json, revision.preferred_lead_agent_binding_id,
            authored_by_json, revision.created_at,
            delegation_policy_snapshot_json(revision)?],
    ).map_err(map_database_error)?;
    Ok(())
}

#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct WorkspaceDelegationProfileRef {
    profile_id: String,
    revision: u64,
}

/// Resolve the canonical policy from immutable owner rows. Caller-supplied snapshots
/// are never treated as authority.
fn resolve_task_delegation_policy_snapshot(
    connection: &Connection,
    workspace_id: &str,
    coworker_id: Option<&str>,
    coworker_revision: Option<u64>,
    resolved_at: &str,
    historical_settings_revision: Option<u64>,
    require_current_profile_enabled: bool,
) -> Result<storage_core::ResolvedDelegationPolicySnapshot, StoreError> {
    if coworker_id.is_some() != coworker_revision.is_some() {
        return Err(StoreError::Invalid(
            "Task Coworker identity is incomplete".to_owned(),
        ));
    }
    let settings_head: Option<i64> = connection
        .query_row(
            "SELECT current_delegation_settings_revision FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    let settings_revision = historical_settings_revision
        .map(|value| to_sql_i64(value, "Workspace delegation settings revision"))
        .transpose()?
        .or(settings_head)
        .ok_or(StoreError::NotFound)?;
    let (workspace_strategy, profile_refs_json, native_policy): (String, String, String) = connection.query_row(
        "SELECT default_strategy, enabled_delegation_profile_revisions_json, native_child_model_policy
         FROM workspace_delegation_settings_revisions WHERE workspace_id = ?1 AND revision = ?2",
        params![workspace_id, settings_revision],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?.ok_or_else(|| {
        StoreError::Invalid("Workspace delegation settings revision is missing".to_owned())
    })?;
    let profile_refs: Vec<WorkspaceDelegationProfileRef> = serde_json::from_str(&profile_refs_json)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    if profile_refs.len() > 64 {
        return Err(StoreError::Integrity(
            "Workspace delegation profile ceiling exceeds 64".to_owned(),
        ));
    }
    let mut profile_revisions = std::collections::BTreeMap::new();
    for profile in profile_refs {
        if profile.profile_id.trim().is_empty()
            || profile.revision == 0
            || profile_revisions
                .insert(profile.profile_id.clone(), profile.revision)
                .is_some()
        {
            return Err(StoreError::Integrity(
                "Workspace delegation profile ceiling is malformed".to_owned(),
            ));
        }
    }

    let (source, strategy, coworker_profile_ids) = if let (Some(id), Some(revision)) =
        (coworker_id, coworker_revision)
    {
        let row: (String, String, String) = connection.query_row(
            "SELECT delegation_policy_source, delegation_strategy, enabled_delegation_profile_ids_json
             FROM coworker_revisions WHERE workspace_id = ?1 AND coworker_id = ?2 AND revision = ?3",
            params![workspace_id, id, to_sql_i64(revision, "Coworker revision")?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional().map_err(map_database_error)?.ok_or_else(|| {
            StoreError::Invalid("Task Coworker revision is unavailable".to_owned())
        })?;
        let ids: Vec<String> = serde_json::from_str(&row.2)
            .map_err(|error| StoreError::Integrity(error.to_string()))?;
        if ids.len() > 64
            || ids.iter().any(|id| id.trim().is_empty())
            || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
        {
            return Err(StoreError::Integrity(
                "Coworker profile selection is malformed".to_owned(),
            ));
        }
        match row.0.as_str() {
            "WORKSPACE_DEFAULT" if row.1 == "NATIVE_DEFAULT" && ids.is_empty() => {
                (row.0, workspace_strategy, Vec::new())
            }
            "WORKSPACE_DEFAULT" => {
                return Err(StoreError::Integrity(
                    "Workspace-default Coworker revision contains overrides".to_owned(),
                ));
            }
            "COWORKER_OVERRIDE" => (row.0, row.1, ids),
            _ => {
                return Err(StoreError::Integrity(
                    "Coworker delegation source is invalid".to_owned(),
                ));
            }
        }
    } else {
        (
            "WORKSPACE_DEFAULT".to_owned(),
            workspace_strategy.clone(),
            Vec::new(),
        )
    };
    if !matches!(
        strategy.as_str(),
        "NATIVE_DEFAULT" | "BALANCED" | "COST_SAVER" | "HOST_DELEGATION_ONLY"
    ) || !matches!(
        native_policy.as_str(),
        "AGENT_DEFAULT" | "INHERIT_PARENT_IF_SUPPORTED"
    ) {
        return Err(StoreError::Integrity(
            "delegation policy enum is invalid".to_owned(),
        ));
    }
    let selected_ids = if strategy == "NATIVE_DEFAULT" {
        if source == "COWORKER_OVERRIDE" && !coworker_profile_ids.is_empty() {
            return Err(StoreError::Invalid(
                "native-only Coworker policy cannot select worker profiles".to_owned(),
            ));
        }
        Vec::new()
    } else if source == "COWORKER_OVERRIDE" {
        coworker_profile_ids
    } else {
        profile_revisions.keys().cloned().collect()
    };
    let mut worker_profiles = Vec::with_capacity(selected_ids.len());
    for profile_id in selected_ids {
        let revision = profile_revisions.get(&profile_id).copied().ok_or_else(|| {
            StoreError::Invalid(
                "Coworker delegation selection exceeds Workspace ceiling".to_owned(),
            )
        })?;
        let profile: (String, String) = connection.query_row(
            "SELECT p.status, r.worker_model_selection_policy FROM delegation_profiles p
             JOIN delegation_profile_revisions r ON r.delegation_profile_id = p.delegation_profile_id
                AND r.workspace_id = p.workspace_id
             WHERE p.workspace_id = ?1 AND p.delegation_profile_id = ?2 AND r.revision = ?3",
            params![workspace_id, profile_id, to_sql_i64(revision, "Delegation profile revision")?],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(map_database_error)?.ok_or_else(|| {
            StoreError::Invalid("Workspace delegation profile revision is unavailable".to_owned())
        })?;
        if require_current_profile_enabled && profile.0 != "ENABLED" {
            return Err(StoreError::Invalid(
                "a pinned delegation profile is no longer enabled for new Tasks".to_owned(),
            ));
        }
        if !matches!(
            profile.1.as_str(),
            "PROFILE_CONFIGURED" | "MATCH_PARENT_IF_EXACT_ROUTE_AVAILABLE"
        ) {
            return Err(StoreError::Integrity(
                "delegation profile model-selection policy is invalid".to_owned(),
            ));
        }
        worker_profiles.push(storage_core::ResolvedDelegationPolicyWorkerProfile {
            profile_id,
            revision,
            worker_model_selection_policy: profile.1,
        });
    }
    worker_profiles.sort_by(|left, right| left.profile_id.cmp(&right.profile_id));
    Ok(storage_core::ResolvedDelegationPolicySnapshot {
        source,
        workspace_settings_revision: from_sql_i64(
            settings_revision,
            "Workspace delegation settings revision",
        )?,
        coworker_id: coworker_id.map(str::to_owned),
        coworker_revision,
        strategy,
        native_child_model_policy: native_policy,
        worker_profiles,
        resolved_at: canonicalize_utc_timestamp(resolved_at)?,
    })
}

fn delegation_policy_snapshot_json(
    revision: &TaskSpecRevisionRecord,
) -> Result<String, StoreError> {
    let snapshot = revision
        .delegation_policy_snapshot
        .as_ref()
        .ok_or_else(|| {
            StoreError::Invalid("resolved Task delegation policy is required".to_owned())
        })?;
    String::from_utf8(canonical_json(snapshot)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))
}

fn payload_has_exact_keys(payload: &Value, expected: &[&str]) -> bool {
    let Some(object) = payload.as_object() else {
        return false;
    };
    object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
}

fn validate_plan_acceptance_commit(commit: &PlanAcceptanceCommit) -> Result<(), StoreError> {
    if commit.principal_id.trim().is_empty()
        || commit.request_id.trim().is_empty()
        || commit.workspace_id.trim().is_empty()
        || commit.task_id.trim().is_empty()
        || commit.expected_task_version == 0
        || commit.expected_task_spec_revision == 0
        || commit.plan_revision.task_id != commit.task_id
        || commit.plan_revision.revision != 1
        || commit.plan_revision.task_spec_revision != commit.expected_task_spec_revision
        || commit
            .plan_revision
            .produced_by_agent_session_id
            .trim()
            .is_empty()
        || commit.plan_revision.produced_by_attempt_id.is_some()
        || commit.plan_revision.steps.len() != commit.materialized_steps.len()
        || commit.step_events.len() != commit.materialized_steps.len()
    {
        return Err(StoreError::Invalid(
            "initial plan commit identity is inconsistent".to_owned(),
        ));
    }
    if commit.plan_event.workspace_id != commit.workspace_id
        || commit.plan_event.entity_type != "Task"
        || commit.plan_event.entity_id != commit.task_id
        || commit.plan_event.entity_revision != commit.expected_task_version.saturating_add(1)
        || commit.plan_event.event_type != "task.plan.revised.v1"
        || commit.plan_event.schema_version != 1
        || !payload_has_exact_keys(
            &commit.plan_event.payload,
            &[
                "task_id",
                "revision",
                "task_spec_revision",
                "produced_by_agent_session_id",
                "step_ids",
                "aggregate_version",
            ],
        )
        || commit
            .plan_event
            .payload
            .get("task_id")
            .and_then(Value::as_str)
            != Some(commit.task_id.as_str())
        || commit
            .plan_event
            .payload
            .get("revision")
            .and_then(Value::as_u64)
            != Some(1)
        || commit
            .plan_event
            .payload
            .get("task_spec_revision")
            .and_then(Value::as_u64)
            != Some(commit.expected_task_spec_revision)
        || commit
            .plan_event
            .payload
            .get("produced_by_agent_session_id")
            .and_then(Value::as_str)
            != Some(commit.plan_revision.produced_by_agent_session_id.as_str())
        || commit
            .plan_event
            .payload
            .get("step_ids")
            .and_then(Value::as_array)
            .is_none_or(|ids| {
                ids.len() != commit.materialized_steps.len()
                    || ids
                        .iter()
                        .zip(&commit.materialized_steps)
                        .any(|(id, step)| id.as_str() != Some(step.step_id.as_str()))
            })
        || commit
            .plan_event
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(commit.expected_task_version.saturating_add(1))
        || commit.plan_event.event_id.trim().is_empty()
        || commit.plan_event.origin_runtime_id.trim().is_empty()
        || commit.plan_event.hlc_timestamp.trim().is_empty()
        || commit.plan_event.correlation_id.trim().is_empty()
        || commit.plan_event.recorded_at != commit.plan_revision.created_at
    {
        return Err(StoreError::Invalid(
            "Task plan event identity is inconsistent".to_owned(),
        ));
    }
    let planned = &commit.plan_revision.steps;
    let materialized = &commit.materialized_steps;
    let mut keys = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    let mut event_ids = std::collections::HashSet::new();
    event_ids.insert(commit.plan_event.event_id.as_str());
    for ((planned, step), event) in planned.iter().zip(materialized).zip(&commit.step_events) {
        if planned.logical_key.is_empty()
            || planned.logical_key.len() > 128
            || !planned
                .logical_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            || !keys.insert(planned.logical_key.as_str())
            || step.task_id != commit.task_id
            || step.plan_revision != 1
            || step.logical_key.as_deref() != Some(planned.logical_key.as_str())
            || step.step_id.trim().is_empty()
            || step.step_id.len() > 200
            || step.step_id.chars().any(char::is_control)
            || !ids.insert(step.step_id.as_str())
            || step.title != planned.title
            || step.objective != planned.objective
            || step.dependencies.len() != planned.depends_on_logical_keys.len()
            || step.required_capabilities != planned.required_capabilities
            || step.acceptance_criteria != planned.acceptance_criteria
            || !matches!(step.status.as_str(), "READY" | "PENDING")
            || step.status
                != if step.dependencies.is_empty() {
                    "READY"
                } else {
                    "PENDING"
                }
            || step.version != 1
            || step.current_attempt_id.is_some()
            || step.created_at != commit.plan_revision.created_at
            || step.updated_at != commit.plan_revision.created_at
            || planned.title.trim().is_empty()
            || planned.title.len() > 512
            || planned.objective.trim().is_empty()
            || planned.objective.len() > 16 * 1024
            || planned.title.chars().any(char::is_control)
            || planned.objective.chars().any(char::is_control)
            || planned.required_capabilities.iter().any(|capability| {
                !capability.is_object()
                    || capability
                        .get("semantic_requirement")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || capability
                        .get("operation_ids")
                        .and_then(Value::as_array)
                        .is_none_or(|operations| {
                            operations
                                .iter()
                                .any(|operation| operation.as_str().is_none_or(str::is_empty))
                        })
                    || capability
                        .get("resource_scope")
                        .is_some_and(|scope| !scope.is_object())
            })
            || planned.acceptance_criteria.iter().any(|criterion| {
                !criterion.is_object()
                    || criterion
                        .get("criterion_id")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || criterion
                        .get("description")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || !matches!(
                        criterion.get("required_evidence").and_then(Value::as_str),
                        Some("REPORTED" | "OBSERVED" | "VERIFIED")
                    )
                    || criterion
                        .get("mandatory")
                        .and_then(Value::as_bool)
                        .is_none()
                    || criterion
                        .get("subject_refs")
                        .is_some_and(|refs| !refs.is_array())
                    || criterion
                        .get("verifier_hint")
                        .is_some_and(|hint| !hint.is_null() && hint.as_str().is_none())
            })
            || event.workspace_id != commit.workspace_id
            || event.entity_type != "Step"
            || event.entity_id != step.step_id
            || event.entity_revision != 1
            || event.event_type != "step.created.v1"
            || event.schema_version != 1
            || !payload_has_exact_keys(
                &event.payload,
                &[
                    "step_id",
                    "task_id",
                    "plan_revision",
                    "logical_key",
                    "dependencies",
                ],
            )
            || event.payload.get("step_id").and_then(Value::as_str) != Some(step.step_id.as_str())
            || event.payload.get("task_id").and_then(Value::as_str) != Some(step.task_id.as_str())
            || event.payload.get("plan_revision").and_then(Value::as_u64) != Some(1)
            || event.payload.get("logical_key").and_then(Value::as_str)
                != Some(planned.logical_key.as_str())
            || event
                .payload
                .get("dependencies")
                .and_then(Value::as_array)
                .is_none_or(|deps| {
                    deps.len() != step.dependencies.len()
                        || deps
                            .iter()
                            .zip(&step.dependencies)
                            .any(|(dependency, expected)| {
                                dependency.as_str() != Some(expected.as_str())
                            })
                })
            || event.event_id.trim().is_empty()
            || !event_ids.insert(event.event_id.as_str())
            || event.origin_runtime_id != commit.plan_event.origin_runtime_id
            || event.hlc_timestamp.trim().is_empty()
            || event.correlation_id != commit.plan_event.correlation_id
        {
            return Err(StoreError::Invalid(
                "materialized plan Steps are inconsistent".to_owned(),
            ));
        }
    }
    let key_to_id = planned
        .iter()
        .zip(materialized)
        .map(|(proposal, step)| (proposal.logical_key.as_str(), step.step_id.as_str()))
        .collect::<std::collections::HashMap<_, _>>();
    for (proposal, step) in planned.iter().zip(materialized) {
        let expected_dependencies = proposal
            .depends_on_logical_keys
            .iter()
            .map(|key| {
                key_to_id
                    .get(key.as_str())
                    .copied()
                    .ok_or_else(|| StoreError::Invalid("plan dependency key is missing".to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if step
            .dependencies
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            != expected_dependencies
        {
            return Err(StoreError::Invalid(
                "Step dependencies do not match the proposed graph".to_owned(),
            ));
        }
    }
    let by_key = planned
        .iter()
        .map(|step| (step.logical_key.as_str(), step))
        .collect::<std::collections::HashMap<_, _>>();
    fn visit<'a>(
        key: &'a str,
        by_key: &std::collections::HashMap<&'a str, &'a storage_core::PlannedStepRecord>,
        visiting: &mut std::collections::HashSet<&'a str>,
        visited: &mut std::collections::HashSet<&'a str>,
    ) -> bool {
        if visited.contains(key) {
            return true;
        }
        if !visiting.insert(key) {
            return false;
        }
        let acyclic = by_key.get(key).is_some_and(|step| {
            let mut unique = std::collections::HashSet::new();
            step.depends_on_logical_keys.iter().all(|dependency| {
                dependency != key
                    && unique.insert(dependency.as_str())
                    && visit(dependency, by_key, visiting, visited)
            })
        });
        visiting.remove(key);
        if acyclic {
            visited.insert(key);
        }
        acyclic
    }
    let mut visiting = std::collections::HashSet::new();
    let mut visited = std::collections::HashSet::new();
    if planned.is_empty()
        || planned.len() > 100
        || !planned
            .iter()
            .all(|step| visit(&step.logical_key, &by_key, &mut visiting, &mut visited))
    {
        return Err(StoreError::Invalid(
            "initial plan is empty, oversized, or cyclic".to_owned(),
        ));
    }
    Ok(())
}

fn accept_initial_plan_transaction(
    connection: &mut Connection,
    commit: PlanAcceptanceCommit,
    task_state_ref: AggregateStateRef,
    step_state_refs: Vec<AggregateStateRef>,
) -> Result<PlanAcceptance, StoreError> {
    accept_initial_plan_transaction_inner(connection, commit, task_state_ref, step_state_refs, None)
}

/// P0-06: acceptance that atomically compares-and-consumes the staged
/// SQLite proposal inside the acceptance transaction. Receipt replay still
/// resolves first (inside the inner transaction), so an exact replay after
/// consumption returns the committed acceptance instead of conflicting.
fn accept_initial_plan_consuming_proposal_transaction(
    connection: &mut Connection,
    commit: PlanAcceptanceCommit,
    task_state_ref: AggregateStateRef,
    step_state_refs: Vec<AggregateStateRef>,
    consume: &storage_core::ConsumePendingPlanProposal,
) -> Result<PlanAcceptance, StoreError> {
    accept_initial_plan_transaction_inner(
        connection,
        commit,
        task_state_ref,
        step_state_refs,
        Some(consume),
    )
}

