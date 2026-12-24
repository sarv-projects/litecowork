/// Parses an RFC 3339 instant and emits fixed-width UTC nanoseconds. Fixed precision and
/// a single timezone representation make SQLite's lexical keyset ordering chronological.
/// The Event HLC is intentionally separate: it is a hybrid-clock value, not wall time.
fn canonicalize_utc_timestamp(value: &str) -> Result<String, StoreError> {
    let parsed = OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| StoreError::Invalid("timestamp must be a valid RFC 3339 instant".to_owned()))?
        .to_offset(UtcOffset::UTC);
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        parsed.year(),
        u8::from(parsed.month()),
        parsed.day(),
        parsed.hour(),
        parsed.minute(),
        parsed.second(),
        parsed.nanosecond(),
    ))
}

fn validate_task_request_mapping(
    commit: &TaskCreateCommit,
    selected_binding: &str,
    effective_failover_policy: &Value,
) -> Result<(), StoreError> {
    let request = &commit.request.request_payload;
    let spec = &commit.initial_spec_revision;
    let arrays_match = [
        ("source_message_refs", json!(&spec.source_message_refs)),
        ("constraints", json!(&spec.constraints)),
        ("non_goals", json!(&spec.non_goals)),
        ("input_refs", json!(&spec.input_refs)),
        ("required_outputs", json!(&spec.required_outputs)),
        ("acceptance_criteria", json!(&spec.acceptance_criteria)),
        ("approvals_required", json!(&spec.approvals_required)),
    ]
    .into_iter()
    .all(|(field, expected)| request.get(field).cloned().unwrap_or_else(|| json!([])) == expected);

    let optional_json_matches = |field: &str, expected: Option<&Value>| match request.get(field) {
        None | Some(Value::Null) => expected.is_none(),
        Some(value) => expected == Some(value),
    };
    let optional_string_matches = |field: &str, expected: Option<&str>| match request.get(field) {
        None | Some(Value::Null) => expected.is_none(),
        Some(Value::String(value)) => expected == Some(value.as_str()),
        Some(_) => false,
    };
    let request_deadline = match request.get("deadline") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(canonicalize_utc_timestamp(value)?),
        Some(_) => {
            return Err(StoreError::Invalid(
                "Task deadline must be a timestamp or null".to_owned(),
            ));
        }
    };
    let expected_deadline = spec.deadline.as_deref();
    let placement = request
        .get("placement_preference")
        .cloned()
        .unwrap_or_else(|| json!("AUTO"));
    let failover = request
        .get("lead_failover_policy")
        .unwrap_or(effective_failover_policy);
    let expected_placement = &spec.placement_preference;
    let explicit_binding = request.get("preferred_lead_agent_binding_id");
    let explicit_binding_matches = match explicit_binding {
        None | Some(Value::Null) => true,
        Some(Value::String(value)) => value == selected_binding,
        Some(_) => false,
    };

    let match_request = arrays_match
        && optional_string_matches("task_category", spec.task_category.as_deref())
        && optional_json_matches("budget", spec.budget.as_ref())
        && optional_json_matches(
            "delegation_budget_policy",
            spec.delegation_budget_policy.as_ref(),
        )
        && request_deadline.as_deref() == expected_deadline
        && &placement == expected_placement
        && failover == &spec.lead_failover_policy
        && request.get("workspace_id").and_then(Value::as_str)
            == Some(commit.task.workspace_id.as_str())
        && request.get("objective").and_then(Value::as_str) == Some(spec.objective.as_str())
        && request.get("coworker_id").and_then(Value::as_str)
            == commit.task.origin_coworker_id.as_deref()
        && request
            .get("expected_coworker_version")
            .and_then(Value::as_u64)
            == commit.expected_coworker_version
        && explicit_binding_matches
        && spec.preferred_lead_agent_binding_id.as_deref() == Some(selected_binding);
    if !match_request {
        return Err(StoreError::Invalid(
            "CreateTask request does not match the persisted TaskSpec intent or resolved defaults"
                .to_owned(),
        ));
    }
    Ok(())
}

