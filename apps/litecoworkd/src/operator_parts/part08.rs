async fn update_workspace_policy(
    State(state): State<WorkspacePolicyApiState>,
    headers: HeaderMap,
    Path(workspace_id): Path<String>,
    Json(body): Json<UpdateWorkspacePolicyBody>,
) -> Result<Response, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let _workspace = ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let expected_version = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().trim_matches('"').parse::<u64>())
        .transpose()
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match must contain a Workspace version",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match is required",
            )
        })?;
    let request_id = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 200
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "A valid Idempotency-Key is required",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let policy = body.replication_policy;
    let roots = body.replication_scope_root_ids;
    let request_payload = json!({
        "operation": "workspace.policy.update.v1",
        "workspace_id": workspace_id,
        "expected_version": expected_version,
        "replication_policy": policy.as_str(),
        "replication_scope_root_ids": roots.clone(),
    });
    let service = WorkspaceService::new(state.store.clone());
    let committed = service
        .change_replication_policy_idempotent(
            ChangeReplicationPolicy {
                workspace_id: workspace_id.clone(),
                expected_version,
                policy,
                replication_scope_root_ids: roots,
                event: context,
            },
            state.principal_id.clone(),
            request_id.to_owned(),
            request_payload,
        )
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(message)
                if message == "an archived Workspace is read-only" =>
            {
                operator_error(
                    StatusCode::CONFLICT,
                    "WORKSPACE_ARCHIVED",
                    "Archived Workspaces are read-only",
                )
            }
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Workspace policy is invalid",
            ),
            storage_core::StoreError::Conflict {
                expected: None,
                actual: None,
            } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different Workspace policy request",
            ),
            storage_core::StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Workspace changed; refresh before saving",
            ),
            storage_core::StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace is unavailable",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace policy could not be saved",
            ),
        })?;
    let mut response = Json(committed.workspace).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

async fn set_workspace_default_agent_binding(
    State(state): State<WorkspacePolicyApiState>,
    headers: HeaderMap,
    Path(workspace_id): Path<String>,
    Json(body): Json<SetWorkspaceDefaultAgentBindingBody>,
) -> Result<Response, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    if let Some(binding_id) = body.agent_binding_id.as_deref()
        && (binding_id.trim().is_empty() || binding_id.len() > 200)
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "AgentBinding selection is invalid",
        ));
    }
    let request_payload = json!({
        "operation": "workspace.default_agent_binding.set.v1",
        "workspace_id": workspace_id,
        "expected_version": expected_version,
        "agent_binding_id": &body.agent_binding_id,
    });
    match state.store.get_workspace_commit_receipt(
        &state.principal_id,
        &request_id,
        &request_payload,
    ) {
        Ok(Some(committed)) => return Ok(committed_workspace_response(committed)),
        Ok(None) => {}
        Err(storage_core::StoreError::Conflict {
            expected: None,
            actual: None,
        }) => {
            return Err(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different default AgentBinding request",
            ));
        }
        Err(_) => {
            return Err(operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace default AgentBinding receipt could not be checked",
            ));
        }
    }
    if let Some(binding_id) = body.agent_binding_id.as_deref() {
        let binding = state
            .store
            .get_agent_binding(&state.principal_id, &workspace_id, binding_id)
            .map_err(|error| map_agent_store_error(error, "AgentBinding is unavailable"))?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "AgentBinding is unavailable",
                )
            })?;
        if !binding.enabled || !binding.lead_eligible {
            return Err(operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "AGENT_NOT_LEAD_ELIGIBLE",
                "Choose an enabled AgentBinding that is allowed to lead work",
            ));
        }
    }
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    // The SQLite trigger rechecks eligibility in the same transaction as a new
    // Workspace commit; this route preflight only preserves the typed error response.
    let committed = WorkspaceService::new(state.store.clone())
        .set_default_agent_binding_idempotent(SetWorkspaceDefaultAgentBinding {
            workspace_id: workspace_id.clone(),
            expected_version,
            agent_binding_id: body.agent_binding_id,
            principal_id: state.principal_id.clone(),
            request_id,
            request_payload,
            event: context,
        })
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(message) if message == "AGENT_NOT_LEAD_ELIGIBLE" => {
                operator_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "AGENT_NOT_LEAD_ELIGIBLE",
                    "Choose an enabled AgentBinding that is allowed to lead work",
                )
            }
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_ARGUMENT",
                "Workspace default AgentBinding could not be selected",
            ),
            storage_core::StoreError::Conflict {
                expected: None,
                actual: None,
            } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different default AgentBinding request",
            ),
            storage_core::StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Workspace changed; refresh before selecting a default",
            ),
            storage_core::StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace or AgentBinding is unavailable",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace default AgentBinding could not be saved",
            ),
        })?;
    Ok(committed_workspace_response(committed))
}

