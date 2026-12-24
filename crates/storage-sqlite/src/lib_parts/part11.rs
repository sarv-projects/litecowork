fn activate_conversation_agent_session_transaction(
    connection: &mut Connection,
    activation: ActivateConversationAgentSession,
    session: AgentSessionRecord,
    turn: storage_core::conversation::ConversationTurn,
    session_state_ref: AggregateStateRef,
    turn_state_ref: AggregateStateRef,
) -> Result<CommittedConversationActivation, StoreError> {
    let conversation_id = session.conversation_id.as_deref().ok_or_else(|| {
        StoreError::Invalid("Conversation session has no Conversation".to_owned())
    })?;
    let turn_id = session
        .conversation_turn_id
        .as_deref()
        .ok_or_else(|| StoreError::Invalid("Conversation session has no turn".to_owned()))?;
    if activation.workspace_id != session.workspace_id
        || activation.agent_session_id != session.agent_session_id
        || activation.expected_session_version.checked_add(1) != Some(session.version)
        || activation.expected_turn_version.checked_add(1) != Some(turn.version)
        || session.scope_kind != "CONVERSATION"
        || session.status != "ACTIVE"
        || session_state_ref.entity_revision != session.version
        || session_state_ref.record_schema_version != 1
        || turn.conversation_id != conversation_id
        || turn.turn_id != turn_id
        || turn.status != storage_core::conversation::ConversationTurnStatus::Running
        || turn.agent_session_id.as_deref() != Some(session.agent_session_id.as_str())
        || turn_state_ref.entity_revision != turn.version
        || turn_state_ref.record_schema_version != 1
    {
        return Err(StoreError::Invalid(
            "Conversation session activation state is inconsistent".to_owned(),
        ));
    }

    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id,status FROM workspaces WHERE workspace_id=?1",
            [&activation.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != activation.principal_id {
        return Err(StoreError::Invalid(
            "authenticated Principal does not own this Workspace".to_owned(),
        ));
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::Invalid("Workspace is not active".to_owned()));
    }

    let current_session: Option<CurrentSessionRow> = tx
        .query_row(
            "SELECT status,version,scope_kind,conversation_id,conversation_turn_id,
                agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id
           FROM agent_sessions
          WHERE workspace_id=?1 AND agent_session_id=?2",
            params![activation.workspace_id, activation.agent_session_id],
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
    let Some((
        session_status,
        session_version,
        scope_kind,
        stored_conversation_id,
        stored_turn_id,
        binding_id,
        endpoint_id,
        runtime_id,
        runtime_incarnation_id,
    )) = current_session
    else {
        return Err(StoreError::NotFound);
    };
    let session_version = from_sql_i64(session_version, "AgentSession version")?;
    if session_status != "STARTING" || session_version != activation.expected_session_version {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_session_version),
            actual: Some(session_version),
        });
    }
    if scope_kind != "CONVERSATION"
        || stored_conversation_id.as_deref() != Some(conversation_id)
        || stored_turn_id.as_deref() != Some(turn_id)
        || binding_id != session.agent_binding_id
        || endpoint_id != session.endpoint_id
        || runtime_id != session.runtime_id
        || runtime_incarnation_id != session.runtime_incarnation_id
    {
        return Err(StoreError::Invalid(
            "Conversation AgentSession reservation changed during startup".to_owned(),
        ));
    }

    let current_turn =
        conversations::load_turn(&tx, &activation.workspace_id, conversation_id, turn_id)?
            .ok_or(StoreError::NotFound)?;
    if current_turn.version != activation.expected_turn_version {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_turn_version),
            actual: Some(current_turn.version),
        });
    }
    if current_turn.status != storage_core::conversation::ConversationTurnStatus::Open
        || current_turn.agent_session_id.is_some()
    {
        return Err(StoreError::Invalid(
            "Conversation turn stopped being eligible during native startup".to_owned(),
        ));
    }
    let pinned_binding_id = conversations::conversation_turn_pinned_binding_id(
        &tx,
        &activation.workspace_id,
        conversation_id,
        turn_id,
    )?;
    if pinned_binding_id != session.agent_binding_id {
        return Err(StoreError::Invalid(
            "Conversation session does not match the turn-pinned AgentBinding".to_owned(),
        ));
    }

    // Native startup runs outside this transaction. Recheck the exact endpoint,
    // Runtime incarnation, Workspace executor enrollment, and READY local host.
    let host_ready: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM agent_host_instances h
               JOIN runtimes r ON r.runtime_id=h.runtime_id
               JOIN runtime_incarnations ri
                 ON ri.runtime_id=h.runtime_id
                AND ri.runtime_incarnation_id=h.runtime_incarnation_id
               JOIN agent_bindings b ON b.agent_binding_id=?1
               JOIN agent_endpoints e
                 ON e.endpoint_id=h.endpoint_id
                AND e.agent_profile_id=b.agent_profile_id
               JOIN agent_endpoint_bindings eb
                 ON eb.endpoint_id=h.endpoint_id
                AND eb.runtime_id=h.runtime_id
                AND eb.runtime_incarnation_id=h.runtime_incarnation_id
               JOIN runtime_offers ro
                 ON ro.runtime_id=h.runtime_id
                AND ro.runtime_incarnation_id=h.runtime_incarnation_id
                AND ro.offer_kind='AGENT_ENDPOINT'
                AND ro.offer_ref=h.endpoint_id
                AND ro.compatible=1
                AND ro.readiness IN ('AVAILABLE','STARTABLE','READY')
                AND ro.expires_at>?7
               JOIN runtime_workspace_bindings rwb
                 ON rwb.runtime_id=h.runtime_id
                AND rwb.workspace_id=?6
                AND rwb.status='ACTIVE'
                AND rwb.revoked_at IS NULL
              WHERE h.host_instance_id=?2
                AND h.runtime_id=?3
                AND h.runtime_incarnation_id=?4
                AND h.endpoint_id=?5
                AND h.agent_profile_id=b.agent_profile_id
                AND b.workspace_id=?6
                AND (b.runtime_id IS NULL OR b.runtime_id=h.runtime_id)
                AND (eb.expires_at IS NULL OR eb.expires_at>?7)
                AND r.availability='ONLINE'
                AND r.current_incarnation_id=h.runtime_incarnation_id
                AND ri.recovery_state='READY'
                AND EXISTS(SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value='EXECUTOR')
                AND h.state IN ('READY','BUSY')
             )",
            params![
                session.agent_binding_id,
                activation.host_instance_id,
                session.runtime_id,
                session.runtime_incarnation_id,
                session.endpoint_id,
                session.workspace_id,
                activation.occurred_at
            ],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !host_ready {
        return Err(StoreError::Invalid(
            "native host or Runtime is no longer ready for Conversation activation".to_owned(),
        ));
    }

    let session_changed = tx
        .execute(
            "UPDATE agent_sessions SET status='ACTIVE',last_event_at=?1,version=?2
              WHERE workspace_id=?3 AND agent_session_id=?4
                AND scope_kind='CONVERSATION' AND status='STARTING' AND version=?5",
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
    let turn_changed = tx
        .execute(
            "UPDATE conversation_turns
                SET agent_session_id=?1,status='RUNNING',version=?2
              WHERE turn_id=?3 AND conversation_id=?4 AND status='OPEN'
                AND agent_session_id IS NULL AND version=?5",
            params![
                session.agent_session_id,
                to_sql_i64(turn.version, "ConversationTurn version")?,
                turn_id,
                conversation_id,
                to_sql_i64(activation.expected_turn_version, "ConversationTurn version")?
            ],
        )
        .map_err(map_database_error)?;
    if turn_changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(activation.expected_turn_version),
            actual: Some(current_turn.version),
        });
    }
    let host_changed = tx
        .execute(
            "UPDATE agent_host_instances
                SET state='BUSY',last_used_at=?1,idle_since=NULL
              WHERE host_instance_id=?2 AND runtime_id=?3 AND runtime_incarnation_id=?4
                AND endpoint_id=?5 AND state IN ('READY','BUSY')",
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
        "INSERT INTO agent_session_host_bindings(
            agent_session_id,host_instance_id,native_session_ref,bound_at
         ) VALUES (?1,?2,?3,?4)",
        params![
            session.agent_session_id,
            activation.host_instance_id,
            activation.native_session_ref,
            activation.occurred_at
        ],
    )
    .map_err(map_database_error)?;

    let session_event = insert_domain_event(&tx, activation.session_event, session_state_ref)?;
    let turn_event = insert_domain_event(&tx, activation.turn_event, turn_state_ref)?;
    tx.commit().map_err(map_database_error)?;
    Ok(CommittedConversationActivation {
        session,
        session_event,
        turn,
        turn_event,
    })
}

