fn require_runtime_execution_ready(
    connection: &Connection,
    fence: &RuntimeExecutionFence,
) -> Result<(), StoreError> {
    if fence.runtime_id.trim().is_empty()
        || fence.runtime_incarnation_id.trim().is_empty()
        || fence.runtime_id.len() > 256
        || fence.runtime_incarnation_id.len() > 256
    {
        return Err(StoreError::Invalid(
            CONVERSATION_RUNTIME_UNAVAILABLE.to_owned(),
        ));
    }
    let ready: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runtimes r JOIN runtime_incarnations i ON i.runtime_id=r.runtime_id AND i.runtime_incarnation_id=?2 WHERE r.runtime_id=?1 AND r.current_incarnation_id=?2 AND r.availability='ONLINE' AND i.recovery_state='READY' AND i.ready_at IS NOT NULL AND i.stopped_at IS NULL)",
            params![fence.runtime_id, fence.runtime_incarnation_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if ready {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            CONVERSATION_RUNTIME_UNAVAILABLE.to_owned(),
        ))
    }
}

pub(super) fn conversation_turn_pinned_binding_id(
    connection: &Connection,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
) -> Result<String, StoreError> {
    let user_message_id: String = connection
        .query_row(
            "SELECT t.user_message_id
               FROM conversation_turns t
               JOIN conversations c ON c.conversation_id=t.conversation_id
              WHERE c.workspace_id=?1 AND t.conversation_id=?2 AND t.turn_id=?3",
            params![workspace_id, conversation_id, turn_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;

    let (event_count, event_payload, event_revision, event_schema_version): (
        i64,
        Option<String>,
        Option<i64>,
        Option<i64>,
    ) = connection
        .query_row(
            "SELECT COUNT(*),MIN(payload_json),MIN(entity_revision),MIN(schema_version)
               FROM domain_events
              WHERE workspace_id=?1 AND entity_type='ConversationTurn'
                AND entity_id=?2 AND type='conversation.turn.created.v2'",
            params![workspace_id, turn_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(map_database_error)?;
    if event_count != 1 || event_revision != Some(1) || event_schema_version != Some(1) {
        return Err(StoreError::Integrity(
            "Conversation turn creation event is missing, ambiguous, or has an invalid revision"
                .to_owned(),
        ));
    }
    let event_payload = event_payload.ok_or_else(|| {
        StoreError::Integrity("Conversation turn creation event is missing".to_owned())
    })?;
    let event: Value = serde_json::from_str(&event_payload).map_err(|_| {
        StoreError::Integrity("Conversation turn creation event is invalid".to_owned())
    })?;
    if !payload_has_exact_keys(
        &event,
        &[
            "turn_id",
            "conversation_id",
            "user_message_id",
            "agent_binding_id",
            "aggregate_version",
            "presentation_preference",
        ],
        &[],
    ) || event.get("turn_id").and_then(Value::as_str) != Some(turn_id)
        || event.get("conversation_id").and_then(Value::as_str) != Some(conversation_id)
        || event.get("user_message_id").and_then(Value::as_str) != Some(user_message_id.as_str())
        || event.get("aggregate_version").and_then(Value::as_u64) != Some(1)
        || !matches!(
            event.get("presentation_preference").and_then(Value::as_str),
            Some("AUTO" | "SIMPLE" | "RICH")
        )
    {
        return Err(StoreError::Integrity(
            "Conversation turn creation event identity does not match its record".to_owned(),
        ));
    }
    event
        .get("agent_binding_id")
        .and_then(Value::as_str)
        .filter(|binding| !binding.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            StoreError::Integrity("Conversation turn creation event has no AgentBinding".to_owned())
        })
}

pub(super) fn resolve_conversation_session_host_in_transaction(
    connection: &Connection,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    now: &str,
) -> Result<Option<ResolvedConversationHost>, StoreError> {
    let user_message_id: String = connection
        .query_row(
            "SELECT t.user_message_id
               FROM conversation_turns t
               JOIN conversations c ON c.conversation_id=t.conversation_id
              WHERE c.workspace_id=?1 AND t.conversation_id=?2 AND t.turn_id=?3",
            params![workspace_id, conversation_id, turn_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;

    let (event_count, event_payload, event_revision, event_schema_version): (
        i64,
        Option<String>,
        Option<i64>,
        Option<i64>,
    ) = connection
        .query_row(
            "SELECT COUNT(*),MIN(payload_json),MIN(entity_revision),MIN(schema_version)
               FROM domain_events
              WHERE workspace_id=?1 AND entity_type='ConversationTurn'
                AND entity_id=?2 AND type='conversation.turn.created.v2'",
            params![workspace_id, turn_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(map_database_error)?;
    if event_count != 1 || event_revision != Some(1) || event_schema_version != Some(1) {
        return Err(StoreError::Integrity(
            "Conversation turn creation event is missing, ambiguous, or has an invalid revision"
                .to_owned(),
        ));
    }
    let event_payload = event_payload.ok_or_else(|| {
        StoreError::Integrity("Conversation turn creation event is missing".to_owned())
    })?;
    let event: Value = serde_json::from_str(&event_payload).map_err(|_| {
        StoreError::Integrity("Conversation turn creation event is invalid".to_owned())
    })?;
    if !payload_has_exact_keys(
        &event,
        &[
            "turn_id",
            "conversation_id",
            "user_message_id",
            "agent_binding_id",
            "aggregate_version",
            "presentation_preference",
        ],
        &[],
    ) || event.get("turn_id").and_then(Value::as_str) != Some(turn_id)
        || event.get("conversation_id").and_then(Value::as_str) != Some(conversation_id)
        || event.get("user_message_id").and_then(Value::as_str) != Some(user_message_id.as_str())
        || event.get("aggregate_version").and_then(Value::as_u64) != Some(1)
        || !matches!(
            event.get("presentation_preference").and_then(Value::as_str),
            Some("AUTO" | "SIMPLE" | "RICH")
        )
    {
        return Err(StoreError::Integrity(
            "Conversation turn creation event identity does not match its record".to_owned(),
        ));
    }
    let binding = event
        .get("agent_binding_id")
        .and_then(Value::as_str)
        .filter(|binding| !binding.trim().is_empty())
        .ok_or_else(|| {
            StoreError::Integrity("Conversation turn creation event has no AgentBinding".to_owned())
        })?;

    let resolved: Option<(String, String, String, String)> = connection
        .query_row(
            "SELECT b.agent_binding_id,e.endpoint_id,eb.runtime_id,eb.runtime_incarnation_id
               FROM agent_bindings b
               JOIN agent_endpoints e ON e.agent_profile_id=b.agent_profile_id
               JOIN agent_endpoint_bindings eb ON eb.endpoint_id=e.endpoint_id
               JOIN runtimes r ON r.runtime_id=eb.runtime_id
               JOIN runtime_workspace_bindings rwb
                 ON rwb.runtime_id=r.runtime_id AND rwb.workspace_id=?1
                AND rwb.status='ACTIVE' AND rwb.revoked_at IS NULL
               JOIN runtime_incarnations ri
                 ON ri.runtime_id=r.runtime_id
                AND ri.runtime_incarnation_id=eb.runtime_incarnation_id
               JOIN runtime_offers ro
                 ON ro.runtime_id=eb.runtime_id
                AND ro.runtime_incarnation_id=eb.runtime_incarnation_id
                AND ro.offer_kind='AGENT_ENDPOINT' AND ro.offer_ref=e.endpoint_id
                AND ro.compatible=1 AND ro.readiness IN ('AVAILABLE','STARTABLE','READY')
                AND ro.expires_at>?3
              WHERE b.workspace_id=?1 AND b.agent_binding_id=?2
                AND b.enabled=1 AND b.lead_eligible=1
                AND (b.runtime_id IS NULL OR b.runtime_id=eb.runtime_id)
                AND (COALESCE(json_extract(b.endpoint_selection_policy_json,'$.mode'),'AUTO_COMPATIBLE') <> 'PINNED_ENDPOINT'
                     OR json_extract(b.endpoint_selection_policy_json,'$.endpoint_id')=e.endpoint_id)
                AND (eb.expires_at IS NULL OR eb.expires_at>?3)
                AND EXISTS(SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value='EXECUTOR')
                AND r.availability='ONLINE'
                AND r.current_incarnation_id=eb.runtime_incarnation_id
                AND ri.recovery_state='READY'
              ORDER BY eb.observed_at DESC,e.endpoint_id,eb.runtime_id,eb.runtime_incarnation_id
              LIMIT 1",
            params![workspace_id, binding, now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((agent_binding_id, endpoint_id, runtime_id, runtime_incarnation_id)) = resolved else {
        return Ok(None);
    };
    Ok(Some(ResolvedConversationHost {
        agent_binding_id,
        endpoint_id,
        runtime_id,
        runtime_incarnation_id,
    }))
}

fn validate_context_admission_scope(
    commit: &CreateConversationTurnCommit,
    admission: Option<&storage_core::ConversationContextAdmission>,
) -> Result<(), StoreError> {
    let Some(admission) = admission else {
        return Ok(());
    };
    admission.validate()?;
    let receipt = &admission.receipt;
    if receipt.workspace_id != commit.workspace_id
        || receipt.conversation_id != commit.turn.conversation_id
        || receipt.turn_id != commit.turn.turn_id
    {
        return Err(StoreError::Invalid(
            "context admission scope does not match the admitted turn".to_owned(),
        ));
    }
    Ok(())
}

fn validate_context_admission_scope_for_first_turn(
    commit: &CreateConversationWithFirstTurnCommit,
    admission: Option<&storage_core::ConversationContextAdmission>,
) -> Result<(), StoreError> {
    let Some(admission) = admission else {
        return Ok(());
    };
    admission.validate()?;
    let receipt = &admission.receipt;
    if receipt.workspace_id != commit.workspace_id
        || receipt.conversation_id != commit.turn.conversation_id
        || receipt.turn_id != commit.turn.turn_id
    {
        return Err(StoreError::Invalid(
            "context admission scope does not match the admitted turn".to_owned(),
        ));
    }
    Ok(())
}

fn validate_turn_create(commit: &CreateConversationTurnCommit) -> Result<(), StoreError> {
    validate_turn_create_records(commit)?;
    let expected_request = serde_json::json!({
        "operation":"conversation.turn.create.v1", "workspace_id":commit.workspace_id,
        "conversation_id":commit.turn.conversation_id, "turn_id":commit.turn.turn_id,
        "message_id":commit.message.message_id, "author":commit.message.author,
        "content":commit.message.content, "resource_refs":commit.message.resource_refs,
        "presentation_preference":serde_json::to_value(commit.turn.presentation_preference).map_err(|error|StoreError::Invalid(error.to_string()))?
    });
    if commit.request.request_payload != expected_request {
        return Err(StoreError::Invalid(
            "ConversationTurn request payload does not match the committed content".to_owned(),
        ));
    }
    Ok(())
}

/// Validates the immutable message, OPEN turn, and event records shared by ordinary
/// turn append and atomic first-send. Each operation validates its own request receipt
/// separately because the idempotent request payloads intentionally differ.
fn validate_turn_create_records(commit: &CreateConversationTurnCommit) -> Result<(), StoreError> {
    let message = &commit.message;
    let turn = &commit.turn;
    if commit.request.principal_id != commit.principal_id
        || !super::valid_shared_idempotency_key(&commit.request.request_id)
        || commit.workspace_id.trim().is_empty()
        || message.role != "USER"
        || message.author != serde_json::json!({"kind":"USER","principal_id":commit.principal_id})
        || !message.content.is_array()
        || !message.resource_refs.is_array()
        || message.conversation_id != turn.conversation_id
        || message.message_id != turn.user_message_id
        || message.turn_id.as_deref() != Some(turn.turn_id.as_str())
        || message.agent_session_id.is_some()
        || message.agent_binding_id.is_some()
        || message.source_channel_ref.is_some()
        || message.created_at != turn.created_at
        || turn.status != domain_conversation::ConversationTurnStatus::Open
        || turn.agent_session_id.is_some()
        || turn.version != 1
        || turn.retry_ordinal != 0
        || turn.settled_at.is_some()
        || turn.conversation_id.trim().is_empty()
        || turn.turn_id.trim().is_empty()
        || turn.user_message_id.trim().is_empty()
        || turn.created_at.trim().is_empty()
        || commit.message_event.workspace_id != commit.workspace_id
        || commit.message_event.entity_type != "Conversation"
        || commit.message_event.entity_id != turn.conversation_id
        || commit.message_event.event_type != "conversation.message.added.v1"
        || !payload_has_exact_keys(
            &commit.message_event.payload,
            &[
                "message_id",
                "conversation_id",
                "author",
                "content_digest",
                "resource_refs",
            ],
            &[],
        )
        || commit
            .message_event
            .payload
            .get("message_id")
            .and_then(Value::as_str)
            != Some(&message.message_id)
        || commit
            .message_event
            .payload
            .get("conversation_id")
            .and_then(Value::as_str)
            != Some(&message.conversation_id)
        || commit.message_event.payload.get("author") != Some(&message.author)
        || commit
            .message_event
            .payload
            .get("content_digest")
            .and_then(Value::as_str)
            != Some(digest(&canonical_json(&message.content)?).as_str())
        || commit.message_event.payload.get("resource_refs") != Some(&message.resource_refs)
        || commit.turn_event.workspace_id != commit.workspace_id
        || commit.turn_event.entity_type != "ConversationTurn"
        || commit.turn_event.entity_id != turn.turn_id
        || commit.turn_event.entity_revision != 1
        || commit.turn_event.event_type != "conversation.turn.created.v2"
        || !payload_has_exact_keys(
            &commit.turn_event.payload,
            &[
                "turn_id",
                "conversation_id",
                "user_message_id",
                "agent_binding_id",
                "aggregate_version",
                "presentation_preference",
            ],
            &[],
        )
        || commit
            .turn_event
            .payload
            .get("agent_binding_id")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        || commit
            .turn_event
            .payload
            .get("turn_id")
            .and_then(Value::as_str)
            != Some(&turn.turn_id)
        || commit
            .turn_event
            .payload
            .get("conversation_id")
            .and_then(Value::as_str)
            != Some(&turn.conversation_id)
        || commit
            .turn_event
            .payload
            .get("user_message_id")
            .and_then(Value::as_str)
            != Some(&turn.user_message_id)
        || commit
            .turn_event
            .payload
            .get("presentation_preference")
            .and_then(Value::as_str)
            != serde_json::to_value(turn.presentation_preference)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .as_deref()
        || commit
            .turn_event
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(turn.version)
    {
        return Err(StoreError::Invalid(
            "ConversationTurn creation commit is inconsistent".to_owned(),
        ));
    }
    Ok(())
}

fn validate_turn_transition_event(
    event: &EventDraft,
    current: &ConversationTurn,
    next: &ConversationTurn,
    command: &TurnCommand,
) -> Result<(), StoreError> {
    let expected_type = match command {
        TurnCommand::Retry => "conversation.turn.retried.v1",
        TurnCommand::Resume { .. } => "conversation.turn.resumed.v1",
        TurnCommand::Complete { .. }
        | TurnCommand::Fail { .. }
        | TurnCommand::SettleCancelled { .. } => "conversation.turn.settled.v1",
        TurnCommand::Start { .. } => {
            return Err(StoreError::Invalid(
                CONVERSATION_SESSION_ADMISSION_UNAVAILABLE.to_owned(),
            ));
        }
        _ => "conversation.turn.status.changed.v1",
    };
    let allowed_payload_keys: &[&str] = match command {
        TurnCommand::Retry => &[
            "turn_id",
            "prior_agent_session_id",
            "retry_ordinal",
            "aggregate_version",
        ],
        TurnCommand::Resume { .. } => &[
            "turn_id",
            "user_request_id",
            "prior_agent_session_id",
            "agent_session_id",
            "aggregate_version",
        ],
        TurnCommand::Complete { .. }
        | TurnCommand::Fail { .. }
        | TurnCommand::SettleCancelled { .. } => &[
            "turn_id",
            "from",
            "to",
            "reason_code",
            "agent_session_id",
            "aggregate_version",
        ],
        TurnCommand::Start { .. } => &[],
        _ => &[
            "turn_id",
            "from",
            "to",
            "reason_code",
            "agent_session_id",
            "aggregate_version",
        ],
    };
    let required_payload_keys: &[&str] = match command {
        TurnCommand::Retry => &["turn_id", "retry_ordinal", "aggregate_version"],
        TurnCommand::Resume { .. } => &[
            "turn_id",
            "user_request_id",
            "agent_session_id",
            "aggregate_version",
        ],
        TurnCommand::Complete { .. }
        | TurnCommand::Fail { .. }
        | TurnCommand::SettleCancelled { .. } => &["turn_id", "from", "to", "aggregate_version"],
        TurnCommand::Start { .. } => &[],
        _ => &["turn_id", "from", "to", "reason_code", "aggregate_version"],
    };
    let payload_matches =
        payload_has_exact_keys(&event.payload, required_payload_keys, allowed_payload_keys)
            && match command {
                TurnCommand::Retry => {
                    event.payload.get("turn_id").and_then(Value::as_str)
                        == Some(current.turn_id.as_str())
                        && optional_event_string_matches(
                            &event.payload,
                            "prior_agent_session_id",
                            current.agent_session_id.as_deref(),
                        )
                        && event.payload.get("retry_ordinal").and_then(Value::as_u64)
                            == Some(u64::from(next.retry_ordinal))
                        && event
                            .payload
                            .get("aggregate_version")
                            .and_then(Value::as_u64)
                            == Some(next.version)
                }
                TurnCommand::Resume { .. } => {
                    event.payload.get("turn_id").and_then(Value::as_str)
                        == Some(current.turn_id.as_str())
                        && event
                            .payload
                            .get("user_request_id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !id.trim().is_empty())
                        && event
                            .payload
                            .get("agent_session_id")
                            .and_then(Value::as_str)
                            == next.agent_session_id.as_deref()
                        && optional_event_string_matches(
                            &event.payload,
                            "prior_agent_session_id",
                            current.agent_session_id.as_deref(),
                        )
                        && event
                            .payload
                            .get("aggregate_version")
                            .and_then(Value::as_u64)
                            == Some(next.version)
                }
                _ => {
                    let status_event = event.event_type == "conversation.turn.status.changed.v1";
                    event.payload.get("turn_id").and_then(Value::as_str)
                        == Some(current.turn_id.as_str())
                        && event.payload.get("from").and_then(Value::as_str)
                            == Some(status_string(current.status)?.as_str())
                        && event.payload.get("to").and_then(Value::as_str)
                            == Some(status_string(next.status)?.as_str())
                        && optional_event_string_matches(
                            &event.payload,
                            "agent_session_id",
                            next.agent_session_id.as_deref(),
                        )
                        && event
                            .payload
                            .get("aggregate_version")
                            .and_then(Value::as_u64)
                            == Some(next.version)
                        && (!status_event
                            || event
                                .payload
                                .get("reason_code")
                                .and_then(Value::as_str)
                                .is_some_and(|reason| !reason.trim().is_empty()))
                }
            };
    if event.workspace_id.trim().is_empty()
        || event.entity_type != "ConversationTurn"
        || event.entity_id != current.turn_id
        || event.entity_revision != next.version
        || event.event_type != expected_type
        || !payload_matches
        || matches!(
            command,
            TurnCommand::Complete { .. }
                | TurnCommand::Fail { .. }
                | TurnCommand::SettleCancelled { .. }
        ) && !matches!(
            next.status,
            domain_conversation::ConversationTurnStatus::Completed
                | domain_conversation::ConversationTurnStatus::Failed
                | domain_conversation::ConversationTurnStatus::Cancelled
        )
        || event.event_type == "conversation.turn.status.changed.v1"
            && (event
                .payload
                .get("reason_code")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
                || matches!(
                    next.status,
                    domain_conversation::ConversationTurnStatus::Completed
                        | domain_conversation::ConversationTurnStatus::Failed
                        | domain_conversation::ConversationTurnStatus::Cancelled
                ))
    {
        return Err(StoreError::Invalid(
            "ConversationTurn transition event is inconsistent".to_owned(),
        ));
    }
    Ok(())
}

fn payload_has_exact_keys(payload: &Value, required: &[&str], optional: &[&str]) -> bool {
    let Some(object) = payload.as_object() else {
        return false;
    };
    required.iter().all(|key| object.contains_key(*key))
        && object
            .keys()
            .all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
}

fn status_string(
    status: domain_conversation::ConversationTurnStatus,
) -> Result<String, StoreError> {
    serde_json::to_value(status)
        .map_err(|error| StoreError::Invalid(error.to_string()))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| StoreError::Invalid("invalid ConversationTurn status".to_owned()))
}

fn optional_event_string_matches(payload: &Value, key: &str, expected: Option<&str>) -> bool {
    match expected {
        Some(expected) => payload.get(key).and_then(Value::as_str) == Some(expected),
        None => payload.get(key).is_none(),
    }
}

fn canonical_json_string(value: &Value) -> Result<String, StoreError> {
    String::from_utf8(canonical_json(value)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))
}

pub(super) fn load_turn(
    connection: &Connection,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
) -> Result<Option<domain_conversation::ConversationTurn>, StoreError> {
    let raw: Option<ConversationTurnStorageRow> = connection.query_row(
        "SELECT t.turn_id,t.conversation_id,t.user_message_id,t.agent_session_id,t.status,t.retry_ordinal,t.created_at,t.settled_at,t.version,t.presentation_preference FROM conversation_turns t JOIN conversations c ON c.conversation_id=t.conversation_id WHERE c.workspace_id=?1 AND t.conversation_id=?2 AND t.turn_id=?3",
        params![workspace_id, conversation_id, turn_id],
        |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?,row.get(9)?)),
    ).optional().map_err(map_database_error)?;
    raw.map(
        |(
            turn_id,
            conversation_id,
            user_message_id,
            agent_session_id,
            status,
            retry_ordinal,
            created_at,
            settled_at,
            version,
            presentation_preference,
        )| {
            let status = serde_json::from_value(Value::String(status)).map_err(|_| {
                StoreError::Integrity("ConversationTurn status is invalid".to_owned())
            })?;
            let presentation_preference =
                serde_json::from_value(Value::String(presentation_preference)).map_err(|_| {
                    StoreError::Integrity(
                        "ConversationTurn presentation preference is invalid".to_owned(),
                    )
                })?;
            Ok(domain_conversation::ConversationTurn {
                turn_id,
                conversation_id,
                user_message_id,
                agent_session_id,
                status,
                retry_ordinal: u32::try_from(retry_ordinal).map_err(|_| {
                    StoreError::Integrity("ConversationTurn retry ordinal is invalid".to_owned())
                })?,
                presentation_preference,
                created_at,
                settled_at,
                version: u64::try_from(version).map_err(|_| {
                    StoreError::Integrity("ConversationTurn version is invalid".to_owned())
                })?,
            })
        },
    )
    .transpose()
}

impl ConversationHistoryStore for SqliteConversationStore {
    fn rename_conversation(
        &self,
        commit: RenameConversation,
    ) -> Result<CommittedConversation, StoreError> {
        let title = commit.title.clone();
        let payload = commit.request.request_payload.clone();
        if title.trim().is_empty()
            || title.chars().count() > 160
            || title.chars().any(char::is_control)
            || payload.get("operation").and_then(Value::as_str) != Some("conversation.rename.v1")
            || payload.get("title").and_then(Value::as_str) != Some(title.as_str())
            || commit.event.event_type != "conversation.renamed.v1"
        {
            return Err(StoreError::Invalid(
                "Conversation rename is inconsistent".to_owned(),
            ));
        }
        let title_digest = digest(title.as_bytes());
        history_mutation(
            self,
            &commit.request,
            &commit.principal_id,
            &commit.workspace_id,
            &commit.conversation_id,
            commit.expected_version,
            commit.event,
            HistoryMutation::Rename {
                title,
                title_digest,
            },
        )
    }

    fn set_conversation_archived(
        &self,
        commit: SetConversationArchived,
    ) -> Result<CommittedConversation, StoreError> {
        let expected_event = if commit.archived {
            "conversation.archived.v1"
        } else {
            "conversation.unarchived.v1"
        };
        let expected_operation = if commit.archived {
            "conversation.archive.v1"
        } else {
            "conversation.unarchive.v1"
        };
        if commit
            .request
            .request_payload
            .get("operation")
            .and_then(Value::as_str)
            != Some(expected_operation)
            || commit.event.event_type != expected_event
        {
            return Err(StoreError::Invalid(
                "Conversation archive mutation is inconsistent".to_owned(),
            ));
        }
        history_mutation(
            self,
            &commit.request,
            &commit.principal_id,
            &commit.workspace_id,
            &commit.conversation_id,
            commit.expected_version,
            commit.event,
            HistoryMutation::Archive(commit.archived),
        )
    }

    fn request_conversation_deletion(
        &self,
        commit: DeleteConversation,
    ) -> Result<CommittedConversationDeletion, StoreError> {
        if commit
            .request
            .request_payload
            .get("operation")
            .and_then(Value::as_str)
            != Some("conversation.delete.v1")
            || commit.event.event_type != "conversation.deletion_requested.v1"
        {
            return Err(StoreError::Invalid(
                "Conversation deletion mutation is inconsistent".to_owned(),
            ));
        }
        let committed = history_mutation(
            self,
            &commit.request,
            &commit.principal_id,
            &commit.workspace_id,
            &commit.conversation_id,
            commit.expected_version,
            commit.event,
            HistoryMutation::Delete,
        )?;
        let plan_id = committed
            .event
            .payload
            .get("plan_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("purge_{}", committed.conversation.conversation_id));
        let target_count = committed
            .event
            .payload
            .get("target_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Ok(CommittedConversationDeletion {
            conversation: committed.conversation,
            event: committed.event,
            plan_id,
            target_count,
        })
    }

    fn get_conversation_status(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Result<Option<ConversationStatus>, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || conversation_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "Conversation lookup is invalid".to_owned(),
            ));
        }
        let (principal, workspace, id) = (
            principal_id.to_owned(),
            workspace_id.to_owned(),
            conversation_id.to_owned(),
        );
        self.run(move |connection| {
            let allowed: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2)",
                    params![workspace, principal],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversations WHERE workspace_id=?1 AND conversation_id=?2)",
                    params![workspace, id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !exists {
                return Ok(None);
            }
            Ok(Some(read_conversation_status(connection, &id)?))
        })
    }

    fn list_conversations_by_status(
        &self,
        principal_id: &str,
        workspace_id: &str,
        status: ConversationStatus,
        after_created_at: Option<&str>,
        after_conversation_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ConversationRecord>, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || !(1..=101).contains(&limit)
            || after_created_at.is_some() != after_conversation_id.is_some()
        {
            return Err(StoreError::Invalid(
                "Conversation page query is invalid".to_owned(),
            ));
        }
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let after_at = after_created_at.map(str::to_owned);
        let after_id = after_conversation_id.map(str::to_owned);
        let status = status.as_str();
        self.run(move |connection| {
            let allowed: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2)",
                    params![workspace, principal],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            let mut statement = connection
                .prepare(
                    "SELECT c.conversation_id,c.workspace_id,c.title,c.active_agent_binding_id,c.version,c.created_at \
                     FROM conversations c LEFT JOIN conversation_history_state h ON h.conversation_id=c.conversation_id \
                     WHERE c.workspace_id=?1 AND COALESCE(h.status,'ACTIVE')=?5 \
                     AND (?2 IS NULL OR (c.created_at,c.conversation_id)<(?2,?3)) \
                     ORDER BY c.created_at DESC,c.conversation_id DESC LIMIT ?4",
                )
                .map_err(map_database_error)?;
            statement
                .query_map(params![workspace, after_at, after_id, limit as i64, status], |row| {
                    Ok(ConversationRecord {
                        conversation_id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        title: row.get(2)?,
                        active_agent_binding_id: row.get(3)?,
                        version: row.get::<_, i64>(4)? as u64,
                        created_at: row.get(5)?,
                    })
                })
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)
        })
    }
}