fn committed_workspace_response(committed: storage_core::CommittedWorkspace) -> Response {
    let mut response = Json(committed.workspace).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    response
}

async fn create_workspace_instruction_revision(
    State(state): State<WorkspaceInstructionApiState>,
    headers: HeaderMap,
    Path(workspace_id): Path<String>,
    Json(body): Json<CreateWorkspaceInstructionRevisionBody>,
) -> Result<Response, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let workspace = state
        .store
        .get_workspace(&workspace_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace is unavailable",
            )
        })?
        .filter(|workspace| workspace.owner_principal_id == state.principal_id)
        .ok_or_else(|| {
            operator_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Workspace access is unavailable",
            )
        })?;
    let expected_version = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().trim_matches('"').parse::<u64>())
        .transpose()
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match must contain a Workspace version",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match is required",
            )
        })?;
    let request_id = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 200
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "A valid Idempotency-Key is required",
            )
        })?;
    let ref_workspace = body
        .content_ref
        .get("workspace_id")
        .and_then(serde_json::Value::as_str);
    let resource_id = body
        .content_ref
        .get("resource_id")
        .and_then(serde_json::Value::as_str);
    let revision_id = body
        .content_ref
        .get("revision_id")
        .and_then(serde_json::Value::as_str);
    let ref_has_only_expected_fields = body.content_ref.as_object().is_some_and(|object| {
        object.len() == 3
            && object.contains_key("workspace_id")
            && object.contains_key("resource_id")
            && object.contains_key("revision_id")
    });
    if !ref_has_only_expected_fields
        || ref_workspace != Some(workspace_id.as_str())
        || resource_id.is_none_or(str::is_empty)
        || revision_id.is_none_or(str::is_empty)
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Instructions must reference a pinned Resource in this Workspace",
        ));
    }
    let request_payload = json!({
        "operation": "workspace.instructions.revision.create.v1",
        "workspace_id": workspace_id.clone(),
        "expected_version": expected_version,
        "parent_revisions": body.parent_revisions.clone(),
        "content_ref": body.content_ref.clone(),
        "content_digest": body.content_digest.clone(),
    });
    let prior = state
        .store
        .get_workspace_instruction_revision_receipt(
            &state.principal_id,
            request_id,
            &request_payload,
        )
        .map_err(|error| match error {
            storage_core::StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency-Key was reused with a different instruction request",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace instruction receipt could not be read",
            ),
        })?;
    if let Some(committed) = prior {
        return Ok(workspace_instruction_revision_response(committed));
    }
    if workspace.status != "ACTIVE" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces cannot change instructions",
        ));
    }
    let resource_id = resource_id.unwrap_or_default();
    let content = state
        .store
        .read_resource_content_bounded(&workspace_id, resource_id, revision_id, 64 * 1024)
        .map_err(|error| {
            match error {
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_READ_LIMIT_EXCEEDED" => operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Instructions must reference a Resource no larger than 64 KiB",
                ),
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_CONTENT_EXTERNAL" => operator_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "RESOURCE_CONTENT_EXTERNAL",
                    "Instructions must reference a Resource stored by the local managed content provider",
                ),
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_LOCATION_UNAVAILABLE" => operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "RESOURCE_LOCATION_UNAVAILABLE",
                    "Instruction Resource content is temporarily unavailable",
                ),
                storage_core::StoreError::Invalid(message) if message.starts_with("CONTEXT_DOCUMENT_") => operator_error(
                    StatusCode::CONFLICT,
                    "CONTEXT_DOCUMENT_NOT_ACTIVE",
                    "Instruction Resource content is unavailable because its ContextDocument is inactive",
                ),
                storage_core::StoreError::Blob(_) | storage_core::StoreError::Io(_) => operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "RESOURCE_LOCATION_UNAVAILABLE",
                    "Instruction Resource content is temporarily unavailable",
                ),
                storage_core::StoreError::Integrity(_) => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTEGRITY_FAILURE",
                    "Instruction Resource could not be verified",
                ),
                _ => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Instruction Resource could not be read",
                ),
            }
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Instruction Resource is unavailable",
            )
        })?;
    if Some(content.summary.resource_revision_id.as_str()) != revision_id
        || content.summary.content_digest != body.content_digest
        || content.content.len() > 64 * 1024
        || !content.summary.media_type.starts_with("text/")
        || std::str::from_utf8(&content.content).is_err()
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Instructions must be a pinned UTF-8 text Resource no larger than 64 KiB",
        ));
    }
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace instruction request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace instruction request could not be initialized",
        )
    })?;
    let service = WorkspaceService::new(state.store.clone());
    let committed = service
        .create_instruction_revision_idempotent(
            CreateWorkspaceInstructionRevision {
                workspace_id,
                expected_version,
                parent_revisions: body.parent_revisions,
                content_ref: body.content_ref,
                content_digest: body.content_digest,
                authored_by_principal_id: state.principal_id,
                event: context,
            },
            request_id.to_owned(),
            request_payload,
        )
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Workspace instruction revision is invalid",
            ),
            storage_core::StoreError::Conflict {
                expected: None,
                actual: None,
            } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency-Key was reused with a different instruction request",
            ),
            storage_core::StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Workspace changed; refresh before saving instructions",
            ),
            storage_core::StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace instruction Resource is unavailable",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace instructions could not be saved",
            ),
        })?;
    Ok(workspace_instruction_revision_response(committed))
}

