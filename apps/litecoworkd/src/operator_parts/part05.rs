async fn list_task_steps(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<storage_core::StepRecord>>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Step lookup is invalid",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let rows =
        tokio::task::spawn_blocking(move || state.store.list_steps(&workspace_id, &task_id, None))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task Steps are unavailable",
                )
            })?
            .map_err(|error| match error {
                storage_core::StoreError::NotFound => {
                    operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
                }
                storage_core::StoreError::Invalid(_) => operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Step query is invalid",
                ),
                _ => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task Steps are unavailable",
                ),
            })?;
    Ok(Json(rows))
}

fn valid_task_query_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 200 && !value.chars().any(char::is_control)
}

fn decode_task_cursor(
    encoded: &str,
    workspace_id: &str,
    status: Option<&str>,
    conversation_id: Option<&str>,
) -> Result<TaskListCursor, Response> {
    let invalid = || {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task cursor is invalid or does not match these filters",
        )
    };
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded.as_bytes())
        .map_err(|_| invalid())?;
    let cursor: TaskListCursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.version != 1
        || cursor.workspace_id != workspace_id
        || cursor.status.as_deref() != status
        || cursor.conversation_id.as_deref() != conversation_id
        || !valid_task_query_id(&cursor.task_id)
        || cursor.created_at.len() > 64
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

fn ensure_workspace_owner(state: &ApiState, workspace_id: &str) -> Result<Workspace, Response> {
    ensure_workspace_owner_for(&state.store, &state.principal_id, workspace_id)
}

fn ensure_workspace_owner_for(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
) -> Result<Workspace, Response> {
    let workspace = store.get_workspace(workspace_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace is unavailable",
        )
    })?;
    workspace
        .filter(|workspace| workspace.owner_principal_id == principal_id)
        .ok_or_else(|| {
            operator_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Workspace access is unavailable",
            )
        })
}

/// Authorize a Workspace route that can schedule, execute or replicate work.
///
/// Requires the selected Workspace owner and an ACTIVE `RuntimeWorkspaceBinding`
/// for this installation's Runtime incarnation. `docs/SERVICES.md` requires
/// `RuntimeWorkspaceBindingService::require_active` before Workspace-scoped
/// execution, resource-root access, replication or Runtime-host assignment.
///
/// This is the default for Workspace routes. A module that reuses it inherits the
/// stricter check rather than silently omitting it, which is how eight hand-written
/// copies of this policy had already diverged.
fn authorized_workspace(state: &ApiState, headers: &HeaderMap) -> Result<Workspace, Response> {
    let workspace_id = selected_workspace(headers)?;
    let workspace = ensure_workspace_owner(state, &workspace_id)?;
    let binding = state
        .store
        .get_current_local_binding(LocalRuntimeWorkspaceBindingLookup {
            owner_principal_id: state.principal_id.clone(),
            workspace_id,
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        })
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Runtime Workspace binding is unavailable",
            )
        })?;
    if !binding.is_some_and(|binding| binding.status == "ACTIVE") {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Local Runtime Workspace access is unavailable",
        ));
    }
    Ok(workspace)
}

/// Authorize an owner-scoped Core data route that does not schedule Runtime work.
///
/// Artifact Library reads and writes are owner-scoped Core data, not
/// Workspace-scoped execution, so `docs/SERVICES.md` does not require an ACTIVE
/// `RuntimeWorkspaceBinding` for them. The exception is named separately so that
/// skipping the binding check is a recorded decision rather than a missing guard.
fn authorized_data_workspace(state: &ApiState, headers: &HeaderMap) -> Result<Workspace, Response> {
    let workspace_id = selected_workspace(headers)?;
    ensure_workspace_owner(state, &workspace_id)
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start = start.parse().ok()?;
    let end = end.parse().ok()?;
    let total = total.parse().ok()?;
    (end >= start && end < total).then_some((start, end, total))
}

