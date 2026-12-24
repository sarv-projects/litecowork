impl SqliteConversationStore {
    fn commit_conversation_agent_response_impl(
        &self,
        mut commit: CommitConversationAgentResponse,
    ) -> Result<CommittedConversationAgentResponse, StoreError> {
        let valid_identity = |value: &str| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        };
        if !valid_identity(&commit.principal_id)
            || !valid_identity(&commit.workspace_id)
            || !valid_identity(&commit.conversation_id)
            || !valid_identity(&commit.turn_id)
            || !valid_identity(&commit.agent_session_id)
            || !valid_identity(&commit.message.message_id)
            || !valid_identity(&commit.provider_response_id)
            || commit.expected_turn_version == 0
            || commit.expected_session_version == 0
        {
            return Err(StoreError::Invalid(
                "Conversation agent response commit identity is invalid".to_owned(),
            ));
        }

        // B-04 is the final Agent-result transaction. User-request waiting and
        // continuation transitions belong to their separate B-06 operations; they
        // must not write a final response, settle the turn, or close its session.
        if !commit.turn_status.is_terminal() {
            return Err(StoreError::Invalid(
                "Conversation response commit requires a terminal turn status".to_owned(),
            ));
        }

        commit.message.created_at = canonicalize_utc_timestamp(&commit.message.created_at)?;
        commit.turn_event.recorded_at = canonicalize_utc_timestamp(&commit.turn_event.recorded_at)?;
        commit.session_event.recorded_at =
            canonicalize_utc_timestamp(&commit.session_event.recorded_at)?;
        commit.message_event.recorded_at =
            canonicalize_utc_timestamp(&commit.message_event.recorded_at)?;

        let principal = commit.principal_id.clone();
        let blobs = Arc::clone(&self.store.inner.blobs);
        let request_digest = digest(canonical_json_string(&commit.request.request_payload)?.as_bytes());
        let content_digest = digest(&canonical_json(&commit.message.content)?);

        // Probe under Immediate, put conv/turn/session aggregates outside, then CAS-commit.
        let probed = self.run({
            let commit = commit.clone();
            let principal = principal.clone();
            let request_digest = request_digest.clone();
            let content_digest = content_digest.clone();
            move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;

            if let Some(replay) = verify_request_receipt::<CommittedConversationAgentResponse>(
                &tx,
                &principal,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(Err(replay));
            }

            let workspace_owner: Option<(String, String)> = tx
                .query_row(
                    "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id=?1",
                    params![commit.workspace_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((owner, workspace_status)) = workspace_owner else {
                return Err(StoreError::NotFound);
            };
            if owner != principal {
                return Err(StoreError::Invalid(
                    "authenticated Principal does not own this Workspace".to_owned(),
                ));
            }
            if workspace_status != "ACTIVE" {
                return Err(StoreError::Invalid("Workspace is not active".to_owned()));
            }

            let conversation_row: Option<(Option<String>, i64, String, Option<String>)> = tx
                .query_row(
                    "SELECT title, version, created_at, active_agent_binding_id FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                    params![commit.workspace_id, commit.conversation_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((title, conv_version, created_at, active_binding)) = conversation_row else {
                return Err(StoreError::NotFound);
            };

            let stored_identity: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT provider_response_id,content_digest,receipt_request_id FROM conversation_response_commits WHERE turn_id=?1 AND retry_ordinal=?2",
                    params![commit.turn_id, i64::from(commit.retry_ordinal)],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            if let Some((stored_response_id, stored_digest, stored_request_id)) = stored_identity {
                if stored_response_id != commit.provider_response_id || stored_digest != content_digest {
                    return Err(StoreError::Invalid(CONVERSATION_RESPONSE_IDENTITY_CONFLICT.to_owned()));
                }
                let stored: Option<String> = tx
                    .query_row(
                        "SELECT response_json FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
                        params![principal, stored_request_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(map_database_error)?;
                let stored = stored.ok_or_else(|| {
                    StoreError::Integrity("Conversation response commit has no stored receipt".to_owned())
                })?;
                let replay: CommittedConversationAgentResponse = serde_json::from_str(&stored)
                    .map_err(|error| StoreError::Integrity(error.to_string()))?;
                tx.commit().map_err(map_database_error)?;
                return Ok(Err(replay));
            }

            let current_turn = load_turn(&tx, &commit.workspace_id, &commit.conversation_id, &commit.turn_id)?
                .ok_or(StoreError::NotFound)?;
            let stop_advanced_version = commit.expected_turn_version.checked_add(1);
            let completion_after_stop = current_turn.status == ConversationTurnStatus::CancelRequested
                && commit.turn_status == ConversationTurnStatus::Completed
                && (commit.expected_turn_version == current_turn.version
                    || stop_advanced_version == Some(current_turn.version));
            let running_at_activation_version = current_turn.status == ConversationTurnStatus::Running
                && current_turn.version == commit.expected_turn_version;
            if !running_at_activation_version && !completion_after_stop {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_turn_version),
                    actual: Some(current_turn.version),
                });
            }
            let turn_event_from = status_string(current_turn.status)?;
            if current_turn.retry_ordinal != commit.retry_ordinal {
                return Err(StoreError::Invalid(
                    "ConversationTurn retry ordinal does not match commit".to_owned(),
                ));
            }
            if current_turn.agent_session_id.as_deref() != Some(commit.agent_session_id.as_str()) {
                return Err(StoreError::Invalid(
                    "ConversationTurn active agent session does not match commit".to_owned(),
                ));
            }

            let current_session = load_agent_session(&tx, &commit.workspace_id, &commit.agent_session_id)?
                .ok_or(StoreError::NotFound)?;
            if current_session.version != commit.expected_session_version {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_session_version),
                    actual: Some(current_session.version),
                });
            }
            if current_session.status != "ACTIVE" {
                return Err(StoreError::Invalid(
                    format!("AgentSession is not ACTIVE (status: {})", current_session.status),
                ));
            }
            if current_session.scope_kind != "CONVERSATION"
                || current_session.conversation_id.as_deref() != Some(commit.conversation_id.as_str())
                || current_session.conversation_turn_id.as_deref() != Some(commit.turn_id.as_str())
            {
                return Err(StoreError::Invalid(
                    "AgentSession scope does not match committed turn".to_owned(),
                ));
            }

            let expected_author = serde_json::json!({
                "kind": "AGENT",
                "agent_binding_id": current_session.agent_binding_id,
            });
            if commit.message.author != expected_author
                || commit.message.conversation_id != commit.conversation_id
            {
                return Err(StoreError::Invalid(
                    "Conversation response author does not match the turn-pinned AgentBinding".to_owned(),
                ));
            }

            let next_conversation_version = conv_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("Conversation version exhausted".to_owned()))?;
            let next_turn_version = current_turn.version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("ConversationTurn version exhausted".to_owned()))?;
            let next_session_version = commit.expected_session_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("AgentSession version exhausted".to_owned()))?;

            tx.commit().map_err(map_database_error)?;
            Ok(Ok((
                title,
                conv_version,
                created_at,
                active_binding,
                current_turn,
                turn_event_from,
                current_session,
                next_conversation_version,
                next_turn_version,
                next_session_version,
            )))
        }})?;

        let (
            title,
            conv_version,
            created_at,
            active_binding,
            current_turn,
            turn_event_from,
            mut current_session,
            next_conversation_version,
            next_turn_version,
            next_session_version,
        ) = match probed {
            Err(replay) => return Ok(replay),
            Ok(fields) => fields,
        };

        commit.message.agent_binding_id = Some(current_session.agent_binding_id.clone());
        commit.message.agent_session_id = Some(commit.agent_session_id.clone());
        commit.message.turn_id = Some(commit.turn_id.clone());
        commit.message.role = "AGENT".to_owned();

        let turn_event_to = status_string(commit.turn_status)?;
        let conv_state = ConversationRecord {
            conversation_id: commit.conversation_id.clone(),
            workspace_id: commit.workspace_id.clone(),
            title,
            active_agent_binding_id: active_binding,
            version: next_conversation_version as u64,
            created_at,
        };
        let conv_bytes = canonical_json(&conv_state)?;
        let conv_blob = blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &conv_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if conv_blob.size_bytes != conv_bytes.len() as u64
            || blobs.get(&commit.workspace_id, BlobPurpose::AggregateState, &conv_blob)? != conv_bytes
        {
            return Err(StoreError::Integrity(
                "Conversation aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let conv_state_ref = AggregateStateRef {
            blob: conv_blob,
            entity_revision: next_conversation_version as u64,
            record_schema_version: 1,
        };

        let mut settled_turn = current_turn.clone();
        settled_turn.status = commit.turn_status;
        settled_turn.settled_at = Some(commit.message.created_at.clone());
        settled_turn.version = next_turn_version;
        let turn_bytes = canonical_json(&settled_turn)?;
        let turn_blob = blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &turn_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if turn_blob.size_bytes != turn_bytes.len() as u64
            || blobs.get(&commit.workspace_id, BlobPurpose::AggregateState, &turn_blob)? != turn_bytes
        {
            return Err(StoreError::Integrity(
                "ConversationTurn aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let turn_state_ref = AggregateStateRef {
            blob: turn_blob,
            entity_revision: next_turn_version,
            record_schema_version: 1,
        };

        current_session.status = "CLOSED".to_owned();
        current_session.closed_at = Some(commit.message.created_at.clone());
        current_session.last_event_at = Some(commit.message.created_at.clone());
        current_session.version = next_session_version;
        let session_bytes = canonical_json(&current_session)?;
        let session_blob = blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &session_bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if session_blob.size_bytes != session_bytes.len() as u64
            || blobs.get(&commit.workspace_id, BlobPurpose::AggregateState, &session_blob)?
                != session_bytes
        {
            return Err(StoreError::Integrity(
                "AgentSession aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let session_state_ref = AggregateStateRef {
            blob: session_blob,
            entity_revision: next_session_version,
            record_schema_version: 1,
        };

        commit.message_event.entity_revision = next_conversation_version as u64;
        commit.turn_event.payload["from"] = serde_json::json!(turn_event_from);
        commit.turn_event.payload["to"] = serde_json::json!(turn_event_to);
        commit.turn_event.payload["aggregate_version"] = serde_json::json!(next_turn_version);
        commit.turn_event.entity_revision = next_turn_version;
        commit.session_event.entity_revision = next_session_version;

        let turn_status_for_cas = status_string(current_turn.status)?;
        let current_turn_version = current_turn.version;
        let agent_binding_id = current_session.agent_binding_id.clone();

        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;

            if let Some(replay) = verify_request_receipt::<CommittedConversationAgentResponse>(
                &tx,
                &principal,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }

            let workspace_owner: Option<(String, String)> = tx
                .query_row(
                    "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id=?1",
                    params![commit.workspace_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((owner, workspace_status)) = workspace_owner else {
                return Err(StoreError::NotFound);
            };
            if owner != principal {
                return Err(StoreError::Invalid(
                    "authenticated Principal does not own this Workspace".to_owned(),
                ));
            }
            if workspace_status != "ACTIVE" {
                return Err(StoreError::Invalid("Workspace is not active".to_owned()));
            }

            let actual_conv_version: i64 = tx
                .query_row(
                    "SELECT version FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                    params![commit.workspace_id, commit.conversation_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if actual_conv_version != conv_version {
                return Err(StoreError::Conflict {
                    expected: Some(conv_version as u64),
                    actual: Some(actual_conv_version as u64),
                });
            }

            let stored_identity: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT provider_response_id,content_digest,receipt_request_id FROM conversation_response_commits WHERE turn_id=?1 AND retry_ordinal=?2",
                    params![commit.turn_id, i64::from(commit.retry_ordinal)],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            if let Some((stored_response_id, stored_digest, stored_request_id)) = stored_identity {
                if stored_response_id != commit.provider_response_id || stored_digest != content_digest {
                    return Err(StoreError::Invalid(CONVERSATION_RESPONSE_IDENTITY_CONFLICT.to_owned()));
                }
                let stored: Option<String> = tx
                    .query_row(
                        "SELECT response_json FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
                        params![principal, stored_request_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(map_database_error)?;
                let stored = stored.ok_or_else(|| {
                    StoreError::Integrity("Conversation response commit has no stored receipt".to_owned())
                })?;
                let replay: CommittedConversationAgentResponse = serde_json::from_str(&stored)
                    .map_err(|error| StoreError::Integrity(error.to_string()))?;
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }

            let actual_turn = load_turn(&tx, &commit.workspace_id, &commit.conversation_id, &commit.turn_id)?
                .ok_or(StoreError::NotFound)?;
            let stop_advanced_version = commit.expected_turn_version.checked_add(1);
            let completion_after_stop = actual_turn.status == ConversationTurnStatus::CancelRequested
                && commit.turn_status == ConversationTurnStatus::Completed
                && (commit.expected_turn_version == actual_turn.version
                    || stop_advanced_version == Some(actual_turn.version));
            let running_at_activation_version = actual_turn.status == ConversationTurnStatus::Running
                && actual_turn.version == commit.expected_turn_version;
            if !running_at_activation_version && !completion_after_stop {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_turn_version),
                    actual: Some(actual_turn.version),
                });
            }
            if actual_turn.version != current_turn_version
                || status_string(actual_turn.status)? != turn_status_for_cas
            {
                return Err(StoreError::Conflict {
                    expected: Some(current_turn_version),
                    actual: Some(actual_turn.version),
                });
            }
            if actual_turn.retry_ordinal != commit.retry_ordinal {
                return Err(StoreError::Invalid(
                    "ConversationTurn retry ordinal does not match commit".to_owned(),
                ));
            }
            if actual_turn.agent_session_id.as_deref() != Some(commit.agent_session_id.as_str()) {
                return Err(StoreError::Invalid(
                    "ConversationTurn active agent session does not match commit".to_owned(),
                ));
            }

            let actual_session = load_agent_session(&tx, &commit.workspace_id, &commit.agent_session_id)?
                .ok_or(StoreError::NotFound)?;
            if actual_session.version != commit.expected_session_version {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_session_version),
                    actual: Some(actual_session.version),
                });
            }
            if actual_session.status != "ACTIVE" {
                return Err(StoreError::Invalid(
                    format!("AgentSession is not ACTIVE (status: {})", actual_session.status),
                ));
            }

            tx.execute(
                "UPDATE conversations SET version=?1 WHERE workspace_id=?2 AND conversation_id=?3 AND version=?4",
                params![next_conversation_version, commit.workspace_id, commit.conversation_id, conv_version],
            )
            .map_err(map_database_error)?;

            tx.execute(
                "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,agent_session_id,agent_binding_id,turn_id,content_json,resource_refs_json,source_channel_ref_json,created_at) VALUES(?1,?2,?3,'AGENT',?4,?5,?6,?7,?8,NULL,?9)",
                params![
                    commit.message.message_id,
                    commit.conversation_id,
                    canonical_json_string(&commit.message.author)?,
                    commit.agent_session_id,
                    agent_binding_id,
                    commit.turn_id,
                    canonical_json_string(&commit.message.content)?,
                    canonical_json_string(&commit.message.resource_refs)?,
                    commit.message.created_at,
                ],
            )
            .map_err(map_database_error)?;

            index_message_terms(&tx, &blobs, &commit.workspace_id, &commit.conversation_id, &commit.message.message_id, "AGENT", &commit.message.content)?;
            tx.execute(
                "INSERT INTO conversation_response_commits(turn_id,retry_ordinal,provider_response_id,content_digest,message_id,receipt_request_id,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    commit.turn_id,
                    i64::from(commit.retry_ordinal),
                    commit.provider_response_id,
                    content_digest,
                    commit.message.message_id,
                    commit.request.request_id,
                    commit.message.created_at,
                ],
            )
            .map_err(map_database_error)?;

            let turn_status_db_str = match commit.turn_status {
                ConversationTurnStatus::Completed => "COMPLETED",
                ConversationTurnStatus::Failed => "FAILED",
                ConversationTurnStatus::Cancelled => "CANCELLED",
                _ => return Err(StoreError::Invalid("Unsupported terminal turn status".to_owned())),
            };
            let turn_settled = tx.execute(
                "UPDATE conversation_turns SET status=?1, settled_at=?2, version=?3 WHERE turn_id=?4 AND conversation_id=?5 AND status=?6 AND version=?7",
                params![
                    turn_status_db_str,
                    commit.message.created_at,
                    to_sql_i64(next_turn_version, "ConversationTurn version")?,
                    commit.turn_id,
                    commit.conversation_id,
                    turn_status_for_cas,
                    to_sql_i64(current_turn_version, "ConversationTurn version")?,
                ],
            )
            .map_err(map_database_error)?;
            if turn_settled != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(current_turn_version),
                    actual: None,
                });
            }

            tx.execute(
                "UPDATE conversation_dispatch_intents SET state='SETTLED', settled_at=?1, version=version+1 WHERE turn_id=?2 AND retry_ordinal=?3 AND state<>'SETTLED'",
                params![commit.message.created_at, commit.turn_id, i64::from(commit.retry_ordinal)],
            )
            .map_err(map_database_error)?;
            let (attribution, input_tokens, output_tokens) = match commit.usage {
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
                "INSERT INTO conversation_turn_usage_records(usage_id,turn_id,retry_ordinal,conversation_id,attribution_source,input_tokens,output_tokens,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    format!("usage-{}-{}", commit.turn_id, commit.retry_ordinal),
                    commit.turn_id,
                    i64::from(commit.retry_ordinal),
                    commit.conversation_id,
                    attribution,
                    input_tokens,
                    output_tokens,
                    commit.message.created_at,
                ],
            )
            .map_err(map_database_error)?;

            let session_closed = tx.execute(
                "UPDATE agent_sessions SET status='CLOSED', closed_at=?1, last_event_at=?1, version=?2 WHERE workspace_id=?3 AND agent_session_id=?4 AND status='ACTIVE' AND version=?5",
                params![
                    commit.message.created_at,
                    to_sql_i64(next_session_version, "AgentSession version")?,
                    commit.workspace_id,
                    commit.agent_session_id,
                    to_sql_i64(commit.expected_session_version, "AgentSession version")?,
                ],
            )
            .map_err(map_database_error)?;
            if session_closed != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_session_version),
                    actual: None,
                });
            }

            tx.execute(
                "UPDATE agent_host_instances SET state='READY', last_used_at=?1, idle_since=?1 WHERE host_instance_id=(SELECT host_instance_id FROM agent_session_host_bindings WHERE agent_session_id=?2)",
                params![commit.message.created_at, commit.agent_session_id],
            )
            .map_err(map_database_error)?;

            tx.execute(
                "DELETE FROM agent_session_host_bindings WHERE agent_session_id=?1",
                params![commit.agent_session_id],
            )
            .map_err(map_database_error)?;

            let message_event = insert_domain_event(&tx, &commit.message_event, &conv_state_ref)?;
            let turn_event = insert_domain_event(&tx, &commit.turn_event, &turn_state_ref)?;
            let session_event = insert_domain_event(&tx, &commit.session_event, &session_state_ref)?;

            let accepted = CommittedConversationAgentResponse {
                message: commit.message.clone(),
                turn: settled_turn,
                session: current_session,
                message_event,
                turn_event,
                session_event,
            };
            let response_json = String::from_utf8(canonical_json(&accepted)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    principal,
                    commit.request.request_id,
                    request_digest,
                    response_json,
                    digest(response_json.as_bytes()),
                    commit.message.created_at,
                ],
            )
            .map_err(map_database_error)?;

            tx.commit().map_err(map_database_error)?;
            Ok(accepted)
        })
    }
}
