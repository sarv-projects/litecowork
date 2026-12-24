#[allow(clippy::too_many_arguments)]
fn history_mutation(
    store: &SqliteConversationStore,
    request: &WorkspaceCreateRequest,
    principal_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    expected_version: u64,
    event: EventDraft,
    mutation: HistoryMutation,
) -> Result<CommittedConversation, StoreError> {
    let next_version = expected_version
        .checked_add(1)
        .filter(|version| *version <= i64::MAX as u64)
        .ok_or_else(|| StoreError::Invalid("Conversation version exhausted".to_owned()))?;
    let payload = &request.request_payload;
    if principal_id.trim().is_empty()
        || request.principal_id != principal_id
        || !super::valid_shared_idempotency_key(&request.request_id)
        || workspace_id.trim().is_empty()
        || conversation_id.trim().is_empty()
        || expected_version == 0
        || payload.get("workspace_id").and_then(Value::as_str) != Some(workspace_id)
        || payload.get("conversation_id").and_then(Value::as_str) != Some(conversation_id)
        || payload.get("expected_version").and_then(Value::as_u64) != Some(expected_version)
        || event.workspace_id != workspace_id
        || event.entity_type != "Conversation"
        || event.entity_id != conversation_id
        || event.entity_revision != next_version
        || event.schema_version != 1
    {
        return Err(StoreError::Invalid(
            "Conversation history mutation is inconsistent".to_owned(),
        ));
    }
    let request_digest = digest(&canonical_json(payload)?);
    let blobs = Arc::clone(&store.store.inner.blobs);
    let principal_id = principal_id.to_owned();
    let workspace_id = workspace_id.to_owned();
    let conversation_id = conversation_id.to_owned();
    let request_id = request.request_id.clone();
    // Probe under Immediate, put Conversation aggregate outside the lock, then CAS-commit.
    let probed = store.run({
        let principal_id = principal_id.clone();
        let workspace_id = workspace_id.clone();
        let conversation_id = conversation_id.clone();
        let request_id = request_id.clone();
        let request_digest = request_digest.clone();
        let event = event.clone();
        let mutation = mutation.clone();
        move |connection| {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_database_error)?;
        if let Some(replay) = verify_request_receipt::<CommittedConversation>(
            &tx,
            &principal_id,
            &request_id,
            &request_digest,
        )? {
            tx.commit().map_err(map_database_error)?;
            return Ok(Err(replay));
        }
        let workspace_status: Option<String> = tx
            .query_row(
                "SELECT status FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2",
                params![workspace_id, principal_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?;
        match workspace_status.as_deref() {
            None => return Err(StoreError::NotFound),
            Some("ACTIVE") => {}
            Some(_) => return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned())),
        }
        let current: Option<(Option<String>, i64, String, Option<String>)> = tx
            .query_row(
                "SELECT title,version,created_at,active_agent_binding_id FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                params![workspace_id, conversation_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(map_database_error)?;
        let Some((title, actual_version, created_at, binding)) = current else {
            return Err(StoreError::NotFound);
        };
        let actual_version = u64::try_from(actual_version)
            .map_err(|_| StoreError::Integrity("Conversation version is invalid".to_owned()))?;
        if actual_version != expected_version {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: Some(actual_version),
            });
        }
        let status = read_conversation_status(&tx, &conversation_id)?;
        let mut event_draft = event;
        let mut new_title = title.clone();
        match &mutation {
            HistoryMutation::Delete => {
                match status {
                    ConversationStatus::Active | ConversationStatus::Archived => {}
                    ConversationStatus::DeletionPending | ConversationStatus::Deleted => {
                        return Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned()));
                    }
                }
                let in_flight: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                let open_sessions: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE conversation_id=?1 AND status NOT IN ('CLOSED','LOST'))",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if in_flight || open_sessions {
                    return Err(StoreError::Invalid(CONVERSATION_NOT_QUIESCENT.to_owned()));
                }
                let target_count = deletion_target_count(&tx, &conversation_id)?;
                let plan_id = format!("purge_{conversation_id}");
                new_title = None;
                event_draft.payload = serde_json::json!({
                    "workspace_id": workspace_id,
                    "conversation_id": conversation_id,
                    "plan_id": plan_id,
                    "target_count": target_count,
                    "aggregate_version": next_version,
                });
            }

            HistoryMutation::Rename { title, title_digest } => {
                require_conversation_active(&tx, &conversation_id)?;
                new_title = Some(title.clone());
                event_draft.payload = serde_json::json!({
                    "workspace_id": workspace_id,
                    "conversation_id": conversation_id,
                    "title_digest": title_digest,
                    "changed_by": {"kind":"USER","principal_id":principal_id},
                    "aggregate_version": next_version,
                });
            }
            HistoryMutation::Archive(true) => {
                require_conversation_active(&tx, &conversation_id)?;
                let in_flight: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if in_flight {
                    return Err(StoreError::Invalid(CONVERSATION_NOT_QUIESCENT.to_owned()));
                }
                event_draft.payload = serde_json::json!({
                    "workspace_id": workspace_id,
                    "conversation_id": conversation_id,
                    "changed_by": {"kind":"USER","principal_id":principal_id},
                    "aggregate_version": next_version,
                });
            }
            HistoryMutation::Archive(false) => {
                match status {
                    ConversationStatus::Archived => {}
                    ConversationStatus::Active => {
                        return Err(StoreError::Conflict {
                            expected: Some(expected_version),
                            actual: Some(actual_version),
                        });
                    }
                    _ => return Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned())),
                }
                event_draft.payload = serde_json::json!({
                    "workspace_id": workspace_id,
                    "conversation_id": conversation_id,
                    "changed_by": {"kind":"USER","principal_id":principal_id},
                    "aggregate_version": next_version,
                });
            }
        }
        let conversation = ConversationRecord {
            conversation_id: conversation_id.clone(),
            workspace_id: workspace_id.clone(),
            title: new_title,
            active_agent_binding_id: binding,
            version: next_version,
            created_at,
        };
        validate_conversation_record(&conversation)?;
        tx.commit().map_err(map_database_error)?;
        Ok(Ok((conversation, event_draft)))
    }})?;
    let (conversation, event_draft) = match probed {
        Err(replay) => return Ok(replay),
        Ok(fields) => fields,
    };
    let state_bytes = canonical_json(&conversation)?;
    let state_blob = blobs.put(
        &workspace_id,
        BlobPurpose::AggregateState,
        &state_bytes,
        super::STATE_MEDIA_TYPE,
    )?;
    if state_blob.size_bytes != state_bytes.len() as u64
        || blobs.get(&workspace_id, BlobPurpose::AggregateState, &state_blob)? != state_bytes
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
    let cas_blobs = Arc::clone(&blobs);
    store.run(move |connection| {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_database_error)?;
        if let Some(replay) = verify_request_receipt::<CommittedConversation>(
            &tx,
            &principal_id,
            &request_id,
            &request_digest,
        )? {
            tx.commit().map_err(map_database_error)?;
            return Ok(replay);
        }
        let workspace_status: Option<String> = tx
            .query_row(
                "SELECT status FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2",
                params![workspace_id, principal_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?;
        match workspace_status.as_deref() {
            None => return Err(StoreError::NotFound),
            Some("ACTIVE") => {}
            Some(_) => return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned())),
        }
        let current: Option<(Option<String>, i64)> = tx
            .query_row(
                "SELECT title,version FROM conversations WHERE workspace_id=?1 AND conversation_id=?2",
                params![workspace_id, conversation_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_database_error)?;
        let Some((_title, actual_version)) = current else {
            return Err(StoreError::NotFound);
        };
        let actual_version = u64::try_from(actual_version)
            .map_err(|_| StoreError::Integrity("Conversation version is invalid".to_owned()))?;
        if actual_version != expected_version {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: Some(actual_version),
            });
        }
        let status = read_conversation_status(&tx, &conversation_id)?;
        match &mutation {
            HistoryMutation::Delete => {
                match status {
                    ConversationStatus::Active | ConversationStatus::Archived => {}
                    ConversationStatus::DeletionPending | ConversationStatus::Deleted => {
                        return Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned()));
                    }
                }
                let in_flight: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                let open_sessions: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE conversation_id=?1 AND status NOT IN ('CLOSED','LOST'))",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if in_flight || open_sessions {
                    return Err(StoreError::Invalid(CONVERSATION_NOT_QUIESCENT.to_owned()));
                }
                let recount = deletion_target_count(&tx, &conversation_id)?;
                let probed_count = event_draft
                    .payload
                    .get("target_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX);
                if recount != probed_count {
                    return Err(StoreError::Conflict {
                        expected: Some(expected_version),
                        actual: Some(actual_version),
                    });
                }
            }

            HistoryMutation::Rename { .. } => {
                require_conversation_active(&tx, &conversation_id)?;
            }
            HistoryMutation::Archive(true) => {
                require_conversation_active(&tx, &conversation_id)?;
                let in_flight: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM conversation_turns WHERE conversation_id=?1 AND status IN ('OPEN','RUNNING','WAITING_USER','WAITING_DEPENDENCY','CANCEL_REQUESTED'))",
                        params![conversation_id],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if in_flight {
                    return Err(StoreError::Invalid(CONVERSATION_NOT_QUIESCENT.to_owned()));
                }
            }
            HistoryMutation::Archive(false) => {
                match status {
                    ConversationStatus::Archived => {}
                    ConversationStatus::Active => {
                        return Err(StoreError::Conflict {
                            expected: Some(expected_version),
                            actual: Some(actual_version),
                        });
                    }
                    _ => return Err(StoreError::Invalid(CONVERSATION_DELETED.to_owned())),
                }
            }
        }
        let changed = tx
            .execute(
                "UPDATE conversations SET title=?1,version=?2 WHERE workspace_id=?3 AND conversation_id=?4 AND version=?5",
                params![conversation.title, next_version as i64, workspace_id, conversation_id, expected_version as i64],
            )
            .map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(expected_version),
                actual: None,
            });
        }
        if let HistoryMutation::Rename { title, .. } = &mutation {
            tx.execute(
                "DELETE FROM conversation_search_terms WHERE workspace_id=?1 AND conversation_id=?2 AND message_id=''",
                params![workspace_id, conversation_id],
            )
            .map_err(map_database_error)?;
            index_text_terms(&tx, &cas_blobs, &workspace_id, &conversation_id, "", title)?;
        }
        if let HistoryMutation::Archive(archived) = &mutation {
            let at = event_draft.recorded_at.clone();
            if *archived {
                tx.execute(
                    "INSERT INTO conversation_history_state(conversation_id,workspace_id,status,archived_at,deleted_at,updated_at) VALUES(?1,?2,'ARCHIVED',?3,NULL,?3) ON CONFLICT(conversation_id) DO UPDATE SET status='ARCHIVED',archived_at=?3,updated_at=?3",
                    params![conversation_id, workspace_id, at],
                )
            } else {
                tx.execute(
                    "UPDATE conversation_history_state SET status='ACTIVE',archived_at=NULL,updated_at=?2 WHERE conversation_id=?1",
                    params![conversation_id, at],
                )
            }
            .map_err(map_database_error)?;
        }
                if let HistoryMutation::Delete = &mutation {
            let at = event_draft.recorded_at.clone();
            tx.execute(
                "INSERT INTO conversation_history_state(conversation_id,workspace_id,status,archived_at,deleted_at,updated_at) VALUES(?1,?2,'DELETION_PENDING',NULL,?3,?3) ON CONFLICT(conversation_id) DO UPDATE SET status='DELETION_PENDING',archived_at=NULL,deleted_at=?3,updated_at=?3",
                params![conversation_id, workspace_id, at],
            )
            .map_err(map_database_error)?;
        }