fn upload_store_error(error: storage_core::StoreError) -> Response {
    match error {
        storage_core::StoreError::NotFound => operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Upload session is unavailable",
        ),
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "UPLOAD_OFFSET_CONFLICT",
            "Upload chunk conflicts with previously accepted content",
        ),
        storage_core::StoreError::LegacyUploadCommitNeedsReview {
            committed_resource_id: Some(_),
        } => operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_CONFLICT",
            "An older upload is already committed. Review its recorded Resource before retrying; LiteCowork did not create another Resource.",
        ),
        storage_core::StoreError::LegacyUploadCommitNeedsReview {
            committed_resource_id: None,
        } => operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_CONFLICT",
            "An older upload is already committed, but its Resource mapping is unavailable. Review the Workspace before retrying; LiteCowork did not create another Resource.",
        ),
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
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Upload state or content is invalid",
        ),
        storage_core::StoreError::Integrity(_) | storage_core::StoreError::Blob(_) => {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INTEGRITY_FAILURE",
                "Upload content failed integrity checks",
            )
        }
        _ => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource upload could not be completed",
        ),
    }
}

async fn list_resources(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<ResourceListQuery>,
) -> Result<Json<ResourceListResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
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
    let limit = query.limit.unwrap_or(100);
    if !(1..=100).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource page limit must be between 1 and 100",
        ));
    }
    let cursor = query
        .cursor
        .as_deref()
        .map(|encoded| decode_resource_cursor(encoded, &workspace_id))
        .transpose()?;
    let rows = state
        .store
        .list_resources_page(
            &workspace_id,
            cursor.as_ref().map(|value| value.created_at.as_str()),
            cursor.as_ref().map(|value| value.resource_id.as_str()),
            limit + 1,
        )
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource list is unavailable",
            )
        })?;
    let has_more = rows.len() > limit;
    let mut items = rows;
    if has_more {
        items.truncate(limit);
    }
    let next_cursor = if has_more {
        items.last().map(encode_resource_cursor).transpose()?
    } else {
        None
    };
    Ok(Json(ResourceListResponse { items, next_cursor }))
}

async fn list_workspace_roots(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<WorkspaceRootListQuery>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let status = query.status.as_deref();
    if status.is_some_and(|value| !matches!(value, "ACTIVE" | "PAUSED" | "REVOKED" | "UNAVAILABLE"))
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot status filter is invalid",
        ));
    }
    let limit = query.limit.unwrap_or(100);
    if !(1..=100).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot page limit must be between 1 and 100",
        ));
    }
    let cursor = query
        .cursor
        .as_deref()
        .map(|encoded| decode_workspace_root_cursor(encoded, &workspace_id, status))
        .transpose()?;
    let rows = WorkspaceRootService::new(state.store.clone())
        .list_roots(
            &workspace_id,
            &state.principal_id,
            status,
            cursor.as_ref().map(|value| value.created_at.as_str()),
            cursor
                .as_ref()
                .map(|value| value.workspace_root_id.as_str()),
            limit + 1,
        )
        .map_err(|error| match error {
            StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace is unavailable",
            ),
            StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "WorkspaceRoot query is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "WorkspaceRoot list is unavailable",
            ),
        })?;
    let has_more = rows.len() > limit;
    let mut items = rows;
    if has_more {
        items.truncate(limit);
    }
    let next_cursor = if has_more {
        items
            .last()
            .map(|item| encode_workspace_root_cursor(&item.root, status))
            .transpose()?
    } else {
        None
    };
    let mut response = Json(WorkspaceRootListResponse { items, next_cursor }).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn revoke_workspace_root(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(workspace_root_id): Path<String>,
) -> Result<Response, Response> {
    change_workspace_root_status(
        state,
        headers,
        workspace_root_id,
        WorkspaceRootStatusAction::Revoke,
    )
    .await
}

async fn pause_workspace_root(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(workspace_root_id): Path<String>,
) -> Result<Response, Response> {
    change_workspace_root_status(
        state,
        headers,
        workspace_root_id,
        WorkspaceRootStatusAction::Pause,
    )
    .await
}

async fn resume_workspace_root(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(workspace_root_id): Path<String>,
) -> Result<Response, Response> {
    change_workspace_root_status(
        state,
        headers,
        workspace_root_id,
        WorkspaceRootStatusAction::Resume,
    )
    .await
}

