//! Durable Conversation catalog reads and owner-created Conversation aggregates.
use super::*;

type ConversationTurnStorageRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    i64,
    String,
    Option<String>,
    i64,
    String,
);
use domain_conversation::{ConversationTurn, TurnCommand};
use storage_core::conversation::{validate_conversation_record, *};

#[derive(Clone)]
pub struct SqliteConversationStore {
    store: SqliteWorkspaceStore,
}

impl SqliteConversationStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self { store }
    }

    pub fn get_conversation_turn(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<Option<domain_conversation::ConversationTurn>, StoreError> {
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let turn = turn_id.to_owned();
        self.run(move |connection| load_turn(connection, &workspace, &conversation, &turn))
    }

    pub(crate) fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let (send, recv) = mpsc::channel();
        self.store.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = send.send(f(connection));
                }),
            },
            recv,
        )
    }
}

include!("conversations_parts/store_impl.rs");
include!("conversations_parts/commit_agent_response.rs");

impl ConversationTurnStore for SqliteConversationStore {
    fn replay_conversation_turn(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedConversationTurn>, StoreError> {
        self.replay_conversation_turn(principal_id, request_id, request_payload)
    }

    fn create_conversation_turn(
        &self,
        commit: CreateConversationTurnCommit,
    ) -> Result<CommittedConversationTurn, StoreError> {
        self.create_conversation_turn_inner(commit, None)
    }

    fn create_conversation_with_first_turn(
        &self,
        commit: CreateConversationWithFirstTurnCommit,
    ) -> Result<CommittedConversationFirstTurn, StoreError> {
        self.create_conversation_with_first_turn_inner(commit, None)
    }

    fn settle_conversation_turn(
        &self,
        settlement: SettleConversationTurn,
    ) -> Result<SettledConversationTurn, StoreError> {
        let valid_identity = |value: &str| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        };
        if !valid_identity(&settlement.principal_id)
            || !valid_identity(&settlement.workspace_id)
            || !valid_identity(&settlement.conversation_id)
            || !valid_identity(&settlement.turn_id)
            || settlement.expected_turn_version == 0
            || !matches!(
                settlement.command,
                TurnCommand::Fail { .. } | TurnCommand::SettleCancelled { .. }
            )
            || settlement.session.as_ref().is_some_and(|session| {
                !valid_identity(&session.agent_session_id) || session.expected_session_version == 0
            })
        {
            return Err(StoreError::Invalid(
                "Conversation turn settlement identity is invalid".to_owned(),
            ));
        }
        let mut settlement = settlement;
        if let Some(session) = settlement.session.as_mut() {
            session.occurred_at = canonicalize_utc_timestamp(&session.occurred_at)?;
        }
        let blobs = Arc::clone(&self.store.inner.blobs);
        // Probe under Immediate, put turn/session aggregates outside the lock, then CAS-commit.
        let probed = self.run({
            let settlement = settlement.clone();
            move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let allowed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                params![settlement.workspace_id, settlement.principal_id], |row| row.get(0),
            ).map_err(map_database_error)?;
            if !allowed { return Err(StoreError::NotFound); }
            let current = load_turn(&tx, &settlement.workspace_id, &settlement.conversation_id, &settlement.turn_id)?
                .ok_or(StoreError::NotFound)?;
            if current.version != settlement.expected_turn_version {
                return Err(StoreError::Conflict { expected: Some(settlement.expected_turn_version), actual: Some(current.version) });
            }
            let next = domain_conversation::transition(&current, settlement.expected_turn_version, settlement.command.clone())
                .map_err(|error| match error {
                    domain_conversation::TurnTransitionError::StaleVersion => StoreError::Conflict { expected: Some(settlement.expected_turn_version), actual: Some(current.version) },
                    other => StoreError::Invalid(format!("Conversation turn transition rejected: {other:?}")),
                })?;
            validate_turn_transition_event(&settlement.turn_event, &current, &next, &settlement.command)?;
            if settlement.turn_event.workspace_id != settlement.workspace_id {
                return Err(StoreError::Invalid("ConversationTurn event Workspace mismatch".to_owned()));
            }
            if let Some(control) = settlement.control_event.as_ref() {
                if !matches!(settlement.command, TurnCommand::SettleCancelled { .. }) {
                    return Err(StoreError::Invalid(
                        "a control event requires a CANCELLED settlement".to_owned(),
                    ));
                }
                let _ = control;
            }

            let mut ended_session = None;
            if let Some(end) = settlement.session.as_ref() {
                let mut session = load_agent_session(&tx, &settlement.workspace_id, &end.agent_session_id)?
                    .ok_or(StoreError::NotFound)?;
                if session.scope_kind != "CONVERSATION"
                    || session.conversation_id.as_deref() != Some(settlement.conversation_id.as_str())
                    || session.conversation_turn_id.as_deref() != Some(settlement.turn_id.as_str())
                {
                    return Err(StoreError::Invalid("AgentSession scope does not match the settled turn".to_owned()));
                }
                if session.version != end.expected_session_version {
                    return Err(StoreError::Conflict { expected: Some(end.expected_session_version), actual: Some(session.version) });
                }
                let (target_status, expected_event_type) = match end.end {
                    ConversationSessionEnd::Closed => ("CLOSED", "agent.session.closed.v1"),
                    ConversationSessionEnd::Lost => ("LOST", "agent.session.lost.v1"),
                };
                let status_ok = match end.end {
                    ConversationSessionEnd::Closed => matches!(session.status.as_str(), "ACTIVE" | "INTERRUPTING" | "CLOSING"),
                    ConversationSessionEnd::Lost => matches!(session.status.as_str(), "STARTING" | "ACTIVE" | "INTERRUPTING" | "CLOSING"),
                };
                if !status_ok {
                    return Err(StoreError::Invalid(format!("AgentSession cannot end {target_status} from {}", session.status)));
                }
                let next_session_version = session.version.checked_add(1)
                    .ok_or_else(|| StoreError::Invalid("AgentSession version exhausted".to_owned()))?;
                if end.session_event.workspace_id != settlement.workspace_id
                    || end.session_event.entity_type != "AgentSession"
                    || end.session_event.entity_id != session.agent_session_id
                    || end.session_event.event_type != expected_event_type
                    || end.session_event.entity_revision != next_session_version
                {
                    return Err(StoreError::Invalid("AgentSession settlement event is inconsistent".to_owned()));
                }
                session.status = target_status.to_owned();
                session.closed_at = Some(end.occurred_at.clone());
                session.last_event_at = Some(end.occurred_at.clone());
                session.version = next_session_version;
                ended_session = Some(session);
            }
            tx.commit().map_err(map_database_error)?;
            Ok((current, next, ended_session))
        }})?;
        let (current, next, ended_session) = probed;
        let state_bytes = canonical_json(&next)?;
        let blob = blobs.put(
            &settlement.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if blob.size_bytes != state_bytes.len() as u64
            || blobs.get(&settlement.workspace_id, BlobPurpose::AggregateState, &blob)? != state_bytes
        {
            return Err(StoreError::Integrity(
                "ConversationTurn aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: next.version,
            record_schema_version: 1,
        };
        let session_ref = if let Some(session) = ended_session.as_ref() {
            let session_bytes = canonical_json(session)?;
            let session_blob = blobs.put(
                &settlement.workspace_id,
                BlobPurpose::AggregateState,
                &session_bytes,
                "application/vnd.litecowork.agent-session+json",
            )?;
            if session_blob.size_bytes != session_bytes.len() as u64
                || blobs.get(
                    &settlement.workspace_id,
                    BlobPurpose::AggregateState,
                    &session_blob,
                )? != session_bytes
            {
                return Err(StoreError::Integrity(
                    "AgentSession aggregate state failed BlobStore verification".to_owned(),
                ));
            }
            Some(AggregateStateRef {
                blob: session_blob,
                entity_revision: session.version,
                record_schema_version: 1,
            })
        } else {
            None
        };
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let allowed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                params![settlement.workspace_id, settlement.principal_id], |row| row.get(0),
            ).map_err(map_database_error)?;
            if !allowed { return Err(StoreError::NotFound); }
            let actual = load_turn(&tx, &settlement.workspace_id, &settlement.conversation_id, &settlement.turn_id)?
                .ok_or(StoreError::NotFound)?;
            if actual.version != settlement.expected_turn_version {
                return Err(StoreError::Conflict {
                    expected: Some(settlement.expected_turn_version),
                    actual: Some(actual.version),
                });
            }
            let recomputed = domain_conversation::transition(
                &actual,
                settlement.expected_turn_version,
                settlement.command.clone(),
            )
            .map_err(|error| match error {
                domain_conversation::TurnTransitionError::StaleVersion => StoreError::Conflict {
                    expected: Some(settlement.expected_turn_version),
                    actual: Some(actual.version),
                },
                other => StoreError::Invalid(format!("Conversation turn transition rejected: {other:?}")),
            })?;
            if recomputed != next {
                return Err(StoreError::Integrity(
                    "ConversationTurn settlement aggregate diverged before CAS".to_owned(),
                ));
            }
            if let Some(end) = settlement.session.as_ref() {
                let session = load_agent_session(&tx, &settlement.workspace_id, &end.agent_session_id)?
                    .ok_or(StoreError::NotFound)?;
                if session.version != end.expected_session_version {
                    return Err(StoreError::Conflict {
                        expected: Some(end.expected_session_version),
                        actual: Some(session.version),
                    });
                }
                let target_status = match end.end {
                    ConversationSessionEnd::Closed => "CLOSED",
                    ConversationSessionEnd::Lost => "LOST",
                };
                let updated = tx.execute(
                    "UPDATE agent_sessions SET status=?1, closed_at=?2, last_event_at=?2, version=?3 WHERE workspace_id=?4 AND agent_session_id=?5 AND version=?6",
                    params![target_status, end.occurred_at, to_sql_i64(end.expected_session_version.checked_add(1).ok_or_else(|| StoreError::Invalid("AgentSession version exhausted".to_owned()))?, "AgentSession version")?, settlement.workspace_id, session.agent_session_id, to_sql_i64(end.expected_session_version, "AgentSession version")?],
                ).map_err(map_database_error)?;
                if updated != 1 {
                    return Err(StoreError::Conflict { expected: Some(end.expected_session_version), actual: None });
                }
                if end.end == ConversationSessionEnd::Closed {
                    tx.execute(
                        "UPDATE agent_host_instances SET state='READY', last_used_at=?1, idle_since=?1 WHERE host_instance_id=(SELECT host_instance_id FROM agent_session_host_bindings WHERE agent_session_id=?2)",
                        params![end.occurred_at, session.agent_session_id],
                    ).map_err(map_database_error)?;
                }
                tx.execute(
                    "DELETE FROM agent_session_host_bindings WHERE agent_session_id=?1",
                    params![session.agent_session_id],
                ).map_err(map_database_error)?;
            }
            let next_version = i64::try_from(next.version).map_err(|_| StoreError::Invalid("ConversationTurn version exhausted".to_owned()))?;
            let updated = tx.execute(
                "UPDATE conversation_turns SET status=?1,settled_at=?2,version=?3 WHERE turn_id=?4 AND conversation_id=?5 AND version=?6",
                params![status_string(next.status)?, next.settled_at, next_version, settlement.turn_id, settlement.conversation_id, i64::try_from(settlement.expected_turn_version).unwrap_or(-1)],
            ).map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict { expected: Some(settlement.expected_turn_version), actual: None });
            }
            tx.execute(
                "UPDATE conversation_dispatch_intents SET state='SETTLED', settled_at=?1, version=version+1 WHERE turn_id=?2 AND retry_ordinal=?3 AND state<>'SETTLED'",
                params![next.settled_at, settlement.turn_id, i64::from(current.retry_ordinal)],
            ).map_err(map_database_error)?;
            // B-10: one usage row per attempt. ON CONFLICT DO NOTHING keeps a replay or an
            // earlier row from failing the settlement.
            let (attribution, input_tokens, output_tokens) = match settlement.usage {
                Some(usage) => (
                    match usage.attribution_source {
                        storage_core::conversation::UsageAttributionSource::ProviderReported => "PROVIDER_REPORTED",
                        storage_core::conversation::UsageAttributionSource::EstimatedLocal => "ESTIMATED_LOCAL",
                    },
                    Some(to_sql_i64(usage.input_tokens, "input tokens")?),
                    Some(to_sql_i64(usage.output_tokens, "output tokens")?),
                ),
                None => ("UNKNOWN", None, None),
            };
            tx.execute(
                "INSERT INTO conversation_turn_usage_records(usage_id,turn_id,retry_ordinal,conversation_id,attribution_source,input_tokens,output_tokens,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT DO NOTHING",
                params![
                    format!("usage-{}-{}", settlement.turn_id, current.retry_ordinal),
                    settlement.turn_id,
                    i64::from(current.retry_ordinal),
                    settlement.conversation_id,
                    attribution,
                    input_tokens,
                    output_tokens,
                    next.settled_at,
                ],
            ).map_err(map_database_error)?;
            if let Some(control) = settlement.control_event.as_ref() {
                if !matches!(settlement.command, TurnCommand::SettleCancelled { .. }) {
                    return Err(StoreError::Invalid(
                        "a control event requires a CANCELLED settlement".to_owned(),
                    ));
                }
                tx.execute(
                    "INSERT INTO conversation_control_events(control_event_id,workspace_id,conversation_id,turn_id,kind,occurred_at) VALUES(?1,?2,?3,?4,'OWNER_TOOK_CONTROL',?5)",
                    params![
                        control.control_event_id,
                        settlement.workspace_id,
                        settlement.conversation_id,
                        settlement.turn_id,
                        control.occurred_at,
                    ],
                )
                .map_err(map_database_error)?;
            }
            insert_domain_event(&tx, &settlement.turn_event, &state_ref)?;
            if let (Some(end), Some(session_ref)) = (settlement.session.as_ref(), session_ref.as_ref()) {
                insert_domain_event(&tx, &end.session_event, session_ref)?;
            }
            tx.commit().map_err(map_database_error)?;
            Ok(SettledConversationTurn { turn: next, session: ended_session })
        })
    }

    fn find_conversation_turn_command_replay(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        request_id: &str,
    ) -> Result<Option<ConversationTurn>, StoreError> {
        if workspace_id.trim().is_empty()
            || turn_id.trim().is_empty()
            || request_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "Conversation command replay identity is invalid".to_owned(),
            ));
        }
        let (workspace, conversation, turn, request) = (
            workspace_id.to_owned(),
            conversation_id.to_owned(),
            turn_id.to_owned(),
            request_id.to_owned(),
        );
        self.run(move |connection| {
            let replayed: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM domain_events WHERE workspace_id=?1 AND entity_type='ConversationTurn' AND entity_id=?2 AND causation_id=?3)",
                params![workspace, turn, request], |row| row.get(0),
            ).map_err(map_database_error)?;
            if !replayed { return Ok(None); }
            load_turn(connection, &workspace, &conversation, &turn)
        })
    }

    fn claim_conversation_dispatch_intent(
        &self,
        turn_id: &str,
        retry_ordinal: u32,
        runtime_incarnation_id: &str,
        claimed_at: &str,
    ) -> Result<bool, StoreError> {
        if turn_id.trim().is_empty() || runtime_incarnation_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Conversation dispatch claim identity is invalid".to_owned(),
            ));
        }
        let claimed_at = canonicalize_utc_timestamp(claimed_at)?;
        let (turn_id, incarnation) = (turn_id.to_owned(), runtime_incarnation_id.to_owned());
        self.run(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE conversation_dispatch_intents SET state='CLAIMED', claimed_by_runtime_incarnation=?1, claimed_at=?2, version=version+1 WHERE turn_id=?3 AND retry_ordinal=?4 AND state='UNCLAIMED'",
                    params![incarnation, claimed_at, turn_id, i64::from(retry_ordinal)],
                )
                .map_err(map_database_error)?;
            Ok(changed == 1)
        })
    }

    fn get_conversation_dispatch_intent(
        &self,
        turn_id: &str,
        retry_ordinal: u32,
    ) -> Result<Option<ConversationDispatchIntent>, StoreError> {
        if turn_id.trim().is_empty() || turn_id.len() > 256 || turn_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "Conversation dispatch intent identity is invalid".to_owned(),
            ));
        }
        let turn_id = turn_id.to_owned();
        self.run(move |connection| {
            let row = connection
                .query_row(
                    "SELECT c.workspace_id,i.conversation_id,i.turn_id,i.retry_ordinal,i.state,i.claimed_by_runtime_incarnation,i.claimed_at,i.settled_at,i.created_at FROM conversation_dispatch_intents i JOIN conversation_turns t ON t.turn_id=i.turn_id AND t.conversation_id=i.conversation_id JOIN conversations c ON c.conversation_id=t.conversation_id WHERE i.turn_id=?1 AND i.retry_ordinal=?2",
                    params![turn_id, i64::from(retry_ordinal)],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, Option<String>>(6)?,
                            row.get::<_, Option<String>>(7)?,
                            row.get::<_, String>(8)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((workspace_id, conversation_id, stored_turn_id, ordinal, state, owner, claimed_at, settled_at, created_at)) = row else {
                return Ok(None);
            };
            let retry_ordinal = u32::try_from(ordinal).map_err(|_| {
                StoreError::Integrity("Conversation dispatch retry ordinal is invalid".to_owned())
            })?;
            let state = match state.as_str() {
                "UNCLAIMED" => ConversationDispatchState::Unclaimed,
                "CLAIMED" => ConversationDispatchState::Claimed,
                "SETTLED" => ConversationDispatchState::Settled,
                _ => {
                    return Err(StoreError::Integrity(
                        "Conversation dispatch state is invalid".to_owned(),
                    ));
                }
            };
            let valid_identity = |value: &str| {
                !value.trim().is_empty()
                    && value.len() <= 256
                    && !value.chars().any(char::is_control)
            };
            let valid_lifecycle = match state {
                ConversationDispatchState::Unclaimed => {
                    owner.is_none() && claimed_at.is_none() && settled_at.is_none()
                }
                ConversationDispatchState::Claimed => {
                    owner.as_deref().is_some_and(valid_identity)
                        && claimed_at.is_some()
                        && settled_at.is_none()
                }
                // The canonical v29 CHECK permits settlement from UNCLAIMED (for
                // undispatched cancellation/recovery), so SETTLED does not prove an
                // earlier claim and must be classified as a non-owner by the caller.
                ConversationDispatchState::Settled => settled_at.is_some(),
            };
            if !valid_identity(&workspace_id)
                || !valid_identity(&conversation_id)
                || stored_turn_id != turn_id
                || !valid_identity(&created_at)
                || !valid_lifecycle
            {
                return Err(StoreError::Integrity(
                    "Conversation dispatch intent record is inconsistent".to_owned(),
                ));
            }
            Ok(Some(ConversationDispatchIntent {
                workspace_id,
                conversation_id,
                turn_id: stored_turn_id,
                retry_ordinal,
                state,
                claimed_by_runtime_incarnation: owner,
                created_at,
            }))
        })
    }

    fn release_conversation_dispatch_intent(
        &self,
        turn_id: &str,
        retry_ordinal: u32,
    ) -> Result<bool, StoreError> {
        if turn_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Conversation dispatch release identity is invalid".to_owned(),
            ));
        }
        let turn_id = turn_id.to_owned();
        self.run(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE conversation_dispatch_intents SET state='UNCLAIMED', claimed_by_runtime_incarnation=NULL, claimed_at=NULL, version=version+1 WHERE turn_id=?1 AND retry_ordinal=?2 AND state='CLAIMED'",
                    params![turn_id, i64::from(retry_ordinal)],
                )
                .map_err(map_database_error)?;
            Ok(changed == 1)
        })
    }

    fn list_conversation_dispatch_intents(
        &self,
        state: ConversationDispatchState,
        limit: usize,
    ) -> Result<Vec<ConversationDispatchIntent>, StoreError> {
        if !(1..=1024).contains(&limit) {
            return Err(StoreError::Invalid(
                "Conversation dispatch intent page size is invalid".to_owned(),
            ));
        }
        self.run(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT c.workspace_id,i.conversation_id,i.turn_id,i.retry_ordinal,i.state,i.claimed_by_runtime_incarnation,i.created_at FROM conversation_dispatch_intents i JOIN conversations c ON c.conversation_id=i.conversation_id WHERE i.state=?1 ORDER BY i.created_at,i.turn_id,i.retry_ordinal LIMIT ?2",
                )
                .map_err(map_database_error)?;
            let rows = statement
                .query_map(params![state.as_str(), limit as i64], |row| {
                    Ok(ConversationDispatchIntent {
                        workspace_id: row.get(0)?,
                        conversation_id: row.get(1)?,
                        turn_id: row.get(2)?,
                        retry_ordinal: u32::try_from(row.get::<_, i64>(3)?).unwrap_or(u32::MAX),
                        state,
                        claimed_by_runtime_incarnation: row.get(5)?,
                        created_at: row.get(6)?,
                    })
                })
                .map_err(map_database_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_database_error)
        })
    }

    fn append_conversation_turn_activity(
        &self,
        record: storage_core::conversation::ConversationActivityRecord,
    ) -> Result<(), StoreError> {
        let valid = |value: &str| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        };
        if !valid(&record.turn_id)
            || !valid(&record.conversation_id)
            || record.sequence == 0
            || record.sequence as usize
                > storage_core::conversation::CONVERSATION_ACTIVITY_MAX_PER_ATTEMPT
            || record
                .call_ref
                .as_deref()
                .is_some_and(|v| !valid(v) || v.len() > 128)
            || record
                .label
                .as_deref()
                .is_some_and(|v| v.len() > 128 || v.chars().any(char::is_control))
        {
            return Err(StoreError::Invalid(
                "Conversation activity record is invalid".to_owned(),
            ));
        }
        self.run(move |connection| {
            connection
                .execute(
                    "INSERT INTO conversation_turn_activity_records(activity_id,turn_id,retry_ordinal,conversation_id,sequence,kind,status,call_ref,label,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT DO NOTHING",
                    params![
                        format!("activity-{}-{}-{}", record.turn_id, record.retry_ordinal, record.sequence),
                        record.turn_id,
                        i64::from(record.retry_ordinal),
                        record.conversation_id,
                        i64::from(record.sequence),
                        record.kind,
                        record.status,
                        record.call_ref,
                        record.label,
                        record.created_at,
                    ],
                )
                .map_err(map_database_error)?;
            Ok(())
        })
    }

    fn list_conversation_turn_activity(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        retry_ordinal: u32,
        limit: usize,
    ) -> Result<Vec<storage_core::conversation::ConversationActivityRecord>, StoreError> {
        if !(1..=storage_core::conversation::CONVERSATION_ACTIVITY_MAX_PER_ATTEMPT).contains(&limit)
        {
            return Err(StoreError::Invalid(
                "Conversation activity page size is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let turn = turn_id.to_owned();
        self.run(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT a.turn_id,a.retry_ordinal,a.conversation_id,a.sequence,a.kind,a.status,a.call_ref,a.label,a.created_at FROM conversation_turn_activity_records a JOIN conversations c ON c.conversation_id=a.conversation_id WHERE c.workspace_id=?1 AND a.conversation_id=?2 AND a.turn_id=?3 AND a.retry_ordinal=?4 ORDER BY a.sequence LIMIT ?5",
                )
                .map_err(map_database_error)?;
            let rows = statement
                .query_map(
                    params![workspace, conversation, turn, i64::from(retry_ordinal), limit as i64],
                    |row| {
                        Ok(storage_core::conversation::ConversationActivityRecord {
                            turn_id: row.get(0)?,
                            retry_ordinal: u32::try_from(row.get::<_, i64>(1)?).unwrap_or(u32::MAX),
                            conversation_id: row.get(2)?,
                            sequence: u32::try_from(row.get::<_, i64>(3)?).unwrap_or(u32::MAX),
                            kind: row.get(4)?,
                            status: row.get(5)?,
                            call_ref: row.get(6)?,
                            label: row.get(7)?,
                            created_at: row.get(8)?,
                        })
                    },
                )
                .map_err(map_database_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(map_database_error)
        })
    }

    fn commit_conversation_agent_response(
        &self,
        commit: CommitConversationAgentResponse,
    ) -> Result<CommittedConversationAgentResponse, StoreError> {
        self.commit_conversation_agent_response_impl(commit)
    }

    fn load_conversation_context_for_turn(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<ConversationContextPackage, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || conversation_id.trim().is_empty()
            || turn_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "Conversation context read identity is invalid".to_owned(),
            ));
        }
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let turn = turn_id.to_owned();
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            let allowed: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                    params![workspace, principal],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }

            let (through_message_id, through_revision, target_event_count): (
                String,
                Option<i64>,
                i64,
            ) = transaction
                .query_row(
                    "SELECT t.user_message_id,MIN(e.entity_revision),COUNT(e.event_id) FROM conversation_turns t JOIN conversations c ON c.conversation_id=t.conversation_id JOIN conversation_messages m ON m.message_id=t.user_message_id AND m.conversation_id=t.conversation_id LEFT JOIN domain_events e ON e.workspace_id=c.workspace_id AND e.entity_type='Conversation' AND e.entity_id=t.conversation_id AND e.type='conversation.message.added.v1' AND json_extract(e.payload_json,'$.message_id')=m.message_id WHERE c.workspace_id=?1 AND t.conversation_id=?2 AND t.turn_id=?3 GROUP BY t.user_message_id",
                    params![workspace, conversation, turn],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?
                .ok_or(StoreError::NotFound)?;
            if target_event_count != 1 || through_revision.is_none_or(|revision| revision <= 0) {
                return Err(StoreError::Integrity(
                    "Conversation turn user message has no unique append revision".to_owned(),
                ));
            }
            let through_revision = through_revision.expect("validated message revision");
            let orphan_message_count: i64 = transaction
                .query_row(
                    "SELECT COUNT(*) FROM conversation_messages m WHERE m.conversation_id=?1 AND NOT EXISTS (SELECT 1 FROM domain_events e WHERE e.workspace_id=?2 AND e.entity_type='Conversation' AND e.entity_id=m.conversation_id AND e.type='conversation.message.added.v1' AND json_extract(e.payload_json,'$.message_id')=m.message_id)",
                    params![conversation, workspace],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if orphan_message_count != 0 {
                return Err(StoreError::Integrity(
                    "Conversation contains a message without its append event".to_owned(),
                ));
            }

            let event_payload: String = transaction
                .query_row(
                    "SELECT payload_json FROM domain_events WHERE workspace_id=?1 AND entity_type='ConversationTurn' AND entity_id=?2 AND type='conversation.turn.created.v2'",
                    params![workspace, turn],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?
                .ok_or_else(|| StoreError::Integrity(
                    "Conversation turn creation event is missing".to_owned(),
                ))?;
            let event_payload: Value = serde_json::from_str(&event_payload)
                .map_err(|_| StoreError::Integrity(
                    "Conversation turn creation event is invalid".to_owned(),
                ))?;
            let target_agent_binding_id = event_payload
                .get("agent_binding_id")
                .and_then(Value::as_str)
                .ok_or_else(|| StoreError::Integrity(
                    "Conversation turn has no selected AgentBinding".to_owned(),
                ))?;

            let (message_count, context_bytes, event_count): (i64, i64, i64) = transaction
                .query_row(
                    "SELECT COUNT(DISTINCT m.message_id),COALESCE(SUM(length(CAST(m.message_id AS BLOB))+length(CAST(m.role AS BLOB))+length(CAST(m.content_json AS BLOB))+length(CAST(m.resource_refs_json AS BLOB))+length(CAST(m.created_at AS BLOB))+COALESCE(length(CAST(m.agent_binding_id AS BLOB)),0)),0),COUNT(*) FROM conversation_messages m JOIN domain_events e ON e.workspace_id=?2 AND e.entity_type='Conversation' AND e.entity_id=m.conversation_id AND e.type='conversation.message.added.v1' AND json_extract(e.payload_json,'$.message_id')=m.message_id WHERE m.conversation_id=?1 AND e.entity_revision<=?3",
                    params![conversation, workspace, through_revision],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(map_database_error)?;
            if event_count != message_count {
                return Err(StoreError::Integrity(
                    "Conversation message has duplicate append revisions".to_owned(),
                ));
            }
            // The B-07 window applies after this read: only the most recent
            // CONVERSATION_CONTEXT_MAX_MESSAGES committed messages are loaded and the
            // package builder reduces further by bytes, counting what it omits.
            if message_count < 0 || context_bytes < 0 {
                return Err(StoreError::Integrity(
                    "Conversation context size is invalid".to_owned(),
                ));
            }

            let mut statement = transaction
                .prepare(
                    "SELECT m.message_id,m.conversation_id,m.author_json,m.role,m.agent_session_id,m.agent_binding_id,m.turn_id,m.content_json,m.resource_refs_json,m.source_channel_ref_json,m.created_at,e.entity_revision FROM conversation_messages m JOIN domain_events e ON e.workspace_id=?2 AND e.entity_type='Conversation' AND e.entity_id=m.conversation_id AND e.type='conversation.message.added.v1' AND json_extract(e.payload_json,'$.message_id')=m.message_id WHERE m.conversation_id=?1 AND e.entity_revision<=?3 ORDER BY e.entity_revision DESC,m.message_id DESC LIMIT ?4",
                )
                .map_err(map_database_error)?;
            let mut rows = statement
                .query_map(
                    params![
                        conversation,
                        workspace,
                        through_revision,
                        CONVERSATION_CONTEXT_MAX_MESSAGES as i64
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, Option<String>>(6)?,
                            row.get::<_, String>(7)?,
                            row.get::<_, String>(8)?,
                            row.get::<_, Option<String>>(9)?,
                            row.get::<_, String>(10)?,
                            row.get::<_, i64>(11)?,
                        ))
                    },
                )
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)?;
            drop(statement);
            rows.reverse();
            let oldest_loaded_revision = rows.first().map(|row| row.11);
            let messages = rows
                .into_iter()
                .map(|row| {
                    let conversation_revision = u64::try_from(row.11).map_err(|_| {
                        StoreError::Integrity("Conversation message revision is invalid".to_owned())
                    })?;
                    Ok(ConversationContextSourceMessage {
                        conversation_revision,
                        message: ConversationMessageRecord {
                            message_id: row.0,
                            conversation_id: row.1,
                            author: serde_json::from_str(&row.2).map_err(|_| {
                                StoreError::Integrity("Conversation message author is invalid".to_owned())
                            })?,
                            role: row.3,
                            agent_session_id: row.4,
                            agent_binding_id: row.5,
                            turn_id: row.6,
                            content: serde_json::from_str(&row.7).map_err(|_| {
                                StoreError::Integrity("Conversation message content is invalid".to_owned())
                            })?,
                            resource_refs: serde_json::from_str(&row.8).map_err(|_| {
                                StoreError::Integrity("Conversation message resources are invalid".to_owned())
                            })?,
                            source_channel_ref: row
                                .9
                                .map(|value| serde_json::from_str(&value))
                                .transpose()
                                .map_err(|_| StoreError::Integrity(
                                    "Conversation message channel reference is invalid".to_owned(),
                                ))?,
                            created_at: row.10,
                        },
                    })
                })
                .collect::<Result<Vec<_>, StoreError>>()?;

            let mut context = build_conversation_context_package(
                &conversation,
                target_agent_binding_id,
                &through_message_id,
                &messages,
            )?;
            if let (true, Some(oldest)) = (
                message_count as usize > CONVERSATION_CONTEXT_MAX_MESSAGES,
                oldest_loaded_revision,
            ) {
                let older: i64 = transaction
                    .query_row(
                        "SELECT COUNT(DISTINCT m.message_id) FROM conversation_messages m JOIN domain_events e ON e.workspace_id=?2 AND e.entity_type='Conversation' AND e.entity_id=m.conversation_id AND e.type='conversation.message.added.v1' AND json_extract(e.payload_json,'$.message_id')=m.message_id WHERE m.conversation_id=?1 AND e.entity_revision<?3 AND m.role<>'SYSTEM_NOTICE'",
                        params![conversation, workspace, oldest],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                context.omitted_message_count = context
                    .omitted_message_count
                    .saturating_add(u32::try_from(older).unwrap_or(u32::MAX));
            }
            transaction.commit().map_err(map_database_error)?;
                        match read_conversation_status(connection, &conversation)? {
                ConversationStatus::DeletionPending | ConversationStatus::Deleted => {
                    return Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned()));
                }
                _ => {}
            }
            Ok(context)
        })
    }

    fn transition_conversation_turn(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        expected_version: u64,
        command: TurnCommand,
        event: EventDraft,
    ) -> Result<ConversationTurn, StoreError> {
        self.transition_conversation_turn_with_runtime_fence(
            principal_id,
            workspace_id,
            conversation_id,
            turn_id,
            expected_version,
            command,
            event,
            None,
        )
    }

    fn transition_conversation_turn_with_runtime_fence(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        expected_version: u64,
        command: TurnCommand,
        event: EventDraft,
        runtime_fence: Option<RuntimeExecutionFence>,
    ) -> Result<ConversationTurn, StoreError> {
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let id = turn_id.to_owned();
        let blobs = Arc::clone(&self.store.inner.blobs);
        // Probe under Immediate, put turn aggregate outside the lock, then CAS-commit.
        let probed = self.run({
            let principal = principal.clone();
            let workspace = workspace.clone();
            let conversation = conversation.clone();
            let id = id.clone();
            let command = command.clone();
            let event = event.clone();
            let runtime_fence = runtime_fence.clone();
            move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let allowed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                params![workspace, principal], |row| row.get(0),
            ).map_err(map_database_error)?;
            if !allowed { return Err(StoreError::NotFound); }
            let needs_retry_fence = if matches!(command, TurnCommand::Retry) {
                if let Some(request_id) = event.causation_id.as_deref() {
                    let already_retried: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM domain_events WHERE workspace_id=?1 AND entity_type='ConversationTurn' AND entity_id=?2 AND causation_id=?3 AND type='conversation.turn.retried.v1')",
                        params![workspace, id, request_id],
                        |row| row.get(0),
                    ).map_err(map_database_error)?;
                    if already_retried {
                        let replay = load_turn(&tx, &workspace, &conversation, &id)?
                            .ok_or_else(|| StoreError::Integrity("Conversation Retry receipt has no current turn".to_owned()))?;
                        tx.commit().map_err(map_database_error)?;
                        return Ok(Err(replay));
                    }
                }
                if runtime_fence.is_none() {
                    return Err(StoreError::Invalid(CONVERSATION_RUNTIME_UNAVAILABLE.to_owned()));
                }
                true
            } else if runtime_fence.is_some() {
                return Err(StoreError::Invalid(
                    "Runtime execution fence is only valid for Retry".to_owned(),
                ));
            } else {
                false
            };
            let current = load_turn(&tx, &workspace, &conversation, &id)?
                .ok_or(StoreError::NotFound)?;
            if current.version != expected_version {
                return Err(StoreError::Conflict { expected: Some(expected_version), actual: Some(current.version) });
            }
            if matches!(command, TurnCommand::Start { .. }) {
                return Err(StoreError::Invalid(CONVERSATION_SESSION_ADMISSION_UNAVAILABLE.to_owned()));
            }
            let next = domain_conversation::transition(&current, expected_version, command.clone())
                .map_err(|error| match error {
                    domain_conversation::TurnTransitionError::StaleVersion => StoreError::Conflict { expected: Some(expected_version), actual: Some(current.version) },
                    other => StoreError::Invalid(format!("Conversation turn transition rejected: {other:?}")),
                })?;
            validate_turn_transition_event(&event, &current, &next, &command)?;
            if event.workspace_id != workspace {
                return Err(StoreError::Invalid("ConversationTurn event Workspace mismatch".to_owned()));
            }
            if matches!(command, TurnCommand::Resume { .. }) {
                let Some(session_id) = next.agent_session_id.as_deref() else {
                    return Err(StoreError::Invalid("Conversation session is not ready".to_owned()));
                };
                let ready: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE workspace_id=?1 AND conversation_id=?2 AND conversation_turn_id=?3 AND agent_session_id=?4 AND scope_kind='CONVERSATION' AND status='ACTIVE')",
                    params![workspace, conversation, id, session_id],
                    |row| row.get(0),
                ).map_err(map_database_error)?;
                if !ready {
                    return Err(StoreError::Invalid("CONVERSATION_SESSION_NOT_READY".to_owned()));
                }
            }
            if matches!(command, TurnCommand::Retry) {
                let other_in_flight: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND turn_id<>?2 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                    params![conversation, id], |row| row.get(0),
                ).map_err(map_database_error)?;
                if other_in_flight {
                    return Err(StoreError::Invalid(CONVERSATION_TURN_IN_PROGRESS.to_owned()));
                }
            }
            let _ = needs_retry_fence;
            tx.commit().map_err(map_database_error)?;
            Ok(Ok((current, next)))
        }})?;
        let (current, next) = match probed {
            Err(replay) => return Ok(replay),
            Ok(fields) => fields,
        };
        let state_bytes = canonical_json(&next)?;
        let blob = blobs.put(
            &workspace,
            BlobPurpose::AggregateState,
            &state_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if blob.size_bytes != state_bytes.len() as u64
            || blobs.get(&workspace, BlobPurpose::AggregateState, &blob)? != state_bytes
        {
            return Err(StoreError::Integrity(
                "ConversationTurn aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: next.version,
            record_schema_version: 1,
        };
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let allowed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                params![workspace, principal], |row| row.get(0),
            ).map_err(map_database_error)?;
            if !allowed { return Err(StoreError::NotFound); }
            let retry_fence = if matches!(command, TurnCommand::Retry) {
                if let Some(request_id) = event.causation_id.as_deref() {
                    let already_retried: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM domain_events WHERE workspace_id=?1 AND entity_type='ConversationTurn' AND entity_id=?2 AND causation_id=?3 AND type='conversation.turn.retried.v1')",
                        params![workspace, id, request_id],
                        |row| row.get(0),
                    ).map_err(map_database_error)?;
                    if already_retried {
                        let replay = load_turn(&tx, &workspace, &conversation, &id)?
                            .ok_or_else(|| StoreError::Integrity("Conversation Retry receipt has no current turn".to_owned()))?;
                        tx.commit().map_err(map_database_error)?;
                        return Ok(replay);
                    }
                }
                Some(runtime_fence.as_ref().ok_or_else(|| {
                    StoreError::Invalid(CONVERSATION_RUNTIME_UNAVAILABLE.to_owned())
                })?)
            } else if runtime_fence.is_some() {
                return Err(StoreError::Invalid(
                    "Runtime execution fence is only valid for Retry".to_owned(),
                ));
            } else {
                None
            };
            let actual = load_turn(&tx, &workspace, &conversation, &id)?
                .ok_or(StoreError::NotFound)?;
            if actual.version != expected_version {
                return Err(StoreError::Conflict { expected: Some(expected_version), actual: Some(actual.version) });
            }
            if matches!(command, TurnCommand::Start { .. }) {
                return Err(StoreError::Invalid(CONVERSATION_SESSION_ADMISSION_UNAVAILABLE.to_owned()));
            }
            let recomputed = domain_conversation::transition(&actual, expected_version, command.clone())
                .map_err(|error| match error {
                    domain_conversation::TurnTransitionError::StaleVersion => StoreError::Conflict { expected: Some(expected_version), actual: Some(actual.version) },
                    other => StoreError::Invalid(format!("Conversation turn transition rejected: {other:?}")),
                })?;
            if recomputed != next {
                return Err(StoreError::Integrity(
                    "ConversationTurn transition aggregate diverged before CAS".to_owned(),
                ));
            }
            validate_turn_transition_event(&event, &actual, &next, &command)?;
            if event.workspace_id != workspace {
                return Err(StoreError::Invalid("ConversationTurn event Workspace mismatch".to_owned()));
            }
            if matches!(command, TurnCommand::Resume { .. }) {
                let Some(session_id) = next.agent_session_id.as_deref() else {
                    return Err(StoreError::Invalid("Conversation session is not ready".to_owned()));
                };
                let ready: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE workspace_id=?1 AND conversation_id=?2 AND conversation_turn_id=?3 AND agent_session_id=?4 AND scope_kind='CONVERSATION' AND status='ACTIVE')",
                    params![workspace, conversation, id, session_id],
                    |row| row.get(0),
                ).map_err(map_database_error)?;
                if !ready {
                    return Err(StoreError::Invalid("CONVERSATION_SESSION_NOT_READY".to_owned()));
                }
            }
            if matches!(command, TurnCommand::Retry) {
                let other_in_flight: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND turn_id<>?2 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                    params![conversation, id], |row| row.get(0),
                ).map_err(map_database_error)?;
                if other_in_flight {
                    return Err(StoreError::Invalid(CONVERSATION_TURN_IN_PROGRESS.to_owned()));
                }
            }
            if let Some(fence) = retry_fence {
                // Exact replay and all non-mutating transition checks are complete. The
                // readiness fence is atomic with Retry and precedes durable effects.
                require_runtime_execution_ready(&tx, fence)?;
            }
            let next_version = i64::try_from(next.version).map_err(|_| StoreError::Invalid("ConversationTurn version exhausted".to_owned()))?;
            let updated = tx.execute(
                "UPDATE conversation_turns SET agent_session_id=?1,status=?2,retry_ordinal=?3,settled_at=?4,version=?5 WHERE turn_id=?6 AND conversation_id=?7 AND version=?8",
                params![next.agent_session_id, status_string(next.status)?, next.retry_ordinal, next.settled_at, next_version, id, conversation, i64::try_from(expected_version).unwrap_or(-1)],
            ).map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict { expected: Some(expected_version), actual: None });
            }
            if matches!(command, TurnCommand::Retry) {
                // The new attempt owes a dispatch; the same transaction that reopens the
                // turn records it so a crash cannot strand an OPEN turn without an intent.
                tx.execute(
                    "INSERT INTO conversation_dispatch_intents(turn_id,retry_ordinal,conversation_id,state,created_at) VALUES(?1,?2,?3,'UNCLAIMED',?4)",
                    params![id, i64::from(next.retry_ordinal), conversation, event.recorded_at],
                ).map_err(map_database_error)?;
            }
            if next.status.is_terminal() {
                // A settled attempt owes no further dispatch (outbox state SETTLED).
                tx.execute(
                    "UPDATE conversation_dispatch_intents SET state='SETTLED', settled_at=?1, version=version+1 WHERE turn_id=?2 AND retry_ordinal=?3 AND state<>'SETTLED'",
                    params![next.settled_at, id, i64::from(current.retry_ordinal)],
                ).map_err(map_database_error)?;
            }
            insert_domain_event(&tx, &event, &state_ref)?;
            tx.commit().map_err(map_database_error)?;
            Ok(next)
        })
    }

    fn resolve_conversation_session_host_for_turn(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<Option<ResolvedConversationHost>, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || conversation_id.trim().is_empty()
            || turn_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "Conversation host resolution identity is invalid".to_owned(),
            ));
        }
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let turn = turn_id.to_owned();
        self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            let allowed: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                    params![workspace, principal],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            let now_format = time::format_description::parse_borrowed::<1>(
                "[year]-[month]-[day]T[hour]:[minute]:[second]Z",
            )
            .map_err(|_| StoreError::Invalid("timestamp format unavailable".to_owned()))?;
            let now = time::OffsetDateTime::now_utc()
                .format(&now_format)
                .map_err(|_| StoreError::Invalid("clock unavailable".to_owned()))?;
            resolve_conversation_session_host_in_transaction(
                &transaction,
                &workspace,
                &conversation,
                &turn,
                &now,
            )
        })
    }
}

include!("conversations_parts/part02.rs");
include!("conversations_parts/part03.rs");
include!("conversations_parts/part04.rs");
