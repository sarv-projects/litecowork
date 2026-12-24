fn accept_initial_plan_transaction_inner(
    connection: &mut Connection,
    commit: PlanAcceptanceCommit,
    task_state_ref: AggregateStateRef,
    step_state_refs: Vec<AggregateStateRef>,
    proposal_consume: Option<&storage_core::ConsumePendingPlanProposal>,
) -> Result<PlanAcceptance, StoreError> {
    // NOTE: aggregate state-reference consistency is checked AFTER the
    // idempotency-receipt return below. On an exact replay the wrapper
    // recomputes refs from the already-advanced Task version, so checking
    // them first would defeat receipt replay (OpenAPI submitTaskPlan
    // contract: replay returns the committed PlanAcceptance).
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&commit.request_payload)?);
    let owner: Option<(String, String)> = transaction
        .query_row(
            "SELECT w.owner_principal_id, w.status FROM workspaces w WHERE w.workspace_id = ?1",
            [&commit.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status)) = owner else {
        return Err(StoreError::NotFound);
    };
    if owner != commit.principal_id {
        return Err(StoreError::Invalid(
            "authenticated Principal does not own this Workspace".to_owned(),
        ));
    }
    let prior: Option<(String, Option<String>, Option<String>)> = transaction.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![commit.principal_id, commit.request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((prior_digest, response_json, response_digest)) = prior {
        if prior_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response_json = response_json.ok_or_else(|| {
            StoreError::Integrity("Plan idempotency receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "Plan idempotency response digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }
    if task_state_ref.entity_revision != commit.expected_task_version.saturating_add(1)
        || task_state_ref.record_schema_version != 1
        || step_state_refs.len() != commit.materialized_steps.len()
        || step_state_refs
            .iter()
            .zip(&commit.materialized_steps)
            .any(|(state, step)| {
                state.entity_revision != step.version || state.record_schema_version != 1
            })
    {
        return Err(StoreError::Invalid(
            "plan aggregate state references are inconsistent".to_owned(),
        ));
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::Invalid(
            "archived Workspace is read-only".to_owned(),
        ));
    }
    let task: Option<(i64, i64, Option<i64>, String, String)> = transaction.query_row(
        "SELECT version, current_spec_revision, current_plan_revision, status, lead_agent_binding_id
         FROM tasks WHERE workspace_id = ?1 AND task_id = ?2",
        params![commit.workspace_id, commit.task_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(map_database_error)?;
    let Some((task_version, spec_revision, current_plan_revision, task_status, lead_binding_id)) =
        task
    else {
        return Err(StoreError::NotFound);
    };
    let task_version = from_sql_i64(task_version, "Task version")?;
    let spec_revision = from_sql_i64(spec_revision, "TaskSpec revision")?;
    if task_version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(task_version),
        });
    }
    if spec_revision != commit.expected_task_spec_revision {
        return Err(StoreError::Invalid("STALE_SPEC_REVISION".to_owned()));
    }
    if current_plan_revision.is_some() || task_status != "RUNNING" {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(task_version),
        });
    }
    // Expiry is evaluated at the durable admission boundary, never against an
    // event/proposal timestamp controlled by the caller or adapter.
    let clock_now = OffsetDateTime::now_utc();
    let admission_now = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        clock_now.year(),
        u8::from(clock_now.month()),
        clock_now.day(),
        clock_now.hour(),
        clock_now.minute(),
        clock_now.second(),
        clock_now.nanosecond(),
    );
    let producer_active: bool = transaction.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM agent_sessions s
           JOIN agent_bindings b ON b.workspace_id = s.workspace_id AND b.agent_binding_id = s.agent_binding_id
           JOIN runtimes r ON r.runtime_id = s.runtime_id
           JOIN runtime_incarnations ri
             ON ri.runtime_id = r.runtime_id
            AND ri.runtime_incarnation_id = s.runtime_incarnation_id
           JOIN agent_session_host_bindings shb ON shb.agent_session_id = s.agent_session_id
           JOIN agent_host_instances h
             ON h.host_instance_id = shb.host_instance_id
            AND h.runtime_id = s.runtime_id
            AND h.runtime_incarnation_id = s.runtime_incarnation_id
            AND h.endpoint_id = s.endpoint_id
           JOIN agent_endpoints e
             ON e.endpoint_id = s.endpoint_id
            AND e.agent_profile_id = b.agent_profile_id
           JOIN agent_endpoint_bindings eb
             ON eb.endpoint_id = e.endpoint_id
            AND eb.runtime_id = s.runtime_id
            AND eb.runtime_incarnation_id = s.runtime_incarnation_id
           JOIN runtime_workspace_bindings rwb
             ON rwb.runtime_id = s.runtime_id
            AND rwb.workspace_id = s.workspace_id
            AND rwb.status = 'ACTIVE'
           WHERE s.agent_session_id = ?1 AND s.workspace_id = ?2 AND s.task_id = ?3
             AND s.task_spec_revision = ?4 AND s.scope_kind = 'TASK_PLANNING'
             AND s.status = 'ACTIVE' AND s.attempt_id IS NULL
             AND s.agent_binding_id = ?5
             AND (b.runtime_id IS NULL OR b.runtime_id = s.runtime_id)
             AND (json_extract(b.endpoint_selection_policy_json, '$.mode') <> 'PINNED_ENDPOINT'
                  OR json_extract(b.endpoint_selection_policy_json, '$.endpoint_id') = s.endpoint_id)
             AND r.current_incarnation_id = s.runtime_incarnation_id
             AND r.availability = 'ONLINE'
             AND ri.recovery_state = 'READY'
             AND h.state IN ('READY', 'BUSY')
             AND (eb.expires_at IS NULL OR eb.expires_at > ?6)
             AND EXISTS (SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR')
             AND s.runtime_id = ?7
         )",
        params![commit.plan_revision.produced_by_agent_session_id, commit.workspace_id, commit.task_id,
            to_sql_i64(commit.expected_task_spec_revision, "TaskSpec revision")?, lead_binding_id,
            admission_now, commit.plan_event.origin_runtime_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !producer_active {
        return Err(StoreError::Invalid(
            "plan producer is no longer the active lead planning session".to_owned(),
        ));
    }

    // P0-06 compare-and-consume: evaluated at the durable admission clock
    // (never the caller's timestamp) in this same IMMEDIATE transaction, so
    // a replaced/expired proposal cannot commit Steps. Any mismatch returns
    // before the plan INSERTs and the transaction rolls back untouched.
    if let Some(consume) = proposal_consume {
        let mut consume = consume.clone();
        consume.now_ms =
            i64::try_from(clock_now.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX);
        let consumed = pending_plan_proposals::consume_pending_plan_proposal_tx(
            &transaction,
            &commit.workspace_id,
            &commit.task_id,
            &consume,
        )?;
        if consumed.steps != commit.plan_revision.steps
            || consumed.agent_session_id != commit.plan_revision.produced_by_agent_session_id
        {
            return Err(StoreError::Invalid(
                "PENDING_PLAN_PROPOSAL_STEPS_MISMATCH: staged proposal does not match the submitted plan".to_owned(),
            ));
        }
    }

    let steps_json = String::from_utf8(canonical_json(&commit.plan_revision.steps)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO plan_revisions(task_id, revision, task_spec_revision, produced_by_agent_session_id, produced_by_attempt_id, steps_json, reason_for_revision, created_at)
         VALUES (?1, 1, ?2, ?3, NULL, ?4, ?5, ?6)",
        params![commit.task_id, to_sql_i64(commit.expected_task_spec_revision, "TaskSpec revision")?,
            commit.plan_revision.produced_by_agent_session_id, steps_json,
            commit.plan_revision.reason_for_revision, commit.plan_revision.created_at],
    ).map_err(map_database_error)?;
    for step in &commit.materialized_steps {
        transaction.execute(
            "INSERT INTO steps(step_id, task_id, plan_revision, logical_key, title, objective, dependencies_json, required_capabilities_json, acceptance_criteria_json, status, current_attempt_id, created_at, updated_at, version)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, ?10, ?10, 1)",
            params![step.step_id, step.task_id, step.logical_key, step.title, step.objective,
                String::from_utf8(canonical_json(&step.dependencies)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
                String::from_utf8(canonical_json(&step.required_capabilities)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
                String::from_utf8(canonical_json(&step.acceptance_criteria)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
                step.status, step.created_at],
        ).map_err(map_database_error)?;
    }
    let next_task_version = commit
        .expected_task_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
    let changed = transaction
        .execute(
            "UPDATE tasks SET current_plan_revision = 1, updated_at = ?1, version = ?2
         WHERE workspace_id = ?3 AND task_id = ?4 AND version = ?5
           AND current_spec_revision = ?6 AND current_plan_revision IS NULL AND status = 'RUNNING'",
            params![
                commit.plan_revision.created_at,
                to_sql_i64(next_task_version, "Task version")?,
                commit.workspace_id,
                commit.task_id,
                to_sql_i64(commit.expected_task_version, "Task version")?,
                to_sql_i64(commit.expected_task_spec_revision, "TaskSpec revision")?
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: None,
        });
    }

    let accepted = PlanAcceptance {
        plan_revision: commit.plan_revision.clone(),
        materialized_steps: commit.materialized_steps.clone(),
        task_version: next_task_version,
    };
    let plan_event = insert_domain_event(&transaction, &commit.plan_event, &task_state_ref)?;
    for ((event, step), state_ref) in commit
        .step_events
        .iter()
        .zip(&commit.materialized_steps)
        .zip(&step_state_refs)
    {
        if event.entity_id != step.step_id {
            return Err(StoreError::Invalid(
                "Step event order/identity mismatch".to_owned(),
            ));
        }
        insert_domain_event(&transaction, event, state_ref)?;
    }
    let response_json = String::from_utf8(canonical_json(&accepted)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.principal_id, commit.request_id, request_digest, response_json,
            digest(response_json.as_bytes()), plan_event.recorded_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(accepted)
}

fn insert_domain_event<D, S>(
    transaction: &rusqlite::Transaction<'_>,
    draft: D,
    state_ref: S,
) -> Result<storage_core::DomainEvent, StoreError>
where
    D: std::borrow::Borrow<EventDraft>,
    S: std::borrow::Borrow<AggregateStateRef>,
{
    let draft = draft.borrow();
    let state_ref = state_ref.borrow();
    if draft.schema_version != 1
        || !valid_domain_event_type(&draft.event_type)
        || draft.workspace_id.trim().is_empty()
        || draft.entity_id.trim().is_empty()
        || draft.origin_runtime_id.trim().is_empty()
        || state_ref.entity_revision != draft.entity_revision
    {
        return Err(StoreError::Invalid(
            "domain event identity/state reference is invalid".to_owned(),
        ));
    }
    transaction
        .execute(
            "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence)
         VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id)
         DO UPDATE SET last_sequence = last_sequence + 1",
            params![draft.workspace_id, draft.origin_runtime_id],
        )
        .map_err(map_database_error)?;
    let sequence: i64 = transaction.query_row(
        "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
        params![draft.workspace_id, draft.origin_runtime_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    let payload_json = String::from_utf8(canonical_json(&draft.payload)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let event = storage_core::DomainEvent {
        event_id: draft.event_id.clone(),
        workspace_id: draft.workspace_id.clone(),
        entity_type: draft.entity_type.clone(),
        entity_id: draft.entity_id.clone(),
        origin_runtime_id: draft.origin_runtime_id.clone(),
        origin_sequence: from_sql_i64(sequence, "origin sequence")?,
        entity_revision: draft.entity_revision,
        hlc_timestamp: draft.hlc_timestamp.clone(),
        correlation_id: draft.correlation_id.clone(),
        causation_id: draft.causation_id.clone(),
        schema_version: draft.schema_version,
        event_type: draft.event_type.clone(),
        payload: draft.payload.clone(),
        aggregate_state_ref: state_ref.clone(),
        recorded_at: draft.recorded_at.clone(),
        payload_digest: digest(payload_json.as_bytes()),
    };
    transaction.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![event.event_id, event.workspace_id, event.entity_type, event.entity_id,
            event.origin_runtime_id, to_sql_i64(event.origin_sequence, "origin sequence")?,
            to_sql_i64(event.entity_revision, "event revision")?, event.hlc_timestamp,
            event.correlation_id, event.causation_id, i64::from(event.schema_version),
            event.event_type, payload_json,
            String::from_utf8(canonical_json(&event.aggregate_state_ref)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            event.recorded_at, event.payload_digest],
    ).map_err(map_database_error)?;
    Ok(event)
}

fn valid_domain_event_type(event_type: &str) -> bool {
    let Some((name, version)) = event_type.rsplit_once(".v") else {
        return false;
    };
    !name.is_empty()
        && version.parse::<u32>().is_ok_and(|version| version > 0)
        && name.split('.').all(|segment| {
            !segment.is_empty()
                && segment.chars().all(|ch| {
                    ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-'
                })
        })
}

pub(crate) fn load_agent_session(
    connection: &Connection,
    workspace_id: &str,
    agent_session_id: &str,
) -> Result<Option<AgentSessionRecord>, StoreError> {
    connection.query_row(
        "SELECT agent_session_id, workspace_id, scope_kind, conversation_id, conversation_turn_id,
                task_id, task_spec_revision, attempt_id, agent_binding_id, endpoint_id, runtime_id,
                runtime_incarnation_id, configuration_digest, harness_descriptor_digest, status,
                started_at, last_event_at, closed_at, version
         FROM agent_sessions WHERE workspace_id = ?1 AND agent_session_id = ?2",
        params![workspace_id, agent_session_id],
        agent_session_from_row,
    ).optional().map_err(map_database_error)
}

fn list_starting_task_planning_sessions(
    connection: &Connection,
    workspace_id: &str,
    limit: usize,
) -> Result<Vec<AgentSessionRecord>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT agent_session_id, workspace_id, scope_kind, conversation_id, conversation_turn_id,
                task_id, task_spec_revision, attempt_id, agent_binding_id, endpoint_id, runtime_id,
                runtime_incarnation_id, configuration_digest, harness_descriptor_digest, status,
                started_at, last_event_at, closed_at, version
         FROM agent_sessions
         WHERE scope_kind = 'TASK_PLANNING' AND status = 'STARTING'
           AND workspace_id = ?1
         ORDER BY started_at, agent_session_id LIMIT ?2",
    ).map_err(map_database_error)?;
    statement
        .query_map(
            params![
                workspace_id,
                to_sql_i64(limit as u64, "AgentSession recovery page size")?
            ],
            agent_session_from_row,
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn list_starting_conversation_agent_sessions(
    connection: &Connection,
    workspace_id: &str,
    after_agent_session_id: Option<&str>,
    limit: usize,
) -> Result<Vec<AgentSessionRecord>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT agent_session_id,workspace_id,scope_kind,conversation_id,conversation_turn_id,
                    task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,
                    runtime_incarnation_id,configuration_digest,harness_descriptor_digest,status,
                    started_at,last_event_at,closed_at,version
             FROM agent_sessions
             WHERE scope_kind='CONVERSATION' AND status='STARTING' AND workspace_id=?1
               AND (?2 IS NULL OR agent_session_id COLLATE BINARY > ?2 COLLATE BINARY)
             ORDER BY agent_session_id COLLATE BINARY LIMIT ?3",
        )
        .map_err(map_database_error)?;
    statement
        .query_map(
            params![
                workspace_id,
                after_agent_session_id,
                to_sql_i64(limit as u64, "AgentSession recovery page size")?
            ],
            agent_session_from_row,
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn agent_session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentSessionRecord> {
    Ok(AgentSessionRecord {
        agent_session_id: row.get(0)?,
        workspace_id: row.get(1)?,
        scope_kind: row.get(2)?,
        conversation_id: row.get(3)?,
        conversation_turn_id: row.get(4)?,
        task_id: row.get(5)?,
        task_spec_revision: row_u64_opt(row, 6)?,
        attempt_id: row.get(7)?,
        agent_binding_id: row.get(8)?,
        endpoint_id: row.get(9)?,
        runtime_id: row.get(10)?,
        runtime_incarnation_id: row.get(11)?,
        configuration_digest: row.get(12)?,
        harness_descriptor_digest: row.get(13)?,
        status: row.get(14)?,
        started_at: row.get(15)?,
        last_event_at: row.get(16)?,
        closed_at: row.get(17)?,
        version: from_row_u64(row, 18)?,
    })
}

fn load_task_view(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
) -> Result<Option<TaskView>, StoreError> {
    let task = connection.query_row(
        "SELECT task_id, workspace_id, conversation_id, current_spec_revision, current_plan_revision,
                status, resume_status, routine_id, routine_revision, automation_id,
                automation_occurrence_id, origin_coworker_id, origin_coworker_revision,
                lead_agent_binding_id, blocking_conditions_json, priority, created_by_json,
                created_at, updated_at, completed_at, version, automation_test_run_id
         FROM tasks WHERE workspace_id = ?1 AND task_id = ?2",
        params![workspace_id, task_id],
        task_from_row,
    ).optional().map_err(map_database_error)?;
    let Some(task) = task else {
        return Ok(None);
    };
    let spec = connection.query_row(
        "SELECT task_id, workspace_id, revision, parent_revisions_json, objective, task_category,
                constraints_json, non_goals_json, input_refs_json, workspace_instruction_revision,
                required_outputs_json, acceptance_criteria_json, approvals_required_json,
                budget_json, delegation_budget_policy_json, lead_failover_policy_json, deadline,
                source_message_refs_json, placement_preference, preferred_lead_agent_binding_id,
                authored_by_json, created_at, delegation_policy_snapshot_json
         FROM task_spec_revisions WHERE task_id = ?1 AND revision = ?2",
        params![task.task_id, to_sql_i64(task.current_spec_revision, "TaskSpec revision")?],
        task_spec_from_row,
    ).optional().map_err(map_database_error)?
        .ok_or_else(|| StoreError::Integrity("Task current spec revision is missing".to_owned()))?;
    Ok(Some(TaskView {
        task,
        current_spec_revision: spec,
    }))
}

fn list_task_spec_revisions(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
) -> Result<Vec<TaskSpecRevisionRecord>, StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace_id = ?1 AND task_id = ?2)",
            params![workspace_id, task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let mut statement = connection.prepare(
        "SELECT task_id, workspace_id, revision, parent_revisions_json, objective, task_category,
                constraints_json, non_goals_json, input_refs_json, workspace_instruction_revision,
                required_outputs_json, acceptance_criteria_json, approvals_required_json,
                budget_json, delegation_budget_policy_json, lead_failover_policy_json, deadline,
                source_message_refs_json, placement_preference, preferred_lead_agent_binding_id,
                authored_by_json, created_at, delegation_policy_snapshot_json
         FROM task_spec_revisions WHERE task_id = ?1 ORDER BY revision ASC",
    ).map_err(map_database_error)?;
    statement
        .query_map([task_id], task_spec_from_row)
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn list_plan_revisions(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
) -> Result<Vec<PlanRevisionRecord>, StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace_id = ?1 AND task_id = ?2)",
            params![workspace_id, task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let mut statement = connection
        .prepare(
            "SELECT p.task_id, p.revision, p.task_spec_revision, p.produced_by_agent_session_id,
                p.produced_by_attempt_id, p.steps_json, p.reason_for_revision, p.created_at
         FROM plan_revisions p JOIN tasks t ON t.task_id = p.task_id
         WHERE t.workspace_id = ?1 AND p.task_id = ?2 ORDER BY p.revision ASC",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(params![workspace_id, task_id], |row| {
            let steps_json: String = row.get(5)?;
            let steps = serde_json::from_str(&steps_json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(PlanRevisionRecord {
                task_id: row.get(0)?,
                revision: from_row_u64(row, 1)?,
                task_spec_revision: from_row_u64(row, 2)?,
                produced_by_agent_session_id: row.get(3)?,
                produced_by_attempt_id: row.get(4)?,
                steps,
                reason_for_revision: row.get(6)?,
                created_at: row.get(7)?,
            })
        })
        .map_err(map_database_error)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn list_steps(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
    plan_revision: Option<u64>,
) -> Result<Vec<StepRecord>, StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace_id = ?1 AND task_id = ?2)",
            params![workspace_id, task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let mut statement = connection
        .prepare(
            "SELECT s.step_id, s.task_id, s.plan_revision, s.logical_key, s.title, s.objective,
                s.dependencies_json, s.required_capabilities_json, s.acceptance_criteria_json,
                s.status, s.current_attempt_id, s.created_at, s.updated_at, s.version
         FROM steps s JOIN tasks t ON t.task_id = s.task_id
         WHERE t.workspace_id = ?1 AND s.task_id = ?2 AND (?3 IS NULL OR s.plan_revision = ?3)
         ORDER BY s.plan_revision ASC, s.created_at ASC, s.step_id ASC",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                workspace_id,
                task_id,
                plan_revision
                    .map(|value| to_sql_i64(value, "PlanRevision"))
                    .transpose()?
            ],
            |row| {
                let parse_json = |index: usize| -> rusqlite::Result<Value> {
                    let text: String = row.get(index)?;
                    serde_json::from_str(&text).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            index,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                };
                let dependencies: Vec<String> =
                    serde_json::from_value(parse_json(6)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            6,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                let required_capabilities: Vec<Value> = serde_json::from_value(parse_json(7)?)
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            7,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                let acceptance_criteria: Vec<Value> = serde_json::from_value(parse_json(8)?)
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            8,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                Ok(StepRecord {
                    step_id: row.get(0)?,
                    task_id: row.get(1)?,
                    plan_revision: from_row_u64(row, 2)?,
                    logical_key: row.get(3)?,
                    title: row.get(4)?,
                    objective: row.get(5)?,
                    dependencies,
                    required_capabilities,
                    acceptance_criteria,
                    status: row.get(9)?,
                    current_attempt_id: row.get(10)?,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                    version: from_row_u64(row, 13)?,
                })
            },
        )
        .map_err(map_database_error)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn list_tasks_page(
    connection: &Connection,
    workspace_id: &str,
    status: Option<&str>,
    conversation_id: Option<&str>,
    after_created_at: Option<&str>,
    after_task_id: Option<&str>,
    limit: usize,
) -> Result<Vec<TaskSummaryRecord>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT t.task_id, t.status, s.objective, t.created_at, t.updated_at
         FROM tasks t JOIN task_spec_revisions s
           ON s.task_id = t.task_id AND s.revision = t.current_spec_revision
         WHERE t.workspace_id = ?1
           AND (?2 IS NULL OR t.status = ?2)
           AND (?3 IS NULL OR t.conversation_id = ?3)
           AND (?4 IS NULL OR t.created_at < ?4 OR (t.created_at = ?4 AND t.task_id < ?5))
         ORDER BY t.created_at DESC, t.task_id DESC LIMIT ?6",
        )
        .map_err(map_database_error)?;
    statement
        .query_map(
            params![
                workspace_id,
                status,
                conversation_id,
                after_created_at,
                after_task_id,
                to_sql_i64(limit as u64, "Task page limit")?
            ],
            |row| {
                Ok(TaskSummaryRecord {
                    task_id: row.get(0)?,
                    status: row.get(1)?,
                    objective: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            },
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    let blocking_json: String = row.get(14)?;
    let created_by_json: String = row.get(16)?;
    Ok(TaskRecord {
        task_id: row.get(0)?,
        workspace_id: row.get(1)?,
        conversation_id: row.get(2)?,
        current_spec_revision: from_row_u64(row, 3)?,
        current_plan_revision: row_u64_opt(row, 4)?,
        status: row.get(5)?,
        resume_status: row.get(6)?,
        routine_id: row.get(7)?,
        routine_revision: row_u64_opt(row, 8)?,
        automation_id: row.get(9)?,
        automation_occurrence_id: row.get(10)?,
        origin_coworker_id: row.get(11)?,
        origin_coworker_revision: row_u64_opt(row, 12)?,
        lead_agent_binding_id: row.get(13)?,
        blocking_conditions: serde_json::from_str(&blocking_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                14,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        priority: row.get(15)?,
        created_by: serde_json::from_str(&created_by_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                16,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
        completed_at: row.get(19)?,
        version: from_row_u64(row, 20)?,
        automation_test_run_id: row.get(21)?,
    })
}

fn task_spec_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskSpecRevisionRecord> {
    use rusqlite::types::Type;
    let parse = |index: usize, value: String| -> rusqlite::Result<Value> {
        serde_json::from_str(&value).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
        })
    };
    let parse_vec = |index: usize, value: String| -> rusqlite::Result<Vec<Value>> {
        serde_json::from_str(&value).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
        })
    };
    let parent_json: String = row.get(3)?;
    let constraints_json: String = row.get(6)?;
    let non_goals_json: String = row.get(7)?;
    let input_refs_json: String = row.get(8)?;
    let outputs_json: String = row.get(10)?;
    let criteria_json: String = row.get(11)?;
    let approvals_json: String = row.get(12)?;
    let budget_json: Option<String> = row.get(13)?;
    let delegation_budget_json: Option<String> = row.get(14)?;
    let failover_json: String = row.get(15)?;
    let source_refs_json: String = row.get(17)?;
    let placement_json: String = row.get(18)?;
    let authored_by_json: String = row.get(20)?;
    let delegation_policy_snapshot_json: Option<String> = row.get(22)?;
    Ok(TaskSpecRevisionRecord {
        task_id: row.get(0)?,
        workspace_id: row.get(1)?,
        revision: from_row_u64(row, 2)?,
        parent_revisions: serde_json::from_str(&parent_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
        })?,
        objective: row.get(4)?,
        task_category: row.get(5)?,
        constraints: serde_json::from_str(&constraints_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(6, Type::Text, Box::new(error))
        })?,
        non_goals: serde_json::from_str(&non_goals_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(7, Type::Text, Box::new(error))
        })?,
        input_refs: parse_vec(8, input_refs_json)?,
        workspace_instruction_revision: row_u64_opt(row, 9)?,
        required_outputs: parse_vec(10, outputs_json)?,
        acceptance_criteria: parse_vec(11, criteria_json)?,
        approvals_required: parse_vec(12, approvals_json)?,
        budget: budget_json.map(|value| parse(13, value)).transpose()?,
        delegation_budget_policy: delegation_budget_json
            .map(|value| parse(14, value))
            .transpose()?,
        lead_failover_policy: parse(15, failover_json)?,
        deadline: row.get(16)?,
        source_message_refs: serde_json::from_str(&source_refs_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(17, Type::Text, Box::new(error))
        })?,
        placement_preference: parse(18, placement_json)?,
        preferred_lead_agent_binding_id: row.get(19)?,
        authored_by: parse(20, authored_by_json)?,
        created_at: row.get(21)?,
        delegation_policy_snapshot: delegation_policy_snapshot_json
            .map(|value| {
                serde_json::from_str(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(22, Type::Text, Box::new(error))
                })
            })
            .transpose()?,
    })
}

