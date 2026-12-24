impl ConversationStore for SqliteConversationStore {
    fn create_conversation(
        &self,
        commit: CreateConversationCommit,
    ) -> Result<CommittedConversation, StoreError> {
        validate_conversation_record(&commit.conversation)?;
        if commit.request.principal_id.trim().is_empty()
            || !super::valid_shared_idempotency_key(&commit.request.request_id)
            || commit.event.workspace_id != commit.conversation.workspace_id
            || commit.event.entity_type != "Conversation"
            || commit.event.entity_id != commit.conversation.conversation_id
            || commit.event.entity_revision != 1
            || commit.event.event_type != "conversation.created.v1"
            || commit
                .event
                .payload
                .get("conversation_id")
                .and_then(Value::as_str)
                != Some(commit.conversation.conversation_id.as_str())
        {
            return Err(StoreError::Invalid(
                "Conversation creation commit is inconsistent".to_owned(),
            ));
        }

        let state_bytes = canonical_json(&commit.conversation)?;
        let request_digest = digest(&canonical_json(&commit.request.request_payload)?);
        let principal_id = commit.request.principal_id.clone();
        let request_id = commit.request.request_id.clone();
        let precheck_digest = request_digest.clone();
        if let Some(replay) = self.run(move |connection| {
            let transaction = connection.transaction().map_err(map_database_error)?;
            let replay = verify_request_receipt::<Value>(
                &transaction,
                &principal_id,
                &request_id,
                &precheck_digest,
            )?
            .map(|value| {
                serde_json::from_value::<CommittedConversation>(value).map_err(|_| {
                    StoreError::Integrity("Conversation idempotency receipt is invalid".to_owned())
                })
            })
            .transpose()?;
            transaction.commit().map_err(map_database_error)?;
            Ok(replay)
        })? {
            return Ok(replay);
        }
        let blobs = Arc::clone(&self.store.inner.blobs);
        // BlobStore I/O stays outside Immediate so WAL writers are not blocked on disk.
        let blob = blobs.put(
            &commit.conversation.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if blob.size_bytes != state_bytes.len() as u64
            || blobs.get(
                &commit.conversation.workspace_id,
                BlobPurpose::AggregateState,
                &blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "Conversation aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: 1,
            record_schema_version: 1,
        };
        self.run(move |connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(map_database_error)?;
            if let Some(value) = verify_request_receipt::<Value>(&transaction, &commit.request.principal_id, &commit.request.request_id, &request_digest)? {
                let replay: CommittedConversation = serde_json::from_value(value).map_err(|_| StoreError::Integrity("Conversation idempotency receipt is invalid".to_owned()))?;
                transaction.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            let workspace_status: Option<String> = transaction
                .query_row(
                    "SELECT status FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2",
                    params![commit.conversation.workspace_id, commit.request.principal_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some(workspace_status) = workspace_status else {
                return Err(StoreError::NotFound);
            };
            if workspace_status != "ACTIVE" {
                return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned()));
            }
            transaction.execute(
                "INSERT INTO conversations(conversation_id,workspace_id,title,active_agent_binding_id,created_at,version) VALUES(?1,?2,?3,NULL,?4,1)",
                params![commit.conversation.conversation_id, commit.conversation.workspace_id, commit.conversation.title, commit.conversation.created_at],
            ).map_err(map_database_error)?;
            if let Some(title) = &commit.conversation.title {
                index_text_terms(&transaction, &blobs, &commit.conversation.workspace_id, &commit.conversation.conversation_id, "", title)?;
            }
            let event = insert_domain_event(&transaction, &commit.event, &state_ref)?;
            let accepted = CommittedConversation { conversation: commit.conversation, event };
            let response_json = String::from_utf8(canonical_json(&accepted)?).map_err(|error| StoreError::Invalid(error.to_string()))?;
            transaction.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![commit.request.principal_id, commit.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), accepted.event.recorded_at],
            ).map_err(map_database_error)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(accepted)
        })
    }

    fn set_conversation_agent_binding_idempotent(
        &self,
        commit: SetConversationAgentBinding,
    ) -> Result<CommittedConversation, StoreError> {
        let next_version = commit
            .expected_version
            .checked_add(1)
            .filter(|version| *version <= i64::MAX as u64)
            .ok_or_else(|| StoreError::Invalid("Conversation version exhausted".to_owned()))?;
        let request_payload = &commit.request.request_payload;
        let binding_matches = match commit.agent_binding_id.as_deref() {
            Some(binding_id) => {
                request_payload
                    .get("agent_binding_id")
                    .and_then(Value::as_str)
                    == Some(binding_id)
            }
            None => request_payload
                .get("agent_binding_id")
                .is_some_and(Value::is_null),
        };
        if commit.principal_id.trim().is_empty()
            || commit.request.principal_id != commit.principal_id
            || !super::valid_shared_idempotency_key(&commit.request.request_id)
            || commit.workspace_id.trim().is_empty()
            || commit.conversation_id.trim().is_empty()
            || commit.expected_version == 0
            || commit.agent_binding_id.as_ref().is_some_and(|id| {
                id.trim().is_empty() || id.len() > 256 || id.chars().any(char::is_control)
            })
            || request_payload.get("operation").and_then(Value::as_str)
                != Some("conversation.agent_binding.set.v1")
            || request_payload.get("workspace_id").and_then(Value::as_str)
                != Some(commit.workspace_id.as_str())
            || request_payload
                .get("conversation_id")
                .and_then(Value::as_str)
                != Some(commit.conversation_id.as_str())
            || request_payload
                .get("expected_version")
                .and_then(Value::as_u64)
                != Some(commit.expected_version)
            || !binding_matches
            || commit.event.workspace_id != commit.workspace_id
            || commit.event.entity_type != "Conversation"
            || commit.event.entity_id != commit.conversation_id
            || commit.event.entity_revision != next_version
            || commit.event.schema_version != 1
            || commit.event.event_type != "conversation.agent_binding.changed.v1"
        {
            return Err(StoreError::Invalid(
                "Conversation AgentBinding mutation is inconsistent".to_owned(),
            ));
        }
        let request_digest = digest(&canonical_json(request_payload)?);
        let blobs = Arc::clone(&self.store.inner.blobs);
        // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
        let probed = self.run({
            let commit = commit.clone();
            let request_digest = request_digest.clone();
            move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            if let Some(replay) = verify_request_receipt::<CommittedConversation>(
                &tx,
                &commit.principal_id,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(Err(replay));
            }
            let workspace_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2",
                    params![commit.workspace_id, commit.principal_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some(workspace_status) = workspace_status else {
                return Err(StoreError::NotFound);
            };
            if workspace_status != "ACTIVE" {
                return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned()));
            }
            let current: Option<(Option<String>, i64, String, Option<String>)> = tx
                .query_row(
                    "SELECT title,version,created_at,active_agent_binding_id FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                    params![commit.workspace_id, commit.conversation_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((title, actual_version, created_at, _previous_binding_id)) = current else {
                return Err(StoreError::NotFound);
            };
            require_conversation_active(&tx, &commit.conversation_id)?;
            let actual_version = u64::try_from(actual_version)
                .map_err(|_| StoreError::Integrity("Conversation version is invalid".to_owned()))?;
            if actual_version != commit.expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_version),
                    actual: Some(actual_version),
                });
            }
            if let Some(binding_id) = commit.agent_binding_id.as_deref() {
                let eligible: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id=?1 AND agent_binding_id=?2 AND enabled=1 AND lead_eligible=1)",
                        params![commit.workspace_id, binding_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if !eligible {
                    return Err(StoreError::Invalid("AGENT_NOT_LEAD_ELIGIBLE".to_owned()));
                }
            }
            tx.commit().map_err(map_database_error)?;
            Ok(Ok((title, created_at)))
        }})?;
        let (title, created_at) = match probed {
            Err(replay) => return Ok(replay),
            Ok(fields) => fields,
        };
        let conversation = ConversationRecord {
            conversation_id: commit.conversation_id.clone(),
            workspace_id: commit.workspace_id.clone(),
            title,
            active_agent_binding_id: commit.agent_binding_id.clone(),
            version: next_version,
            created_at,
        };
        validate_conversation_record(&conversation)?;
        let state_bytes = canonical_json(&conversation)?;
        let state_blob = blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || blobs.get(
                &commit.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "Conversation aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: next_version,
            record_schema_version: 1,
        };
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            if let Some(replay) = verify_request_receipt::<CommittedConversation>(
                &tx,
                &commit.principal_id,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            let workspace_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2",
                    params![commit.workspace_id, commit.principal_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some(workspace_status) = workspace_status else {
                return Err(StoreError::NotFound);
            };
            if workspace_status != "ACTIVE" {
                return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned()));
            }
            let current: Option<(i64, Option<String>)> = tx
                .query_row(
                    "SELECT version,active_agent_binding_id FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                    params![commit.workspace_id, commit.conversation_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((actual_version, previous_binding_id)) = current else {
                return Err(StoreError::NotFound);
            };
            require_conversation_active(&tx, &commit.conversation_id)?;
            let actual_version = u64::try_from(actual_version)
                .map_err(|_| StoreError::Integrity("Conversation version is invalid".to_owned()))?;
            if actual_version != commit.expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_version),
                    actual: Some(actual_version),
                });
            }
            if let Some(binding_id) = commit.agent_binding_id.as_deref() {
                let eligible: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id=?1 AND agent_binding_id=?2 AND enabled=1 AND lead_eligible=1)",
                        params![commit.workspace_id, binding_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if !eligible {
                    return Err(StoreError::Invalid("AGENT_NOT_LEAD_ELIGIBLE".to_owned()));
                }
            }
            let changed = tx
                .execute(
                    "UPDATE conversations SET active_agent_binding_id=?1,version=?2 WHERE workspace_id=?3 AND conversation_id=?4 AND version=?5",
                    params![conversation.active_agent_binding_id, next_version as i64, commit.workspace_id, commit.conversation_id, commit.expected_version as i64],
                )
                .map_err(map_database_error)?;
            if changed != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_version),
                    actual: None,
                });
            }
            let mut event_draft = commit.event;
            event_draft.payload = serde_json::json!({
                "workspace_id": commit.workspace_id,
                "conversation_id": commit.conversation_id,
                "from_agent_binding_id": previous_binding_id,
                "to_agent_binding_id": commit.agent_binding_id,
                "changed_by": {"kind":"USER","principal_id":commit.principal_id},
                "aggregate_version": next_version,
            });
            let event = insert_domain_event(&tx, &event_draft, &state_ref)?;
            let accepted = CommittedConversation { conversation, event };
            let response_json = String::from_utf8(canonical_json(&accepted)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    commit.principal_id,
                    commit.request.request_id,
                    request_digest,
                    response_json,
                    digest(response_json.as_bytes()),
                    accepted.event.recorded_at,
                ],
            )
            .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(accepted)
        })
    }

    fn get_conversation(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Result<Option<ConversationRecord>, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || conversation_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "Conversation lookup is invalid".to_owned(),
            ));
        }
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let id = conversation_id.to_owned();
        self.run(move |connection| {
            let allowed: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2)", params![workspace, principal], |row| row.get(0)).map_err(map_database_error)?;
            if !allowed { return Err(StoreError::NotFound); }
            match read_conversation_status(connection, &id)? {
                ConversationStatus::DeletionPending | ConversationStatus::Deleted => {
                    return Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned()));
                }
                _ => {}
            }
            connection.query_row("SELECT conversation_id,workspace_id,title,active_agent_binding_id,version,created_at FROM conversations WHERE workspace_id=?1 AND conversation_id=?2", params![workspace,id], |row| Ok(ConversationRecord { conversation_id: row.get(0)?,workspace_id:row.get(1)?,title:row.get(2)?,active_agent_binding_id:row.get(3)?,version:row.get::<_,i64>(4)? as u64,created_at:row.get(5)? })).optional().map_err(map_database_error)
        })
    }

    fn list_conversations(
        &self,
        principal_id: &str,
        workspace_id: &str,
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
        self.run(move |connection| {
            let allowed: bool=connection.query_row("SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2)",params![workspace,principal],|row|row.get(0)).map_err(map_database_error)?;
            if !allowed { return Err(StoreError::NotFound); }
            let mut statement=connection.prepare("SELECT conversation_id,workspace_id,title,active_agent_binding_id,version,created_at FROM conversations WHERE workspace_id=?1 AND (?2 IS NULL OR (created_at,conversation_id)<(?2,?3)) AND NOT EXISTS(SELECT 1 FROM conversation_history_state s WHERE s.conversation_id=conversations.conversation_id AND s.status IN ('DELETION_PENDING','DELETED')) ORDER BY created_at DESC,conversation_id DESC LIMIT ?4").map_err(map_database_error)?;
            statement.query_map(params![workspace,after_at,after_id,limit as i64],|row|Ok(ConversationRecord{conversation_id:row.get(0)?,workspace_id:row.get(1)?,title:row.get(2)?,active_agent_binding_id:row.get(3)?,version:row.get::<_,i64>(4)? as u64,created_at:row.get(5)?})).map_err(map_database_error)?.collect::<Result<Vec<_>,_>>().map_err(map_database_error)
        })
    }
}