fn validate_agent_host_instance(host: &AgentHostInstanceRecord) -> Result<(), StoreError> {
    if host.host_instance_id.trim().is_empty()
        || host.runtime_id.trim().is_empty()
        || host.runtime_incarnation_id.trim().is_empty()
        || host.agent_profile_id.trim().is_empty()
        || host.endpoint_id.trim().is_empty()
        || host.state != "STARTING"
        || !matches!(
            host.hosting_mode.as_str(),
            "REMOTE_API"
                | "REMOTE_A2A"
                | "LOCAL_SHARED_DAEMON"
                | "LOCAL_PER_SESSION"
                | "EMBEDDED_SDK"
                | "EXTERNAL_PROCESS"
        )
        || !matches!(
            host.ownership.as_str(),
            "LITECOWORK" | "EXTERNAL" | "REMOTE"
        )
        || host
            .process_identity_ref
            .as_ref()
            .is_some_and(|value| value.len() > 512 || value.chars().any(char::is_control))
        || host.idle_since.is_some()
    {
        return Err(StoreError::Invalid(
            "AgentHostInstance creation is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn valid_agent_host_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("STARTING", "READY" | "DEGRADED" | "FAILED")
            | ("READY", "BUSY" | "DEGRADED" | "STOPPING" | "FAILED")
            | ("BUSY", "READY" | "DEGRADED" | "FAILED")
            | ("DEGRADED", "READY" | "STOPPING" | "FAILED")
            | ("STOPPING", "STOPPED" | "FAILED")
    )
}

fn create_agent_host_instance_transaction(
    connection: &mut Connection,
    host: AgentHostInstanceRecord,
) -> Result<(), StoreError> {
    validate_agent_host_instance(&host)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let eligible: bool = transaction
        .query_row(
            "SELECT EXISTS(
           SELECT 1 FROM runtimes r
           JOIN runtime_incarnations ri
             ON ri.runtime_id = r.runtime_id
            AND ri.runtime_incarnation_id = r.current_incarnation_id
           JOIN agent_endpoints e ON e.endpoint_id = ?3 AND e.agent_profile_id = ?4
           WHERE r.runtime_id = ?1
             AND r.current_incarnation_id = ?2
             AND r.availability = 'ONLINE'
             AND ri.recovery_state = 'READY'
         )",
            params![
                host.runtime_id,
                host.runtime_incarnation_id,
                host.endpoint_id,
                host.agent_profile_id
            ],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !eligible {
        return Err(StoreError::Invalid(
            "Agent host requires a current ready Runtime and matching endpoint".to_owned(),
        ));
    }
    transaction
        .execute(
            "INSERT INTO agent_host_instances(host_instance_id, runtime_id, runtime_incarnation_id,
          agent_profile_id, endpoint_id, hosting_mode, state, process_identity_ref, ownership,
          started_at, last_used_at, idle_since)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'STARTING', ?7, ?8, ?9, ?10, NULL)",
            params![
                host.host_instance_id,
                host.runtime_id,
                host.runtime_incarnation_id,
                host.agent_profile_id,
                host.endpoint_id,
                host.hosting_mode,
                host.process_identity_ref,
                host.ownership,
                host.started_at,
                host.last_used_at
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)
}

#[allow(clippy::too_many_arguments)]
fn transition_agent_host_instance_transaction(
    connection: &mut Connection,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
    expected_state: &str,
    next_state: &str,
    occurred_at: &str,
    process_identity_ref: Option<&str>,
) -> Result<AgentHostInstanceRecord, StoreError> {
    if !valid_agent_host_transition(expected_state, next_state) {
        return Err(StoreError::Invalid(
            "AgentHostInstance transition is invalid".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let idle_since = if next_state == "READY" {
        Some(occurred_at)
    } else {
        None
    };
    let changed = transaction
        .execute(
            "UPDATE agent_host_instances
         SET state = ?1, last_used_at = ?2, idle_since = ?3,
             process_identity_ref = COALESCE(?4, process_identity_ref)
         WHERE runtime_id = ?5 AND runtime_incarnation_id = ?6
           AND host_instance_id = ?7 AND state = ?8",
            params![
                next_state,
                occurred_at,
                idle_since,
                process_identity_ref,
                runtime_id,
                runtime_incarnation_id,
                host_instance_id,
                expected_state
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let host = load_agent_host_instance(
        &transaction,
        runtime_id,
        runtime_incarnation_id,
        host_instance_id,
    )?
    .ok_or(StoreError::NotFound)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(host)
}

fn load_agent_host_instance(
    connection: &Connection,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
) -> Result<Option<AgentHostInstanceRecord>, StoreError> {
    connection
        .query_row(
            "SELECT host_instance_id, runtime_id, runtime_incarnation_id, agent_profile_id,
          endpoint_id, hosting_mode, state, process_identity_ref, ownership, started_at,
          last_used_at, idle_since FROM agent_host_instances
         WHERE runtime_id = ?1 AND runtime_incarnation_id = ?2 AND host_instance_id = ?3",
            params![runtime_id, runtime_incarnation_id, host_instance_id],
            |row| {
                Ok(AgentHostInstanceRecord {
                    host_instance_id: row.get(0)?,
                    runtime_id: row.get(1)?,
                    runtime_incarnation_id: row.get(2)?,
                    agent_profile_id: row.get(3)?,
                    endpoint_id: row.get(4)?,
                    hosting_mode: row.get(5)?,
                    state: row.get(6)?,
                    process_identity_ref: row.get(7)?,
                    ownership: row.get(8)?,
                    started_at: row.get(9)?,
                    last_used_at: row.get(10)?,
                    idle_since: row.get(11)?,
                })
            },
        )
        .optional()
        .map_err(map_database_error)
}

fn list_agent_host_instances(
    connection: &Connection,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Result<Vec<AgentHostInstanceRecord>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT host_instance_id, runtime_id, runtime_incarnation_id, agent_profile_id,
          endpoint_id, hosting_mode, state, process_identity_ref, ownership, started_at,
          last_used_at, idle_since FROM agent_host_instances
         WHERE runtime_id = ?1 AND runtime_incarnation_id = ?2
         ORDER BY started_at ASC, host_instance_id ASC",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(params![runtime_id, runtime_incarnation_id], |row| {
            Ok(AgentHostInstanceRecord {
                host_instance_id: row.get(0)?,
                runtime_id: row.get(1)?,
                runtime_incarnation_id: row.get(2)?,
                agent_profile_id: row.get(3)?,
                endpoint_id: row.get(4)?,
                hosting_mode: row.get(5)?,
                state: row.get(6)?,
                process_identity_ref: row.get(7)?,
                ownership: row.get(8)?,
                started_at: row.get(9)?,
                last_used_at: row.get(10)?,
                idle_since: row.get(11)?,
            })
        })
        .map_err(map_database_error)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn list_prior_agent_host_instances(
    connection: &Connection,
    runtime_id: &str,
    current_runtime_incarnation_id: &str,
    after_started_at: Option<&str>,
    after_host_instance_id: Option<&str>,
    limit: usize,
) -> Result<Vec<AgentHostInstanceRecord>, StoreError> {
    let after_started_at = after_started_at.unwrap_or("");
    let after_host_instance_id = after_host_instance_id.unwrap_or("");
    let mut statement = connection
        .prepare(
            "SELECT host_instance_id, runtime_id, runtime_incarnation_id, agent_profile_id,
          endpoint_id, hosting_mode, state, process_identity_ref, ownership, started_at,
          last_used_at, idle_since FROM agent_host_instances
         WHERE runtime_id = ?1 AND runtime_incarnation_id <> ?2
           AND (?3 = '' OR started_at > ?3 OR (started_at = ?3 AND host_instance_id > ?4))
         ORDER BY started_at ASC, host_instance_id ASC LIMIT ?5",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                runtime_id,
                current_runtime_incarnation_id,
                after_started_at,
                after_host_instance_id,
                limit as i64
            ],
            |row| {
                Ok(AgentHostInstanceRecord {
                    host_instance_id: row.get(0)?,
                    runtime_id: row.get(1)?,
                    runtime_incarnation_id: row.get(2)?,
                    agent_profile_id: row.get(3)?,
                    endpoint_id: row.get(4)?,
                    hosting_mode: row.get(5)?,
                    state: row.get(6)?,
                    process_identity_ref: row.get(7)?,
                    ownership: row.get(8)?,
                    started_at: row.get(9)?,
                    last_used_at: row.get(10)?,
                    idle_since: row.get(11)?,
                })
            },
        )
        .map_err(map_database_error)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn create_task_transaction(
    connection: &mut Connection,
    commit: TaskCreateCommit,
    state_ref: AggregateStateRef,
    occurrence_state_refs: Option<[AggregateStateRef; 3]>,
) -> Result<storage_core::CommittedTask, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let committed =
        create_task_in_transaction(&tx, commit, state_ref, None, occurrence_state_refs)?;
    tx.commit().map_err(map_database_error)?;
    Ok(committed)
}

pub(crate) fn create_task_in_transaction(
    tx: &Transaction<'_>,
    commit: TaskCreateCommit,
    state_ref: AggregateStateRef,
    idempotency_context: Option<Value>,
    occurrence_state_refs: Option<[AggregateStateRef; 3]>,
) -> Result<storage_core::CommittedTask, StoreError> {
    let idempotency_payload = commit
        .idempotency_payload
        .as_ref()
        .unwrap_or(&commit.request.request_payload);
    let request_digest = match idempotency_context {
        None => digest(&canonical_json(idempotency_payload)?),
        Some(context) => digest(&canonical_json(&json!({
            "request": idempotency_payload.clone(),
            "context": context,
        }))?),
    };
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![commit.request.principal_id, commit.request.request_id],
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
            StoreError::Integrity("Task idempotency receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "Task idempotency response digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }

    let task = &commit.task;
    let spec = &commit.initial_spec_revision;
    let workspace: Option<(String, String, Option<String>, Option<i64>)> = tx
        .query_row(
            "SELECT owner_principal_id, status, default_agent_binding_id, current_instruction_revision FROM workspaces WHERE workspace_id = ?1",
            [&task.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status, workspace_default_binding, instruction_revision)) =
        workspace
    else {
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
    let resolved_policy = resolve_task_delegation_policy_snapshot(
        tx,
        &task.workspace_id,
        task.origin_coworker_id.as_deref(),
        task.origin_coworker_revision,
        &spec.created_at,
        None,
        true,
    )?;
    if spec.delegation_policy_snapshot.as_ref() != Some(&resolved_policy) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if spec.workspace_instruction_revision
        != instruction_revision
            .map(|revision| from_sql_i64(revision, "Workspace instruction revision"))
            .transpose()?
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let explicit_binding = commit
        .request
        .request_payload
        .get("preferred_lead_agent_binding_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (coworker_default_binding, coworker_default_failover_policy) = if let (
        Some(coworker_id),
        Some(coworker_revision),
    ) = (
        task.origin_coworker_id.as_deref(),
        task.origin_coworker_revision,
    ) {
        let coworker: Option<(i64, String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT c.version, c.status, r.default_lead_agent_binding_id, r.lead_failover_policy_json
                 FROM coworkers c JOIN coworker_revisions r
                   ON r.workspace_id = c.workspace_id AND r.coworker_id = c.coworker_id
                 WHERE c.workspace_id = ?1 AND c.coworker_id = ?2 AND r.revision = ?3",
                params![task.workspace_id, coworker_id, to_sql_i64(coworker_revision, "Coworker revision")?],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(map_database_error)?;
        let Some((coworker_version, coworker_status, default_binding, default_failover_json)) =
            coworker
        else {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        };
        let coworker_version = from_sql_i64(coworker_version, "Coworker version")?;
        if commit
            .expected_coworker_version
            .is_some_and(|expected| expected != coworker_version)
        {
            return Err(StoreError::Conflict {
                expected: commit.expected_coworker_version,
                actual: Some(coworker_version),
            });
        }
        if coworker_status == "ARCHIVED" {
            return Err(StoreError::Invalid("Coworker is archived".to_owned()));
        }
        let default_failover = default_failover_json
            .map(|json| {
                serde_json::from_str::<Value>(&json).map_err(|error| {
                    StoreError::Integrity(format!(
                        "Coworker lead failover policy is invalid: {error}"
                    ))
                })
            })
            .transpose()?;
        (Some(default_binding), default_failover)
    } else {
        if commit.expected_coworker_version.is_some() {
            return Err(StoreError::Invalid(
                "expected Coworker version requires a selected Coworker".to_owned(),
            ));
        }
        (None, None)
    };
    let selected_binding = explicit_binding
        .or_else(|| coworker_default_binding.flatten())
        .or(workspace_default_binding)
        .ok_or_else(|| {
            StoreError::Invalid("no eligible lead AgentBinding is configured".to_owned())
        })?;
    if selected_binding != task.lead_agent_binding_id
        || spec.preferred_lead_agent_binding_id.as_deref() != Some(selected_binding.as_str())
    {
        return Err(StoreError::Invalid(
            "Task lead does not match the configured binding precedence".to_owned(),
        ));
    }
    let disabled_failover = json!({
        "mode": "DISABLED",
        "triggers": [],
        "fallback_agent_binding_ids": [],
        "max_lead_changes": 0
    });
    let effective_failover_policy = commit
        .request
        .request_payload
        .get("lead_failover_policy")
        .or(coworker_default_failover_policy.as_ref())
        .unwrap_or(&disabled_failover);
    validate_task_request_mapping(&commit, &selected_binding, effective_failover_policy)?;
    let binding_eligible: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2 AND enabled = 1 AND lead_eligible = 1)",
            params![task.workspace_id, selected_binding],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !binding_eligible {
        return Err(StoreError::Invalid(
            "selected lead AgentBinding is not enabled and lead-eligible in this Workspace"
                .to_owned(),
        ));
    }
    if let Some(conversation_id) = task.conversation_id.as_deref() {
        validate_conversation_task_origin(
            tx,
            &task.workspace_id,
            conversation_id,
            &spec.source_message_refs,
            &spec.input_refs,
            &commit.request.principal_id,
        )?;
    }
    routines::validate_task_admission(tx, &commit)?;
    automation_admission::validate_task_admission(tx, &commit)?;
    begin_automation_occurrence_claim(tx, &commit, occurrence_state_refs.as_ref())?;
    automation_admission::insert_automation_test_run(tx, &commit)?;
    validate_task_resource_inputs(tx, &task.workspace_id, &spec.input_refs)?;
    if state_ref.entity_revision != task.version || state_ref.record_schema_version != 1 {
        return Err(StoreError::Integrity(
            "Task aggregate-state reference is inconsistent".to_owned(),
        ));
    }
    let principal_json = String::from_utf8(canonical_json(&task.created_by)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let blocking_json = String::from_utf8(canonical_json(&task.blocking_conditions)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO tasks(task_id, workspace_id, conversation_id, routine_id, routine_revision, automation_id, automation_occurrence_id, origin_coworker_id, origin_coworker_revision, current_spec_revision, current_plan_revision, resume_status, status, lead_agent_binding_id, blocking_conditions_json, priority, created_by_json, created_at, updated_at, completed_at, version, automation_test_run_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, NULL, NULL, 'READY', ?10, ?11, ?12, ?13, ?14, ?15, NULL, 1, ?16)",
        params![
            task.task_id, task.workspace_id, task.conversation_id, task.routine_id,
            task.routine_revision.map(|value| to_sql_i64(value, "Routine revision")).transpose()?,
            task.automation_id, task.automation_occurrence_id, task.origin_coworker_id,
            task.origin_coworker_revision.map(|value| to_sql_i64(value, "Coworker revision")).transpose()?,
            task.lead_agent_binding_id, blocking_json, task.priority, principal_json,
            task.created_at, task.updated_at, task.automation_test_run_id,
        ],
    ).map_err(map_database_error)?;

    let parent_json = String::from_utf8(canonical_json(&spec.parent_revisions)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let input_refs_json = String::from_utf8(canonical_json(&spec.input_refs)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let required_outputs_json = String::from_utf8(canonical_json(&spec.required_outputs)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let criteria_json = String::from_utf8(canonical_json(&spec.acceptance_criteria)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let approvals_json = String::from_utf8(canonical_json(&spec.approvals_required)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let budget_json = spec
        .budget
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let delegation_budget_json = spec
        .delegation_budget_policy
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let failover_json = String::from_utf8(canonical_json(&spec.lead_failover_policy)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let source_refs_json = String::from_utf8(canonical_json(&spec.source_message_refs)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let constraints_json = String::from_utf8(canonical_json(&spec.constraints)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let non_goals_json = String::from_utf8(canonical_json(&spec.non_goals)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let placement_json = String::from_utf8(canonical_json(&spec.placement_preference)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let spec_author_json = String::from_utf8(canonical_json(&spec.authored_by)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO task_spec_revisions(task_id, workspace_id, revision, parent_revisions_json, objective, task_category, constraints_json, non_goals_json, input_refs_json, workspace_instruction_revision, required_outputs_json, acceptance_criteria_json, approvals_required_json, budget_json, delegation_budget_policy_json, lead_failover_policy_json, deadline, source_message_refs_json, placement_preference, preferred_lead_agent_binding_id, authored_by_json, created_at, delegation_policy_snapshot_json)
         VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
        params![
            spec.task_id, spec.workspace_id, parent_json, spec.objective, spec.task_category,
            constraints_json, non_goals_json, input_refs_json,
            spec.workspace_instruction_revision.map(|value| to_sql_i64(value, "Workspace instruction revision")).transpose()?,
            required_outputs_json, criteria_json, approvals_json, budget_json,
            delegation_budget_json, failover_json, spec.deadline, source_refs_json,
            placement_json, spec.preferred_lead_agent_binding_id, spec_author_json, spec.created_at,
            delegation_policy_snapshot_json(spec)?,
        ],
    ).map_err(map_database_error)?;

    tx.execute(
        "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
        params![commit.event.workspace_id, commit.event.origin_runtime_id],
    ).map_err(map_database_error)?;
    let origin_sequence: i64 = tx.query_row(
        "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
        params![commit.event.workspace_id, commit.event.origin_runtime_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    let payload_json = String::from_utf8(canonical_json(&commit.event.payload)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let event = DomainEvent {
        event_id: commit.event.event_id.clone(),
        workspace_id: commit.event.workspace_id.clone(),
        entity_type: commit.event.entity_type.clone(),
        entity_id: commit.event.entity_id.clone(),
        origin_runtime_id: commit.event.origin_runtime_id.clone(),
        origin_sequence: from_sql_i64(origin_sequence, "origin sequence")?,
        entity_revision: commit.event.entity_revision,
        hlc_timestamp: commit.event.hlc_timestamp.clone(),
        correlation_id: commit.event.correlation_id.clone(),
        causation_id: commit.event.causation_id.clone(),
        schema_version: commit.event.schema_version,
        event_type: commit.event.event_type.clone(),
        payload: commit.event.payload.clone(),
        aggregate_state_ref: state_ref,
        recorded_at: commit.event.recorded_at.clone(),
        payload_digest: digest(payload_json.as_bytes()),
    };
    tx.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            event.event_id, event.workspace_id, event.entity_type, event.entity_id,
            event.origin_runtime_id, to_sql_i64(event.origin_sequence, "origin sequence")?,
            to_sql_i64(event.entity_revision, "event revision")?, event.hlc_timestamp,
            event.correlation_id, event.causation_id, i64::from(event.schema_version),
            event.event_type, payload_json,
            String::from_utf8(canonical_json(&event.aggregate_state_ref)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            event.recorded_at, event.payload_digest,
        ],
    ).map_err(map_database_error)?;
    settle_automation_occurrence_materialization(tx, &commit, occurrence_state_refs.as_ref())?;
    automation_admission::link_automation_test_run(tx, &commit)?;
    let view = TaskView {
        task: commit.task,
        current_spec_revision: commit.initial_spec_revision,
    };
    let committed = storage_core::CommittedTask { view, event };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), committed.event.recorded_at],
    ).map_err(map_database_error)?;
    Ok(committed)
}

/// The persisted `scheduled_for` instant of an occurrence. Only a schedule
/// occurrence carries one; every other trigger kind records `NULL`.
fn automation_scheduled_for(
    admission: &AutomationTaskAdmission,
) -> Result<Option<String>, StoreError> {
    admission
        .scheduled_epoch_ms
        .map(|instant| {
            domain_responsibility::format_instant(instant)
                .map_err(|error| StoreError::Invalid(error.to_string()))
        })
        .transpose()
}

fn build_automation_occurrence_snapshots(
    admission: &AutomationTaskAdmission,
    task: &TaskRecord,
) -> Result<Vec<Value>, StoreError> {
    let scheduled_for = automation_scheduled_for(admission)?;
    let states = [
        ("PENDING", 1_u64, 0_u64, None),
        ("CLAIMED", 2, 1, None),
        ("STARTED", 3, 1, Some(task.task_id.as_str())),
    ];
    states.into_iter().map(|(status, version, claim_epoch, task_id)| {
        Ok(json!({
            "workspace_id": task.workspace_id,
            "occurrence_id": admission.occurrence_id,
            "automation_id": admission.automation_id,
            "automation_revision": admission.automation_revision,
            "routine_id": admission.routine_id,
            "routine_revision": admission.routine_revision,
            "trigger_id": admission.trigger_id,
            "trigger_host_runtime_id": admission.trigger_host_runtime_id,
            "occurrence_key": admission.occurrence_key,
            "status": status,
            "version": version,
            "claim_epoch": claim_epoch,
            "claim_expires_at": if claim_epoch == 0 { Value::Null } else { json!(admission.claim_expires_at) },
            "task_id": task_id,
            "scheduled_for": scheduled_for,
            "covered_misfire_range": admission.covered_misfire_range,
            "trigger_input_ref": Value::Null,
            "trigger_payload_digest": Value::Null,
            "blockers": [],
            "created_at": task.created_at,
            "updated_at": task.updated_at
        }))
    }).collect()
}

fn begin_automation_occurrence_claim(
    tx: &Transaction<'_>,
    commit: &TaskCreateCommit,
    state_refs: Option<&[AggregateStateRef; 3]>,
) -> Result<(), StoreError> {
    let Some(admission) = commit.automation_admission.as_ref() else {
        if state_refs.is_some() {
            return Err(StoreError::Integrity(
                "unexpected AutomationOccurrence snapshots".to_owned(),
            ));
        }
        return Ok(());
    };
    let Some(state_refs) = state_refs else {
        return Err(StoreError::Integrity(
            "AutomationOccurrence snapshots are missing".to_owned(),
        ));
    };
    let scheduled_for = automation_scheduled_for(admission)?;
    let covered_misfire_range_json = match admission.covered_misfire_range.as_ref() {
        Some(value) => Some(
            String::from_utf8(canonical_json(value)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
        ),
        None => None,
    };
    let occurrence = json!({
        "workspace_id": commit.task.workspace_id,
        "occurrence_id": admission.occurrence_id,
        "automation_id": admission.automation_id,
        "automation_revision": admission.automation_revision,
        "routine_id": admission.routine_id,
        "routine_revision": admission.routine_revision,
        "trigger_id": admission.trigger_id,
        "trigger_host_runtime_id": admission.trigger_host_runtime_id,
        "occurrence_key": admission.occurrence_key,
        "scheduled_for": scheduled_for,
        "covered_misfire_range_json": covered_misfire_range_json,
        "trigger_input_ref_json": Value::Null,
        "trigger_payload_digest": Value::Null,
        "blockers_json": "[]",
        "claim_epoch": 0,
        "claim_expires_at": Value::Null,
        "task_id": Value::Null,
        "status": "PENDING",
        "version": 1,
        "created_at": commit.task.created_at,
        "updated_at": commit.task.updated_at,
    });
    if state_refs[0].entity_revision != 1
        || state_refs[1].entity_revision != 2
        || state_refs[2].entity_revision != 3
    {
        return Err(StoreError::Integrity(
            "AutomationOccurrence snapshot revisions are invalid".to_owned(),
        ));
    }
    tx.execute(
        "INSERT INTO automation_occurrences(workspace_id, occurrence_id, automation_id, automation_revision, routine_id, routine_revision, trigger_id, trigger_host_runtime_id, occurrence_key, scheduled_for, covered_misfire_range_json, trigger_input_ref_json, trigger_payload_digest, blockers_json, claim_epoch, claim_expires_at, task_id, status, created_at, updated_at, version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, '[]', 0, NULL, NULL, 'PENDING', ?12, ?12, 1)",
        params![commit.task.workspace_id, admission.occurrence_id, admission.automation_id,
            to_sql_i64(admission.automation_revision, "Automation revision")?, admission.routine_id,
            to_sql_i64(admission.routine_revision, "Routine revision")?,
            admission.trigger_id, admission.trigger_host_runtime_id, admission.occurrence_key,
            scheduled_for, covered_misfire_range_json, commit.task.created_at],
    ).map_err(map_database_error)?;
    insert_automation_occurrence_event(
        tx,
        commit,
        admission,
        &occurrence,
        &state_refs[0],
        "automation.occurrence.created.v1",
        None,
        "PENDING",
        0,
    )?;
    let changed = tx.execute(
        "UPDATE automation_occurrences SET status = 'CLAIMED', claim_epoch = 1, claim_expires_at = ?1, updated_at = ?2, version = 2 WHERE workspace_id = ?3 AND occurrence_id = ?4 AND status = 'PENDING' AND version = 1",
        params![admission.claim_expires_at, commit.task.created_at, commit.task.workspace_id, admission.occurrence_id],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(1),
            actual: None,
        });
    }
    let claimed = build_occurrence_state(
        admission,
        &commit.task,
        "CLAIMED",
        2,
        1,
        None,
        scheduled_for.as_deref(),
    );
    insert_automation_occurrence_event(
        tx,
        commit,
        admission,
        &claimed,
        &state_refs[1],
        "automation.occurrence.claimed.v1",
        Some("PENDING"),
        "CLAIMED",
        1,
    )?;
    Ok(())
}

fn settle_automation_occurrence_materialization(
    tx: &Transaction<'_>,
    commit: &TaskCreateCommit,
    state_refs: Option<&[AggregateStateRef; 3]>,
) -> Result<(), StoreError> {
    let Some(admission) = commit.automation_admission.as_ref() else {
        return Ok(());
    };
    let refs = state_refs.ok_or_else(|| {
        StoreError::Integrity("AutomationOccurrence snapshots are missing".to_owned())
    })?;
    let scheduled_for = automation_scheduled_for(admission)?;
    let changed = tx.execute(
        "UPDATE automation_occurrences SET status = 'STARTED', task_id = ?1, updated_at = ?2, version = 3 WHERE workspace_id = ?3 AND occurrence_id = ?4 AND status = 'CLAIMED' AND claim_epoch = 1 AND version = 2 AND claim_expires_at = ?5",
        params![commit.task.task_id, commit.task.created_at, commit.task.workspace_id, admission.occurrence_id, admission.claim_expires_at],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(2),
            actual: None,
        });
    }
    let started = build_occurrence_state(
        admission,
        &commit.task,
        "STARTED",
        3,
        1,
        Some(&commit.task.task_id),
        scheduled_for.as_deref(),
    );
    insert_automation_occurrence_event(
        tx,
        commit,
        admission,
        &started,
        &refs[2],
        "automation.occurrence.status.changed.v1",
        Some("CLAIMED"),
        "STARTED",
        1,
    )
}

fn build_occurrence_state(
    admission: &AutomationTaskAdmission,
    task: &TaskRecord,
    status: &str,
    version: u64,
    claim_epoch: u64,
    task_id: Option<&str>,
    scheduled_for: Option<&str>,
) -> Value {
    json!({
        "workspace_id": task.workspace_id,
        "occurrence_id": admission.occurrence_id,
        "automation_id": admission.automation_id,
        "automation_revision": admission.automation_revision,
        "routine_id": admission.routine_id,
        "routine_revision": admission.routine_revision,
        "trigger_id": admission.trigger_id,
        "trigger_host_runtime_id": admission.trigger_host_runtime_id,
        "occurrence_key": admission.occurrence_key,
        "status": status,
        "version": version,
        "claim_epoch": claim_epoch,
        "claim_expires_at": admission.claim_expires_at,
        "task_id": task_id,
        "scheduled_for": scheduled_for,
        "covered_misfire_range": Value::Null,
        "trigger_input_ref": Value::Null,
        "trigger_payload_digest": Value::Null,
        "blockers": [],
        "created_at": task.created_at,
        "updated_at": task.updated_at
    })
}

#[allow(clippy::too_many_arguments)]
fn insert_automation_occurrence_event(
    tx: &Transaction<'_>,
    commit: &TaskCreateCommit,
    admission: &AutomationTaskAdmission,
    snapshot: &Value,
    state_ref: &AggregateStateRef,
    event_type: &str,
    from: Option<&str>,
    to: &str,
    claim_epoch: u64,
) -> Result<(), StoreError> {
    if snapshot.get("version").and_then(Value::as_u64) != Some(state_ref.entity_revision)
        || snapshot.get("occurrence_id").and_then(Value::as_str)
            != Some(admission.occurrence_id.as_str())
    {
        return Err(StoreError::Integrity(
            "AutomationOccurrence snapshot and event revision disagree".to_owned(),
        ));
    }
    let event_id = format!(
        "{}:occ:{}",
        commit.event.event_id, state_ref.entity_revision
    );
    let payload = json!({
        "occurrence_id": admission.occurrence_id,
        "automation_id": admission.automation_id,
        "automation_revision": admission.automation_revision,
        "routine_id": admission.routine_id,
        "routine_revision": admission.routine_revision,
        "trigger_id": admission.trigger_id,
        "trigger_host_runtime_id": admission.trigger_host_runtime_id,
        "occurrence_key": admission.occurrence_key,
        "version": state_ref.entity_revision,
        "claim_epoch": claim_epoch,
        "claim_expires_at": if claim_epoch == 0 { Value::Null } else { json!(admission.claim_expires_at) },
        "task_id": if to == "STARTED" { json!(commit.task.task_id) } else { Value::Null },
        "from": from,
        "to": to,
    });
    let draft = EventDraft {
        event_id,
        workspace_id: commit.task.workspace_id.clone(),
        entity_type: "AutomationOccurrence".to_owned(),
        entity_id: admission.occurrence_id.clone(),
        origin_runtime_id: commit.event.origin_runtime_id.clone(),
        entity_revision: state_ref.entity_revision,
        hlc_timestamp: commit.event.hlc_timestamp.clone(),
        correlation_id: commit.event.correlation_id.clone(),
        causation_id: Some(commit.event.event_id.clone()),
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        recorded_at: commit.event.recorded_at.clone(),
    };
    insert_domain_event(tx, draft, state_ref.clone())?;
    Ok(())
}

