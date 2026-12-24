/// 202 receipt for a Retry or Cancel command that was already applied or is in flight.
fn turn_command_receipt(turn: ConversationTurn, correlation_id: String) -> Response {
    let receipt = ConversationTurnReceipt {
        accepted_at: turn
            .settled_at
            .clone()
            .unwrap_or_else(|| turn.created_at.clone()),
        turn_id: turn.turn_id,
        conversation_id: turn.conversation_id,
        user_message_id: turn.user_message_id,
        status: turn.status,
        correlation_id,
        presentation_preference: turn.presentation_preference,
    };
    (StatusCode::ACCEPTED, Json(receipt)).into_response()
}

async fn ensure_conversation_available(
    state: &ConversationApiState,
    headers: &HeaderMap,
    conversation_id: &str,
) -> Result<(), Response> {
    let workspace_id = selected_workspace(headers)?;
    load_authorized_conversation(state, &workspace_id, conversation_id)
        .await
        .map(|_| ())
}

/// Resolve the AgentBinding a new Conversation turn is admitted against.
///
/// Precedence follows the accepted Conversation admission contract: the explicit
/// Conversation override first, then the Workspace default. The first configured
/// selection is authoritative, so an override that is no longer enabled or
/// lead-eligible is refused instead of silently falling through to the Workspace
/// default. This performs no write; the storage transaction resolves and rechecks
/// the same selection before it persists anything.
fn resolve_turn_agent_binding(
    state: &ConversationApiState,
    workspace_id: &str,
    conversation: &ConversationRecord,
) -> Result<String, Response> {
    let workspace = state
        .store
        .get_workspace(workspace_id)
        .map_err(|_| internal())?;
    let Some(workspace) = workspace else {
        return Err(not_found());
    };
    if workspace.owner_principal_id != state.principal_id {
        return Err(not_found());
    }
    // An archived Workspace rejects every domain mutation. The storage transaction
    // answers the same way, so the route must not report a binding problem first.
    if workspace.status != "ACTIVE" {
        return Err(not_found());
    }
    let selected = conversation
        .active_agent_binding_id
        .clone()
        .or_else(|| workspace.default_agent_binding_id.clone());
    let Some(selected) = selected else {
        return Err(agent_unavailable());
    };
    // The bound matches what the durable turn commit itself requires, so the route
    // never refuses a selection the storage would admit.
    if selected.trim().is_empty() || selected.chars().any(char::is_control) {
        return Err(agent_unavailable());
    }
    Ok(selected)
}

async fn load_authorized_conversation(
    state: &ConversationApiState,
    workspace_id: &str,
    conversation_id: &str,
) -> Result<ConversationRecord, Response> {
    if !valid_task_query_id(conversation_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation ID is invalid",
        ));
    }
    let store = state.store.clone();
    let principal_id = state.principal_id.clone();
    let workspace_id = workspace_id.to_owned();
    let conversation_id = conversation_id.to_owned();
    let conversation = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).get_conversation(
            &principal_id,
            &workspace_id,
            &conversation_id,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    conversation.ok_or_else(not_found)
}

/// Refuses a bad attachment while the draft and chips are still on screen (001-T14, B-08).
/// The same rules run again at dispatch; this only moves the refusal earlier.
async fn check_turn_resources(
    state: &ConversationApiState,
    workspace_id: &str,
    body: &SubmitConversationTurnBody,
) -> Result<(), Response> {
    use crate::agents::resource_materializer::check_resource_refs;
    let refs = collect_turn_resource_refs(body)?;
    if refs.is_empty() {
        return Ok(());
    }
    let store = state.store.clone();
    let workspace_id = workspace_id.to_owned();
    let outcome =
        tokio::task::spawn_blocking(move || check_resource_refs(&store, &workspace_id, &refs))
            .await
            .map_err(|_| internal())?;
    outcome.map_err(materialize_refusal_response)
}

fn collect_turn_resource_refs(body: &SubmitConversationTurnBody) -> Result<Vec<Value>, Response> {
    let mut refs: Vec<Value> = Vec::new();
    for resource_ref in &body.resource_refs {
        refs.push(serde_json::to_value(resource_ref).map_err(|_| invalid_turn_request())?);
    }
    for block in &body.content {
        if let ConversationTurnContentBlock::Resource { resource_ref, .. } = block {
            refs.push(serde_json::to_value(resource_ref).map_err(|_| invalid_turn_request())?);
        }
    }
    Ok(refs)
}

