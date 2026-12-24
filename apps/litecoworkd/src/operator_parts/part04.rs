async fn expire_upload_if_due(
    state: &ApiState,
    session: ResourceUploadSessionRecord,
) -> Result<ResourceUploadSessionRecord, Response> {
    if matches!(
        session.state,
        ResourceUploadState::Committed | ResourceUploadState::Failed | ResourceUploadState::Expired
    ) {
        return Ok(session);
    }
    let now = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Upload expiry could not be recorded",
            )
        })?;
    if now < session.expires_at {
        return Ok(session);
    }
    let next_version = session.version.checked_add(1).ok_or_else(|| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload expiry could not be recorded",
        )
    })?;
    let mut expired = session.clone();
    expired.state = ResourceUploadState::Expired;
    expired.version = next_version;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload expiry could not be recorded",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload expiry could not be recorded",
        )
    })?;
    let from = match session.state {
        ResourceUploadState::Open => "OPEN",
        ResourceUploadState::ContentReceived => "CONTENT_RECEIVED",
        _ => return Ok(session),
    };
    let event = storage_core::EventDraft {
        event_id: context.event_id,
        workspace_id: session.workspace_id.clone(),
        entity_type: "ResourceUpload".to_owned(),
        entity_id: session.upload_id.clone(),
        origin_runtime_id: context.origin_runtime_id,
        entity_revision: next_version,
        hlc_timestamp: context.hlc_timestamp,
        correlation_id: context.correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "resource.upload.status.changed.v1".to_owned(),
        payload: json!({
            "upload_id": session.upload_id,
            "from": from,
            "to": "EXPIRED",
            "reason_code": "UPLOAD_TTL_ELAPSED",
            "aggregate_version": next_version
        }),
        recorded_at: context.recorded_at,
    };
    let store = state.store.clone();
    let fallback_store = store.clone();
    let expected_version = session.progress_version;
    let fallback_workspace_id = session.workspace_id.clone();
    let fallback_upload_id = session.upload_id.clone();
    match tokio::task::spawn_blocking(move || store.expire(expected_version, expired, event))
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Upload expiry did not complete",
            )
        })? {
        Ok(result) => Ok(result),
        Err(storage_core::StoreError::Conflict { .. }) => {
            let current = tokio::task::spawn_blocking(move || {
                fallback_store.get(&fallback_workspace_id, &fallback_upload_id)
            })
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Upload expiry could not be reconciled",
                )
            })?
            .map_err(upload_store_error)?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Upload session is unavailable",
                )
            })?;
            if matches!(
                current.state,
                ResourceUploadState::Expired
                    | ResourceUploadState::Committed
                    | ResourceUploadState::Failed
            ) {
                Ok(current)
            } else {
                Err(operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Upload session changed while expiry was being recorded",
                ))
            }
        }
        Err(error) => Err(upload_store_error(error)),
    }
}

