fn index_text_terms(
    tx: &Transaction<'_>,
    blobs: &Arc<dyn BlobStore>,
    workspace_id: &str,
    conversation_id: &str,
    message_id: &str,
    text: &str,
) -> Result<(), StoreError> {
    let terms = super::resource_index::unique_terms(text, super::resource_index::MAX_TERM_COUNT + 1);
    if terms.is_empty() || terms.len() > super::resource_index::MAX_TERM_COUNT {
        // Record an empty-token sentinel so backfill does not re-scan rows
        // with zero indexable terms or oversize payloads (fail-closed, never matches queries).
        tx.execute(
            "INSERT OR IGNORE INTO conversation_search_terms(workspace_id,conversation_id,message_id,token_key_version,term_token) VALUES(?1,?2,?3,1,'')",
            params![workspace_id, conversation_id, message_id],
        )
        .map_err(map_database_error)?;
        return Ok(());
    }
    let term_vec: Vec<String> = terms.into_iter().collect();
    let (version, tokens) = blobs.resource_index_tokens(workspace_id, None, &term_vec)?;
    for token in tokens {
        tx.execute(
            "INSERT OR IGNORE INTO conversation_search_terms(workspace_id,conversation_id,message_id,token_key_version,term_token) VALUES(?1,?2,?3,?4,?5)",
            params![workspace_id, conversation_id, message_id, i64::try_from(version).unwrap_or(1), token],
        )
        .map_err(map_database_error)?;
    }
    Ok(())
}

fn index_message_terms(
    tx: &Transaction<'_>,
    blobs: &Arc<dyn BlobStore>,
    workspace_id: &str,
    conversation_id: &str,
    message_id: &str,
    role: &str,
    content: &Value,
) -> Result<(), StoreError> {
    if role == "SYSTEM_NOTICE" {
        return Ok(());
    }
    let text = extract_search_text(content);
    index_text_terms(tx, blobs, workspace_id, conversation_id, message_id, &text)
}