fn materialize_refusal_response(
    refusal: crate::agents::resource_materializer::MaterializeError,
) -> Response {
    use crate::agents::resource_materializer::MaterializeError;
    match refusal {
        MaterializeError::NotFound => error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "An attached Resource was not found in this Workspace",
        ),
        MaterializeError::StaleRevision => error(
            StatusCode::CONFLICT,
            "RESOURCE_STALE",
            "An attached Resource changed; reattach its current revision",
        ),
        MaterializeError::StoreUnavailable => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "RESOURCE_UNAVAILABLE",
            "Attached Resources could not be read",
        ),
        MaterializeError::BinaryUnavailable => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_RESOURCE_REF",
            "Only text Resources can be attached to a Conversation turn",
        ),
        MaterializeError::TooLarge => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_RESOURCE_REF",
            "An attached Resource is too large",
        ),
        MaterializeError::NotText => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_RESOURCE_REF",
            "An attached Resource is not valid text",
        ),
        MaterializeError::Restricted => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_RESOURCE_REF",
            "A restricted Resource cannot be attached to a Conversation turn",
        ),
        MaterializeError::TooMany => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_RESOURCE_REF",
            "Too many Resources are attached",
        ),
        MaterializeError::NotAuthorized => error(
            StatusCode::BAD_REQUEST,
            "INVALID_RESOURCE_REF",
            "An attached Resource reference is not valid for this Workspace",
        ),
    }
}

/// Builds the immutable retrieval candidate for a grounded turn (003-T10).
/// Runs read-only outside SQLite after exact replay and submit-time resource
/// checks; the admission transaction then commits it atomically (AC-016).
#[allow(clippy::too_many_arguments)]
async fn build_turn_context_admission(
    state: &ConversationApiState,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    content: &Value,
    body: &SubmitConversationTurnBody,
    created_at: &str,
) -> Result<Option<ConversationContextAdmission>, Response> {
    let refs = collect_turn_resource_refs(body)?;
    if refs.is_empty() {
        return Ok(None);
    }
    let store = state.store.clone();
    let workspace_id = workspace_id.to_owned();
    let conversation_id = conversation_id.to_owned();
    let turn_id = turn_id.to_owned();
    let content = content.clone();
    let created_at = created_at.to_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::context_attachment_service::build_context_admission(
            &store,
            &workspace_id,
            &conversation_id,
            &turn_id,
            &content,
            &refs,
            &created_at,
        )
    })
    .await
    .map_err(|_| internal())?;
    outcome.map_err(materialize_refusal_response)
}

fn validate_turn_request(
    body: &SubmitConversationTurnBody,
    workspace_id: &str,
) -> Result<(), Response> {
    let invalid = || {
        error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation turn request is invalid",
        )
    };
    if body.content.is_empty()
        || body.content.len() > 256
        || body.resource_refs.len() > 256
        || body
            .agent_binding_id
            .as_ref()
            .is_some_and(|id| !valid_task_query_id(id))
        || body
            .presentation_preference
            .as_deref()
            .is_some_and(|value| !matches!(value, "AUTO" | "SIMPLE" | "RICH"))
    {
        return Err(invalid());
    }
    let mut total_text_bytes = 0_usize;
    for block in &body.content {
        match block {
            ConversationTurnContentBlock::Text { text } => {
                total_text_bytes = total_text_bytes
                    .checked_add(text.len())
                    .ok_or_else(invalid)?;
            }
            ConversationTurnContentBlock::Resource {
                resource_ref,
                display_name,
            } => {
                if display_name.as_ref().is_some_and(|name| {
                    name.chars().count() > 512 || name.chars().any(char::is_control)
                }) {
                    return Err(invalid());
                }
                validate_turn_resource_ref(resource_ref, workspace_id).map_err(|_| invalid())?;
            }
        }
    }
    if total_text_bytes > 1024 * 1024 {
        return Err(invalid());
    }
    for resource_ref in &body.resource_refs {
        validate_turn_resource_ref(resource_ref, workspace_id).map_err(|_| invalid())?;
    }
    Ok(())
}