/// Creates only the durable Task envelope. Planning and execution remain separate
/// admission steps; this route never starts a native agent session or labels the Task
/// as working.
async fn create_task(
    State(state): State<TaskCreateApiState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let workspace = ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    if body.get("workspace_id").and_then(serde_json::Value::as_str) != Some(workspace_id.as_str()) {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let request_id = idempotency_key(&headers)?;
    match state
        .store
        .get_task_create_receipt(&state.principal_id, &request_id, &body)
    {
        Ok(Some(committed)) => {
            return Ok(committed_task_create_response(
                committed,
                StatusCode::CREATED,
            ));
        }
        Ok(None) => {}
        Err(storage_core::StoreError::Conflict { .. }) => {
            return Err(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different Task request",
            ));
        }
        Err(_) => {
            return Err(operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task creation receipt could not be checked",
            ));
        }
    }
    if workspace.status != "ACTIVE" {
        return Err(operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces cannot accept new Tasks",
        ));
    }
    let conversation_origin = parse_task_conversation_origin(&body).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation Task source must identify one Conversation and an ordered USER/AGENT message pair",
        )
    })?;
    let explicit_binding = match body.get("preferred_lead_agent_binding_id") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        Some(_) => {
            return Err(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Task lead selection is invalid",
            ));
        }
    };
    let coworker_id = match body.get("coworker_id") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(value)) if valid_task_query_id(value) => Some(value.clone()),
        Some(_) => {
            return Err(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Task Coworker selection is invalid",
            ));
        }
    };
    let expected_coworker_version = match body.get("expected_coworker_version") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(value)) => value.as_u64().filter(|version| *version > 0),
        Some(_) => None,
    };
    if body
        .get("expected_coworker_version")
        .is_some_and(|value| !value.is_null())
        && expected_coworker_version.is_none()
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Expected Coworker version is invalid",
        ));
    }
    if coworker_id.is_none() && expected_coworker_version.is_some() {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "A Coworker version requires a selected Coworker",
        ));
    }

    // The client pins the selected Coworker ID and expected aggregate version, but
    // does not choose the origin revision. The server resolves the current immutable
    // revision; SQLite rechecks that head and version in the Task creation transaction.
    let coworker_origin = if let Some(coworker_id) = coworker_id.as_deref() {
        let correlation_id = new_id("cor").map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task request could not be initialized",
            )
        })?;
        let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task request could not be initialized",
            )
        })?;
        let coworker_store = SqliteCoworkerStore::new(
            state.store.clone(),
            CoworkerEventContext {
                event_id: context.event_id,
                origin_runtime_id: context.origin_runtime_id,
                hlc_timestamp: context.hlc_timestamp,
                correlation_id: context.correlation_id,
                causation_id: context.causation_id,
                recorded_at: context.recorded_at,
            },
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Selected Coworker is unavailable",
            )
        })?;
        let (head, revision) = coworker_store
            .get(&state.principal_id, &workspace_id, coworker_id)
            .map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Selected Coworker is unavailable",
                )
            })?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "INVALID_ARGUMENT",
                    "Selected Coworker is unavailable in this Workspace",
                )
            })?;
        let failover_policy = revision
            .definition
            .lead_failover_policy
            .map(|policy| serde_json::Value::Object(policy.into_iter().collect()));
        Some((
            head.current_revision,
            revision.definition.default_lead_agent_binding_id,
            failover_policy,
        ))
    } else {
        None
    };
    let lead_binding_id = explicit_binding
        .or_else(|| {
            coworker_origin
                .as_ref()
                .and_then(|(_, binding, _)| binding.clone())
        })
        .or(workspace.default_agent_binding_id.clone())
        .ok_or_else(|| {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "AGENT_UNAVAILABLE",
                "Choose and enable a lead agent before creating a Task",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task request could not be initialized",
        )
    })?;
    let task_id = new_id("tsk").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task request could not be initialized",
        )
    })?;
    let event = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task request could not be initialized",
        )
    })?;
    let command = CreateStandaloneTask {
        task_id,
        workspace_id: workspace_id.clone(),
        workspace_instruction_revision: workspace.current_instruction_revision,
        lead_agent_binding_id: lead_binding_id,
        origin_coworker_id: coworker_id,
        origin_coworker_revision: coworker_origin.as_ref().map(|(revision, _, _)| *revision),
        expected_coworker_version,
        coworker_default_lead_failover_policy: coworker_origin
            .as_ref()
            .and_then(|(_, _, policy)| policy.clone()),
        principal_id: state.principal_id.clone(),
        request_id,
        request_payload: body,
        event,
    };
    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || match conversation_origin {
        Some(origin) => TaskService::new(store).create_from_conversation(command, origin),
        None => TaskService::new(store).create_standalone(command),
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task creation did not complete",
        )
    })?
    .map_err(|error| match error {
        storage_core::StoreError::Invalid(message) if message.contains("Coworker is archived") => {
            operator_error(
                StatusCode::CONFLICT,
                "COWORKER_ARCHIVED",
                "An archived Coworker cannot be selected for new work",
            )
        }
        storage_core::StoreError::Invalid(message) if message.contains("lead AgentBinding") => {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "AGENT_UNAVAILABLE",
                "The selected lead AgentBinding is unavailable for new work",
            )
        }
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task request is invalid or uses an unavailable origin path",
        ),
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Workspace or Task inputs changed; refresh and retry",
        ),
        storage_core::StoreError::NotFound => operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "A Task input or lead binding is unavailable",
        ),
        _ => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task could not be saved",
        ),
    })?;
    Ok(committed_task_create_response(
        committed,
        StatusCode::CREATED,
    ))
}