let event = insert_domain_event(&tx, &event_draft, &state_ref)?;
        let accepted = CommittedConversation { conversation, event };
        let response_json = String::from_utf8(canonical_json(&accepted)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        tx.execute(
            "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![
                principal_id,
                request_id,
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

impl ConversationCoeditStore for SqliteConversationStore {
    fn append_owner_side_note(
        &self,
        commit: AppendOwnerSideNote,
    ) -> Result<OwnerSideNoteRecord, StoreError> {
        let valid = |value: &str| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        };
        let payload = &commit.request.request_payload;
        if !valid(&commit.principal_id)
            || commit.request.principal_id != commit.principal_id
            || !super::valid_shared_idempotency_key(&commit.request.request_id)
            || !valid(&commit.workspace_id)
            || !valid(&commit.conversation_id)
            || !valid(&commit.correlated_turn_id)
            || !valid(&commit.side_note_id)
            || payload.get("operation").and_then(Value::as_str)
                != Some("conversation.side_note.append.v1")
            || payload.get("workspace_id").and_then(Value::as_str)
                != Some(commit.workspace_id.as_str())
            || payload.get("conversation_id").and_then(Value::as_str)
                != Some(commit.conversation_id.as_str())
            || payload.get("correlated_turn_id").and_then(Value::as_str)
                != Some(commit.correlated_turn_id.as_str())
            || payload.get("body").and_then(Value::as_str) != Some(commit.body.as_str())
        {
            return Err(StoreError::Invalid(
                "owner side note request is inconsistent".to_owned(),
            ));
        }
        if commit.body.trim().is_empty() || commit.body.chars().count() > OWNER_SIDE_NOTE_MAX_CHARS
        {
            return Err(StoreError::Invalid(SIDE_NOTE_OVER_BUDGET.to_owned()));
        }
        let created_at = canonicalize_utc_timestamp(&commit.created_at)?;
        let request_digest = digest(&canonical_json(payload)?);
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            if let Some(replay) = verify_request_receipt::<OwnerSideNoteRecord>(
                &tx,
                &commit.principal_id,
                &commit.request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            let allowed: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
                    params![commit.workspace_id, commit.principal_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            let conversation_exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversations WHERE workspace_id=?1 AND conversation_id=?2)",
                    params![commit.workspace_id, commit.conversation_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !conversation_exists {
                return Err(StoreError::NotFound);
            }
            require_conversation_active(&tx, &commit.conversation_id)?;
            let turn = load_turn(
                &tx,
                &commit.workspace_id,
                &commit.conversation_id,
                &commit.correlated_turn_id,
            )?
            .ok_or(StoreError::NotFound)?;
            if turn.status.is_terminal() {
                return Err(StoreError::Invalid(SIDE_NOTE_TURN_TERMINAL.to_owned()));
            }
            tx.execute(
                "INSERT INTO conversation_owner_side_notes(side_note_id,workspace_id,conversation_id,correlated_turn_id,body,created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    commit.side_note_id,
                    commit.workspace_id,
                    commit.conversation_id,
                    commit.correlated_turn_id,
                    commit.body,
                    created_at,
                ],
            )
            .map_err(map_database_error)?;
            let record = OwnerSideNoteRecord {
                side_note_id: commit.side_note_id,
                workspace_id: commit.workspace_id,
                conversation_id: commit.conversation_id,
                correlated_turn_id: commit.correlated_turn_id,
                body: commit.body,
                created_at: created_at.clone(),
            };
            let response_json = String::from_utf8(canonical_json(&record)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    commit.principal_id,
                    commit.request.request_id,
                    request_digest,
                    response_json,
                    digest(response_json.as_bytes()),
                    created_at,
                ],
            )
            .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    fn list_owner_side_notes(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        correlated_turn_id: &str,
    ) -> Result<Vec<OwnerSideNoteRecord>, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || conversation_id.trim().is_empty()
            || correlated_turn_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "owner side note lookup is invalid".to_owned(),
            ));
        }
        let (principal, workspace, conversation, turn) = (
            principal_id.to_owned(),
            workspace_id.to_owned(),
            conversation_id.to_owned(),
            correlated_turn_id.to_owned(),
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
            let mut statement = connection
                .prepare(
                    "SELECT side_note_id,workspace_id,conversation_id,correlated_turn_id,body,created_at FROM conversation_owner_side_notes WHERE workspace_id=?1 AND conversation_id=?2 AND correlated_turn_id=?3 ORDER BY created_at,side_note_id",
                )
                .map_err(map_database_error)?;
            statement
                .query_map(params![workspace, conversation, turn], |row| {
                    Ok(OwnerSideNoteRecord {
                        side_note_id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        conversation_id: row.get(2)?,
                        correlated_turn_id: row.get(3)?,
                        body: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                })
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)
        })
    }
}