fn validate_turn_resource_ref(
    resource_ref: &ConversationTurnResourceRef,
    workspace_id: &str,
) -> Result<(), ()> {
    if resource_ref.workspace_id != workspace_id
        || !valid_task_query_id(&resource_ref.workspace_id)
        || !valid_task_query_id(&resource_ref.resource_id)
        || resource_ref
            .revision_id
            .as_ref()
            .is_some_and(|revision_id| !valid_task_query_id(revision_id))
    {
        return Err(());
    }
    Ok(())
}

fn parse_presentation_preference(value: Option<&str>) -> Result<PresentationPreference, Response> {
    match value {
        None | Some("AUTO") => Ok(PresentationPreference::Auto),
        Some("SIMPLE") => Ok(PresentationPreference::Simple),
        Some("RICH") => Ok(PresentationPreference::Rich),
        Some(_) => Err(invalid_turn_request()),
    }
}

fn canonical_digest(value: &Value) -> Result<String, Response> {
    let bytes = serde_json_canonicalizer::to_vec(value).map_err(|_| invalid_turn_request())?;
    Ok(sha256_digest(&bytes))
}

fn invalid_turn_request() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Conversation turn request is invalid",
    )
}

fn agent_unavailable() -> Response {
    error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "AGENT_UNAVAILABLE",
        "Choose and enable a lead agent for this Conversation before sending a message",
    )
}

fn turn_command_unavailable() -> Response {
    no_store(error(
        StatusCode::SERVICE_UNAVAILABLE,
        "DEPENDENCY_UNAVAILABLE",
        "Qualified native Conversation session admission is unavailable; the message was not sent",
    ))
}

fn turn_admission_unavailable() -> Response {
    no_store(error(
        StatusCode::SERVICE_UNAVAILABLE,
        "DEPENDENCY_UNAVAILABLE",
        "The message was saved, but qualified native Conversation session admission is unavailable; it was not sent to an agent",
    ))
}

fn turn_settlement_failed() -> Response {
    no_store(error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "The durable Conversation turn could not be settled after admission was unavailable; retry with the same Idempotency-Key",
    ))
}

fn settlement_inconsistent() -> Response {
    no_store(error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "The Conversation turn did not reach its unavailable-admission settlement state",
    ))
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn list_conversations(
    State(state): State<ConversationApiState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<ConversationListResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation page limit must be between 1 and 100",
        ));
    }
    let cursor = query
        .cursor
        .as_deref()
        .map(|value| decode_cursor(value, &workspace_id))
        .transpose()?;
    // 014 contract row 14: the history list is filtered by status, ACTIVE by default.
    // Archived Conversations can only exist once this feature writes one, so the
    // default changes nothing for rows this build can have created.
    let status = match query.status.as_deref() {
        None | Some("ACTIVE") => ConversationStatus::Active,
        Some("ARCHIVED") => ConversationStatus::Archived,
        Some(_) => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Conversation status filter must be ACTIVE or ARCHIVED",
            ));
        }
    };
    let rows = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(state.store.clone()).list_conversations_by_status(
            &state.principal_id,
            &workspace_id,
            status,
            cursor.as_ref().map(|c| c.created_at.as_str()),
            cursor.as_ref().map(|c| c.conversation_id.as_str()),
            limit + 1,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    let mut items = rows;
    let has_more = items.len() > limit;
    if has_more {
        items.truncate(limit);
    }
    let next_cursor = if has_more {
        items.last().map(encode_cursor).transpose()?
    } else {
        None
    };
    Ok(Json(ConversationListResponse { items, next_cursor }))
}