fn start_conversation_agent_session_transaction(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    start: ConversationAgentSessionStart,
) -> Result<CommittedAgentSession, StoreError> {
    let session = &start.session;
    let conversation_id = session.conversation_id.as_deref().ok_or_else(|| {
        StoreError::Invalid("Conversation AgentSession is missing its Conversation".to_owned())
    })?;
    let turn_id = session.conversation_turn_id.as_deref().ok_or_else(|| {
        StoreError::Invalid("Conversation AgentSession is missing its turn".to_owned())
    })?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&json!({
        "operation":"agent-session.start-conversation.v1",
        "request":&start.request.request_payload,
        "workspace_id":session.workspace_id,
        "conversation_id":conversation_id,
        "conversation_turn_id":turn_id,
        "agent_session_id":session.agent_session_id,
        "configuration_digest":session.configuration_digest,
        "harness_descriptor_digest":session.harness_descriptor_digest,
    }))?);
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
        params![start.request.principal_id,start.request.request_id],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((prior_digest, response_json, response_digest)) = prior {
        if prior_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response_json = response_json.ok_or_else(|| {
            StoreError::Integrity("Conversation AgentSession receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "Conversation AgentSession response digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }

    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id,status FROM workspaces WHERE workspace_id=?1",
            [&session.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != start.request.principal_id {
        return Err(StoreError::Invalid(
            "authenticated Principal does not own this Workspace".to_owned(),
        ));
    }
    if status != "ACTIVE" {
        return Err(StoreError::Invalid("Workspace is not active".to_owned()));
    }

    let turn: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT t.user_message_id,t.status,t.agent_session_id
               FROM conversation_turns t
               JOIN conversations c ON c.conversation_id=t.conversation_id
              WHERE c.workspace_id=?1 AND c.conversation_id=?2 AND t.turn_id=?3",
            params![session.workspace_id, conversation_id, turn_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((_user_message_id, turn_status, turn_session_id)) = turn else {
        return Err(StoreError::NotFound);
    };
    if turn_status != "OPEN" || turn_session_id.is_some() {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let active_session_exists: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM agent_sessions
                WHERE conversation_turn_id=?1 AND scope_kind='CONVERSATION'
                  AND status IN ('STARTING','ACTIVE','INTERRUPTING','CLOSING')
             )",
            [turn_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let session_id_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE agent_session_id=?1)",
            [&session.agent_session_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let event_id_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM domain_events WHERE event_id=?1)",
            [&start.event.event_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if active_session_exists || session_id_exists || event_id_exists {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let now_format = time::format_description::parse_borrowed::<1>(
        "[year]-[month]-[day]T[hour]:[minute]:[second]Z",
    )
    .map_err(|_| StoreError::Invalid("timestamp format unavailable".to_owned()))?;
    let now = time::OffsetDateTime::now_utc()
        .format(&now_format)
        .map_err(|_| StoreError::Invalid("clock unavailable".to_owned()))?;
    let host = conversations::resolve_conversation_session_host_in_transaction(
        &tx,
        &session.workspace_id,
        conversation_id,
        turn_id,
        &now,
    )?
    .ok_or_else(|| StoreError::Invalid("CONVERSATION_SESSION_HOST_UNAVAILABLE".to_owned()))?;
    if session.agent_binding_id != host.agent_binding_id
        || session.endpoint_id != host.endpoint_id
        || session.runtime_id != host.runtime_id
        || session.runtime_incarnation_id != host.runtime_incarnation_id
    {
        return Err(StoreError::Invalid(
            "Conversation AgentSession host does not match the turn-pinned eligible host"
                .to_owned(),
        ));
    }

    let bytes = canonical_json(&start.session)?;
    let blob = blobs.put(
        &session.workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecowork.agent-session+json",
    )?;
    if blob.size_bytes != bytes.len() as u64
        || blobs.get(&session.workspace_id, BlobPurpose::AggregateState, &blob)? != bytes
    {
        return Err(StoreError::Integrity(
            "AgentSession aggregate state failed blob verification".to_owned(),
        ));
    }
    let state_ref = AggregateStateRef {
        blob,
        entity_revision: session.version,
        record_schema_version: 1,
    };
    tx.execute(
        "INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,conversation_id,
          conversation_turn_id,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,
          runtime_id,runtime_incarnation_id,configuration_digest,harness_descriptor_digest,
          status,started_at,last_event_at,closed_at,version)
         VALUES (?1,?2,'CONVERSATION',?3,?4,NULL,NULL,NULL,?5,?6,?7,?8,?9,?10,
          'STARTING',?11,?11,NULL,1)",
        params![
            session.agent_session_id,
            session.workspace_id,
            conversation_id,
            turn_id,
            session.agent_binding_id,
            session.endpoint_id,
            session.runtime_id,
            session.runtime_incarnation_id,
            session.configuration_digest,
            session.harness_descriptor_digest,
            session.started_at
        ],
    )
    .map_err(map_database_error)?;
    let event = insert_domain_event(&tx, start.event, state_ref)?;
    let committed = CommittedAgentSession {
        session: start.session,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![
            start.request.principal_id,start.request.request_id,request_digest,response_json,
            digest(response_json.as_bytes()),committed.event.recorded_at
        ],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn start_task_planning_session_transaction(
    connection: &mut Connection,
    start: TaskPlanningSessionStart,
    state_ref: AggregateStateRef,
) -> Result<CommittedAgentSession, StoreError> {
    let session = &start.session;
    let task_id = session
        .task_id
        .as_deref()
        .ok_or_else(|| StoreError::Invalid("planning session Task is missing".to_owned()))?;
    let task_spec_revision = session.task_spec_revision.ok_or_else(|| {
        StoreError::Invalid("planning session TaskSpec revision is missing".to_owned())
    })?;
    if session.workspace_id.trim().is_empty()
        || session.agent_session_id.trim().is_empty()
        || start.principal_id.trim().is_empty()
        || start.request_id.trim().is_empty()
        || session.agent_binding_id.trim().is_empty()
        || session.endpoint_id.trim().is_empty()
        || session.runtime_id.trim().is_empty()
        || session.runtime_incarnation_id.trim().is_empty()
        || start.event.workspace_id != session.workspace_id
        || start.event.entity_type != "AgentSession"
        || start.event.entity_id != session.agent_session_id
        || start.event.event_type != "agent.session.starting.v1"
        || start.event.schema_version != 1
        || start.event.entity_revision != 1
        || state_ref.entity_revision != 1
        || state_ref.record_schema_version != 1
        || start.event.payload
            != json!({
                "agent_session_id": session.agent_session_id,
                "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                "agent_binding_id": session.agent_binding_id,
                "endpoint_id": session.endpoint_id,
                "runtime_id": session.runtime_id,
                "runtime_incarnation_id": session.runtime_incarnation_id,
                "task_spec_revision": task_spec_revision,
                "session_state": "STARTING",
                "reported_at": session.started_at,
            })
    {
        return Err(StoreError::Invalid(
            "Task planning session identity or starting event is inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&json!({
        "operation": "agent-session.start-task-planning.v1",
        "request": &start.request_payload,
        "workspace_id": session.workspace_id,
        "task_id": task_id,
        "expected_task_version": start.expected_task_version,
        "task_spec_revision": task_spec_revision,
        "agent_binding_id": session.agent_binding_id,
        "endpoint_id": session.endpoint_id,
        "runtime_id": session.runtime_id,
        "runtime_incarnation_id": session.runtime_incarnation_id,
    }))?);
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![start.principal_id, start.request_id],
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
            StoreError::Integrity("AgentSession idempotency receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "AgentSession idempotency response digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }
    let current: Option<(String, i64, i64, String, String)> = tx.query_row(
        "SELECT t.workspace_id, t.version, t.current_spec_revision, t.status, t.lead_agent_binding_id
         FROM tasks t WHERE t.task_id = ?1",
        [task_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(map_database_error)?;
    let Some((workspace_id, task_version, current_spec_revision, task_status, lead_binding_id)) =
        current
    else {
        return Err(StoreError::NotFound);
    };
    let task_version = from_sql_i64(task_version, "Task version")?;
    let current_spec_revision = from_sql_i64(current_spec_revision, "TaskSpec revision")?;
    if workspace_id != session.workspace_id {
        return Err(StoreError::NotFound);
    }
    if task_version != start.expected_task_version
        || current_spec_revision != task_spec_revision
        || lead_binding_id != session.agent_binding_id
    {
        return Err(StoreError::Conflict {
            expected: Some(start.expected_task_version),
            actual: Some(task_version),
        });
    }
    if !matches!(task_status.as_str(), "READY" | "RUNNING") {
        return Err(StoreError::Invalid(
            "Task is not eligible for planning session admission".to_owned(),
        ));
    }
    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&session.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((workspace_owner, workspace_status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if workspace_owner != start.principal_id {
        return Err(StoreError::Invalid(
            "authenticated Principal does not own this Workspace".to_owned(),
        ));
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::Invalid("Workspace is not active".to_owned()));
    }
    let eligible: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM agent_bindings b
           JOIN agent_endpoints e ON e.agent_profile_id = b.agent_profile_id AND e.endpoint_id = ?2
           JOIN agent_endpoint_bindings eb ON eb.endpoint_id = e.endpoint_id
           JOIN runtimes r ON r.runtime_id = eb.runtime_id
           JOIN runtime_workspace_bindings rwb
             ON rwb.runtime_id = r.runtime_id AND rwb.workspace_id = ?1
            AND rwb.status = 'ACTIVE' AND rwb.revoked_at IS NULL
           JOIN runtime_incarnations ri ON ri.runtime_id = r.runtime_id AND ri.runtime_incarnation_id = ?5
           WHERE b.workspace_id = ?1 AND b.agent_binding_id = ?3
             AND b.enabled = 1 AND b.lead_eligible = 1
             AND (b.runtime_id IS NULL OR b.runtime_id = ?4)
             AND (json_extract(b.endpoint_selection_policy_json, '$.mode') <> 'PINNED_ENDPOINT'
                  OR json_extract(b.endpoint_selection_policy_json, '$.endpoint_id') = ?2)
             AND eb.runtime_id = ?4 AND eb.runtime_incarnation_id = ?5
             AND (eb.expires_at IS NULL OR eb.expires_at > ?6)
             AND EXISTS(SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR')
             AND r.availability = 'ONLINE'
             AND r.current_incarnation_id = ?5 AND ri.recovery_state = 'READY'
         )",
        params![session.workspace_id, session.endpoint_id, session.agent_binding_id,
            session.runtime_id, session.runtime_incarnation_id, session.started_at],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !eligible {
        return Err(StoreError::Invalid(
            "AgentBinding endpoint or Runtime is not ready for planning".to_owned(),
        ));
    }
    let proof_environment_id = start
        .isolation_admission
        .as_ref()
        .map(|proof| proof.environment_id.clone())
        .ok_or_else(|| StoreError::Invalid("planning isolation admission is required".to_owned()))?;
    tx.execute(
        "INSERT INTO agent_sessions(agent_session_id, workspace_id, scope_kind, conversation_id,
          conversation_turn_id, task_id, task_spec_revision, attempt_id, agent_binding_id, endpoint_id,
          runtime_id, runtime_incarnation_id, configuration_digest, harness_descriptor_digest,
          status, started_at, last_event_at, closed_at, version, environment_id)
         VALUES (?1, ?2, 'TASK_PLANNING', NULL, NULL, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, ?10,
          'STARTING', ?11, ?11, NULL, 1, ?12)",
        params![session.agent_session_id, session.workspace_id, task_id,
            to_sql_i64(task_spec_revision, "TaskSpec revision")?, session.agent_binding_id,
            session.endpoint_id, session.runtime_id, session.runtime_incarnation_id,
            session.configuration_digest, session.harness_descriptor_digest, session.started_at,
            proof_environment_id],
    ).map_err(map_database_error)?;
    let event = insert_domain_event(&tx, start.event, state_ref)?;
    let committed = CommittedAgentSession {
        session: start.session,
        event,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![start.principal_id, start.request_id, request_digest, response_json,
            digest(response_json.as_bytes()), committed.event.recorded_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

fn mark_starting_agent_session_lost_transaction(
    connection: &mut Connection,
    transition: MarkStartingAgentSessionLost,
    next: AgentSessionRecord,
    state_ref: AggregateStateRef,
    expected_scope_kind: &str,
) -> Result<CommittedAgentSession, StoreError> {
    if transition.workspace_id != next.workspace_id
        || transition.agent_session_id != next.agent_session_id
        || transition.expected_version.checked_add(1) != Some(next.version)
        || next.scope_kind != expected_scope_kind
        || next.status != "LOST"
        || next.version != state_ref.entity_revision
        || state_ref.record_schema_version != 1
        || transition.event.workspace_id != next.workspace_id
        || transition.event.entity_type != "AgentSession"
        || transition.event.entity_id != next.agent_session_id
        || transition.event.schema_version != 1
        || transition.event.entity_revision != next.version
        || transition.event.event_type != "agent.session.lost.v1"
    {
        return Err(StoreError::Invalid(
            "AgentSession lost transition identity is inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current: Option<(String, i64)> = tx.query_row(
        "SELECT status, version FROM agent_sessions WHERE workspace_id = ?1 AND agent_session_id = ?2 AND scope_kind = ?3",
        params![transition.workspace_id, transition.agent_session_id, expected_scope_kind],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(map_database_error)?;
    let Some((status, version)) = current else {
        return Err(StoreError::NotFound);
    };
    let version = from_sql_i64(version, "AgentSession version")?;
    if status != "STARTING" || version != transition.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(transition.expected_version),
            actual: Some(version),
        });
    }
    let changed = tx.execute(
        "UPDATE agent_sessions SET status = 'LOST', last_event_at = ?1, closed_at = ?1, version = ?2
         WHERE workspace_id = ?3 AND agent_session_id = ?4 AND scope_kind = ?5
           AND status = 'STARTING' AND version = ?6",
        params![transition.occurred_at, to_sql_i64(next.version, "AgentSession version")?,
            transition.workspace_id, transition.agent_session_id, expected_scope_kind,
            to_sql_i64(transition.expected_version, "AgentSession version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(transition.expected_version),
            actual: Some(version),
        });
    }
    // Conversation recovery may settle the turn before it discovers its orphan
    // STARTING session. Release that local binding after LOST, in this same tx.
    if expected_scope_kind == "CONVERSATION" {
        tx.execute(
            "DELETE FROM agent_session_host_bindings WHERE agent_session_id=?1",
            [&transition.agent_session_id],
        )
        .map_err(map_database_error)?;
    }
    let event = insert_domain_event(&tx, transition.event, state_ref)?;
    tx.commit().map_err(map_database_error)?;
    Ok(CommittedAgentSession {
        session: next,
        event,
    })
}

fn settle_task_planning_session_transaction(
    connection: &mut Connection,
    transition: storage_core::SettleTaskPlanningSession,
    next: AgentSessionRecord,
    state_ref: AggregateStateRef,
) -> Result<CommittedAgentSession, StoreError> {
    let expected_event_type = if transition.outcome == "CLOSED" {
        "agent.session.closed.v1"
    } else {
        "agent.session.lost.v1"
    };
    if transition.workspace_id != next.workspace_id
        || transition.agent_session_id != next.agent_session_id
        || transition.expected_version.checked_add(1) != Some(next.version)
        || next.scope_kind != "TASK_PLANNING"
        || next.status != transition.outcome
        || next.version != state_ref.entity_revision
        || state_ref.record_schema_version != 1
        || transition.event.workspace_id != next.workspace_id
        || transition.event.entity_type != "AgentSession"
        || transition.event.entity_id != next.agent_session_id
        || transition.event.schema_version != 1
        || transition.event.entity_revision != next.version
        || transition.event.event_type != expected_event_type
    {
        return Err(StoreError::Invalid(
            "planning session settle identity is inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current: Option<(String, i64)> = tx
        .query_row(
            "SELECT status, version FROM agent_sessions WHERE workspace_id = ?1 AND agent_session_id = ?2 AND scope_kind = 'TASK_PLANNING'",
            params![transition.workspace_id, transition.agent_session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((status, version)) = current else {
        return Err(StoreError::NotFound);
    };
    let version = from_sql_i64(version, "AgentSession version")?;
    if status != "ACTIVE" || version != transition.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(transition.expected_version),
            actual: Some(version),
        });
    }
    let changed = tx.execute(
        "UPDATE agent_sessions SET status = ?1, last_event_at = ?2, closed_at = ?2, version = ?3
         WHERE workspace_id = ?4 AND agent_session_id = ?5 AND scope_kind = 'TASK_PLANNING'
           AND status = 'ACTIVE' AND version = ?6",
        params![
            transition.outcome,
            transition.occurred_at,
            to_sql_i64(next.version, "AgentSession version")?,
            transition.workspace_id,
            transition.agent_session_id,
            to_sql_i64(transition.expected_version, "AgentSession version")?,
        ],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(transition.expected_version),
            actual: Some(version),
        });
    }
    // Settle releases the Runtime-local host binding in the same tx.
    tx.execute(
        "DELETE FROM agent_session_host_bindings WHERE agent_session_id=?1",
        [&transition.agent_session_id],
    )
    .map_err(map_database_error)?;
    let event = insert_domain_event(&tx, transition.event, state_ref)?;
    tx.commit().map_err(map_database_error)?;
    Ok(CommittedAgentSession {
        session: next,
        event,
    })
}

fn activate_task_planning_session_transaction(
    connection: &mut Connection,
    activation: ActivateTaskPlanningSession,
    session: AgentSessionRecord,
    task: TaskView,
    session_state_ref: AggregateStateRef,
    task_state_ref: Option<AggregateStateRef>,
) -> Result<CommittedPlanningActivation, StoreError> {
    let task_id = session
        .task_id
        .as_deref()
        .ok_or_else(|| StoreError::Invalid("planning session Task is missing".to_owned()))?;
    let task_spec_revision = session
        .task_spec_revision
        .ok_or_else(|| StoreError::Invalid("planning session TaskSpec is missing".to_owned()))?;
    let task_changed = activation.task_status_event.is_some();
    if activation.workspace_id != session.workspace_id
        || activation.agent_session_id != session.agent_session_id
        || activation.expected_session_version.checked_add(1) != Some(session.version)
        || activation.expected_task_version > task.task.version
        || session.scope_kind != "TASK_PLANNING"
        || session.status != "ACTIVE"
        || session.version != session_state_ref.entity_revision
        || session_state_ref.record_schema_version != 1
        || task.task.task_id != task_id
        || task.task.workspace_id != session.workspace_id
        || task.task.current_spec_revision != task_spec_revision
        || task.task.lead_agent_binding_id != session.agent_binding_id
        || (task_changed
            && (activation.expected_task_version.checked_add(1) != Some(task.task.version)
                || task_state_ref.as_ref().is_none_or(|state_ref| {
                    state_ref.entity_revision != task.task.version
                        || state_ref.record_schema_version != 1
                })))
        || (!task_changed
            && (activation.expected_task_version != task.task.version || task_state_ref.is_some()))
    {
        return Err(StoreError::Invalid(
            "planning session activation state is inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current_session: Option<(String, i64)> = tx.query_row(
        "SELECT status, version FROM agent_sessions WHERE workspace_id = ?1 AND agent_session_id = ?2 AND scope_kind = 'TASK_PLANNING'",
        params![activation.workspace_id, activation.agent_session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(map_database_error)?;
    let Some((session_status, session_version)) = current_session else {
        return Err(StoreError::NotFound);
    };
    let session_version = from_sql_i64(session_version, "AgentSession version")?;
    if session_status != "STARTING" || session_version != activation.expected_session_version {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_session_version),
            actual: Some(session_version),
        });
    }
    let current_task: Option<(String, i64, i64, String, String)> = tx.query_row(
        "SELECT workspace_id, version, current_spec_revision, status, lead_agent_binding_id FROM tasks WHERE task_id = ?1",
        [task_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(map_database_error)?;
    let Some((workspace_id, task_version, spec_revision, task_status, lead_binding_id)) =
        current_task
    else {
        return Err(StoreError::NotFound);
    };
    let task_version = from_sql_i64(task_version, "Task version")?;
    if workspace_id != session.workspace_id
        || task_version != activation.expected_task_version
        || from_sql_i64(spec_revision, "TaskSpec revision")? != task_spec_revision
        || lead_binding_id != session.agent_binding_id
    {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_task_version),
            actual: Some(task_version),
        });
    }
    let needs_running_transition = task_status == "READY";
    if !needs_running_transition && task_status != "RUNNING" {
        return Err(StoreError::Invalid(
            "Task stopped being eligible during native startup".to_owned(),
        ));
    }
    if needs_running_transition != task_changed {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_task_version),
            actual: Some(task_version),
        });
    }
    // Native startup occurs outside this transaction. Revalidate that the host
    // and its Runtime are still ready/current before admitting the session.
    let host_ready: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM agent_host_instances h
           JOIN runtimes r ON r.runtime_id = h.runtime_id
           JOIN runtime_incarnations ri
             ON ri.runtime_id = h.runtime_id
            AND ri.runtime_incarnation_id = h.runtime_incarnation_id
           JOIN agent_bindings b ON b.agent_binding_id = ?1
           JOIN agent_endpoints e
             ON e.endpoint_id = h.endpoint_id
            AND e.agent_profile_id = b.agent_profile_id
           JOIN agent_endpoint_bindings eb
             ON eb.endpoint_id = h.endpoint_id
            AND eb.runtime_id = h.runtime_id
            AND eb.runtime_incarnation_id = h.runtime_incarnation_id
           JOIN runtime_workspace_bindings rwb
             ON rwb.runtime_id = h.runtime_id
            AND rwb.workspace_id = ?6
            AND rwb.status = 'ACTIVE'
            AND rwb.revoked_at IS NULL
           WHERE h.host_instance_id = ?2
             AND h.runtime_id = ?3
             AND h.runtime_incarnation_id = ?4
             AND h.endpoint_id = ?5
             AND b.agent_profile_id = h.agent_profile_id
             AND b.workspace_id = ?6
             AND (b.runtime_id IS NULL OR b.runtime_id = h.runtime_id)
             AND (json_extract(b.endpoint_selection_policy_json, '$.mode') <> 'PINNED_ENDPOINT'
                  OR json_extract(b.endpoint_selection_policy_json, '$.endpoint_id') = h.endpoint_id)
             AND (eb.expires_at IS NULL OR eb.expires_at > ?7)
             AND r.availability = 'ONLINE'
             AND r.current_incarnation_id = h.runtime_incarnation_id
             AND ri.recovery_state = 'READY'
             AND EXISTS(SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR')
             AND h.state IN ('READY', 'BUSY')
         )",
        params![session.agent_binding_id, activation.host_instance_id, session.runtime_id,
            session.runtime_incarnation_id, session.endpoint_id, session.workspace_id, activation.occurred_at],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !host_ready {
        return Err(StoreError::Invalid(
            "native host or Runtime is no longer ready for planning activation".to_owned(),
        ));
    }
    let session_changed = tx.execute(
        "UPDATE agent_sessions SET status = 'ACTIVE', last_event_at = ?1, version = ?2
         WHERE workspace_id = ?3 AND agent_session_id = ?4 AND status = 'STARTING' AND version = ?5",
        params![activation.occurred_at, to_sql_i64(session.version, "AgentSession version")?,
            activation.workspace_id, activation.agent_session_id,
            to_sql_i64(activation.expected_session_version, "AgentSession version")?],
    ).map_err(map_database_error)?;
    if session_changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_session_version),
            actual: Some(session_version),
        });
    }
    let host_changed = tx
        .execute(
            "UPDATE agent_host_instances SET state = 'BUSY', last_used_at = ?1, idle_since = NULL
         WHERE host_instance_id = ?2 AND runtime_id = ?3 AND runtime_incarnation_id = ?4
           AND endpoint_id = ?5 AND state IN ('READY', 'BUSY')",
            params![
                activation.occurred_at,
                activation.host_instance_id,
                session.runtime_id,
                session.runtime_incarnation_id,
                session.endpoint_id
            ],
        )
        .map_err(map_database_error)?;
    if host_changed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if needs_running_transition {
        let changed = tx
            .execute(
                "UPDATE tasks SET status = 'RUNNING', updated_at = ?1, version = ?2
             WHERE workspace_id = ?3 AND task_id = ?4 AND status = 'READY' AND version = ?5
               AND current_spec_revision = ?6 AND lead_agent_binding_id = ?7",
                params![
                    task.task.updated_at,
                    to_sql_i64(task.task.version, "Task version")?,
                    task.task.workspace_id,
                    task.task.task_id,
                    to_sql_i64(activation.expected_task_version, "Task version")?,
                    to_sql_i64(task_spec_revision, "TaskSpec revision")?,
                    session.agent_binding_id
                ],
            )
            .map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_task_version),
                actual: Some(task_version),
            });
        }
    }
    tx.execute(
        "INSERT INTO agent_session_host_bindings(agent_session_id, host_instance_id, native_session_ref, bound_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![session.agent_session_id, activation.host_instance_id,
            activation.native_session_ref, activation.occurred_at],
    ).map_err(map_database_error)?;
    let session_event = insert_domain_event(&tx, activation.session_event, session_state_ref)?;
    let task_status_event = match (activation.task_status_event, task_state_ref) {
        (Some(event), Some(state_ref)) => Some(insert_domain_event(&tx, event, state_ref)?),
        (None, None) => None,
        _ => {
            return Err(StoreError::Invalid(
                "Task status event and aggregate snapshot must be paired".to_owned(),
            ));
        }
    };
    tx.commit().map_err(map_database_error)?;
    Ok(CommittedPlanningActivation {
        session,
        session_event,
        task,
        task_status_event,
    })
}