async fn change_workspace_root_status(
    state: ApiState,
    headers: HeaderMap,
    workspace_root_id: String,
    action: WorkspaceRootStatusAction,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if workspace_root_id.trim().is_empty() || workspace_root_id.len() > 160 {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot selection is invalid",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let workspace_id_for_errors = workspace_id.clone();
    let service = WorkspaceRootService::new(state.store.clone());
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "WorkspaceRoot request could not be initialized",
        )
    })?;
    let event = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "WorkspaceRoot request could not be initialized",
        )
    })?;
    if action == WorkspaceRootStatusAction::Resume {
        let committed = crate::runtime::resume_workspace_root_live(
            &state.store,
            &state.runtime_id,
            &state.local_incarnation_id,
            &state.runtime_identity,
            &workspace_id,
            &workspace_root_id,
            &state.principal_id,
            &request_id,
            expected_version,
            event,
        ).map_err(|error| match error {
            crate::runtime::WorkspaceRootResumeError::IdempotencyConflict => operator_error(StatusCode::CONFLICT, "CONFLICT", "This idempotency key was already used for a different folder action."),
            crate::runtime::WorkspaceRootResumeError::Stale => operator_error(StatusCode::CONFLICT, "STALE_WORKSPACE_VERSION", "Folder state changed; refresh before retrying"),
            crate::runtime::WorkspaceRootResumeError::Unavailable => operator_error(StatusCode::CONFLICT, "RESOURCE_IDENTITY_UNAVAILABLE", "The saved folder could not be verified. Check the original folder or remove and add it again."),
            crate::runtime::WorkspaceRootResumeError::NotFound => operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "WorkspaceRoot is unavailable"),
            crate::runtime::WorkspaceRootResumeError::Internal => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Folder identity could not be checked"),
        })?;
        let mut response = Json(WorkspaceRootStatusResponse {
            root: committed.root,
            location_availability: committed
                .location_availability
                .unwrap_or_else(|| "UNKNOWN".to_owned()),
        })
        .into_response();
        if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
            response
                .headers_mut()
                .insert(header::HeaderName::from_static("x-correlation-id"), value);
        }
        return Ok(response);
    }
    let committed = service
        .change_root_status(ChangeWorkspaceRootStatus {
            workspace_id,
            workspace_root_id,
            principal_id: state.principal_id,
            request_id,
            expected_version,
            action,
            runtime_id: None,
            runtime_incarnation_id: None,
            event,
        })
        .map_err(|error| match error {
            StoreError::IdempotencyConflict => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "This idempotency key was already used for a different folder action.",
            ),
            StoreError::Conflict {
                expected: Some(expected),
                actual: Some(actual),
            } if expected == actual => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Folder is no longer in a state that supports this action. Refresh the Workspace.",
            ),
            StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Folder state changed; refresh before retrying",
            ),
            StoreError::NotFound => {
                let archived = state
                    .store
                    .get_workspace(&workspace_id_for_errors)
                    .ok()
                    .flatten()
                    .is_some_and(|workspace| workspace.status == "ARCHIVED");
                if archived {
                    operator_error(
                        StatusCode::CONFLICT,
                        "WORKSPACE_ARCHIVED",
                        "Archived Workspaces are read-only",
                    )
                } else {
                    operator_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "WorkspaceRoot is unavailable",
                    )
                }
            }
            StoreError::Invalid(message) if message == "an archived Workspace is read-only" => {
                operator_error(
                    StatusCode::CONFLICT,
                    "WORKSPACE_ARCHIVED",
                    "Archived Workspaces are read-only",
                )
            }
            StoreError::Invalid(_) => operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_ARGUMENT",
                "WorkspaceRoot status change is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Folder status could not be changed",
            ),
        })?;
    let mut response = Json(WorkspaceRootStatusResponse {
        root: committed.root,
        location_availability: committed
            .location_availability
            .unwrap_or_else(|| "UNKNOWN".to_owned()),
    })
    .into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

