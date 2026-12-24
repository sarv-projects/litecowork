/// DELETE /v1/conversations/{conversation_id} (014-T05): tombstone only.
/// Seals DELETION_PENDING with a bounded target count; physical purge is the
/// T06 reconciler. Every reader fences DELETION_PENDING as CONVERSATION_DELETED.
async fn delete_conversation(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&conversation_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation ID is invalid",
        ));
    }
    let expected_version = super::parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let request_payload = json!({
        "operation": "conversation.delete.v1",
        "workspace_id": workspace_id,
        "conversation_id": conversation_id,
        "expected_version": expected_version,
    });
    let correlation_id = idempotent_id(
        "cor",
        &state.principal_id,
        &request_id,
        "conversation-delete",
    );
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let commit = DeleteConversation {
        request: WorkspaceCreateRequest {
            principal_id: state.principal_id.clone(),
            request_id,
            request_payload,
        },
        principal_id: state.principal_id.clone(),
        workspace_id: workspace_id.clone(),
        conversation_id: conversation_id.clone(),
        expected_version,
        event: EventDraft {
            event_id: context.event_id,
            workspace_id,
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id.clone(),
            origin_runtime_id: context.origin_runtime_id,
            entity_revision: expected_version.checked_add(1).ok_or_else(internal)?,
            hlc_timestamp: context.hlc_timestamp,
            correlation_id: context.correlation_id,
            causation_id: context.causation_id,
            schema_version: 1,
            event_type: "conversation.deletion_requested.v1".to_owned(),
            payload: json!({}),
            recorded_at: context.recorded_at,
        },
    };
    let committed = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(state.store.clone()).request_conversation_deletion(commit)
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_history_store_error)?;
    let correlation =
        header::HeaderValue::from_str(&committed.event.correlation_id).map_err(|_| internal())?;
    let mut response = (
        StatusCode::ACCEPTED,
        Json(json!({
            "status": "DELETION_PENDING",
            "conversation_id": committed.conversation.conversation_id,
            "plan_id": committed.plan_id,
            "target_count": committed.target_count,
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::HeaderName::from_static("x-correlation-id"),
        correlation,
    );
    Ok(response)
}


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationSearchQuery {
    q: Option<String>,
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

/// GET /v1/conversations/search (014-T04): HMAC-token search over committed
/// titles/messages. Storage owns the index state and fences; the route only
/// translates the opaque list cursor.
async fn search_conversations(
    State(state): State<ConversationApiState>,
    headers: HeaderMap,
    Query(query): Query<ConversationSearchQuery>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let limit = query.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation search limit must be between 1 and 100",
        ));
    }
    let archived_only = match query.status.as_deref() {
        None | Some("ACTIVE") => false,
        Some("ARCHIVED") => true,
        Some(_) => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Conversation search status must be ACTIVE or ARCHIVED",
            ));
        }
    };
    let cursor = query
        .cursor
        .as_deref()
        .map(|value| decode_cursor(value, &workspace_id))
        .transpose()?;
    let search_query = query.q.clone().unwrap_or_default();
    let after_created_at = cursor.as_ref().map(|c| c.created_at.clone());
    let after_conversation_id = cursor.as_ref().map(|c| c.conversation_id.clone());
    let mut page = tokio::task::spawn_blocking(move || {
        storage_sqlite::SqliteConversationStore::new(state.store.clone()).search_conversations(
            &state.principal_id,
            &workspace_id,
            &search_query,
            archived_only,
            after_created_at.as_deref(),
            after_conversation_id.as_deref(),
            limit,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(|error_value| match error_value {
        StoreError::NotFound => not_found(),
        StoreError::Invalid(_) => error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation search query is invalid",
        ),
        _ => internal(),
    })?;
    if let Some(storage_cursor) = page.next_cursor.take() {
        if let Some((created_at, conversation_id)) = storage_cursor.split_once('|') {
            let last = ConversationRecord {
                conversation_id: conversation_id.to_owned(),
                workspace_id: selected_workspace(&headers)?,
                title: None,
                active_agent_binding_id: None,
                version: 0,
                created_at: created_at.to_owned(),
            };
            page.next_cursor = Some(encode_cursor(&last)?);
        }
    }
    let mut response = Json(page).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// 200 Conversation plus the correlation id of the committed history event.
fn conversation_history_response(committed: CommittedConversation) -> Result<Response, Response> {
    let correlation =
        header::HeaderValue::from_str(&committed.event.correlation_id).map_err(|_| internal())?;
    let mut response = Json(committed.conversation).into_response();
    response.headers_mut().insert(
        header::HeaderName::from_static("x-correlation-id"),
        correlation,
    );
    Ok(response)
}

fn invalid_conversation_title() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Conversation title must contain 1 to 160 printable characters",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnActivityQuery {
    retry_ordinal: Option<u32>,
}

#[derive(Serialize)]
struct TurnActivityPage {
    turn_id: String,
    retry_ordinal: u32,
    /// Always `REPORTED`: these are the native agent's own statements, never Effects.
    attribution: &'static str,
    items: Vec<storage_core::conversation::ConversationActivityRecord>,
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct LiveConversationPermissionSnapshot {
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    retry_ordinal: u32,
    sequence: u32,
    items: Vec<crate::agents::supervisor::NativePermissionPromptView>,
}

#[derive(Serialize)]
struct WorkspaceLiveConversationPermissionSnapshot {
    workspace_id: String,
    items: Vec<WorkspaceLiveConversationPermissionItem>,
}

#[derive(Serialize)]
struct WorkspaceLiveConversationPermissionItem {
    conversation_id: String,
    conversation_title: Option<String>,
    turn_id: String,
    retry_ordinal: u32,
    sequence: u32,
    prompt: crate::agents::supervisor::NativePermissionPromptView,
}

/// Read only the exact attempt's ephemeral permission prompts. Historical REPORTED
/// activity is not consulted to reconstruct live prompts.
async fn list_live_conversation_turn_permissions(
    State(state): State<ConversationApiState>,
    Path((conversation_id, turn_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&turn_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Turn ID is invalid",
        ));
    }
    load_authorized_conversation(&state, &workspace_id, &conversation_id).await?;
    let store = state.store.clone();
    let turn_workspace = workspace_id.clone();
    let turn_conversation = conversation_id.clone();
    let turn_lookup = turn_id.clone();
    let turn = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).get_conversation_turn(
            &turn_workspace,
            &turn_conversation,
            &turn_lookup,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?
    .ok_or_else(not_found)?;
    let active_session =
        load_live_permission_session(&state, &workspace_id, &conversation_id, &turn).await?;
    let snapshot = match (state.supervisor.as_ref(), active_session.as_ref()) {
        (Some(supervisor), Some(session)) => supervisor.list_live_native_permissions(
            &workspace_id,
            &conversation_id,
            &turn_id,
            turn.retry_ordinal,
            &session.agent_session_id,
            &session.runtime_incarnation_id,
        ),
        _ => crate::agents::supervisor::NativePermissionAttemptSnapshot {
            sequence: 0,
            items: Vec::new(),
        },
    };
    Ok(no_store(
        Json(LiveConversationPermissionSnapshot {
            workspace_id,
            conversation_id,
            turn_id,
            retry_ordinal: turn.retry_ordinal,
            sequence: snapshot.sequence,
            items: snapshot.items,
        })
        .into_response(),
    ))
}

/// Rebuild only the ephemeral, currently unresolved native permission list for one
/// authenticated Workspace. Every registry scope is rechecked against the persisted
/// live turn and AgentSession before it is returned.
async fn list_workspace_live_conversation_permissions(
    State(state): State<ConversationApiState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let live = state
        .supervisor
        .as_ref()
        .map(|supervisor| supervisor.list_workspace_live_native_permissions(&workspace_id))
        .unwrap_or_default();
    let mut items = Vec::with_capacity(live.len().min(256));
    for candidate in live.into_iter().take(256) {
        let conversation =
            load_authorized_conversation(&state, &workspace_id, &candidate.conversation_id).await?;
        let store = state.store.clone();
        let turn_workspace = workspace_id.clone();
        let turn_conversation = candidate.conversation_id.clone();
        let turn_lookup = candidate.turn_id.clone();
        let turn = tokio::task::spawn_blocking(move || {
            SqliteConversationStore::new(store).get_conversation_turn(
                &turn_workspace,
                &turn_conversation,
                &turn_lookup,
            )
        })
        .await
        .map_err(|_| internal())?
        .map_err(map_store_error)?;
        let Some(turn) = turn.filter(|turn| {
            turn.status == ConversationTurnStatus::Running
                && turn.retry_ordinal == candidate.retry_ordinal
        }) else {
            continue;
        };
        let Some(session) =
            load_live_permission_session(&state, &workspace_id, &candidate.conversation_id, &turn)
                .await?
        else {
            continue;
        };
        if session.agent_session_id != candidate.agent_session_id
            || session.runtime_incarnation_id != candidate.runtime_incarnation_id
        {
            continue;
        }
        items.push(WorkspaceLiveConversationPermissionItem {
            conversation_id: candidate.conversation_id,
            conversation_title: conversation.title,
            turn_id: candidate.turn_id,
            retry_ordinal: candidate.retry_ordinal,
            sequence: candidate.sequence,
            prompt: candidate.prompt,
        });
    }
    Ok(no_store(
        Json(WorkspaceLiveConversationPermissionSnapshot {
            workspace_id,
            items,
        })
        .into_response(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativePermissionReplyRequest {
    decision: crate::agents::supervisor::NativePermissionDecision,
}

#[derive(Serialize)]
struct NativePermissionReplyReceipt {
    prompt_token: String,
    state: String,
    decision: Option<String>,
    sequence: u32,
}

async fn reply_live_conversation_turn_permission(
    State(state): State<ConversationApiState>,
    Path((conversation_id, turn_id, prompt_token)): Path<(String, String, String)>,
    headers: HeaderMap,
    Json(body): Json<NativePermissionReplyRequest>,
) -> Result<Response, Response> {
    let request_id = idempotency_key(&headers)?;
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&turn_id)
        || !(32..=128).contains(&prompt_token.len())
        || !prompt_token.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Permission prompt token or turn ID is invalid",
        ));
    }
    load_authorized_conversation(&state, &workspace_id, &conversation_id).await?;
    let store = state.store.clone();
    let turn_workspace = workspace_id.clone();
    let turn_conversation = conversation_id.clone();
    let turn_lookup = turn_id.clone();
    let turn = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).get_conversation_turn(
            &turn_workspace,
            &turn_conversation,
            &turn_lookup,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?
    .ok_or_else(not_found)?;
    let active_session =
        load_live_permission_session(&state, &workspace_id, &conversation_id, &turn)
            .await?
            .ok_or_else(|| {
                error(
                    StatusCode::GONE,
                    "NOT_FOUND",
                    "Permission prompt is no longer active",
                )
            })?;
    let supervisor = state.supervisor.as_ref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "UNAVAILABLE",
            "The active Runtime cannot receive permission replies",
        )
    })?;
    let view = supervisor
        .reply_live_native_permission(
            &workspace_id,
            &conversation_id,
            &turn_id,
            turn.retry_ordinal,
            &state.principal_id,
            &active_session.agent_session_id,
            &active_session.runtime_incarnation_id,
            &prompt_token,
            &request_id,
            body.decision,
        )
        .await
        .map_err(|failure| match failure {
            crate::agents::supervisor::NativePermissionReplyError::SessionEnded => error(
                StatusCode::GONE,
                "NOT_FOUND",
                "Permission prompt is no longer active",
            ),
            crate::agents::supervisor::NativePermissionReplyError::Conflict => error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Permission prompt already has a different or unresolved decision",
            ),
            crate::agents::supervisor::NativePermissionReplyError::Unavailable => error(
                StatusCode::SERVICE_UNAVAILABLE,
                "UNAVAILABLE",
                "The active Runtime could not accept the permission reply",
            ),
        })?;
    let receipt = NativePermissionReplyReceipt {
        prompt_token: view.prompt_token().to_owned(),
        state: view.state_name().to_owned(),
        decision: view.decision().map(str::to_owned),
        sequence: view.sequence(),
    };
    Ok(no_store(Json(receipt).into_response()))
}