impl ConversationSearchStore for SqliteConversationStore {
    fn search_conversations(
        &self,
        principal_id: &str,
        workspace_id: &str,
        query: &str,
        archived_only: bool,
        after_created_at: Option<&str>,
        after_conversation_id: Option<&str>,
        limit: usize,
    ) -> Result<ConversationSearchPage, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || !(1..=101).contains(&limit)
            || after_created_at.is_some() != after_conversation_id.is_some()
        {
            return Err(StoreError::Invalid(
                "Conversation search query is invalid".to_owned(),
            ));
        }
        let terms = super::resource_index::query_terms(query)?;
        let blobs = Arc::clone(&self.store.inner.blobs);
        let (version, tokens) = blobs.resource_index_tokens(workspace_id, None, &terms)?;
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let after_at = after_created_at.map(str::to_owned);
        let after_id = after_conversation_id.map(str::to_owned);
        let terms_for_snippet = terms.clone();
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
            let index_state: String = connection
                .query_row(
                    "SELECT state FROM conversation_search_index_state WHERE workspace_id=?1",
                    [&workspace],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?
                .unwrap_or_else(|| "BUILDING".to_owned());
            let placeholders = (0..tokens.len())
                .map(|index| format!("?{}", index + 4))
                .collect::<Vec<_>>()
                .join(", ");
            let status_filter = if archived_only {
                "EXISTS(SELECT 1 FROM conversation_history_state hs WHERE hs.conversation_id=m.conversation_id AND hs.status='ARCHIVED')"
            } else {
                "NOT EXISTS(SELECT 1 FROM conversation_history_state hs WHERE hs.conversation_id=m.conversation_id AND hs.status IN ('ARCHIVED','DELETION_PENDING','DELETED'))"
            };
            let sql = format!(
                "WITH matched AS (
                   SELECT t.conversation_id
                   FROM conversation_search_terms t
                   WHERE t.workspace_id = ?1 AND t.token_key_version = ?2 AND t.term_token IN ({placeholders})
                   GROUP BY t.conversation_id
                   HAVING COUNT(DISTINCT t.term_token) = ?3
                 )
                 SELECT c.conversation_id, c.workspace_id, c.title, c.active_agent_binding_id, c.version, c.created_at
                 FROM matched m
                 JOIN conversations c ON c.conversation_id = m.conversation_id AND c.workspace_id = ?1
                 WHERE {status_filter}
                   AND (?{cursor_a} IS NULL OR (c.created_at, c.conversation_id) < (?{cursor_a}, ?{cursor_b}))
                 ORDER BY c.created_at DESC, c.conversation_id DESC
                 LIMIT ?{limit_ph}",
                placeholders = placeholders,
                status_filter = status_filter,
                cursor_a = tokens.len() + 4,
                cursor_b = tokens.len() + 5,
                limit_ph = tokens.len() + 6,
            );
            let mut params_vec: Vec<rusqlite::types::Value> = vec![
                rusqlite::types::Value::Text(workspace.clone()),
                rusqlite::types::Value::Integer(i64::try_from(version).unwrap_or(1)),
                rusqlite::types::Value::Integer(tokens.len() as i64),
            ];
            for token in &tokens {
                params_vec.push(rusqlite::types::Value::Text(token.clone()));
            }
            params_vec.push(match &after_at {
                Some(value) => rusqlite::types::Value::Text(value.clone()),
                None => rusqlite::types::Value::Null,
            });
            params_vec.push(match &after_id {
                Some(value) => rusqlite::types::Value::Text(value.clone()),
                None => rusqlite::types::Value::Null,
            });
            params_vec.push(rusqlite::types::Value::Integer((limit + 1) as i64));
            let mut statement = connection.prepare(&sql).map_err(map_database_error)?;
            let rows = statement
                .query_map(rusqlite::params_from_iter(params_vec.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })
                .map_err(map_database_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_database_error)?;
            drop(statement);
            let has_more = rows.len() > limit;
            let page_rows: Vec<_> = rows.into_iter().take(limit).collect();
            // Batch-fetch the latest matching message per conversation in one query (eliminates N+1).
            let mut matched_messages: std::collections::HashMap<String, (String, String)> =
                std::collections::HashMap::new();
            if !page_rows.is_empty() {
                let conv_placeholders = (0..page_rows.len())
                    .map(|index| format!("?{}", index + 2))
                    .collect::<Vec<_>>()
                    .join(", ");
                let token_offset = page_rows.len() + 2;
                let token_placeholders = (0..tokens.len())
                    .map(|index| format!("?{}", index + token_offset))
                    .collect::<Vec<_>>()
                    .join(", ");
                let batch_sql = format!(
                    "WITH ranked AS (
                       SELECT t.conversation_id, m.message_id, m.content_json,
                              ROW_NUMBER() OVER (
                                PARTITION BY t.conversation_id
                                ORDER BY m.created_at DESC, m.message_id DESC
                              ) AS rn
                       FROM conversation_search_terms t
                       JOIN conversation_messages m
                         ON m.message_id = t.message_id AND m.role <> 'SYSTEM_NOTICE'
                       WHERE t.token_key_version = ?1
                         AND t.message_id <> ''
                         AND t.conversation_id IN ({conv_placeholders})
                         AND t.term_token IN ({token_placeholders})
                     )
                     SELECT conversation_id, message_id, content_json
                     FROM ranked
                     WHERE rn = 1",
                );
                let mut batch_params: Vec<rusqlite::types::Value> = vec![
                    rusqlite::types::Value::Integer(i64::try_from(version).unwrap_or(1)),
                ];
                for (conversation_id, _, _, _, _, _) in &page_rows {
                    batch_params.push(rusqlite::types::Value::Text(conversation_id.clone()));
                }
                for token in &tokens {
                    batch_params.push(rusqlite::types::Value::Text(token.clone()));
                }
                let mut batch_stmt = connection.prepare(&batch_sql).map_err(map_database_error)?;
                let batch_rows = batch_stmt
                    .query_map(rusqlite::params_from_iter(batch_params.iter()), |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(map_database_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_database_error)?;
                for (conv_id, msg_id, content_json) in batch_rows {
                    matched_messages.insert(conv_id, (msg_id, content_json));
                }
            }
            let mut items = Vec::with_capacity(page_rows.len());
            for (conversation_id, ws, title, binding, version_num, created_at) in &page_rows {
                let conversation = ConversationRecord {
                    conversation_id: conversation_id.clone(),
                    workspace_id: ws.clone(),
                    title: title.clone(),
                    active_agent_binding_id: binding.clone(),
                    version: u64::try_from(*version_num).unwrap_or(0),
                    created_at: created_at.clone(),
                };
                let (snippet, matched_message_id) = match matched_messages.get(conversation_id) {
                    Some((message_id, content_json)) => {
                        let content: Value = serde_json::from_str(content_json).unwrap_or(Value::Null);
                        let text = extract_search_text(&content);
                        let snippet = super::resource_index::snippet(&text, &terms_for_snippet, 200)
                            .unwrap_or_else(|| text.chars().take(200).collect());
                        (snippet, Some(message_id.clone()))
                    }
                    None => {
                        let title_text = title.clone().unwrap_or_default();
                        let snippet = super::resource_index::snippet(&title_text, &terms_for_snippet, 200)
                            .unwrap_or_else(|| title_text.chars().take(200).collect());
                        (snippet, None)
                    }
                };
                items.push(ConversationSearchHit {
                    conversation,
                    snippet,
                    matched_message_id,
                });
            }
            let next_cursor = if has_more {
                page_rows.last().map(|(id, _ws, _t, _b, _v, created)| {
                    format!("{created}|{id}")
                })
            } else {
                None
            };
            Ok(ConversationSearchPage {
                items,
                next_cursor,
                index_state,
            })
        })
    }

    fn backfill_conversation_search_index(
        &self,
        workspace_id: &str,
        now: &str,
    ) -> Result<usize, StoreError> {
        if workspace_id.trim().is_empty() || now.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Conversation search backfill identity is invalid".to_owned(),
            ));
        }
        let workspace_owned = workspace_id.to_owned();
        let now_owned = now.to_owned();
        let blobs = Arc::clone(&self.store.inner.blobs);
        let mut total_indexed: usize = 0;
        let mut marked_building = false;
        for _pass in 0..512 {
            let (title_rows, message_rows, current_state): (
                Vec<(String, String)>,
                Vec<(String, String, String)>,
                Option<String>,
            ) = self.run({
                let workspace = workspace_owned.clone();
                move |connection| {
                    let state: Option<String> = connection
                        .query_row(
                            "SELECT state FROM conversation_search_index_state WHERE workspace_id=?1",
                            [&workspace],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(map_database_error)?;
                    let mut title_stmt = connection
                        .prepare(
                            "SELECT conversation_id, title FROM conversations WHERE workspace_id=?1 AND title IS NOT NULL AND title<>'' AND NOT EXISTS(SELECT 1 FROM conversation_search_terms t WHERE t.conversation_id=conversations.conversation_id AND t.message_id='') ORDER BY created_at ASC, conversation_id ASC LIMIT 200",
                        )
                        .map_err(map_database_error)?;
                    let titles = title_stmt
                        .query_map([&workspace], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })
                        .map_err(map_database_error)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(map_database_error)?;
                    let mut msg_stmt = connection
                        .prepare(
                            "SELECT m.message_id, m.conversation_id, m.content_json FROM conversation_messages m JOIN conversations c ON c.conversation_id=m.conversation_id WHERE c.workspace_id=?1 AND m.role<>'SYSTEM_NOTICE' AND NOT EXISTS(SELECT 1 FROM conversation_search_terms t WHERE t.message_id=m.message_id) ORDER BY m.created_at ASC, m.message_id ASC LIMIT 200",
                        )
                        .map_err(map_database_error)?;
                    let messages = msg_stmt
                        .query_map([&workspace], |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                            ))
                        })
                        .map_err(map_database_error)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(map_database_error)?;
                    Ok((titles, messages, state))
                }
            })?;
            let indexed_this_pass = title_rows.len() + message_rows.len();
            if indexed_this_pass == 0 {
                // Avoid idle fsync thrash when already READY with zero pending work.
                if current_state.as_deref() != Some("READY") {
                    self.run({
                        let workspace = workspace_owned.clone();
                        let now = now_owned.clone();
                        move |connection| {
                            connection
                                .execute(
                                    "INSERT INTO conversation_search_index_state(workspace_id,state,updated_at) VALUES(?1,'READY',?2) ON CONFLICT(workspace_id) DO UPDATE SET state='READY', updated_at=?2",
                                    params![workspace, now],
                                )
                                .map_err(map_database_error)?;
                            Ok(())
                        }
                    })?;
                }
                break;
            }
            // Batch all pending titles and messages in this pass into a single write transaction.
            let set_building = !marked_building && current_state.as_deref() != Some("BUILDING");
            self.run({
                let workspace = workspace_owned.clone();
                let now = now_owned.clone();
                let blobs = Arc::clone(&blobs);
                move |connection| {
                    let tx = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(map_database_error)?;
                    if set_building {
                        tx.execute(
                            "INSERT INTO conversation_search_index_state(workspace_id,state,updated_at) VALUES(?1,'BUILDING',?2) ON CONFLICT(workspace_id) DO UPDATE SET state='BUILDING', updated_at=?2",
                            params![workspace, now],
                        )
                        .map_err(map_database_error)?;
                    }
                    for (conversation_id, title) in &title_rows {
                        index_text_terms(&tx, &blobs, &workspace, conversation_id, "", title)?;
                    }
                    for (message_id, conversation_id, content_json) in &message_rows {
                        let content: Value = serde_json::from_str(content_json).unwrap_or(Value::Null);
                        index_message_terms(
                            &tx,
                            &blobs,
                            &workspace,
                            conversation_id,
                            message_id,
                            "USER",
                            &content,
                        )?;
                    }
                    tx.commit().map_err(map_database_error)
                }
            })?;
            marked_building = true;
            total_indexed += indexed_this_pass;
        }
        Ok(total_indexed)
    }
}