fn parse_task_conversation_origin(
    body: &serde_json::Value,
) -> Result<Option<ConversationTaskOrigin>, ()> {
    let conversation_id = match body.get("conversation_id") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(value)) if valid_task_query_id(value) => Some(value.clone()),
        Some(_) => return Err(()),
    };
    let source_message_refs = match body.get("source_message_refs") {
        None => Vec::new(),
        Some(serde_json::Value::Array(values)) if values.len() <= 2 => values
            .iter()
            .map(|value| match value {
                serde_json::Value::String(id) if valid_task_query_id(id) => Ok(id.clone()),
                _ => Err(()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(()),
    };
    match (conversation_id, source_message_refs.as_slice()) {
        (None, []) => Ok(None),
        (Some(conversation_id), [user_message_id, agent_message_id])
            if user_message_id != agent_message_id =>
        {
            Ok(Some(ConversationTaskOrigin {
                conversation_id,
                user_message_id: user_message_id.clone(),
                agent_message_id: agent_message_id.clone(),
            }))
        }
        _ => Err(()),
    }
}

#[cfg(test)]
mod task_conversation_origin_request_tests {
    use super::parse_task_conversation_origin;
    use domain_task::ConversationTaskOrigin;
    use serde_json::json;

    #[test]
    fn standalone_task_request_has_no_conversation_origin() {
        assert_eq!(parse_task_conversation_origin(&json!({})), Ok(None));
        assert_eq!(
            parse_task_conversation_origin(&json!({
                "conversation_id": null,
                "source_message_refs": []
            })),
            Ok(None)
        );
    }

    #[test]
    fn explicit_promotion_requires_one_distinct_ordered_source_pair() {
        assert_eq!(
            parse_task_conversation_origin(&json!({
                "conversation_id": "conversation-1",
                "source_message_refs": ["message-user", "message-agent"]
            })),
            Ok(Some(ConversationTaskOrigin {
                conversation_id: "conversation-1".into(),
                user_message_id: "message-user".into(),
                agent_message_id: "message-agent".into(),
            }))
        );
        for value in [
            json!({"conversation_id": "conversation-1"}),
            json!({"source_message_refs": ["message-user", "message-agent"]}),
            json!({"conversation_id": "conversation-1", "source_message_refs": ["one"]}),
            json!({"conversation_id": "conversation-1", "source_message_refs": ["one", "one"]}),
            json!({"conversation_id": "conversation-1", "source_message_refs": ["one", "two", "three"]}),
            json!({"conversation_id": "\n", "source_message_refs": ["one", "two"]}),
        ] {
            assert!(
                parse_task_conversation_origin(&value).is_err(),
                "accepted malformed origin: {value}"
            );
        }
    }
}

fn committed_task_create_response(
    committed: storage_core::CommittedTask,
    status: StatusCode,
) -> Response {
    let mut response = (status, Json(committed.view)).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    response
}

/// Task reads are historical reads: archive prevents new work, not reading
/// existing Tasks. Owner checks and SQLite reads run on the blocking pool.
async fn list_tasks(
    State(state): State<ApiState>,
    headers: HeaderMap,
    query: Result<Query<TaskListQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<TaskPageResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let Query(query) = query.map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task filters are invalid",
        )
    })?;
    if !valid_task_query_id(&workspace_id)
        || query
            .conversation_id
            .as_deref()
            .is_some_and(|id| !valid_task_query_id(id))
        || query.status.as_deref().is_some_and(|status| {
            !matches!(
                status,
                "READY"
                    | "RUNNING"
                    | "WAITING_USER"
                    | "BLOCKED"
                    | "VERIFYING"
                    | "NEEDS_USER"
                    | "INCOMPLETE"
                    | "PAUSE_REQUESTED"
                    | "PAUSED"
                    | "COMPLETED"
                    | "FAILED"
                    | "CANCEL_REQUESTED"
                    | "CANCELLED"
            )
        })
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task filters are invalid",
        ));
    }
    list_task_page(
        state,
        workspace_id,
        query.status,
        query.conversation_id,
        query.cursor,
        query.limit,
    )
    .await
}

async fn list_conversation_tasks(
    State(state): State<ApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
    query: Result<Query<ConversationTaskListQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<TaskPageResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let Query(query) = query.map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task page query is invalid",
        )
    })?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&conversation_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task query is invalid",
        ));
    }
    list_task_page(
        state,
        workspace_id,
        None,
        Some(conversation_id),
        query.cursor,
        query.limit,
    )
    .await
}