async fn rebuild_resource_text_index(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
    Json(body): Json<RebuildResourceTextIndexBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let request_id = idempotency_key(&headers)?.to_owned();
    if resource_id.is_empty()
        || resource_id.len() > 160
        || !resource_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        || body.resource_revision_id.is_empty()
        || body.resource_revision_id.len() > 160
        || !body
            .resource_revision_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        || !storage_core::is_sha256_digest(&body.content_digest)
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource index rebuild identity is invalid",
        ));
    }
    let indexed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource index rebuild could not be initialized",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource index rebuild could not be initialized",
        )
    })?;
    let request = ResourceTextIndexRebuildRequest {
        principal_id: state.principal_id.clone(),
        request_id,
        workspace_id: workspace_id.clone(),
        resource_id,
        resource_revision_id: body.resource_revision_id,
        content_digest: body.content_digest,
        indexed_at,
        correlation_id,
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || store.reindex_resource_text(request))
        .await
        .map_err(|_| operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Resource index rebuild did not complete"))?
        .map_err(|error| match error {
            StoreError::NotFound => operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Resource is unavailable"),
            StoreError::Conflict { .. } => operator_error(StatusCode::CONFLICT, "CONFLICT", "The Resource head or index eligibility changed, or this request ID was reused with a different pin. Reload the Library before retrying."),
            StoreError::Invalid(message) if message == "CONTEXT_DOCUMENT_REVOKED" => operator_error(StatusCode::CONFLICT, "CONTEXT_DOCUMENT_NOT_ACTIVE", "This ContextDocument was revoked. Its retained content is unavailable until it is restored."),
            StoreError::Invalid(message) if message == "CONTEXT_DOCUMENT_DELETION_PENDING" => operator_error(StatusCode::CONFLICT, "CONTEXT_DOCUMENT_NOT_ACTIVE", "This ContextDocument is being deleted; its content is unavailable."),
            StoreError::Invalid(message) if message == "CONTEXT_DOCUMENT_DELETED" => operator_error(StatusCode::CONFLICT, "CONTEXT_DOCUMENT_NOT_ACTIVE", "This ContextDocument has been deleted; its content is unavailable."),
            StoreError::Invalid(message) if message == "an archived Workspace is read-only" => operator_error(StatusCode::CONFLICT, "WORKSPACE_ARCHIVED", "Archived Workspaces are read-only"),
            StoreError::Invalid(_) => operator_error(StatusCode::CONFLICT, "RESOURCE_UNAVAILABLE", "Resource index rebuild is unavailable for this Workspace or source."),
            StoreError::Blob(_) => operator_error(StatusCode::SERVICE_UNAVAILABLE, "RESOURCE_UNAVAILABLE", "The local encrypted Resource index is unavailable."),
            StoreError::Integrity(_) => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTEGRITY_FAILURE", "Resource index rebuild could not verify its source."),
            _ => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Resource index rebuild could not be completed."),
        })?;
    let response_correlation_id = result.correlation_id.clone();
    let mut response = Json(result).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&response_correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

async fn search_resources(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<ResourceSearchQuery>,
) -> Result<Json<ResourceSearchPageResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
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
    if query
        .q
        .as_ref()
        .is_some_and(|value| value.len() > 256 || value.contains('\0'))
        || query.mode.as_deref().is_some_and(|value| {
            !matches!(value, "METADATA" | "ON_DEMAND_CONTENT" | "INDEXED_CONTENT")
        })
        || query
            .kind
            .as_ref()
            .is_some_and(|value| value.len() > 64 || value.contains('\0'))
        || query.kind.as_deref().is_some_and(|value| {
            !matches!(
                value,
                "FILE" | "FOLDER" | "ARTIFACT" | "CONNECTOR_OBJECT" | "WEB_RESOURCE" | "OTHER"
            )
        })
        || query
            .freshness
            .as_deref()
            .is_some_and(|value| !matches!(value, "CURRENT" | "STALE" | "UNKNOWN" | "UNAVAILABLE"))
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource search filters are invalid",
        ));
    }
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource search limit must be between 1 and 200",
        ));
    }
    let mode = query.mode.as_deref().unwrap_or("METADATA");
    let content_scan = mode == "ON_DEMAND_CONTENT";
    let indexed_content = mode == "INDEXED_CONTENT";
    if (content_scan || indexed_content)
        && query
            .q
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        let message = if indexed_content {
            "Indexed content search requires a non-empty query"
        } else {
            "On-demand content search requires a non-empty query"
        };
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            message,
        ));
    }
    let cursor = query
        .cursor
        .as_deref()
        .map(|encoded| {
            if encoded.is_empty() || encoded.len() > 4096 {
                return Err(operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Resource search cursor is invalid",
                ));
            }
            let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
                operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Resource search cursor is invalid",
                )
            })?;
            let decoded: ResourceSearchCursor = serde_json::from_slice(&bytes).map_err(|_| {
                operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Resource search cursor is invalid",
                )
            })?;
            if decoded.workspace_id != workspace_id
                || decoded.query != query.q
                || decoded.mode != mode
                || decoded.kind != query.kind
                || decoded.freshness != query.freshness
                || decoded.created_at.is_empty()
                || decoded.created_at.len() > 64
                || decoded.resource_id.is_empty()
                || decoded.resource_id.len() > 160
            {
                return Err(operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Resource search cursor does not match these filters",
                ));
            }
            Ok(decoded)
        })
        .transpose()?;
    if indexed_content {
        let search_page = state
            .store
            .search_indexed_resource_text(
                &workspace_id,
                query.q.as_deref().unwrap_or_default(),
                query.kind.as_deref(),
                query.freshness.as_deref(),
                cursor.as_ref().map(|value| value.created_at.as_str()),
                cursor.as_ref().map(|value| value.resource_id.as_str()),
                limit + 1,
            )
            .map_err(|error| match error {
                storage_core::StoreError::Invalid(_) => operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Indexed Resource search query is invalid",
                ),
                storage_core::StoreError::Blob(_) => operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "RESOURCE_UNAVAILABLE",
                    "The local encrypted Resource index is unavailable",
                ),
                _ => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTEGRITY_FAILURE",
                    "Indexed Resource search could not verify its source",
                ),
            })?;
        let has_more = search_page.items.len() > limit;
        let rows = search_page
            .items
            .into_iter()
            .take(limit)
            .collect::<Vec<_>>();
        let next_cursor = if has_more {
            rows.last()
                .map(|row| {
                    encode_resource_search_cursor(
                        &workspace_id,
                        query.q.as_deref(),
                        mode,
                        query.kind.as_deref(),
                        query.freshness.as_deref(),
                        &row.result.summary,
                    )
                })
                .transpose()?
        } else if let Some(position) = search_page.continuation {
            Some(encode_resource_search_cursor_position(
                &workspace_id,
                query.q.as_deref(),
                mode,
                query.kind.as_deref(),
                query.freshness.as_deref(),
                &position.created_at,
                &position.resource_id,
            )?)
        } else {
            None
        };
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            if !valid_indexed_source_match_bundle(&row) {
                return Err(operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTEGRITY_FAILURE",
                    "Indexed Resource search could not verify its source",
                ));
            }
            let source_matches = row
                .matched_spans
                .into_iter()
                .map(resource_text_match_response)
                .collect();
            items.push(search_result_response(
                &row.result,
                Some(row.snippet),
                row.result.match_reasons.clone(),
                source_matches,
            ));
        }
        return Ok(Json(ResourceSearchPageResponse {
            items,
            next_cursor,
            mode: mode.to_owned(),
            content_scan: None,
        }));
    }
    let candidate_limit = if content_scan {
        limit.min(MAX_CONTENT_SCAN_CANDIDATES)
    } else {
        limit
    };
    let rows = state
        .store
        .search_resources_page(
            &workspace_id,
            if content_scan {
                None
            } else {
                query.q.as_deref()
            },
            query.kind.as_deref(),
            query.freshness.as_deref(),
            cursor.as_ref().map(|value| value.created_at.as_str()),
            cursor.as_ref().map(|value| value.resource_id.as_str()),
            candidate_limit + 1,
        )
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Resource search query is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource search is unavailable",
            ),
        })?;
    let has_candidate_page = rows.len() > candidate_limit;
    let rows = rows.into_iter().take(candidate_limit).collect::<Vec<_>>();
    let mut items = Vec::new();
    let mut scan_info = ResourceContentScanInfo {
        candidates_scanned: 0,
        text_resources_checked: 0,
        skipped_unsupported_type: 0,
        skipped_over_file_limit: 0,
        skipped_revision_changed: 0,
        byte_budget_exhausted: false,
        candidate_budget_exhausted: content_scan
            && candidate_limit == MAX_CONTENT_SCAN_CANDIDATES
            && has_candidate_page,
        max_candidates: MAX_CONTENT_SCAN_CANDIDATES,
        max_file_bytes: MAX_CONTENT_SCAN_FILE_BYTES,
        max_total_bytes: MAX_CONTENT_SCAN_TOTAL_BYTES,
    };
    let mut bytes_scanned = 0_u64;
    let mut last_scanned = None;
    let mut stopped_for_byte_budget = false;

    for row in &rows {
        if !content_scan {
            items.push(search_result_response(
                row,
                None,
                row.match_reasons.clone(),
                Vec::new(),
            ));
            last_scanned = Some(row);
            continue;
        }

        let metadata_reasons = metadata_match_reasons(row, query.q.as_deref());
        let mut snippet = None;

        if !is_allowlisted_plain_text(&row.summary.display_name, &row.summary.media_type) {
            scan_info.candidates_scanned += 1;
            scan_info.skipped_unsupported_type += 1;
        } else if row.summary.size_bytes > MAX_CONTENT_SCAN_FILE_BYTES {
            scan_info.candidates_scanned += 1;
            scan_info.skipped_over_file_limit += 1;
        } else if bytes_scanned.saturating_add(row.summary.size_bytes)
            > MAX_CONTENT_SCAN_TOTAL_BYTES
        {
            scan_info.byte_budget_exhausted = true;
            stopped_for_byte_budget = true;
            break;
        } else {
            scan_info.candidates_scanned += 1;
            let content = state.store.read_resource_content_bounded(
                &workspace_id,
                &row.summary.resource_id,
                Some(&row.summary.resource_revision_id),
                MAX_CONTENT_SCAN_FILE_BYTES,
            ).map_err(|error| match error {
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_CONTENT_EXTERNAL" => operator_error(StatusCode::UNPROCESSABLE_ENTITY, "RESOURCE_CONTENT_EXTERNAL", "This Resource revision is not stored by the local managed content provider."),
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_LOCATION_UNAVAILABLE" => operator_error(StatusCode::SERVICE_UNAVAILABLE, "RESOURCE_LOCATION_UNAVAILABLE", "Resource content is temporarily unavailable. Refresh its status and retry."),
                storage_core::StoreError::Invalid(message) if message.starts_with("CONTEXT_DOCUMENT_") => operator_error(StatusCode::CONFLICT, "CONTEXT_DOCUMENT_NOT_ACTIVE", "This ContextDocument is not active; its content cannot be searched."),
                storage_core::StoreError::Blob(_) | storage_core::StoreError::Io(_) | storage_core::StoreError::NotFound => operator_error(StatusCode::SERVICE_UNAVAILABLE, "RESOURCE_LOCATION_UNAVAILABLE", "Resource content is temporarily unavailable. Refresh its status and retry."),
                storage_core::StoreError::Integrity(_) => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTEGRITY_FAILURE", "Resource content search could not verify a candidate"),
                _ => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Resource content search is unavailable"),
            })?;
            if let Some(content) = content {
                if content.summary.resource_revision_id != row.summary.resource_revision_id
                    || content.summary.content_digest != row.summary.content_digest
                {
                    scan_info.skipped_revision_changed += 1;
                } else {
                    bytes_scanned = bytes_scanned.saturating_add(content.content.len() as u64);
                    scan_info.text_resources_checked += 1;
                    if let (Some(text), Some(needle)) = (
                        std::str::from_utf8(&content.content).ok(),
                        query.q.as_deref(),
                    ) {
                        snippet =
                            content_match_snippet(text, needle, MAX_CONTENT_SCAN_SNIPPET_CHARS);
                    }
                }
            }
        }

        let mut reasons = metadata_reasons;
        if snippet.is_some() {
            reasons.push("CONTENT_ON_DEMAND".to_owned());
        }
        if !reasons.is_empty() {
            items.push(search_result_response(row, snippet, reasons, Vec::new()));
        }
        last_scanned = Some(row);
    }

    let page_was_truncated = content_scan && (has_candidate_page || stopped_for_byte_budget);
    let next_cursor = if page_was_truncated {
        last_scanned
            .map(|row| {
                encode_resource_search_cursor(
                    &workspace_id,
                    query.q.as_deref(),
                    mode,
                    query.kind.as_deref(),
                    query.freshness.as_deref(),
                    &row.summary,
                )
            })
            .transpose()?
    } else if !content_scan && has_candidate_page {
        rows.last()
            .map(|row| {
                encode_resource_search_cursor(
                    &workspace_id,
                    query.q.as_deref(),
                    mode,
                    query.kind.as_deref(),
                    query.freshness.as_deref(),
                    &row.summary,
                )
            })
            .transpose()?
    } else {
        None
    };
    Ok(Json(ResourceSearchPageResponse {
        items,
        next_cursor,
        mode: mode.to_owned(),
        content_scan: content_scan.then_some(scan_info),
    }))
}