async fn load_live_permission_session(
    state: &ConversationApiState,
    workspace_id: &str,
    conversation_id: &str,
    turn: &ConversationTurn,
) -> Result<Option<AgentSessionRecord>, Response> {
    if turn.status != ConversationTurnStatus::Running {
        return Ok(None);
    }
    let Some(agent_session_id) = turn.agent_session_id.as_deref() else {
        return Ok(None);
    };
    let store = state.store.clone();
    let workspace = workspace_id.to_owned();
    let session_id = agent_session_id.to_owned();
    let session = tokio::task::spawn_blocking(move || {
        AgentSessionStore::get_agent_session(&store, &workspace, &session_id)
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    Ok(session.filter(|session| {
        session.workspace_id == workspace_id
            && session.scope_kind == "CONVERSATION"
            && session.conversation_id.as_deref() == Some(conversation_id)
            && session.conversation_turn_id.as_deref() == Some(turn.turn_id.as_str())
            && session.runtime_id == state.runtime_id
            && session.status == "ACTIVE"
    }))
}

/// Read-only, bounded, ordered REPORTED activity observations for one turn attempt
/// (001-T25, AC-029). The records let the UI rebuild activity cards after a restart.
async fn list_conversation_turn_activity(
    State(state): State<ConversationApiState>,
    Path((conversation_id, turn_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<TurnActivityQuery>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&turn_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Turn ID is invalid",
        ));
    }
    load_authorized_conversation(&state, &workspace_id, &conversation_id).await?;
    let retry_ordinal = query.retry_ordinal.unwrap_or(0);
    let store = state.store.clone();
    let turn_for_read = turn_id.clone();
    let items = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).list_conversation_turn_activity(
            &workspace_id,
            &conversation_id,
            &turn_for_read,
            retry_ordinal,
            storage_core::conversation::CONVERSATION_ACTIVITY_MAX_PER_ATTEMPT,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    Ok(no_store(
        Json(TurnActivityPage {
            turn_id,
            retry_ordinal,
            attribution: "REPORTED",
            items,
        })
        .into_response(),
    ))
}

/// Context Used projection (003-T12): only committed ContextAttachments and
/// the retrieval receipt for this exact turn — never bare search snippets.
async fn get_conversation_turn_context_used(
    State(state): State<ConversationApiState>,
    Path((conversation_id, turn_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&turn_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Turn ID is invalid",
        ));
    }
    load_authorized_conversation(&state, &workspace_id, &conversation_id).await?;
    let principal_id = state.principal_id.clone();
    let store = state.store.clone();
    let view = tokio::task::spawn_blocking(move || {
        use storage_core::ContextAttachmentStore;
        SqliteConversationStore::new(store).list_context_used(
            &principal_id,
            &workspace_id,
            &conversation_id,
            &turn_id,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    Ok(no_store(Json(view).into_response()))
}

async fn submit_conversation_turn(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SubmitConversationTurnBody>,
) -> Result<Response, Response> {
    let request_id = idempotency_key(&headers)?;
    let workspace_id = selected_workspace(&headers)?;
    validate_turn_request(&body, &workspace_id)?;
    let conversation =
        load_authorized_conversation(&state, &workspace_id, &conversation_id).await?;
    let presentation_preference =
        parse_presentation_preference(body.presentation_preference.as_deref())?;
    let content = serde_json::to_value(&body.content).map_err(|_| invalid_turn_request())?;
    let resource_refs =
        serde_json::to_value(&body.resource_refs).map_err(|_| invalid_turn_request())?;
    let content_digest = canonical_digest(&content)?;
    let principal_id = state.principal_id.clone();
    let author = json!({"kind":"USER","principal_id":principal_id});
    // Entity identity is derived from the authenticated principal and request key so an
    // exact retry rebuilds the same canonical request payload instead of conflicting.
    let message_id = idempotent_id(
        "msg",
        &principal_id,
        &request_id,
        "conversation-turn-message",
    );
    let turn_id = idempotent_id("turn", &principal_id, &request_id, "conversation-turn");
    let correlation_id = idempotent_id("cor", &principal_id, &request_id, "conversation-turn");
    let request_payload = json!({
        "operation": "conversation.turn.create.v1",
        "workspace_id": workspace_id,
        "conversation_id": conversation_id,
        "turn_id": turn_id,
        "message_id": message_id,
        "author": author,
        "content": content,
        "resource_refs": resource_refs,
        "presentation_preference": serde_json::to_value(presentation_preference)
            .map_err(|_| invalid_turn_request())?,
    });
    let replay_store = state.store.clone();
    let replay_principal_id = principal_id.clone();
    let replay_request_id = request_id.clone();
    let replay_payload = request_payload.clone();
    let replayed = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(replay_store).replay_conversation_turn(
            &replay_principal_id,
            &replay_request_id,
            &replay_payload,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    if let Some(receipt) = replayed {
        let admitted_binding = receipt
            .events
            .iter()
            .find(|event| event.event_type == "conversation.turn.created.v2")
            .and_then(|event| event.payload.get("agent_binding_id"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(internal)?;
        if body
            .agent_binding_id
            .as_deref()
            .is_some_and(|requested| requested != admitted_binding)
        {
            return Err(error(
                StatusCode::CONFLICT,
                "IDEMPOTENCY_CONFLICT",
                "Idempotency key was already used with a different AgentBinding",
            ));
        }
        let correlation_id = receipt
            .events
            .iter()
            .find(|e| e.event_type == "conversation.turn.created.v2")
            .map(|e| e.correlation_id.clone())
            .unwrap_or_else(|| correlation_id.clone());
        let correlation = header::HeaderValue::from_str(&correlation_id).map_err(|_| internal())?;
        let turn_receipt = ConversationTurnReceipt {
            turn_id: receipt.turn.turn_id.clone(),
            conversation_id: receipt.turn.conversation_id.clone(),
            user_message_id: receipt.turn.user_message_id.clone(),
            status: receipt.turn.status,
            accepted_at: receipt.turn.created_at.clone(),
            correlation_id,
            presentation_preference: receipt.turn.presentation_preference,
        };
        let mut response = (StatusCode::ACCEPTED, Json(turn_receipt)).into_response();
        response.headers_mut().insert(
            header::HeaderName::from_static("x-correlation-id"),
            correlation,
        );
        return Ok(response);
    }
    // A request without a receipt is fresh admission and must revalidate current
    // Resource access before it can write a USER message or turn.
    check_turn_resources(&state, &workspace_id, &body).await?;
    // Pin the binding visible at the time of Send. When omitted by a legacy client,
    // resolve the existing Conversation override/Workspace default. Storage rechecks
    // same-Workspace enabled/lead eligibility inside the admission transaction.
    let agent_binding_id = match body.agent_binding_id.as_deref() {
        Some(binding) if !binding.trim().is_empty() && !binding.chars().any(char::is_control) => {
            binding.to_owned()
        }
        Some(_) => return Err(agent_unavailable()),
        None => resolve_turn_agent_binding(&state, &workspace_id, &conversation)?,
    };
    let created = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let turn_created = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let next_conversation_revision = conversation.version.checked_add(1).ok_or_else(internal)?;
    let message = ConversationMessageRecord {
        message_id: message_id.clone(),
        conversation_id: conversation_id.clone(),
        author: author.clone(),
        role: "USER".to_owned(),
        agent_session_id: None,
        agent_binding_id: None,
        turn_id: Some(turn_id.clone()),
        content: content.clone(),
        resource_refs: resource_refs.clone(),
        source_channel_ref: None,
        created_at: created.recorded_at.clone(),
    };
    let turn = ConversationTurn {
        turn_id: turn_id.clone(),
        conversation_id: conversation_id.clone(),
        user_message_id: message_id.clone(),
        agent_session_id: None,
        status: ConversationTurnStatus::Open,
        retry_ordinal: 0,
        presentation_preference,
        created_at: created.recorded_at.clone(),
        settled_at: None,
        version: 1,
    };
    let commit = CreateConversationTurnCommit {
        request: WorkspaceCreateRequest {
            principal_id: principal_id.clone(),
            request_id: request_id.clone(),
            request_payload: request_payload.clone(),
        },
        principal_id: principal_id.clone(),
        workspace_id: workspace_id.clone(),
        runtime_fence: RuntimeExecutionFence {
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        },
        message,
        turn,
        message_event: EventDraft {
            event_id: created.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id.clone(),
            origin_runtime_id: created.origin_runtime_id,
            entity_revision: next_conversation_revision,
            hlc_timestamp: created.hlc_timestamp,
            correlation_id: created.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.message.added.v1".to_owned(),
            payload: json!({
                "message_id": message_id,
                "conversation_id": conversation_id,
                "author": author,
                "content_digest": content_digest,
                "resource_refs": resource_refs,
            }),
            recorded_at: created.recorded_at.clone(),
        },
        turn_event: EventDraft {
            event_id: turn_created.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "ConversationTurn".to_owned(),
            entity_id: turn_id.clone(),
            origin_runtime_id: turn_created.origin_runtime_id,
            entity_revision: 1,
            hlc_timestamp: turn_created.hlc_timestamp,
            correlation_id: turn_created.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.turn.created.v2".to_owned(),
            payload: json!({
                "turn_id": turn_id,
                "conversation_id": conversation_id,
                "user_message_id": message_id,
                "agent_binding_id": agent_binding_id,
                "aggregate_version": 1,
                "presentation_preference": serde_json::to_value(presentation_preference)
                    .map_err(|_| invalid_turn_request())?,
            }),
            recorded_at: turn_created.recorded_at,
        },
    };
    // Grounded turns carry a retrieval receipt committed atomically with
    // admission (003-T10): built read-only here, after exact replay and
    // submit-time resource checks, so a duplicate Send never rebuilds it.
    let context_admission = build_turn_context_admission(
        &state,
        &workspace_id,
        &conversation_id,
        &turn_id,
        &content,
        &body,
        &created.recorded_at,
    )
    .await?;
    // The durable USER message, OPEN turn, Conversation version bump, both canonical
    // events, and the idempotency receipt commit atomically before any admission try.
    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        let adapter = SqliteConversationStore::new(store);
        match context_admission {
            Some(admission) => adapter.create_conversation_turn_with_context(commit, Some(admission)),
            None => adapter.create_conversation_turn(commit),
        }
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;

    if let Some(ref supervisor) = state.supervisor {
        let turn = committed.turn.clone();
        let tid = turn.turn_id.clone();
        let cor = correlation_id.clone();
        crate::agents::turn_coordinator::AgentTurnCoordinator::new(supervisor.clone())
            .dispatch_admitted_turn(
                &state.local_incarnation_id,
                &principal_id,
                &workspace_id,
                &conversation_id,
                turn,
                &cor,
            );

        let receipt = ConversationTurnReceipt {
            turn_id: tid,
            conversation_id,
            user_message_id: message_id,
            status: ConversationTurnStatus::Open,
            accepted_at: created.recorded_at,
            correlation_id: cor,
            presentation_preference,
        };

        let correlation =
            header::HeaderValue::from_str(&receipt.correlation_id).map_err(|_| internal())?;
        let mut response = (StatusCode::ACCEPTED, Json(receipt)).into_response();
        response.headers_mut().insert(
            header::HeaderName::from_static("x-correlation-id"),
            correlation,
        );
        return Ok(response);
    }

    // A ready Runtime and EXECUTOR binding are inventory facts, not evidence that a
    // native AgentSession is ready or that the user's message was dispatched. This
    // Operator state has no qualified session supervisor, so the turn remains fail-closed.
    let expected_turn_version = committed.turn.version;
    let expected_turn_revision = expected_turn_version.checked_add(1).ok_or_else(internal)?;

    // Second transaction: settle the same durable turn FAILED so no OPEN turn can be
    // stranded by an unavailable admission.
    let settled_context =
        event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let settled_at = settled_context.recorded_at.clone();
    let settled_event = EventDraft {
        event_id: settled_context.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "ConversationTurn".to_owned(),
        entity_id: committed.turn.turn_id.clone(),
        origin_runtime_id: settled_context.origin_runtime_id,
        entity_revision: expected_turn_revision,
        hlc_timestamp: settled_context.hlc_timestamp,
        correlation_id: settled_context.correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "conversation.turn.settled.v1".to_owned(),
        payload: json!({
            "turn_id": committed.turn.turn_id,
            "from": "OPEN",
            "to": "FAILED",
            "reason_code": CONVERSATION_SESSION_ADMISSION_UNAVAILABLE,
            "aggregate_version": expected_turn_revision,
        }),
        recorded_at: settled_context.recorded_at,
    };
    let settled = run_turn_transition(
        state.store.clone(),
        principal_id,
        workspace_id,
        conversation_id,
        committed.turn.turn_id.clone(),
        expected_turn_version,
        TurnCommand::Fail { settled_at },
        settled_event,
        None,
    )
    .await;
    match settled {
        Ok(turn) if turn.status == ConversationTurnStatus::Failed => {
            Err(turn_admission_unavailable())
        }
        Ok(_) => Err(settlement_inconsistent()),
        // Only the failure settlement above advances an OPEN turn of this build. A
        // replay or a concurrent duplicate that finds the settled version writes nothing.
        Err(StoreError::Conflict {
            expected: Some(expected),
            actual: Some(actual),
        }) if expected == expected_turn_version && actual > expected_turn_version => {
            Err(turn_admission_unavailable())
        }
        Err(_) => Err(turn_settlement_failed()),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "this spawn_blocking shim mirrors the store call it forwards; a parameter struct would only rename the arguments at all six call sites"
)]
async fn run_turn_transition(
    store: SqliteWorkspaceStore,
    principal_id: String,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    expected_version: u64,
    command: TurnCommand,
    event: EventDraft,
    runtime_fence: Option<RuntimeExecutionFence>,
) -> Result<ConversationTurn, StoreError> {
    tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).transition_conversation_turn_with_runtime_fence(
            &principal_id,
            &workspace_id,
            &conversation_id,
            &turn_id,
            expected_version,
            command,
            event,
            runtime_fence,
        )
    })
    .await
    .unwrap_or(Err(StoreError::ExecutorStopped))
}

async fn retry_conversation_turn(
    State(state): State<ConversationApiState>,
    Path((conversation_id, turn_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let request_id = idempotency_key(&headers)?;
    let expected_version = super::parse_if_match(&headers)?;
    if !valid_task_query_id(&turn_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation turn ID is invalid",
        ));
    }
    ensure_conversation_available(&state, &headers, &conversation_id).await?;
    let workspace_id = selected_workspace(&headers)?;
    let correlation_id = idempotent_id("cor", &state.principal_id, &request_id, "retry-turn");

    let conv_store = SqliteConversationStore::new(state.store.clone());
    let turn = conv_store
        .get_conversation_turn(&workspace_id, &conversation_id, &turn_id)
        .map_err(map_store_error)?
        .ok_or_else(|| {
            error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Conversation turn not found",
            )
        })?;

    // An exact repeat of an already applied Retry key replays its receipt (no second
    // attempt, no second intent) even though the turn version has moved on.
    if let Some(replayed) = conv_store
        .find_conversation_turn_command_replay(
            &workspace_id,
            &conversation_id,
            &turn_id,
            &request_id,
        )
        .map_err(map_store_error)?
    {
        return Ok(turn_command_receipt(replayed, correlation_id));
    }

    if turn.version != expected_version {
        return Err(error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Conversation turn version does not match If-Match precondition",
        ));
    }

    if turn.status != ConversationTurnStatus::Failed {
        return Err(error(
            StatusCode::CONFLICT,
            "INVALID_STATE",
            "Conversation turn can only be retried from FAILED status",
        ));
    }

    let next_version = turn.version + 1;
    let next_retry_ordinal = turn.retry_ordinal + 1;
    let ctx = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;

    let event = EventDraft {
        event_id: ctx.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "ConversationTurn".to_owned(),
        entity_id: turn_id.clone(),
        origin_runtime_id: state.runtime_id.clone(),
        entity_revision: next_version,
        hlc_timestamp: ctx.hlc_timestamp,
        correlation_id: ctx.correlation_id,
        causation_id: Some(request_id),
        schema_version: 1,
        event_type: "conversation.turn.retried.v1".to_owned(),
        payload: retry_event_payload(
            &turn_id,
            turn.agent_session_id.as_deref(),
            next_retry_ordinal,
            next_version,
        ),
        recorded_at: ctx.recorded_at.clone(),
    };

    let updated_turn = run_turn_transition(
        state.store.clone(),
        state.principal_id.clone(),
        workspace_id.clone(),
        conversation_id.clone(),
        turn_id.clone(),
        turn.version,
        TurnCommand::Retry,
        event,
        Some(RuntimeExecutionFence {
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        }),
    )
    .await
    .map_err(map_store_error)?;

    if let Some(ref supervisor) = state.supervisor {
        crate::agents::turn_coordinator::AgentTurnCoordinator::new(supervisor.clone())
            .dispatch_admitted_turn(
                &state.local_incarnation_id,
                &state.principal_id,
                &workspace_id,
                &conversation_id,
                updated_turn.clone(),
                &correlation_id,
            );
    }

    let receipt = ConversationTurnReceipt {
        turn_id: updated_turn.turn_id,
        conversation_id: updated_turn.conversation_id,
        user_message_id: updated_turn.user_message_id,
        status: updated_turn.status,
        accepted_at: ctx.recorded_at,
        correlation_id,
        presentation_preference: updated_turn.presentation_preference,
    };

    Ok((StatusCode::ACCEPTED, Json(receipt)).into_response())
}

async fn cancel_conversation_turn(
    State(state): State<ConversationApiState>,
    Path((conversation_id, turn_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let request_id = idempotency_key(&headers)?;
    let expected_version = super::parse_if_match(&headers)?;
    if !valid_task_query_id(&turn_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation turn ID is invalid",
        ));
    }
    ensure_conversation_available(&state, &headers, &conversation_id).await?;
    let workspace_id = selected_workspace(&headers)?;
    let correlation_id = idempotent_id("cor", &state.principal_id, &request_id, "cancel-turn");

    let conv_store = SqliteConversationStore::new(state.store.clone());
    let turn = conv_store
        .get_conversation_turn(&workspace_id, &conversation_id, &turn_id)
        .map_err(map_store_error)?
        .ok_or_else(|| {
            error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Conversation turn not found",
            )
        })?;

    if let Some(replayed) = conv_store
        .find_conversation_turn_command_replay(
            &workspace_id,
            &conversation_id,
            &turn_id,
            &request_id,
        )
        .map_err(map_store_error)?
    {
        return Ok(turn_command_receipt(replayed, correlation_id));
    }

    if turn.status == ConversationTurnStatus::CancelRequested {
        // A Stop is already in flight. Repeating it never settles the turn: only the
        // supervisor's observed quiescence commits CANCELLED. Re-signal and report.
        if let Some(ref supervisor) = state.supervisor {
            supervisor.request_cancel(&turn_id, turn.retry_ordinal);
        }
        return Ok(turn_command_receipt(turn, correlation_id));
    }

    if turn.version != expected_version {
        return Err(error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Conversation turn version does not match If-Match precondition",
        ));
    }

    if matches!(
        turn.status,
        ConversationTurnStatus::Completed
            | ConversationTurnStatus::Failed
            | ConversationTurnStatus::Cancelled
    ) {
        return Err(error(
            StatusCode::CONFLICT,
            "INVALID_STATE",
            "Conversation turn is already settled",
        ));
    }

    let ctx = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;

    let updated_turn = match turn.status {
        ConversationTurnStatus::Running => {
            let req_event = EventDraft {
                event_id: ctx.event_id.clone(),
                workspace_id: workspace_id.clone(),
                entity_type: "ConversationTurn".to_owned(),
                entity_id: turn_id.clone(),
                origin_runtime_id: state.runtime_id.clone(),
                entity_revision: turn.version + 1,
                hlc_timestamp: ctx.hlc_timestamp.clone(),
                correlation_id: ctx.correlation_id.clone(),
                causation_id: Some(request_id.clone()),
                schema_version: 1,
                event_type: "conversation.turn.status.changed.v1".to_owned(),
                payload: json!({
                    "turn_id": turn_id,
                    "from": "RUNNING",
                    "to": "CANCEL_REQUESTED",
                    "reason_code": "USER_REQUESTED",
                    "agent_session_id": turn.agent_session_id,
                    "aggregate_version": turn.version + 1,
                }),
                recorded_at: ctx.recorded_at.clone(),
            };

            // Only the request is committed here. CANCELLED is committed by the
            // supervisor after it observes the native session quiescent (AC-010).
            let requested = run_turn_transition(
                state.store.clone(),
                state.principal_id.clone(),
                workspace_id.clone(),
                conversation_id.clone(),
                turn_id.clone(),
                turn.version,
                TurnCommand::RequestCancel,
                req_event,
                None,
            )
            .await
            .map_err(map_store_error)?;
            if let Some(ref supervisor) = state.supervisor {
                supervisor.request_cancel(&turn_id, requested.retry_ordinal);
            }
            requested
        }
        ConversationTurnStatus::Open => {
            let fail_event = EventDraft {
                event_id: ctx.event_id,
                workspace_id: workspace_id.clone(),
                entity_type: "ConversationTurn".to_owned(),
                entity_id: turn_id.clone(),
                origin_runtime_id: state.runtime_id.clone(),
                entity_revision: turn.version + 1,
                hlc_timestamp: ctx.hlc_timestamp,
                correlation_id: ctx.correlation_id,
                causation_id: Some(request_id),
                schema_version: 1,
                event_type: "conversation.turn.settled.v1".to_owned(),
                payload: json!({
                    "turn_id": turn_id,
                    "from": "OPEN",
                    "to": "FAILED",
                    "reason_code": "USER_CANCELLED",
                    "aggregate_version": turn.version + 1,
                }),
                recorded_at: ctx.recorded_at.clone(),
            };

            run_turn_transition(
                state.store.clone(),
                state.principal_id.clone(),
                workspace_id.clone(),
                conversation_id.clone(),
                turn_id.clone(),
                turn.version,
                TurnCommand::Fail {
                    settled_at: ctx.recorded_at.clone(),
                },
                fail_event,
                None,
            )
            .await
            .map_err(map_store_error)?
        }
        _ => return Err(turn_command_unavailable()),
    };

    let receipt = ConversationTurnReceipt {
        turn_id: updated_turn.turn_id,
        conversation_id: updated_turn.conversation_id,
        user_message_id: updated_turn.user_message_id,
        status: updated_turn.status,
        accepted_at: ctx.recorded_at,
        correlation_id,
        presentation_preference: updated_turn.presentation_preference,
    };

    Ok((StatusCode::ACCEPTED, Json(receipt)).into_response())
}

fn retry_event_payload(
    turn_id: &str,
    prior_agent_session_id: Option<&str>,
    retry_ordinal: u32,
    aggregate_version: u64,
) -> Value {
    let mut payload = json!({
        "turn_id": turn_id,
        "retry_ordinal": retry_ordinal,
        "aggregate_version": aggregate_version,
    });
    if let Some(prior) = prior_agent_session_id {
        payload["prior_agent_session_id"] = json!(prior);
    }
    payload
}