fn encode_cursor(row: &ConversationRecord) -> Result<String, Response> {
    serde_json::to_vec(&Cursor {
        version: 1,
        workspace_id: row.workspace_id.clone(),
        created_at: row.created_at.clone(),
        conversation_id: row.conversation_id.clone(),
    })
    .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
    .map_err(|_| internal())
}
fn decode_cursor(value: &str, workspace_id: &str) -> Result<Cursor, Response> {
    let invalid = || {
        error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation cursor is invalid",
        )
    };
    if value.len() > 2048 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.version != 1
        || cursor.workspace_id != workspace_id
        || !valid_task_query_id(&cursor.conversation_id)
        || time::OffsetDateTime::parse(
            &cursor.created_at,
            &time::format_description::well_known::Rfc3339,
        )
        .is_err()
    {
        return Err(invalid());
    }
    Ok(cursor)
}
fn map_store_error(error_value: StoreError) -> Response {
    match error_value {
        StoreError::NotFound => not_found(),
        StoreError::Conflict {
            expected: None,
            actual: None,
        } => error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Idempotency key was already used for another Conversation request",
        ),
        StoreError::Conflict { .. } => error(
            StatusCode::CONFLICT,
            "STALE_CONVERSATION_VERSION",
            "Conversation changed; refresh before saving",
        ),
        StoreError::Invalid(message) if message == CONVERSATION_TURN_IN_PROGRESS => error(
            StatusCode::CONFLICT,
            CONVERSATION_TURN_IN_PROGRESS,
            "Another message in this Conversation is still being answered; wait for it to finish or stop it",
        ),
        StoreError::Invalid(message) if message == "AGENT_UNAVAILABLE" => agent_unavailable(),
        StoreError::Invalid(message)
            if message == storage_core::conversation::CONVERSATION_RUNTIME_UNAVAILABLE =>
        {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                storage_core::conversation::CONVERSATION_RUNTIME_UNAVAILABLE,
                "Local Runtime is recovering or unavailable; refresh Runtime status before starting new Conversation work",
            )
        }
        StoreError::Invalid(message) if message == "AGENT_NOT_LEAD_ELIGIBLE" => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "AGENT_NOT_LEAD_ELIGIBLE",
            "Choose an enabled AgentBinding that is allowed to lead work",
        ),
        // 014 contract rows 17-18: once a Conversation can be archived or tombstoned,
        // the pre-existing create, submit, retry and binding-change routes must report
        // the history codes instead of collapsing them into INVALID_ARGUMENT.
        StoreError::Invalid(message) if message == CONVERSATION_ARCHIVED => error(
            StatusCode::CONFLICT,
            CONVERSATION_ARCHIVED,
            "Archived Conversations cannot be changed; unarchive it first",
        ),
        StoreError::Invalid(message) if message == CONVERSATION_DELETED => error(
            StatusCode::GONE,
            CONVERSATION_DELETED,
            "This Conversation was deleted",
        ),
        StoreError::Invalid(message) if message == "WORKSPACE_ARCHIVED" => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces cannot be changed",
        ),
        StoreError::Invalid(_) => error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation request is invalid",
        ),
        _ => internal(),
    }
}
/// Store-error mapping for the Conversation history mutations (014 rows 16-18). These
/// routes own their own mapper so the accepted 014 codes are returned without changing
/// the codes the pre-existing create, agent-binding and turn routes already report.
fn map_history_store_error(error_value: StoreError) -> Response {
    match error_value {
        StoreError::NotFound => not_found(),
        StoreError::Conflict {
            expected: None,
            actual: None,
        } => error(
            StatusCode::CONFLICT,
            "IDEMPOTENCY_CONFLICT",
            "Idempotency key was already used for another Conversation request",
        ),
        StoreError::Conflict { .. } => error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Conversation changed; refresh before saving",
        ),
        StoreError::Invalid(message) if message == CONVERSATION_ARCHIVED => error(
            StatusCode::CONFLICT,
            CONVERSATION_ARCHIVED,
            "Archived Conversations cannot be changed; unarchive it first",
        ),
        // The storage refuses an archive while any turn of the Conversation is still
        // nonterminal; the wire code for that case is CONVERSATION_TURN_IN_PROGRESS.
        StoreError::Invalid(message) if message == CONVERSATION_NOT_QUIESCENT => error(
            StatusCode::CONFLICT,
            CONVERSATION_TURN_IN_PROGRESS,
            "This Conversation still has a turn in progress; wait for it to finish or stop it",
        ),
        StoreError::Invalid(message) if message == CONVERSATION_DELETED => error(
            StatusCode::GONE,
            CONVERSATION_DELETED,
            "This Conversation was deleted",
        ),
        StoreError::Invalid(message) if message == "WORKSPACE_ARCHIVED" => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces cannot be changed",
        ),
        StoreError::Invalid(_) => error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation request is invalid",
        ),
        _ => internal(),
    }
}

fn error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    operator_error(status, code, message)
}
fn not_found() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
        "Conversation is unavailable",
    )
}
fn internal() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "Conversation service is unavailable",
    )
}

#[cfg(test)]
#[path = "../conversation_operator_tests.rs"]
mod tests;