async fn list_task_page(
    state: ApiState,
    workspace_id: String,
    status: Option<String>,
    conversation_id: Option<String>,
    encoded_cursor: Option<String>,
    requested_limit: Option<usize>,
) -> Result<Json<TaskPageResponse>, Response> {
    let limit = requested_limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task page limit must be between 1 and 200",
        ));
    }
    let cursor = encoded_cursor
        .as_deref()
        .map(|encoded| {
            decode_task_cursor(
                encoded,
                &workspace_id,
                status.as_deref(),
                conversation_id.as_deref(),
            )
        })
        .transpose()?;
    let scoped_workspace = workspace_id.clone();
    let status_filter = status.clone();
    let conversation_filter = conversation_id.clone();
    let mut rows = tokio::task::spawn_blocking(move || {
        ensure_workspace_owner(&state, &scoped_workspace)?;
        state
            .store
            .list_tasks_page(
                &scoped_workspace,
                status_filter.as_deref(),
                conversation_filter.as_deref(),
                cursor.as_ref().map(|cursor| cursor.created_at.as_str()),
                cursor.as_ref().map(|cursor| cursor.task_id.as_str()),
                limit + 1,
            )
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task list is unavailable",
                )
            })
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task list is unavailable",
        )
    })??;
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = if has_more {
        rows.last()
            .map(|last| {
                let cursor = TaskListCursor {
                    version: 1,
                    workspace_id,
                    status,
                    conversation_id,
                    created_at: last.created_at.clone(),
                    task_id: last.task_id.clone(),
                };
                serde_json::to_vec(&cursor)
                    .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
                    .map_err(|_| {
                        operator_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "INTERNAL",
                            "Task cursor could not be created",
                        )
                    })
            })
            .transpose()?
    } else {
        None
    };
    Ok(Json(TaskPageResponse {
        items: rows,
        next_cursor,
    }))
}

async fn get_task(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task lookup is invalid",
        ));
    }
    let view = tokio::task::spawn_blocking(move || {
        ensure_workspace_owner(&state, &workspace_id)?;
        state
            .store
            .get_task(&workspace_id, &task_id)
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task is unavailable",
                )
            })?
            .ok_or_else(|| {
                operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
            })
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task is unavailable",
        )
    })??;
    let mut value = serde_json::to_value(&view).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task is unavailable",
        )
    })?;
    let allowed_commands: Vec<&str> = match storage_core::TaskStatus::from_storage_str(&view.task.status) {
        Ok(status) => {
            let mut commands = Vec::new();
            if storage_core::task_transition(status, &storage_core::TaskControlCommand::RequestPause).is_ok() {
                commands.push("PAUSE");
            }
            if storage_core::task_transition(status, &storage_core::TaskControlCommand::Resume).is_ok() {
                commands.push("RESUME");
            }
            if storage_core::task_transition(status, &storage_core::TaskControlCommand::Steer(storage_core::SteeringClass::ChatOnly)).is_ok() {
                commands.push("STEER");
            }
            if storage_core::task_transition(status, &storage_core::TaskControlCommand::RequestCancel).is_ok() {
                commands.push("CANCEL");
            }
            commands
        }
        Err(_) => Vec::new(),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("allowed_commands".to_owned(), serde_json::json!(allowed_commands));
    }
    Ok(Json(value))
}

/// Read-only diagnostic. It prepares the same bounded assignment/packet as the
/// internal preflight, but never reserves a session or invokes a native provider.
async fn get_task_planning_readiness(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let (workspace_id, expected_task_version) =
        parse_task_planning_readiness_request(&task_id, &headers)?;
    let observed_at = operator_now()?;
    let store = state.store;
    let principal_id = state.principal_id;
    let runtime_id = state.runtime_id;
    let runtime_incarnation_id = state.local_incarnation_id;
    let isolation_store = state.isolation_store.clone();
    tokio::task::spawn_blocking(move || {
        task_planning_readiness_projection(
            store,
            isolation_store,
            principal_id,
            runtime_id,
            runtime_incarnation_id,
            workspace_id,
            task_id,
            expected_task_version,
            observed_at,
        )
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task planning readiness is unavailable",
        )
    })?
}

fn parse_task_planning_readiness_request(
    task_id: &str,
    headers: &HeaderMap,
) -> Result<(String, u64), Response> {
    let workspace_id = selected_workspace(headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task planning readiness query is invalid",
        ));
    }
    let expected_task_version = parse_if_match(headers)?;
    if expected_task_version == 0 {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "If-Match must contain a positive Task version",
        ));
    }
    Ok((workspace_id, expected_task_version))
}