const MAX_CONTENT_SCAN_CANDIDATES: usize = 20;
const MAX_CONTENT_SCAN_FILE_BYTES: u64 = 1_048_576;
const MAX_CONTENT_SCAN_TOTAL_BYTES: u64 = 8_388_608;
const MAX_CONTENT_SCAN_SNIPPET_CHARS: usize = 320;

fn is_allowlisted_plain_text(display_name: &str, media_type: &str) -> bool {
    let name = display_name.to_ascii_lowercase();
    let media_type = media_type
        .split(';')
        .next()
        .unwrap_or(media_type)
        .trim()
        .to_ascii_lowercase();
    // A misleading text extension must not make a known archive/rich/binary format
    // searchable as text. The extension allowlist below is useful for local files whose
    // upload media type is generic, but it never overrides a known non-text type.
    if name.ends_with(".zip")
        || media_type == "application/zip"
        || media_type == "application/x-zip-compressed"
        || media_type == "application/pdf"
        || media_type.contains("officedocument")
        || media_type == "application/msword"
        || media_type == "application/vnd.ms-excel"
        || media_type == "application/vnd.ms-powerpoint"
        || media_type.starts_with("image/")
        || media_type.starts_with("audio/")
        || media_type.starts_with("video/")
    {
        return false;
    }
    let allowed_extension = [
        ".txt",
        ".md",
        ".markdown",
        ".csv",
        ".json",
        ".jsonl",
        ".ndjson",
        ".rs",
        ".py",
        ".toml",
        ".yaml",
        ".yml",
        ".js",
        ".jsx",
        ".ts",
        ".tsx",
        ".css",
    ]
    .iter()
    .any(|extension| name.ends_with(extension));
    let allowed_media_type = matches!(
        media_type.as_str(),
        "text/plain"
            | "text/markdown"
            | "text/csv"
            | "application/json"
            | "application/x-ndjson"
            | "application/jsonl"
    ) || (media_type.starts_with("text/")
        && matches!(
            media_type.as_str(),
            "text/x-rust"
                | "text/x-python"
                | "text/javascript"
                | "text/typescript"
                | "text/x-toml"
                | "text/yaml"
        ));
    allowed_extension || allowed_media_type
}