#[derive(Clone)]
enum HistoryMutation {
    Rename { title: String, title_digest: String },
    Archive(bool),
    Delete,
}


fn deletion_target_count(connection: &Connection, conversation_id: &str) -> Result<u64, StoreError> {
    let messages: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM conversation_messages WHERE conversation_id=?1",
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let turns: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM conversation_turns WHERE conversation_id=?1",
            [conversation_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    u64::try_from(messages.saturating_add(turns))
        .map_err(|_| StoreError::Integrity("deletion target count is invalid".to_owned()))
}

fn read_conversation_status(
    connection: &Connection,
    conversation_id: &str,
) -> Result<ConversationStatus, StoreError> {
    let status: Option<String> = connection
        .query_row(
            "SELECT status FROM conversation_history_state WHERE conversation_id=?1",
            [conversation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match status.as_deref() {
        None | Some("ACTIVE") => Ok(ConversationStatus::Active),
        Some("ARCHIVED") => Ok(ConversationStatus::Archived),
        Some("DELETION_PENDING") => Ok(ConversationStatus::DeletionPending),
        Some("DELETED") => Ok(ConversationStatus::Deleted),
        Some(_) => Err(StoreError::Integrity(
            "Conversation history status is invalid".to_owned(),
        )),
    }
}

/// Rejects a write against a Conversation that is not ACTIVE. Called inside the
/// caller's own IMMEDIATE transaction so the check cannot race an archive.
fn require_conversation_active(
    connection: &Connection,
    conversation_id: &str,
) -> Result<(), StoreError> {
    match read_conversation_status(connection, conversation_id)? {
        ConversationStatus::Active => Ok(()),
        ConversationStatus::Archived => Err(StoreError::Invalid(CONVERSATION_ARCHIVED.to_owned())),
        ConversationStatus::DeletionPending | ConversationStatus::Deleted => {
            Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned()))
        }
    }
}