impl SqliteConversationStore {
    /// Atomic turn admission with a committed retrieval receipt + attachments
    /// (Feature 003 T09/T10, EXEC-05): the context candidate is written inside
    /// the same IMMEDIATE transaction as the USER message, turn, dispatch
    /// intent and idempotency receipt. Retrieval itself already ran outside
    /// SQLite; any digest/root failure aborts the whole admission.
    pub fn create_conversation_turn_with_context(
        &self,
        commit: CreateConversationTurnCommit,
        context_admission: Option<storage_core::ConversationContextAdmission>,
    ) -> Result<CommittedConversationTurn, StoreError> {
        self.create_conversation_turn_inner(commit, context_admission)
    }

    fn replay_conversation_turn(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedConversationTurn>, StoreError> {
        if principal_id.trim().is_empty() || !super::valid_shared_idempotency_key(request_id) {
            return Err(StoreError::Invalid(
                "Conversation turn receipt lookup identity is invalid".to_owned(),
            ));
        }
        let principal = principal_id.to_owned();
        let request_id = request_id.to_owned();
        let request_digest = digest(&canonical_json(request_payload)?);
        self.run(move |connection| {
            verify_request_receipt::<CommittedConversationTurn>(
                connection,
                &principal,
                &request_id,
                &request_digest,
            )
        })
    }

    fn create_conversation_turn_inner(
        &self,
        commit: CreateConversationTurnCommit,
        context_admission: Option<storage_core::ConversationContextAdmission>,
    ) -> Result<CommittedConversationTurn, StoreError> {
        validate_turn_create(&commit)?;
        validate_context_admission_scope(&commit, context_admission.as_ref())?;
        let context_admission_writer = context_admission.clone();
        let request_digest = digest(&canonical_json(&commit.request.request_payload)?);
        let message = commit.message.clone();
        let turn = commit.turn.clone();
        let message_event = commit.message_event.clone();
        let turn_state = canonical_json(&turn)?;
        let blobs = Arc::clone(&self.store.inner.blobs);
        let principal = commit.request.principal_id.clone();
        // Turn aggregate bytes are known from the commit; write them before Immediate.
        let turn_blob = blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &turn_state,
            super::STATE_MEDIA_TYPE,
        )?;
        if turn_blob.size_bytes != turn_state.len() as u64
            || blobs.get(&commit.workspace_id, BlobPurpose::AggregateState, &turn_blob)?
                != turn_state
        {
            return Err(StoreError::Integrity(
                "ConversationTurn aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let turn_state_ref = AggregateStateRef {
            blob: turn_blob,
            entity_revision: 1,
            record_schema_version: 1,
        };
        let probed = self.run({
            let commit = commit.clone();
            let principal = principal.clone();
            let request_digest = request_digest.clone();
            let mut message_event = message_event.clone();
            move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            if let Some(replay) = verify_request_receipt::<CommittedConversationTurn>(
                &tx,
                &principal,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(Err(replay));
            }
            let allowed: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                    params![commit.workspace_id, principal],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            let conversation: Option<(Option<String>, i64, String, Option<String>)> = tx
                .query_row(
                    "SELECT title,version,created_at,active_agent_binding_id FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                    params![commit.workspace_id, commit.turn.conversation_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((title, version, created_at, conversation_binding)) = conversation else {
                return Err(StoreError::NotFound);
            };
            require_conversation_active(&tx, &commit.turn.conversation_id)?;
            // Strict single-flight lane (B-01): the receipt lookup above already replayed an
            // exact repeat, so any nonterminal turn here belongs to a different request.
            let turn_in_flight: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                    params![commit.turn.conversation_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if turn_in_flight {
                return Err(StoreError::Invalid(CONVERSATION_TURN_IN_PROGRESS.to_owned()));
            }
            // The Conversation's admitted AgentBinding selection is resolved inside
            // this authoritative transaction: the explicit Conversation override
            // first, then the Workspace default. The first configured selection is
            // authoritative. A missing, disabled, or non-lead-eligible selection is
            // never skipped in favour of a lower-precedence binding, and it never
            // persists a partial message, turn, event, or receipt.
            let workspace_default: Option<String> = tx
                .query_row(
                    "SELECT default_agent_binding_id FROM workspaces WHERE workspace_id=?1",
                    params![commit.workspace_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            let selected_binding = commit
                .turn_event
                .payload
                .get("agent_binding_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| conversation_binding.clone().or(workspace_default));
            let Some(selected_binding) = selected_binding else {
                return Err(StoreError::Invalid("AGENT_UNAVAILABLE".to_owned()));
            };
            let binding_eligible: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id=?1 AND agent_binding_id=?2 AND enabled=1 AND lead_eligible=1)",
                params![commit.workspace_id, selected_binding],
                |row| row.get(0),
            ).map_err(map_database_error)?;
            if !binding_eligible
                || commit.turn_event.payload.get("agent_binding_id").and_then(Value::as_str) != Some(selected_binding.as_str())
            {
                return Err(StoreError::Invalid("AGENT_UNAVAILABLE".to_owned()));
            }
            let next_conversation_version = version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("Conversation version exhausted".to_owned()))?;
            if commit.turn_event.payload.get("aggregate_version").and_then(Value::as_u64)
                != Some(commit.turn.version)
            {
                return Err(StoreError::Invalid(CONVERSATION_TURN_EVENT_REVISION_MISMATCH.to_owned()));
            }
            // Turn submission has no client If-Match precondition. The immediate
            // transaction serializes valid appends and assigns the event the actual next
            // Conversation revision, even if its request was prepared from an older read.
            message_event.entity_revision = u64::try_from(next_conversation_version)
                .map_err(|_| StoreError::Invalid("Conversation version is invalid".to_owned()))?;
            // Complete read-only request validation first so existing typed errors (for
            // example, an unavailable selected agent) retain their established meaning.
            // The readiness fence still runs under this IMMEDIATE transaction, directly
            // before the first durable effect.
            require_runtime_execution_ready(&tx, &commit.runtime_fence)?;
            let next_conversation_version_u64 = u64::try_from(next_conversation_version)
                .map_err(|_| StoreError::Invalid("Conversation version is invalid".to_owned()))?;
            let conversation_state = ConversationRecord {
                conversation_id: commit.turn.conversation_id.clone(),
                workspace_id: commit.workspace_id.clone(),
                title: title.clone(),
                active_agent_binding_id: conversation_binding.clone(),
                version: next_conversation_version_u64,
                created_at: created_at.clone(),
            };
            tx.commit().map_err(map_database_error)?;
            Ok(Ok((
                conversation_state,
                next_conversation_version,
                selected_binding,
                message_event,
            )))
        }})?;
        let (conversation_state, next_conversation_version, selected_binding, message_event) =
            match probed {
                Err(replay) => return Ok(replay),
                Ok(fields) => fields,
            };
        let conversation_bytes = canonical_json(&conversation_state)?;
        let conversation_blob = blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &conversation_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if conversation_blob.size_bytes != conversation_bytes.len() as u64
            || blobs.get(&commit.workspace_id, BlobPurpose::AggregateState, &conversation_blob)?
                != conversation_bytes
        {
            return Err(StoreError::Integrity(
                "Conversation aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let conversation_state_ref = AggregateStateRef {
            blob: conversation_blob,
            entity_revision: conversation_state.version,
            record_schema_version: 1,
        };
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            if let Some(replay) = verify_request_receipt::<CommittedConversationTurn>(
                &tx,
                &principal,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            let allowed: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                    params![commit.workspace_id, principal],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            require_conversation_active(&tx, &commit.turn.conversation_id)?;
            // Single-flight must win over version Conflict when another admit landed
            // between probe and this writer (two-phase BlobStore release window).
            let turn_in_flight: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                    params![commit.turn.conversation_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if turn_in_flight {
                return Err(StoreError::Invalid(CONVERSATION_TURN_IN_PROGRESS.to_owned()));
            }
            let current_version: i64 = tx
                .query_row(
                    "SELECT version FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                    params![commit.workspace_id, commit.turn.conversation_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if current_version.checked_add(1) != Some(next_conversation_version) {
                return Err(StoreError::Conflict {
                    expected: Some(
                        u64::try_from(next_conversation_version.saturating_sub(1)).unwrap_or(0),
                    ),
                    actual: Some(u64::try_from(current_version).unwrap_or(0)),
                });
            }
            let binding_eligible: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id=?1 AND agent_binding_id=?2 AND enabled=1 AND lead_eligible=1)",
                params![commit.workspace_id, selected_binding],
                |row| row.get(0),
            ).map_err(map_database_error)?;
            if !binding_eligible {
                return Err(StoreError::Invalid("AGENT_UNAVAILABLE".to_owned()));
            }
            require_runtime_execution_ready(&tx, &commit.runtime_fence)?;
            tx.execute(
                "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,agent_session_id,agent_binding_id,turn_id,content_json,resource_refs_json,source_channel_ref_json,created_at) VALUES(?1,?2,?3,'USER',NULL,NULL,?4,?5,?6,NULL,?7)",
                params![
                    commit.message.message_id,
                    commit.message.conversation_id,
                    canonical_json_string(&commit.message.author)?,
                    commit.turn.turn_id,
                    canonical_json_string(&commit.message.content)?,
                    canonical_json_string(&commit.message.resource_refs)?,
                    commit.message.created_at
                ],
            )
            .map_err(map_database_error)?;
            index_message_terms(&tx, &blobs, &commit.workspace_id, &commit.message.conversation_id, &commit.message.message_id, "USER", &commit.message.content)?;
            tx.execute(
                "INSERT INTO conversation_turns(turn_id,conversation_id,user_message_id,agent_session_id,status,retry_ordinal,created_at,settled_at,version,presentation_preference) VALUES(?1,?2,?3,NULL,'OPEN',0,?4,NULL,1,?5)",
                params![
                    commit.turn.turn_id,
                    commit.turn.conversation_id,
                    commit.turn.user_message_id,
                    commit.turn.created_at,
                    serde_json::to_value(commit.turn.presentation_preference)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .ok_or_else(|| StoreError::Invalid("invalid presentation preference".to_owned()))?
                ],
            )
            .map_err(map_database_error)?;
            tx.execute(
                "INSERT INTO conversation_dispatch_intents(turn_id,retry_ordinal,conversation_id,state,created_at) VALUES(?1,0,?2,'UNCLAIMED',?3)",
                params![commit.turn.turn_id, commit.turn.conversation_id, commit.turn.created_at],
            )
            .map_err(map_database_error)?;
            if let Some(admission) = &context_admission_writer {
                super::context_attachments::insert_context_admission(&tx, admission)?;
            }
            let updated = tx.execute(
                "UPDATE conversations SET version=?1 WHERE workspace_id=?2 AND conversation_id=?3 AND version=?4",
                params![next_conversation_version, commit.workspace_id, commit.turn.conversation_id, current_version],
            )
            .map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(u64::try_from(current_version).unwrap_or(0)),
                    actual: None,
                });
            }
            let message_event = insert_domain_event(&tx, &message_event, &conversation_state_ref)?;
            let turn_event = insert_domain_event(&tx, &commit.turn_event, &turn_state_ref)?;
            let accepted = CommittedConversationTurn {
                message: message.clone(),
                turn: turn.clone(),
                events: vec![message_event, turn_event],
            };
            let response_json = String::from_utf8(canonical_json(&accepted)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![principal, commit.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), commit.turn.created_at],
            ).map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(accepted)
        })
    }

}

include!("part01.rs");