fn metadata_match_reasons(row: &ResourceSearchRecord, query: Option<&str>) -> Vec<String> {
    let Some(query) = query else {
        return Vec::new();
    };
    let needle = query.to_ascii_lowercase();
    let mut reasons = Vec::new();
    if row
        .summary
        .display_name
        .to_ascii_lowercase()
        .contains(&needle)
    {
        reasons.push("NAME".to_owned());
    }
    if row
        .summary
        .media_type
        .to_ascii_lowercase()
        .contains(&needle)
    {
        reasons.push("MEDIA_TYPE".to_owned());
    }
    reasons
}

fn content_match_snippet(text: &str, query: &str, maximum_chars: usize) -> Option<String> {
    if query.is_empty()
        || text.contains('\0')
        || text
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return None;
    }
    let lowered = text.to_ascii_lowercase();
    let needle = query.to_ascii_lowercase();
    let match_start = lowered.find(&needle)?;
    let match_end = match_start.checked_add(needle.len())?;
    let mut start = match_start.saturating_sub(maximum_chars / 2);
    while !text.is_char_boundary(start) {
        start = start.saturating_sub(1);
    }
    let mut end = (match_end + maximum_chars / 2).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    let excerpt = &text[start..end];
    let ellipsis_count = usize::from(start > 0) + usize::from(end < text.len());
    let mut snippet = excerpt
        .chars()
        .take(maximum_chars.saturating_sub(ellipsis_count))
        .map(|character| {
            if matches!(character, '\n' | '\r' | '\t') {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < text.len() {
        snippet.push('…');
    }
    Some(snippet)
}

fn search_result_response(
    row: &ResourceSearchRecord,
    snippet: Option<String>,
    match_reasons: Vec<String>,
    source_matches: Vec<ResourceTextMatchSpanResponse>,
) -> ResourceSearchResultResponse {
    let location = ResourceSearchLocationResponse {
        location_id: row.location_id.clone(),
        resource_id: row.summary.resource_id.clone(),
        runtime_id: None,
        environment_id: None,
        connection_id: None,
        availability: row.availability.clone(),
        writable: row.writable,
        observed_revision_id: row.observed_revision_id.clone(),
        observed_digest: row.observed_digest.clone(),
        observed_at: row.observed_at.clone(),
        last_checked_at: row.last_checked_at.clone(),
        freshness: row.freshness.clone(),
    };
    ResourceSearchResultResponse {
        resource_ref: ResourceSearchRefResponse {
            workspace_id: row.summary.workspace_id.clone(),
            resource_id: row.summary.resource_id.clone(),
            revision_id: row.summary.resource_revision_id.clone(),
        },
        source_content_digest: row.summary.content_digest.clone(),
        source_matches,
        display_name: row.summary.display_name.clone(),
        locations: vec![location],
        freshness: row.freshness.clone(),
        match_reasons,
        snippet,
    }
}

fn resource_text_match_response(span: ResourceTextMatchSpan) -> ResourceTextMatchSpanResponse {
    ResourceTextMatchSpanResponse {
        term: span.term,
        start_utf8_byte: span.start_utf8_byte,
        end_utf8_byte_exclusive: span.end_utf8_byte_exclusive,
    }
}

fn valid_indexed_source_match_bundle(row: &storage_core::ResourceTextSearchRecord) -> bool {
    row.resource_revision_id == row.result.summary.resource_revision_id
        && row.source_content_digest == row.result.summary.content_digest
        && storage_core::is_sha256_digest(&row.source_content_digest)
        && row.matched_term_count > 0
        && row.matched_term_count as usize == row.matched_spans.len()
        && row.matched_spans.len() <= 32
        && row.matched_spans.iter().all(|span| {
            !span.term.is_empty()
                && span.term.chars().count() <= 128
                && span.start_utf8_byte < span.end_utf8_byte_exclusive
                && span.end_utf8_byte_exclusive <= row.result.summary.size_bytes
        })
        && row
            .matched_spans
            .iter()
            .map(|span| span.term.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len()
            == row.matched_spans.len()
}

fn encode_resource_search_cursor(
    workspace_id: &str,
    query: Option<&str>,
    mode: &str,
    kind: Option<&str>,
    freshness: Option<&str>,
    summary: &ResourceSummary,
) -> Result<String, Response> {
    encode_resource_search_cursor_position(
        workspace_id,
        query,
        mode,
        kind,
        freshness,
        &summary.created_at,
        &summary.resource_id,
    )
}