// --- Feature 014-T06: conversation purge plans, receipts, completion ---

fn purge_receipt_record(
    row: &rusqlite::Row<'_>,
) -> Result<ConversationPurgeReceiptRecord, rusqlite::Error> {
    let kind_text: String = row.get(2)?;
    let kind = PurgeTargetKind::from_storage_str(&kind_text)
        .ok_or_else(|| rusqlite::Error::InvalidColumnType(2, "unknown purge target kind".to_owned(), rusqlite::types::Type::Text))?;
    let state: String = row.get(5)?;
    Ok(ConversationPurgeReceiptRecord {
        plan_id: row.get(0)?,
        workspace_id: row.get(1)?,
        kind,
        target_id: row.get(3)?,
        target_ref: row.get(4)?,
        acknowledged: state == "ACKNOWLEDGED",
        acknowledged_at: row.get(6)?,
    })
}

fn collect_target_ids(
    connection: &Connection,
    workspace_id: &str,
    conversation_id: &str,
) -> Result<Vec<(PurgeTargetKind, String, Option<String>)>, StoreError> {
    let mut targets: Vec<(PurgeTargetKind, String, Option<String>)> = Vec::new();
    let mut collect = |sql: &str, kind: PurgeTargetKind, with_ref: bool| -> Result<(), StoreError> {
        let mut statement = connection.prepare(sql).map_err(map_database_error)?;
        let rows = if with_ref {
            statement
                .query_map(params![workspace_id, conversation_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)?
        } else {
            statement
                .query_map(params![workspace_id, conversation_id], |row| {
                    Ok((row.get::<_, String>(0)?, None))
                })
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)?
        };
        for (target_id, target_ref) in rows {
            targets.push((kind, target_id, target_ref));
        }
        Ok(())
    };
    collect(
        "SELECT message_id FROM conversation_messages WHERE conversation_id=?2",
        PurgeTargetKind::Message,
        false,
    )?;
    collect(
        "SELECT turn_id FROM conversation_turns WHERE conversation_id=?2",
        PurgeTargetKind::Turn,
        false,
    )?;
    collect(
        "SELECT request_id FROM user_requests WHERE conversation_id=?2",
        PurgeTargetKind::UserRequest,
        false,
    )?;
    collect(
        "SELECT presentation_id, document_ref_json FROM rich_presentations WHERE conversation_id=?2",
        PurgeTargetKind::RichPresentation,
        true,
    )?;
    collect(
        "SELECT state_digest, blob_ref_json FROM aggregate_snapshots WHERE workspace_id=?1 AND (entity_id=?2 OR entity_id IN (SELECT message_id FROM conversation_messages WHERE conversation_id=?2))",
        PurgeTargetKind::SnapshotBlob,
        true,
    )?;
    {
        let mut statement = connection
            .prepare(
                "SELECT principal_id, request_id FROM request_dedup WHERE json_extract(response_json,'$.conversation.conversation_id')=?2 OR json_extract(response_json,'$.turn.conversation_id')=?2",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(params![workspace_id, conversation_id], |row| {
                Ok((row.get::<_, String>(1)?, row.get::<_, Option<String>>(0)?))
            })
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?;
        for (target_id, target_ref) in rows {
            targets.push((PurgeTargetKind::DedupReceipt, target_id, target_ref));
        }
    }
    {
        let mut statement = connection
            .prepare(
                "SELECT channel_binding_id, provider_thread_id FROM channel_thread_mappings WHERE conversation_id=?2",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(params![workspace_id, conversation_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?;
        for (binding, thread) in rows {
            targets.push((
                PurgeTargetKind::ChannelThreadMapping,
                format!("{binding}\u{1f}{thread}"),
                None,
            ));
        }
    }
    Ok(targets)
}

impl ConversationPurgeStore for SqliteConversationStore {
    fn seal_conversation_purge_plan(
        &self,
        conversation_id: &str,
        sealed_at: &str,
    ) -> Result<ConversationPurgePlanRecord, StoreError> {
        if conversation_id.trim().is_empty() || sealed_at.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Conversation purge seal identity is invalid".to_owned(),
            ));
        }
        let conversation_id = conversation_id.to_owned();
        let sealed_at = sealed_at.to_owned();
        let plan_id = format!("purge_{conversation_id}");
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let existing: Option<(String, String, String, i64)> = tx
                .query_row(
                    "SELECT plan_id, workspace_id, sealed_at, target_count FROM conversation_purge_plans WHERE conversation_id=?1",
                    [&conversation_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            if let Some((plan_id, workspace_id, sealed_at, count)) = existing {
                return Ok(ConversationPurgePlanRecord {
                    plan_id,
                    workspace_id,
                    conversation_id: conversation_id.clone(),
                    sealed_at,
                    target_count: u64::try_from(count).unwrap_or(0),
                });
            }
            let workspace_id: Option<String> = tx
                .query_row(
                    "SELECT workspace_id FROM conversations WHERE conversation_id=?1",
                    [&conversation_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some(workspace_id) = workspace_id else {
                return Err(StoreError::NotFound);
            };
            if read_conversation_status(&tx, &conversation_id)?
                != ConversationStatus::DeletionPending
            {
                return Err(StoreError::Invalid(
                    "conversation_purge_requires_tombstone".to_owned(),
                ));
            }
            let targets = collect_target_ids(&tx, &workspace_id, &conversation_id)?;
            tx.execute(
                "INSERT INTO conversation_purge_plans(plan_id,workspace_id,conversation_id,sealed_at,target_count) VALUES(?1,?2,?3,?4,?5)",
                params![plan_id, workspace_id, conversation_id, sealed_at, targets.len() as i64],
            )
            .map_err(map_database_error)?;
            for (kind, target_id, target_ref) in &targets {
                tx.execute(
                    "INSERT INTO conversation_purge_receipts(plan_id,workspace_id,target_kind,target_id,target_ref,state,acknowledged_at) VALUES(?1,?2,?3,?4,?5,'PENDING',NULL)",
                    params![plan_id, workspace_id, kind.as_str(), target_id, target_ref],
                )
                .map_err(map_database_error)?;
            }
            tx.commit().map_err(map_database_error)?;
            Ok(ConversationPurgePlanRecord {
                plan_id,
                workspace_id,
                conversation_id: conversation_id.clone(),
                sealed_at,
                target_count: targets.len() as u64,
            })
        })
    }

    fn list_pending_conversation_purges(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingConversationPurge>, StoreError> {
        let limit = i64::try_from(limit.min(256)).unwrap_or(256);
        self.run(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT c.conversation_id, c.workspace_id, c.version, p.plan_id FROM conversations c JOIN conversation_history_state s ON s.conversation_id=c.conversation_id LEFT JOIN conversation_purge_plans p ON p.conversation_id=c.conversation_id WHERE s.status='DELETION_PENDING' ORDER BY s.updated_at ASC, c.conversation_id ASC LIMIT ?1",
                )
                .map_err(map_database_error)?;
            let rows = statement
                .query_map([limit], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                })
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)?;
            Ok(rows
                .into_iter()
                .map(|(conversation_id, workspace_id, version, plan_id)| PendingConversationPurge {
                    sealed: plan_id.is_some(),
                    plan_id: plan_id.unwrap_or_else(|| format!("purge_{conversation_id}")),
                    conversation_id,
                    workspace_id,
                    conversation_version: u64::try_from(version).unwrap_or(0),
                })
                .collect())
        })
    }

    fn list_pending_purge_receipts(
        &self,
        plan_id: &str,
        limit: usize,
    ) -> Result<Vec<ConversationPurgeReceiptRecord>, StoreError> {
        let plan_id = plan_id.to_owned();
        let limit = i64::try_from(limit.min(1024)).unwrap_or(1024);
        self.run(move |connection| {
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_purge_plans WHERE plan_id=?1)",
                    [&plan_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !exists {
                return Err(StoreError::NotFound);
            }
            let mut statement = connection
                .prepare(
                    "SELECT plan_id, workspace_id, target_kind, target_id, target_ref, state, acknowledged_at FROM conversation_purge_receipts WHERE plan_id=?1 AND state='PENDING' ORDER BY CASE target_kind WHEN 'USER_REQUEST' THEN 0 WHEN 'RICH_PRESENTATION' THEN 1 WHEN 'TURN' THEN 2 WHEN 'MESSAGE' THEN 3 WHEN 'CHANNEL_THREAD_MAPPING' THEN 4 WHEN 'DEDUP_RECEIPT' THEN 5 WHEN 'SNAPSHOT_BLOB' THEN 6 ELSE 7 END, target_id ASC LIMIT ?2",
                )
                .map_err(map_database_error)?;
            let rows = statement
                .query_map(params![plan_id, limit], purge_receipt_record)
                .map_err(map_database_error)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)
        })
    }

    fn execute_conversation_purge_target(
        &self,
        plan_id: &str,
        kind: PurgeTargetKind,
        target_id: &str,
    ) -> Result<(), StoreError> {
        let plan_id = plan_id.to_owned();
        let target_id = target_id.to_owned();
        let blobs = Arc::clone(&self.store.inner.blobs);
        let receipt: ConversationPurgeReceiptRecord = self.run({
            let plan_id = plan_id.clone();
            let target_id = target_id.clone();
            move |connection| {
                connection
                    .query_row(
                        "SELECT plan_id, workspace_id, target_kind, target_id, target_ref, state, acknowledged_at FROM conversation_purge_receipts WHERE plan_id=?1 AND target_kind=?2 AND target_id=?3",
                        params![plan_id, kind.as_str(), target_id],
                        purge_receipt_record,
                    )
                    .optional()
                    .map_err(map_database_error)?
                    .ok_or(StoreError::NotFound)
            }
        })?;
        let workspace_id = receipt.workspace_id.clone();
        match kind {
            PurgeTargetKind::UserRequest => self.run({
                let target_id = target_id.clone();
                move |connection| {
                    let tx = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(map_database_error)?;
                    tx.execute(
                        "DELETE FROM user_request_responses WHERE request_id=?1",
                        [&target_id],
                    )
                    .map_err(map_database_error)?;
                    tx.execute("DELETE FROM user_requests WHERE request_id=?1", [&target_id])
                        .map_err(map_database_error)?;
                    tx.commit().map_err(map_database_error)
                }
            }),
            PurgeTargetKind::RichPresentation => {
                let doc_ref: BlobRef = serde_json::from_str(
                    receipt.target_ref.as_deref().unwrap_or_default(),
                )
                .map_err(|_| StoreError::Integrity("rich presentation document ref is invalid".to_owned()))?;
                blobs.remove(&workspace_id, BlobPurpose::RichPresentation, &doc_ref)?;
                self.run({
                    let target_id = target_id.clone();
                    move |connection| {
                        connection
                            .execute(
                                "DELETE FROM rich_presentations WHERE presentation_id=?1",
                                [&target_id],
                            )
                            .map_err(map_database_error)?;
                        Ok(())
                    }
                })
            }
            PurgeTargetKind::Turn => self.run({
                let target_id = target_id.clone();
                move |connection| {
                    let tx = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(map_database_error)?;
                    tx.execute(
                        "UPDATE agent_sessions SET conversation_turn_id=NULL WHERE conversation_turn_id=?1",
                        [&target_id],
                    )
                    .map_err(map_database_error)?;
                    tx.execute(
                        "DELETE FROM conversation_turns WHERE turn_id=?1",
                        [&target_id],
                    )
                    .map_err(map_database_error)?;
                    tx.commit().map_err(map_database_error)
                }
            }),
            PurgeTargetKind::Message => self.run({
                let target_id = target_id.clone();
                move |connection| {
                    connection
                        .execute(
                            "DELETE FROM conversation_messages WHERE message_id=?1",
                            [&target_id],
                        )
                        .map_err(map_database_error)?;
                        connection.execute("DELETE FROM conversation_search_terms WHERE message_id=?1", [&target_id]).map_err(map_database_error)?;
                    Ok(())
                }
            }),
            PurgeTargetKind::ChannelThreadMapping => {
                let (binding, thread) = target_id
                    .split_once('\u{1f}')
                    .ok_or_else(|| StoreError::Integrity("channel mapping target is invalid".to_owned()))?;
                self.run({
                    let binding = binding.to_owned();
                    let thread = thread.to_owned();
                    move |connection| {
                        connection
                            .execute(
                                "DELETE FROM channel_thread_mappings WHERE channel_binding_id=?1 AND provider_thread_id=?2",
                                params![binding, thread],
                            )
                            .map_err(map_database_error)?;
                        Ok(())
                    }
                })
            }
            PurgeTargetKind::DedupReceipt => {
                let principal_id = receipt
                    .target_ref
                    .clone()
                    .ok_or_else(|| StoreError::Integrity("dedup receipt principal is missing".to_owned()))?;
                self.run({
                    let target_id = target_id.clone();
                    move |connection| {
                        connection
                            .execute(
                                "DELETE FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
                                params![principal_id, target_id],
                            )
                            .map_err(map_database_error)?;
                        Ok(())
                    }
                })
            }
            PurgeTargetKind::SnapshotBlob => {
                let blob_ref: BlobRef = serde_json::from_str(
                    receipt.target_ref.as_deref().unwrap_or_default(),
                )
                .map_err(|_| StoreError::Integrity("snapshot blob ref is invalid".to_owned()))?;
                self.run({
                    let target_id = target_id.clone();
                    move |connection| {
                        connection
                            .execute(
                                "DELETE FROM aggregate_snapshots WHERE state_digest=?1",
                                [&target_id],
                            )
                            .map_err(map_database_error)?;
                        Ok(())
                    }
                })?;
                let still_referenced: bool = self.run({
                    let workspace_id = workspace_id.clone();
                    let digest = target_id.clone();
                    move |connection| {
                        connection.query_row(
                            "SELECT EXISTS(SELECT 1 FROM aggregate_snapshots WHERE state_digest=?1) OR EXISTS(SELECT 1 FROM domain_events WHERE workspace_id=?2 AND aggregate_state_ref_json LIKE '%'||?1||'%')",
                            params![digest, workspace_id],
                            |row| row.get(0),
                        )
                        .map_err(map_database_error)
                    }
                })?;
                if !still_referenced {
                    blobs.remove(&workspace_id, BlobPurpose::AggregateState, &blob_ref)?;
                }
                Ok(())
            }
        }
    }

    fn acknowledge_conversation_purge_target(
        &self,
        plan_id: &str,
        kind: PurgeTargetKind,
        target_id: &str,
        acknowledged_at: &str,
    ) -> Result<(), StoreError> {
        let plan_id = plan_id.to_owned();
        let target_id = target_id.to_owned();
        let acknowledged_at = acknowledged_at.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let changed = tx
                .execute(
                    "UPDATE conversation_purge_receipts SET state='ACKNOWLEDGED', acknowledged_at=?4 WHERE plan_id=?1 AND target_kind=?2 AND target_id=?3 AND state='PENDING'",
                    params![plan_id, kind.as_str(), target_id, acknowledged_at],
                )
                .map_err(map_database_error)?;
            if changed == 1 {
                tx.commit().map_err(map_database_error)?;
                return Ok(());
            }
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversation_purge_receipts WHERE plan_id=?1 AND target_kind=?2 AND target_id=?3)",
                    params![plan_id, kind.as_str(), target_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if exists {
                tx.commit().map_err(map_database_error)?;
                Ok(())
            } else {
                Err(StoreError::NotFound)
            }
        })
    }

    fn complete_conversation_deletion(
        &self,
        plan_id: &str,
        event: EventDraft,
    ) -> Result<Option<CommittedConversation>, StoreError> {
        let plan_id = plan_id.to_owned();
        let event = event.clone();
        let conversation_id = event.entity_id.clone();
        let workspace_id = event.workspace_id.clone();
        // Pre-read the post-image for the aggregate snapshot blob.
        let (current_version, active_binding_id, created_at): (u64, Option<String>, String) =
            self.run({
                let plan_id = plan_id.clone();
                move |connection| {
                    let row: Option<(String, String, i64, Option<String>, String, Option<String>)> =
                        connection
                            .query_row(
                                "SELECT c.conversation_id, c.workspace_id, c.version, c.active_agent_binding_id, c.created_at, c.title FROM conversations c JOIN conversation_purge_plans p ON p.conversation_id=c.conversation_id WHERE p.plan_id=?1",
                                [&plan_id],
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
                    let Some((_cid, _ws, version, binding, created, title)) = row else {
                        return Err(StoreError::NotFound);
                    };
                    if title.is_some() {
                        return Err(StoreError::Integrity(
                            "tombstoned Conversation title was not cleared".to_owned(),
                        ));
                    }
                    Ok((
                        u64::try_from(version).map_err(|_| {
                            StoreError::Integrity("Conversation version is invalid".to_owned())
                        })?,
                        binding,
                        created,
                    ))
                }
            })?;
        let next_version = current_version.checked_add(1).ok_or_else(|| {
            StoreError::Invalid("Conversation version exhausted".to_owned())
        })?;
        if event.entity_revision != next_version
            || event.entity_type != "Conversation"
            || event.schema_version != 1
        {
            return Err(StoreError::Invalid(
                "Conversation deletion completion event is inconsistent".to_owned(),
            ));
        }
        let snapshot = ConversationRecord {
            conversation_id: conversation_id.clone(),
            workspace_id: workspace_id.clone(),
            title: None,
            active_agent_binding_id: active_binding_id.clone(),
            version: next_version,
            created_at: created_at.clone(),
        };
        let blobs = Arc::clone(&self.store.inner.blobs);
        let state_bytes = canonical_json(&snapshot)?;
        let state_blob = blobs.put(
            &workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            super::STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || blobs.get(&workspace_id, BlobPurpose::AggregateState, &state_blob)? != state_bytes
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
        let recorded_at = event.recorded_at.clone();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let plan: Option<(String, String)> = tx
                .query_row(
                    "SELECT workspace_id, conversation_id FROM conversation_purge_plans WHERE plan_id=?1",
                    [&plan_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((plan_workspace, plan_conversation)) = plan else {
                return Err(StoreError::NotFound);
            };
            if plan_workspace != workspace_id || plan_conversation != conversation_id {
                return Err(StoreError::Invalid(
                    "Conversation deletion completion plan is inconsistent".to_owned(),
                ));
            }
            match read_conversation_status(&tx, &conversation_id)? {
                ConversationStatus::Deleted => return Ok(None),
                ConversationStatus::DeletionPending => {}
                _ => {
                    return Err(StoreError::Invalid(
                        "conversation_purge_requires_tombstone".to_owned(),
                    ));
                }
            }
            let pending: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM conversation_purge_receipts WHERE plan_id=?1 AND state='PENDING'",
                    [&plan_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if pending > 0 {
                return Ok(None);
            }
            let changed = tx
                .execute(
                    "UPDATE conversations SET version=?1 WHERE workspace_id=?2 AND conversation_id=?3 AND version=?4",
                    params![next_version as i64, workspace_id, conversation_id, current_version as i64],
                )
                .map_err(map_database_error)?;
            if changed != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(current_version),
                    actual: None,
                });
            }
            tx.execute(
                "DELETE FROM conversation_search_terms WHERE conversation_id=?1",
                [&conversation_id],
            )
            .map_err(map_database_error)?;
            tx.execute(
                "UPDATE conversation_history_state SET status='DELETED', updated_at=?2 WHERE conversation_id=?1",
                params![conversation_id, recorded_at],
            )
            .map_err(map_database_error)?;
            let inserted = insert_domain_event(&tx, &event, &state_ref)?;
            tx.commit().map_err(map_database_error)?;
            // Physical-removal proof: freed pages can retain content bytes, so
            // checkpoint the WAL and VACUUM before reporting DELETED upstream.
            connection
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(|error| {
                    StoreError::Integrity(format!(
                        "post-deletion checkpoint/vacuum failed after DELETED commit: {error}"
                    ))
                })?;
            Ok(Some(CommittedConversation {
                conversation: snapshot,
                event: inserted,
            }))
        })
    }
}


// --- Feature 014-T04: conversation search index maintenance + search ---

fn extract_search_text(content: &Value) -> String {
    fn walk(value: &Value, out: &mut String) {
        match value {
            Value::String(text) => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(text);
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            Value::Object(map) => {
                if let Some(Value::String(text)) = map.get("text") {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(text);
                }
                for (key, nested) in map {
                    if key != "text" {
                        walk(nested, out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    walk(content, &mut text);
    text
}