/// Builds the read-only, owner-scoped readiness projection. Keeping this function
/// independent of transport state makes the no-mutation contract directly testable;
/// it still only prepares an internal bounded packet and never dispatches it.
#[allow(clippy::too_many_arguments)]
fn task_planning_readiness_projection(
    store: SqliteWorkspaceStore,
    isolation_store: Option<
        std::sync::Arc<crate::environment_isolation::RuntimeLocalIsolationStore>,
    >,
    principal_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    observed_at: String,
) -> Result<Response, Response> {
    let workspace = store.get_workspace(&workspace_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace is unavailable",
        )
    })?;
    if workspace
        .as_ref()
        .is_none_or(|workspace| workspace.owner_principal_id != principal_id)
    {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let task = store
        .get_task(&workspace_id, &task_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task planning readiness is unavailable",
            )
        })?
        .ok_or_else(|| operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable"))?;
    if task.task.version != expected_task_version {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "STALE_TASK_VERSION",
            "Task changed; reload before checking planning readiness",
        ));
    }

    let mut blockers = Vec::new();
    if task.task.current_plan_revision.is_some() {
        blockers.push(PlanningDispatchBlocker::PlanAlreadyAccepted);
    }
    if !matches!(task.task.status.as_str(), "READY" | "RUNNING") {
        blockers.push(PlanningDispatchBlocker::TaskStateNotEligible);
    }
    let mut planning_preflight_checked = false;
    if blockers.is_empty() {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let isolation_attestation = isolation_store.as_ref().and_then(|store| {
            store
                .find_current_for_task(&workspace_id, &task_id, now_ms)
                .ok()
                .flatten()
        });
        let request = PreparePlanningAssignment {
            owner_principal_id: principal_id,
            workspace_id: workspace_id.clone(),
            task_id: task_id.clone(),
            expected_task_version,
            runtime_id,
            runtime_incarnation_id,
            now: observed_at.clone(),
        };
        match prepare_local_task_planning(store, request, isolation_attestation.as_ref(), now_ms) {
            Ok(preflight) => {
                planning_preflight_checked = true;
                blockers.extend(preflight.view().dispatch_blockers.iter().copied());
            }
            Err(StoreError::Conflict { .. }) => {
                return Err(operator_error(
                    StatusCode::CONFLICT,
                    "STALE_TASK_VERSION",
                    "Task changed; reload before checking planning readiness",
                ));
            }
            Err(StoreError::NotFound | StoreError::Invalid(_)) => {
                blockers.push(PlanningDispatchBlocker::CurrentLeadOrEndpointUnavailable);
            }
            Err(_) => {
                return Err(operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task planning readiness is unavailable",
                ));
            }
        }
    }

    let dispatch_available = blockers.is_empty();
    let response = TaskPlanningReadinessResponse {
        task_id: task.task.task_id,
        task_version: task.task.version,
        task_spec_revision: task.current_spec_revision.revision,
        task_status: task.task.status,
        observed_at,
        dispatch_available,
        planning_started: false,
        agent_session_started: false,
        plan_created: false,
        blockers,
    };
    let mut response = Json(response).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn list_task_spec_revisions(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<storage_core::TaskSpecRevisionRecord>>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task specification history lookup is invalid",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let revisions = tokio::task::spawn_blocking(move || {
        state
            .store
            .list_task_spec_revisions(&workspace_id, &task_id)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task specification history is unavailable",
        )
    })?
    .map_err(|error| match error {
        storage_core::StoreError::NotFound => {
            operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
        }
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task specification history lookup is invalid",
        ),
        _ => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task specification history is unavailable",
        ),
    })?;
    Ok(Json(revisions))
}

/// Appends an owner-authored immutable revision only while a saved Task remains READY
/// and unplanned. The Task service and SQLite transaction repeat these admission checks.
async fn revise_task_spec(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ReviseTaskSpecBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task specification identity is invalid",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let request_id = idempotency_key(&headers)?;
    let expected_task_version = parse_if_match(&headers)?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task edit could not be initialized",
        )
    })?;
    let event = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task edit could not be initialized",
        )
    })?;
    let normalized_body = serde_json::to_value(&body).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task edit body is invalid",
        )
    })?;
    let request_payload = json!({
        "operation": "task.spec.revise.v1",
        "workspace_id": workspace_id,
        "task_id": task_id,
        "expected_task_version": expected_task_version,
        "body": normalized_body,
    });
    let command = ReviseTaskSpec {
        workspace_id: workspace_id.clone(),
        task_id: task_id.clone(),
        principal_id: state.principal_id.clone(),
        request_id,
        request_payload,
        expected_task_version,
        parent_revisions: body.parent_revisions,
        objective: body.objective,
        constraints: body.constraints,
        non_goals: body.non_goals,
        input_refs: body.input_refs,
        required_outputs: body.required_outputs,
        acceptance_criteria: body.acceptance_criteria,
        approvals_required: body.approvals_required,
        placement_preference: body.placement_preference,
        preferred_lead_agent_binding_id: body.preferred_lead_agent_binding_id,
        lead_failover_policy: body.lead_failover_policy,
        event,
    };
    let store = state.store.clone();
    let committed =
        tokio::task::spawn_blocking(move || TaskService::new(store).revise_saved_spec(command))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task edit did not complete",
                )
            })?
            .map_err(|error| match error {
                storage_core::StoreError::NotFound => operator_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Task or pinned input is unavailable",
                ),
                storage_core::StoreError::Conflict { .. } => operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Task changed or is no longer editable; reload before retrying",
                ),
                storage_core::StoreError::Invalid(_) => operator_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "INVALID_ARGUMENT",
                    "Task edit fields are invalid",
                ),
                _ => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task edit could not be saved",
                ),
            })?;
    let mut response = (StatusCode::CREATED, Json(committed.revision)).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