fn activate_attempt_execution_session_transaction(
    connection: &mut Connection,
    activation: ActivateAttemptExecutionSession,
    session: AgentSessionRecord,
    attempt: AttemptRecord,
    session_state_ref: AggregateStateRef,
    attempt_state_ref: AggregateStateRef,
) -> Result<CommittedAttemptExecutionActivation, StoreError> {
    let task_id = session
        .task_id
        .as_deref()
        .ok_or_else(|| StoreError::Invalid("Attempt session Task is missing".to_owned()))?;
    let attempt_id = session
        .attempt_id
        .as_deref()
        .ok_or_else(|| StoreError::Invalid("Attempt session Attempt is missing".to_owned()))?;
    let task_spec_revision = session
        .task_spec_revision
        .ok_or_else(|| StoreError::Invalid("Attempt session TaskSpec is missing".to_owned()))?;
    if activation.workspace_id != session.workspace_id
        || activation.agent_session_id != session.agent_session_id
        || activation.expected_session_version.checked_add(1) != Some(session.version)
        || activation.expected_attempt_version.checked_add(1) != Some(attempt.version)
        || session.scope_kind != "ATTEMPT_EXECUTION"
        || session.status != "ACTIVE"
        || session.version != session_state_ref.entity_revision
        || session_state_ref.record_schema_version != 1
        || attempt.attempt_id != attempt_id
        || attempt.task_id != task_id
        || attempt.status != storage_core::AttemptState::Running
        || attempt.version != attempt_state_ref.entity_revision
        || attempt_state_ref.record_schema_version != 1
        || attempt.agent_session_id.as_deref() != Some(session.agent_session_id.as_str())
        || attempt.agent_binding_id != session.agent_binding_id
        || attempt.runtime_id != session.runtime_id
        || attempt.runtime_incarnation_id != session.runtime_incarnation_id
    {
        return Err(StoreError::Invalid(
            "Attempt-execution session activation state is inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current_session: Option<(String, i64)> = tx
        .query_row(
            "SELECT status, version FROM agent_sessions
             WHERE workspace_id = ?1 AND agent_session_id = ?2 AND scope_kind = 'ATTEMPT_EXECUTION'",
            params![activation.workspace_id, activation.agent_session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((session_status, session_version)) = current_session else {
        return Err(StoreError::NotFound);
    };
    let session_version = from_sql_i64(session_version, "AgentSession version")?;
    if session_status != "STARTING" || session_version != activation.expected_session_version {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_session_version),
            actual: Some(session_version),
        });
    }
    let current_attempt: Option<(String, i64, String, String, String, Option<String>)> = tx
        .query_row(
            "SELECT status, version, agent_binding_id, runtime_id, runtime_incarnation_id, agent_session_id
             FROM attempts WHERE task_id = ?1 AND attempt_id = ?2",
            params![task_id, attempt_id],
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
        attempt_status,
        attempt_version,
        attempt_binding,
        attempt_runtime,
        attempt_incarnation,
        attempt_session,
    )) = current_attempt
    else {
        return Err(StoreError::NotFound);
    };
    let attempt_version = from_sql_i64(attempt_version, "Attempt version")?;
    if attempt_status != "PREPARING"
        || attempt_version != activation.expected_attempt_version
        || attempt_binding != session.agent_binding_id
        || attempt_runtime != session.runtime_id
        || attempt_incarnation != session.runtime_incarnation_id
        || attempt_session.as_deref() != Some(session.agent_session_id.as_str())
    {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_attempt_version),
            actual: Some(attempt_version),
        });
    }
    let lease_live: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM execution_leases l
               WHERE l.attempt_id = ?1
                 AND l.task_id = ?2
                 AND l.step_id = ?3
                 AND l.runtime_id = ?4
                 AND l.runtime_incarnation_id = ?5
                 AND l.state = 'ACTIVE'
                 AND julianday(l.expires_at) > julianday(?6)
             )",
            params![
                attempt_id,
                task_id,
                attempt.step_id,
                session.runtime_id,
                session.runtime_incarnation_id,
                activation.occurred_at
            ],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !lease_live {
        return Err(StoreError::Invalid(
            "ExecutionLease is expired or inactive for Attempt-execution activation".to_owned(),
        ));
    }
    let step_live: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM steps
               WHERE task_id = ?1 AND step_id = ?2
                 AND status = 'RUNNING' AND current_attempt_id = ?3
             )",
            params![task_id, attempt.step_id, attempt_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !step_live {
        return Err(StoreError::Invalid(
            "Step is no longer RUNNING for Attempt-execution activation".to_owned(),
        ));
    }
    let task_live: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM tasks t
               JOIN plan_revisions pr
                 ON pr.task_id = t.task_id
                AND pr.revision = t.current_plan_revision
               WHERE t.task_id = ?1
                 AND t.workspace_id = ?2
                 AND t.status = 'RUNNING'
                 AND pr.task_spec_revision = ?3
             )",
            params![task_id, session.workspace_id, to_sql_i64(task_spec_revision, "TaskSpec revision")?],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !task_live {
        return Err(StoreError::Invalid(
            "Task stopped being eligible during Attempt-execution startup".to_owned(),
        ));
    }
    let host_ready: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM agent_host_instances h
           JOIN runtimes r ON r.runtime_id = h.runtime_id
           JOIN runtime_incarnations ri
             ON ri.runtime_id = h.runtime_id
            AND ri.runtime_incarnation_id = h.runtime_incarnation_id
           JOIN agent_bindings b ON b.agent_binding_id = ?1
           JOIN agent_endpoints e
             ON e.endpoint_id = h.endpoint_id
            AND e.agent_profile_id = b.agent_profile_id
           JOIN agent_endpoint_bindings eb
             ON eb.endpoint_id = h.endpoint_id
            AND eb.runtime_id = h.runtime_id
            AND eb.runtime_incarnation_id = h.runtime_incarnation_id
           JOIN runtime_workspace_bindings rwb
             ON rwb.runtime_id = h.runtime_id
            AND rwb.workspace_id = ?6
            AND rwb.status = 'ACTIVE'
            AND rwb.revoked_at IS NULL
           WHERE h.host_instance_id = ?2
             AND h.runtime_id = ?3
             AND h.runtime_incarnation_id = ?4
             AND h.endpoint_id = ?5
             AND b.agent_profile_id = h.agent_profile_id
             AND b.workspace_id = ?6
             AND (b.runtime_id IS NULL OR b.runtime_id = h.runtime_id)
             AND (json_extract(b.endpoint_selection_policy_json, '$.mode') <> 'PINNED_ENDPOINT'
                  OR json_extract(b.endpoint_selection_policy_json, '$.endpoint_id') = h.endpoint_id)
             AND (eb.expires_at IS NULL OR eb.expires_at > ?7)
             AND r.availability = 'ONLINE'
             AND r.current_incarnation_id = h.runtime_incarnation_id
             AND ri.recovery_state = 'READY'
             AND EXISTS(SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR')
             AND h.state IN ('READY', 'BUSY')
         )",
        params![session.agent_binding_id, activation.host_instance_id, session.runtime_id,
            session.runtime_incarnation_id, session.endpoint_id, session.workspace_id, activation.occurred_at],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !host_ready {
        return Err(StoreError::Invalid(
            "native host or Runtime is no longer ready for Attempt-execution activation".to_owned(),
        ));
    }
    let session_changed = tx
        .execute(
            "UPDATE agent_sessions SET status = 'ACTIVE', last_event_at = ?1, version = ?2
             WHERE workspace_id = ?3 AND agent_session_id = ?4 AND status = 'STARTING' AND version = ?5",
            params![
                activation.occurred_at,
                to_sql_i64(session.version, "AgentSession version")?,
                activation.workspace_id,
                activation.agent_session_id,
                to_sql_i64(activation.expected_session_version, "AgentSession version")?
            ],
        )
        .map_err(map_database_error)?;
    if session_changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_session_version),
            actual: Some(session_version),
        });
    }
    let attempt_changed = tx
        .execute(
            "UPDATE attempts SET status = 'RUNNING', version = ?1
             WHERE task_id = ?2 AND attempt_id = ?3 AND status = 'PREPARING' AND version = ?4",
            params![
                to_sql_i64(attempt.version, "Attempt version")?,
                task_id,
                attempt_id,
                to_sql_i64(activation.expected_attempt_version, "Attempt version")?
            ],
        )
        .map_err(map_database_error)?;
    if attempt_changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_attempt_version),
            actual: Some(attempt_version),
        });
    }
    let host_changed = tx
        .execute(
            "UPDATE agent_host_instances SET state = 'BUSY', last_used_at = ?1, idle_since = NULL
         WHERE host_instance_id = ?2 AND runtime_id = ?3 AND runtime_incarnation_id = ?4
           AND endpoint_id = ?5 AND state IN ('READY', 'BUSY')",
            params![
                activation.occurred_at,
                activation.host_instance_id,
                session.runtime_id,
                session.runtime_incarnation_id,
                session.endpoint_id
            ],
        )
        .map_err(map_database_error)?;
    if host_changed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    tx.execute(
        "INSERT INTO agent_session_host_bindings(agent_session_id, host_instance_id, native_session_ref, bound_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            session.agent_session_id,
            activation.host_instance_id,
            activation.native_session_ref,
            activation.occurred_at
        ],
    )
    .map_err(map_database_error)?;
    let session_event = insert_domain_event(&tx, activation.session_event, session_state_ref)?;
    let attempt_status_event =
        insert_domain_event(&tx, activation.attempt_status_event, attempt_state_ref)?;
    tx.commit().map_err(map_database_error)?;
    Ok(CommittedAttemptExecutionActivation {
        session,
        session_event,
        attempt_id: attempt.attempt_id,
        attempt_status: "RUNNING".to_owned(),
        attempt_version: attempt.version,
        attempt_status_event,
    })
}

/// The `agent_sessions` columns read by `activate_conversation_agent_session_transaction`.
type CurrentSessionRow = (
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
    String,
);