fn workspace_instruction_revision_response(
    committed: storage_core::CommittedWorkspaceInstructionRevision,
) -> Response {
    let mut response = (StatusCode::CREATED, Json(committed.instruction_revision)).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    response
}

async fn list_workspace_instruction_revisions(
    State(state): State<WorkspaceInstructionApiState>,
    headers: HeaderMap,
    Path(workspace_id): Path<String>,
    Query(query): Query<InstructionHistoryQuery>,
) -> Result<Json<InstructionHistoryPage>, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let workspace = state.store.get_workspace(&workspace_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace is unavailable",
        )
    })?;
    if !workspace.is_some_and(|workspace| workspace.owner_principal_id == state.principal_id) {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Instruction history limit must be between 1 and 200",
        ));
    }
    let after_revision = match query.cursor {
        None => 0,
        Some(cursor) => {
            if cursor.len() > 1024 {
                return Err(operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Instruction history cursor is invalid",
                ));
            }
            let decoded = URL_SAFE_NO_PAD.decode(cursor.as_bytes()).map_err(|_| {
                operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Instruction history cursor is invalid",
                )
            })?;
            let cursor: InstructionHistoryCursor =
                serde_json::from_slice(&decoded).map_err(|_| {
                    operator_error(
                        StatusCode::BAD_REQUEST,
                        "INVALID_ARGUMENT",
                        "Instruction history cursor is invalid",
                    )
                })?;
            if cursor.workspace_id != workspace_id || cursor.after_revision == 0 {
                return Err(operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Instruction history cursor does not match this Workspace",
                ));
            }
            cursor.after_revision
        }
    };
    let mut revisions = state
        .store
        .list_workspace_instruction_revisions(&workspace_id, after_revision, limit + 1)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace instruction history is unavailable",
            )
        })?;
    let has_more = revisions.len() > limit;
    revisions.truncate(limit);
    let next_cursor = if has_more {
        let after_revision = revisions
            .last()
            .map(|revision| revision.revision)
            .ok_or_else(|| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Instruction history cursor could not be created",
                )
            })?;
        let encoded = serde_json::to_vec(&InstructionHistoryCursor {
            workspace_id,
            after_revision,
        })
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Instruction history cursor could not be created",
            )
        })?;
        Some(URL_SAFE_NO_PAD.encode(encoded))
    } else {
        None
    };
    Ok(Json(InstructionHistoryPage {
        items: revisions,
        next_cursor,
    }))
}

fn operator_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    operator_error_with_details(status, code, message, None)
}

fn operator_error_with_details(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    details: Option<Value>,
) -> Response {
    let correlation_id = new_id("cor").unwrap_or_else(|_| "cor_unavailable".to_owned());
    let retryable = status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        );
    let mut response = (
        status,
        Json(OperatorError {
            code,
            message,
            retryable,
            correlation_id: correlation_id.clone(),
            details,
        }),
    )
        .into_response();
    if let Ok(value) = header::HeaderValue::from_str(&correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    response
}

fn new_id(prefix: &str) -> Result<String, ()> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ())?;
    Ok(format!("{prefix}_{}", hex::encode(bytes)))
}

fn event_context(runtime_id: &str, correlation_id: &str) -> Result<EventContext, ()> {
    let now = time::OffsetDateTime::now_utc();
    let recorded_at = now
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| ())?;
    Ok(EventContext {
        event_id: new_id("ev")?,
        origin_runtime_id: runtime_id.to_owned(),
        // Existing event/schema fixtures encode this ordering hint as an RFC 3339
        // timestamp. The durable local HLC allocator is a separate lifecycle task.
        hlc_timestamp: recorded_at.clone(),
        correlation_id: correlation_id.to_owned(),
        causation_id: None,
        recorded_at,
    })
}

include!("../operator_tests.rs");