fn from_row_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(index)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

fn row_u64_opt(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    let value: Option<i64> = row.get(index)?;
    value
        .map(|value| {
            u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
        })
        .transpose()
}

fn create_workspace_instruction_revision_transaction(
    connection: &mut Connection,
    request: WorkspaceCreateRequest,
    expected_version: u64,
    workspace: Workspace,
    instruction: WorkspaceInstructionRevisionRecord,
    draft: EventDraft,
    state_ref: AggregateStateRef,
) -> Result<CommittedWorkspaceInstructionRevision, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&request.request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![request.principal_id, request.request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((prior_digest, response_json, response_digest)) = prior {
        if prior_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response_json = response_json.ok_or_else(|| {
            StoreError::Integrity(
                "Workspace instruction idempotency receipt is incomplete".to_owned(),
            )
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "Workspace instruction idempotency response digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }
    if request.principal_id.trim().is_empty() || request.request_id.trim().is_empty() {
        return Err(StoreError::Invalid(
            "principal and request IDs must not be empty".to_owned(),
        ));
    }
    if instruction.workspace_id != workspace.workspace_id
        || draft.workspace_id != workspace.workspace_id
        || draft.entity_id != workspace.workspace_id
        || draft.entity_type != "Workspace"
        || draft.event_type != "workspace.instructions.revision.created.v1"
        || draft.entity_revision != workspace.version
        || state_ref.entity_revision != workspace.version
        || state_ref.record_schema_version != 1
        || workspace.current_instruction_revision != Some(instruction.revision)
    {
        return Err(StoreError::Invalid(
            "Workspace instruction event and aggregate are inconsistent".to_owned(),
        ));
    }

    let (actual_version, current_revision, status): (i64, Option<i64>, String) = tx
        .query_row(
            "SELECT version, current_instruction_revision, status FROM workspaces WHERE workspace_id = ?1",
            [&workspace.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    let actual_version = from_sql_i64(actual_version, "Workspace version")?;
    if actual_version != expected_version {
        return Err(StoreError::Conflict {
            expected: Some(expected_version),
            actual: Some(actual_version),
        });
    }
    if expected_version.checked_add(1) != Some(workspace.version) {
        return Err(StoreError::Invalid(
            "Workspace instruction version transition is inconsistent".to_owned(),
        ));
    }
    if status != "ACTIVE" {
        return Err(StoreError::Invalid(
            "an archived Workspace is read-only".to_owned(),
        ));
    }
    let current_revision = current_revision
        .map(|value| from_sql_i64(value, "Workspace instruction revision"))
        .transpose()?;
    let expected_revision = current_revision
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("instruction revision overflow".to_owned()))?;
    if instruction.revision != expected_revision || instruction.parent_revisions.len() > 16 {
        return Err(StoreError::Conflict {
            expected: Some(expected_version),
            actual: Some(actual_version),
        });
    }
    let mut parents = instruction.parent_revisions.clone();
    parents.sort_unstable();
    parents.dedup();
    if parents.len() != instruction.parent_revisions.len()
        || parents.contains(&0)
        || current_revision.is_some_and(|current| !parents.contains(&current))
        || (current_revision.is_none() && !parents.is_empty())
    {
        return Err(StoreError::Invalid(
            "instruction revision parents are invalid".to_owned(),
        ));
    }
    for parent in &parents {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_instruction_revisions WHERE workspace_id = ?1 AND revision = ?2)",
                params![workspace.workspace_id, to_sql_i64(*parent, "instruction parent revision")?],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if !exists {
            return Err(StoreError::Invalid(
                "instruction parent does not exist in this Workspace".to_owned(),
            ));
        }
    }

    let resource_workspace = instruction
        .content_ref
        .get("workspace_id")
        .and_then(Value::as_str);
    let resource_id = instruction
        .content_ref
        .get("resource_id")
        .and_then(Value::as_str);
    let revision_id = instruction
        .content_ref
        .get("revision_id")
        .and_then(Value::as_str);
    if resource_workspace != Some(workspace.workspace_id.as_str()) {
        return Err(StoreError::Invalid(
            "instruction ResourceRef must be pinned to this Workspace".to_owned(),
        ));
    }
    let (stored_digest, size_bytes, media_type, context_document, current_revision_id): (String, i64, String, Option<String>, Option<String>) = tx
        .query_row(
            "SELECT revision.content_digest, revision.size_bytes, revision.media_type, resource.context_document_json, resource.current_revision_id FROM resources resource JOIN resource_revisions revision ON revision.resource_id = resource.resource_id WHERE resource.workspace_id = ?1 AND resource.resource_id = ?2 AND revision.resource_revision_id = ?3",
            params![workspace.workspace_id, resource_id, revision_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    let active_context_document = match context_document {
        None => true,
        Some(metadata) => serde_json::from_str::<Value>(&metadata)
            .ok()
            .and_then(|value| {
                value
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .is_some_and(|status| status == "ACTIVE"),
    };
    if current_revision_id.as_deref() != revision_id
        || stored_digest != instruction.content_digest
        || !(0..=64 * 1024).contains(&size_bytes)
        || !media_type.starts_with("text/")
        || !active_context_document
    {
        return Err(StoreError::Invalid(
            "instruction Resource content is not eligible".to_owned(),
        ));
    }

    let parent_json = String::from_utf8(canonical_json(&instruction.parent_revisions)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let content_ref_json = String::from_utf8(canonical_json(&instruction.content_ref)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let authored_by_json = String::from_utf8(canonical_json(&instruction.authored_by)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO workspace_instruction_revisions(workspace_id, revision, parent_revisions_json, content_ref_json, content_digest, authored_by_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![workspace.workspace_id, to_sql_i64(instruction.revision, "instruction revision")?, parent_json, content_ref_json, instruction.content_digest, authored_by_json, instruction.created_at],
    ).map_err(map_database_error)?;
    let changed = tx.execute(
        "UPDATE workspaces SET name = ?1, owner_principal_id = ?2, replication_policy = ?3, current_instruction_revision = ?4, default_agent_binding_id = ?5, primary_coworker_id = ?6, hub_runtime_id = ?7, status = ?8, updated_at = ?9, version = ?10 WHERE workspace_id = ?11 AND version = ?12",
        params![workspace.name, workspace.owner_principal_id, workspace.replication_policy.as_str(), to_sql_i64(instruction.revision, "instruction revision")?, workspace.default_agent_binding_id, workspace.primary_coworker_id, workspace.hub_runtime_id, workspace.status, workspace.updated_at, to_sql_i64(workspace.version, "Workspace version")?, workspace.workspace_id, to_sql_i64(expected_version, "expected Workspace version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(expected_version),
            actual: None,
        });
    }

    tx.execute(
        "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
        params![draft.workspace_id, draft.origin_runtime_id],
    ).map_err(map_database_error)?;
    let origin_sequence: i64 = tx.query_row(
        "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
        params![draft.workspace_id, draft.origin_runtime_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    let payload_json = String::from_utf8(canonical_json(&draft.payload)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let event = DomainEvent {
        event_id: draft.event_id,
        workspace_id: draft.workspace_id,
        entity_type: draft.entity_type,
        entity_id: draft.entity_id,
        origin_runtime_id: draft.origin_runtime_id,
        origin_sequence: from_sql_i64(origin_sequence, "origin sequence")?,
        entity_revision: draft.entity_revision,
        hlc_timestamp: draft.hlc_timestamp,
        correlation_id: draft.correlation_id,
        causation_id: draft.causation_id,
        schema_version: draft.schema_version,
        event_type: draft.event_type,
        payload: draft.payload,
        aggregate_state_ref: state_ref,
        recorded_at: draft.recorded_at,
        payload_digest: digest(payload_json.as_bytes()),
    };
    tx.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![event.event_id, event.workspace_id, event.entity_type, event.entity_id, event.origin_runtime_id, to_sql_i64(event.origin_sequence, "origin sequence")?, to_sql_i64(event.entity_revision, "event revision")?, event.hlc_timestamp, event.correlation_id, event.causation_id, i64::from(event.schema_version), event.event_type, payload_json, String::from_utf8(canonical_json(&event.aggregate_state_ref)?).map_err(|error| StoreError::Invalid(error.to_string()))?, event.recorded_at, event.payload_digest],
    ).map_err(map_database_error)?;
    let committed = CommittedWorkspaceInstructionRevision {
        workspace,
        instruction_revision: instruction,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![request.principal_id, request.request_id, request_digest, response_json, digest(response_json.as_bytes()), committed.event.recorded_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn duration_as_nanos(duration: Duration) -> u64 {
    duration.as_nanos().min(u64::MAX as u128) as u64
}

fn atomic_saturating_add(counter: &AtomicU64, value: u64) {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.saturating_add(value);
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.sender.send(Command::Shutdown);
        if let Ok(mut join) = self.join.lock()
            && let Some(handle) = join.take()
        {
            let _ = handle.join();
        }
    }
}

fn validate_local_runtime_registration(
    runtime: &RuntimeRecord,
    incarnation: &RuntimeIncarnationRecord,
    observation: &RuntimeIncarnationLocalObservationRecord,
) -> Result<(), StoreError> {
    if runtime.runtime_id.trim().is_empty()
        || incarnation.runtime_incarnation_id.trim().is_empty()
        || runtime.runtime_id != incarnation.runtime_id
        || runtime.current_incarnation_id != incarnation.runtime_incarnation_id
        || observation.runtime_incarnation_id != incarnation.runtime_incarnation_id
        || runtime.availability != "RECOVERING"
        || incarnation.recovery_state != "RECOVERING"
        || incarnation.version != 1
        || incarnation.ready_at.is_some()
        || incarnation.stopped_at.is_some()
        || !(runtime.startup_policy == "MANUAL"
            || runtime.startup_policy == "LOGIN_BACKGROUND"
            || runtime.startup_policy == "ALWAYS_ON_SERVICE")
        || runtime.trust_zone != "PERSONAL_DEVICE"
        || !runtime.roles.iter().any(|role| role == "OPERATOR_ENDPOINT")
        || runtime.resource_capacity.get("sampled_at").is_none()
    {
        return Err(StoreError::Invalid(
            "local Runtime registration is inconsistent".to_owned(),
        ));
    }
    validate_timestamp(&runtime.device_identity.issued_at)?;
    validate_timestamp(&runtime.last_seen)?;
    validate_timestamp(&incarnation.process_started_at)?;
    validate_timestamp(&observation.observed_at)?;

    let public_key = runtime
        .device_identity
        .public_key
        .strip_prefix("ed25519:")
        .ok_or_else(|| StoreError::Invalid("Runtime public key encoding is invalid".to_owned()))?;
    let public_key = hex::decode(public_key)
        .map_err(|_| StoreError::Invalid("Runtime public key encoding is invalid".to_owned()))?;
    if public_key.len() != 32 || runtime.device_identity.key_version != 1 {
        return Err(StoreError::Invalid(
            "Runtime device identity is unsupported".to_owned(),
        ));
    }
    let public_key_digest = Sha256::digest(&public_key);
    if runtime.device_identity.device_id
        != format!("ed25519-sha256:{}", hex::encode(public_key_digest))
    {
        return Err(StoreError::Integrity(
            "Runtime device ID does not match its public key".to_owned(),
        ));
    }
    Ok(())
}

fn validate_runtime_state_update(update: &RuntimeIncarnationStateUpdate) -> Result<(), StoreError> {
    let expected_availability = match update.recovery_state.as_str() {
        "RECOVERING" => "RECOVERING",
        "READY" => "ONLINE",
        "DEGRADED" => "DEGRADED",
        "DRAINING" | "STOPPING" => "DRAINING",
        "STOPPED" => "OFFLINE",
        _ => {
            return Err(StoreError::Invalid(
                "Runtime lifecycle transition is unsupported".to_owned(),
            ));
        }
    };
    if update.runtime_id.trim().is_empty()
        || update.runtime_incarnation_id.trim().is_empty()
        || update.expected_version == 0
        || update.availability != expected_availability
        || (update.recovery_state == "STOPPED") != update.stopped_at.is_some()
    {
        return Err(StoreError::Invalid(
            "Runtime lifecycle update is inconsistent".to_owned(),
        ));
    }
    validate_timestamp(&update.observed_at)?;
    if let Some(stopped_at) = update.stopped_at.as_deref() {
        validate_timestamp(stopped_at)?;
    }
    Ok(())
}

fn validate_timestamp(value: &str) -> Result<(), StoreError> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map(|_| ())
        .map_err(|_| StoreError::Invalid("Runtime timestamp is invalid".to_owned()))
}

fn validate_local_runtime_workspace_enrollment(
    request: &LocalRuntimeWorkspaceEnrollmentRequest,
) -> Result<(), StoreError> {
    validate_nonempty(&[
        &request.request.principal_id,
        &request.request.request_id,
        &request.runtime_workspace_binding_id,
        &request.runtime_id,
        &request.runtime_incarnation_id,
        &request.workspace_id,
        &request.correlation_id,
    ])?;
    validate_timestamp(&request.now)?;
    canonical_json(&request.request.request_payload)?;
    if request.expected_workspace_version == 0
        || request.runtime_workspace_binding_id.len() > 256
        || request.runtime_id.len() > 256
        || request.runtime_incarnation_id.len() > 256
        || request.workspace_id.len() > 256
        || request.correlation_id.len() > 256
    {
        return Err(StoreError::Invalid(
            "local Runtime enrollment request is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn validate_local_runtime_workspace_binding_lookup(
    lookup: &LocalRuntimeWorkspaceBindingLookup,
) -> Result<(), StoreError> {
    validate_nonempty(&[
        &lookup.owner_principal_id,
        &lookup.workspace_id,
        &lookup.runtime_id,
        &lookup.runtime_incarnation_id,
    ])?;
    if lookup.owner_principal_id.len() > 256
        || lookup.workspace_id.len() > 256
        || lookup.runtime_id.len() > 256
        || lookup.runtime_incarnation_id.len() > 256
    {
        return Err(StoreError::Invalid(
            "local Runtime binding lookup is invalid".to_owned(),
        ));
    }
    Ok(())
}