#[derive(Serialize)]
struct ProposedPlanStepView {
    title: String,
    objective: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    logical_key: Option<String>,
    dependencies: Vec<String>,
    required_capabilities: Vec<serde_json::Value>,
    acceptance_criteria: Vec<serde_json::Value>,
}

#[derive(Serialize)]
struct ProposedPlanResponse {
    items: Vec<ProposedPlanStepView>,
    task_spec_revision: Option<u64>,
    agent_session_id: Option<String>,
    proposal_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    proposal_state: Option<&'static str>,
}

/// Owner-facing projection of an authoritative SQLite v41 pending plan proposal.
/// Distinguishes present, absent, expired, store-unavailable (503), and read failure (500).
async fn get_task_proposed_plan(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Proposed plan lookup is invalid",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let unavailable = || {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Proposed plan storage is unavailable",
        )
    };
    let read_failed = || {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Proposed plan could not be read from local storage",
        )
    };
    // P0-06 / P1-02: inspect authoritative SQLite v41 staged proposal without
    // suppressing read/integrity errors or collapsing expiry into absence.
    let proposal_store = storage_sqlite::SqlitePendingPlanProposalStore::new(state.store.clone());
    let lookup = tokio::task::spawn_blocking({
        let workspace_id = workspace_id.clone();
        let task_id = task_id.clone();
        move || proposal_store.inspect_pending_plan_proposal(&workspace_id, &task_id, now_ms)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|error| match error {
        storage_core::StoreError::Integrity(_) | storage_core::StoreError::Invalid(_) => {
            read_failed()
        }
        _ => unavailable(),
    })?;
    let response = match lookup {
        storage_sqlite::PendingPlanProposalLookup::Present(proposal) => ProposedPlanResponse {
            items: proposal
                .steps
                .into_iter()
                .map(|step| ProposedPlanStepView {
                    title: step.title,
                    objective: step.objective,
                    logical_key: Some(step.logical_key),
                    dependencies: step.depends_on_logical_keys,
                    required_capabilities: step.required_capabilities,
                    acceptance_criteria: step.acceptance_criteria,
                })
                .collect(),
            task_spec_revision: Some(proposal.task_spec_revision),
            agent_session_id: Some(proposal.agent_session_id),
            proposal_digest: Some(proposal.proposal_digest),
            proposal_state: Some("PRESENT"),
        },
        storage_sqlite::PendingPlanProposalLookup::Absent => ProposedPlanResponse {
            items: Vec::new(),
            task_spec_revision: None,
            agent_session_id: None,
            proposal_digest: None,
            proposal_state: Some("ABSENT"),
        },
        storage_sqlite::PendingPlanProposalLookup::Expired => ProposedPlanResponse {
            items: Vec::new(),
            task_spec_revision: None,
            agent_session_id: None,
            proposal_digest: None,
            proposal_state: Some("EXPIRED"),
        },
    };
    let mut http = (StatusCode::OK, Json(response)).into_response();
    http.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(http)
}

async fn list_task_plan_revisions(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<storage_core::PlanRevisionRecord>>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Plan history lookup is invalid",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let rows = tokio::task::spawn_blocking(move || {
        state.store.list_plan_revisions(&workspace_id, &task_id)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Plan history is unavailable",
        )
    })?
    .map_err(|error| match error {
        storage_core::StoreError::NotFound => {
            operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
        }
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Plan history query is invalid",
        ),
        _ => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Plan history is unavailable",
        ),
    })?;
    Ok(Json(rows))
}

