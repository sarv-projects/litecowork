fn encode_resource_search_cursor_position(
    workspace_id: &str,
    query: Option<&str>,
    mode: &str,
    kind: Option<&str>,
    freshness: Option<&str>,
    created_at: &str,
    resource_id: &str,
) -> Result<String, Response> {
    let cursor = ResourceSearchCursor {
        workspace_id: workspace_id.to_owned(),
        query: query.map(str::to_owned),
        mode: mode.to_owned(),
        kind: kind.map(str::to_owned),
        freshness: freshness.map(str::to_owned),
        created_at: created_at.to_owned(),
        resource_id: resource_id.to_owned(),
    };
    serde_json::to_vec(&cursor)
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource search cursor could not be created",
            )
        })
}

fn encode_resource_cursor(summary: &ResourceSummary) -> Result<String, Response> {
    let cursor = ResourceListCursor {
        workspace_id: summary.workspace_id.clone(),
        created_at: summary.created_at.clone(),
        resource_id: summary.resource_id.clone(),
    };
    serde_json::to_vec(&cursor)
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource cursor could not be created",
            )
        })
}

fn encode_workspace_root_cursor(
    root: &WorkspaceRootRecord,
    status: Option<&str>,
) -> Result<String, Response> {
    let cursor = WorkspaceRootListCursor {
        workspace_id: root.workspace_id.clone(),
        status: status.map(str::to_owned),
        created_at: root.created_at.clone(),
        workspace_root_id: root.workspace_root_id.clone(),
    };
    serde_json::to_vec(&cursor)
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "WorkspaceRoot cursor could not be created",
            )
        })
}

fn decode_workspace_root_cursor(
    encoded: &str,
    workspace_id: &str,
    status: Option<&str>,
) -> Result<WorkspaceRootListCursor, Response> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot cursor is invalid",
        ));
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded.as_bytes()).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot cursor is invalid",
        )
    })?;
    let cursor: WorkspaceRootListCursor = serde_json::from_slice(&bytes).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot cursor is invalid",
        )
    })?;
    if cursor.workspace_id != workspace_id
        || cursor.status.as_deref() != status
        || cursor.created_at.is_empty()
        || cursor.created_at.len() > 64
        || cursor.workspace_root_id.is_empty()
        || cursor.workspace_root_id.len() > 160
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot cursor is invalid",
        ));
    }
    Ok(cursor)
}

fn decode_resource_cursor(
    encoded: &str,
    workspace_id: &str,
) -> Result<ResourceListCursor, Response> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource cursor is invalid",
        ));
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource cursor is invalid",
        )
    })?;
    let cursor: ResourceListCursor = serde_json::from_slice(&bytes).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource cursor is invalid",
        )
    })?;
    if cursor.workspace_id != workspace_id
        || cursor.created_at.is_empty()
        || cursor.created_at.len() > 64
        || cursor.resource_id.is_empty()
        || cursor.resource_id.len() > 160
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource cursor does not belong to this Workspace",
        ));
    }
    Ok(cursor)
}

async fn read_resource_content(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
    Query(query): Query<ResourceContentQuery>,
) -> Result<Response, Response> {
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
    if query.revision_id.as_ref().is_some_and(|revision_id| {
        revision_id.is_empty() || revision_id.len() > 160 || revision_id.contains('\0')
    }) || query
        .max_bytes
        .is_some_and(|maximum| maximum == 0 || maximum > MAX_OPERATOR_RESPONSE_BYTES as u64)
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource revision selection is invalid",
        ));
    }
    let content = state
        .store
        .read_resource_content_bounded(
            &workspace_id,
            &resource_id,
            query.revision_id.as_deref(),
            query.max_bytes.unwrap_or(MAX_OPERATOR_RESPONSE_BYTES as u64),
        )
        .map_err(|error| {
            match error {
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_READ_LIMIT_EXCEEDED" => {
                    operator_error(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "INVALID_ARGUMENT",
                        "Resource exceeds the local Operator read limit",
                    )
                }
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_CONTENT_EXTERNAL" => {
                    operator_error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "RESOURCE_CONTENT_EXTERNAL",
                        "This Resource revision is not stored by the local managed content provider.",
                    )
                }
                storage_core::StoreError::Invalid(message) if message == "RESOURCE_LOCATION_UNAVAILABLE" => {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "RESOURCE_LOCATION_UNAVAILABLE",
                        "Resource content is temporarily unavailable. Refresh its status and retry.",
                    )
                }
                storage_core::StoreError::Invalid(message) if message == "CONTEXT_DOCUMENT_REVOKED" => {
                    operator_error(
                        StatusCode::CONFLICT,
                        "CONTEXT_DOCUMENT_NOT_ACTIVE",
                        "This ContextDocument was revoked. Its retained content is unavailable until it is restored.",
                    )
                }
                storage_core::StoreError::Invalid(message) if message == "CONTEXT_DOCUMENT_DELETION_PENDING" => {
                    operator_error(
                        StatusCode::CONFLICT,
                        "CONTEXT_DOCUMENT_NOT_ACTIVE",
                        "This ContextDocument is being deleted; its content is unavailable.",
                    )
                }
                storage_core::StoreError::Invalid(message) if message == "CONTEXT_DOCUMENT_DELETED" => {
                    operator_error(
                        StatusCode::CONFLICT,
                        "CONTEXT_DOCUMENT_NOT_ACTIVE",
                        "This ContextDocument has been deleted; its content is unavailable.",
                    )
                }
                storage_core::StoreError::NotFound
                | storage_core::StoreError::Blob(_)
                | storage_core::StoreError::Io(_) => operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "RESOURCE_LOCATION_UNAVAILABLE",
                    "Resource content is temporarily unavailable. Refresh its status and retry.",
                ),
                storage_core::StoreError::Integrity(_) => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTEGRITY_FAILURE",
                    "Resource content could not be verified",
                ),
                _ => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Resource content could not be read",
                ),
            }
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Resource content is unavailable",
            )
        })?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, content.content.len().to_string())
        .header("x-content-type-options", "nosniff")
        .header("x-resource-media-type", content.summary.media_type)
        .header(
            "x-resource-revision-id",
            content.summary.resource_revision_id,
        )
        .header("cache-control", "no-store")
        .body(Body::from(content.content))
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource response could not be prepared",
            )
        })
}

fn selected_workspace(headers: &HeaderMap) -> Result<String, Response> {
    headers
        .get("x-workspace-id")
        .and_then(|value| value.to_str().ok())
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "X-Workspace-ID is required",
            )
        })
}

fn sha256_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn idempotent_id(prefix: &str, principal_id: &str, request_id: &str, label: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"litecowork.idempotent-entity-id.v1");
    for value in [
        principal_id.as_bytes(),
        request_id.as_bytes(),
        label.as_bytes(),
    ] {
        hasher.update((value.len() as u64).to_be_bytes());
        hasher.update(value);
    }
    format!("{prefix}_{}", hex::encode(hasher.finalize()))
}

impl Drop for OperatorServer {
    fn drop(&mut self) {
        let _ = self.shutdown_server();
    }
}

async fn authenticate(request: Request<Body>, next: Next) -> Response {
    if request
        .extensions()
        .get::<AuthenticatedLocalPeer>()
        .is_some()
    {
        return next.run(request).await;
    }
    operator_error(
        StatusCode::UNAUTHORIZED,
        "UNAUTHORIZED",
        "Operator authentication failed",
    )
}

/// Native-only local IPC operation. The path arrives only from a Tauri command after a
/// native folder picker; this route is not part of the public Operator/OpenAPI surface.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn create_workspace_root_from_native_selection(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<WorkspaceRootCreatedResponse>, Response> {
    const MAX_SELECTION_BODY_BYTES: usize = 64 * 1024;
    if body.len() > MAX_SELECTION_BODY_BYTES {
        return Err(operator_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Folder selection request exceeds its size limit",
        ));
    }
    let request: NativeWorkspaceRootSelectionRequest =
        serde_json::from_slice(&body).map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Folder selection request is invalid",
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
    if request.workspace_id.trim().is_empty()
        || !matches!(
            request.watch_policy.as_str(),
            "METADATA" | "CONTENT_DIGESTS" | "SELECTED_TEXT_EXTRACTION"
        )
        || !matches!(
            request.replication_policy.as_str(),
            "NONE" | "ACTIVE_TASKS" | "SELECTED_WORKSPACE_POLICY"
        )
        || request.selected_path_base64.is_empty()
        || request.selected_path_base64.len() > 44 * 1024
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Folder selection settings are invalid",
        ));
    }
    let workspace = state
        .store
        .get_workspace(&request.workspace_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace is unavailable",
            )
        })?;
    if !workspace.is_some_and(|workspace| {
        workspace.owner_principal_id == state.principal_id && workspace.status == "ACTIVE"
    }) {
        return Err(operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Workspace is unavailable",
        ));
    };
    use std::os::unix::ffi::OsStringExt;
    let raw_path = URL_SAFE_NO_PAD
        .decode(request.selected_path_base64.as_bytes())
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Selected folder is invalid",
            )
        })?;
    if raw_path.is_empty() || raw_path.len() > 32 * 1024 || raw_path.contains(&0) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected folder is invalid",
        ));
    }
    let selected_path = PathBuf::from(OsString::from_vec(raw_path));

    let opened = open_selected_directory(&selected_path).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected folder could not be opened safely",
        )
    })?;
    opened.revalidate().map_err(|_| {
        operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_IDENTITY_CHANGED",
            "Selected folder changed before it could be added",
        )
    })?;
    let identity = opened.identity();
    let (identity_digest, file_identity) = identity.keyed_projection(&state.runtime_identity);
    let correlation_id = idempotent_id("cor", &state.principal_id, request_id, "correlation");
    let mut context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Folder request could not be initialized",
        )
    })?;
    context.event_id = idempotent_id("ev", &state.principal_id, request_id, "event");

    let resource_id = idempotent_id("res", &state.principal_id, request_id, "resource");
    let location_id = idempotent_id("loc", &state.principal_id, request_id, "location");
    let locator_ref_id = idempotent_id("lr", &state.principal_id, request_id, "locator");
    let workspace_root_id =
        idempotent_id("wroot", &state.principal_id, request_id, "workspace-root");
    let expected_workspace_version = request.expected_workspace_version;
    let file_identity_binding = identity.binding_record(
        location_id.clone(),
        state.runtime_id.clone(),
        state.local_incarnation_id.clone(),
        context.recorded_at.clone(),
    );
    let committed = WorkspaceRootService::new(state.store.clone())
        .add_root(AddWorkspaceRoot {
            workspace_id: request.workspace_id,
            expected_workspace_version: request.expected_workspace_version,
            principal_id: state.principal_id,
            request_id: request_id.to_owned(),
            resource_id,
            identity_digest,
            file_identity,
            location_id,
            locator_ref_id,
            workspace_root_id,
            runtime_id: state.runtime_id,
            runtime_incarnation_id: state.local_incarnation_id,
            private_locator: opened.private_locator().to_owned(),
            file_identity_binding,
            display_name: opened.display_name().to_owned(),
            watch_policy: request.watch_policy,
            replication_policy: request.replication_policy,
            event: context,
        })
        .map_err(|error| match error {
            StoreError::Conflict {
                expected: Some(expected),
                actual: Some(_),
            } if expected == expected_workspace_version => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Workspace changed; refresh it before adding a folder",
            ),
            StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Folder root conflicts with current Workspace state",
            ),
            StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace is unavailable",
            ),
            StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Folder root request is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Folder root could not be saved",
            ),
        })?;
    Ok(Json(WorkspaceRootCreatedResponse {
        workspace_id: committed.root.workspace_id,
        workspace_root_id: committed.root.workspace_root_id,
        resource_id: committed.resource.resource_id,
        display_name: committed.root.display_name,
        watch_policy: committed.root.watch_policy,
        replication_policy: committed.root.replication_policy,
        status: committed.root.status,
        location_availability: committed.location.availability,
        version: committed.root.version,
    }))
}

/// Windows local IPC counterpart to the Unix folder-picker commit. The desktop
/// client base64url-encodes the selected path as UTF-8 (not UTF-16LE); the
/// private locator persisted by `open_selected_directory` remains the
/// `windows-path-u16le-b64:` form used for restart revalidation.
#[cfg(target_os = "windows")]
async fn create_workspace_root_from_native_selection(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<WorkspaceRootCreatedResponse>, Response> {
    const MAX_SELECTION_BODY_BYTES: usize = 64 * 1024;
    if body.len() > MAX_SELECTION_BODY_BYTES {
        return Err(operator_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Folder selection request exceeds its size limit",
        ));
    }
    let request: NativeWorkspaceRootSelectionRequest =
        serde_json::from_slice(&body).map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Folder selection request is invalid",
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
    if request.workspace_id.trim().is_empty()
        || !matches!(
            request.watch_policy.as_str(),
            "METADATA" | "CONTENT_DIGESTS" | "SELECTED_TEXT_EXTRACTION"
        )
        || !matches!(
            request.replication_policy.as_str(),
            "NONE" | "ACTIVE_TASKS" | "SELECTED_WORKSPACE_POLICY"
        )
        || request.selected_path_base64.is_empty()
        || request.selected_path_base64.len() > 44 * 1024
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Folder selection settings are invalid",
        ));
    }
    let workspace = state
        .store
        .get_workspace(&request.workspace_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace is unavailable",
            )
        })?;
    if !workspace.is_some_and(|workspace| {
        workspace.owner_principal_id == state.principal_id && workspace.status == "ACTIVE"
    }) {
        return Err(operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Workspace is unavailable",
        ));
    };
    let raw_path = URL_SAFE_NO_PAD
        .decode(request.selected_path_base64.as_bytes())
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Selected folder is invalid",
            )
        })?;
    if raw_path.is_empty() || raw_path.len() > 32 * 1024 || raw_path.contains(&0) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected folder is invalid",
        ));
    }
    let path_text = std::str::from_utf8(&raw_path).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected folder is invalid",
        )
    })?;
    let selected_path = PathBuf::from(path_text);
    if !selected_path.is_absolute() {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected folder is invalid",
        ));
    }

    let opened = open_selected_directory(&selected_path).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected folder could not be opened safely",
        )
    })?;
    opened.revalidate().map_err(|_| {
        operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_IDENTITY_CHANGED",
            "Selected folder changed before it could be added",
        )
    })?;
    let identity = opened.identity();
    let (identity_digest, file_identity) = identity.keyed_projection(&state.runtime_identity);
    let correlation_id = idempotent_id("cor", &state.principal_id, request_id, "correlation");
    let mut context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Folder request could not be initialized",
        )
    })?;
    context.event_id = idempotent_id("ev", &state.principal_id, request_id, "event");

    let resource_id = idempotent_id("res", &state.principal_id, request_id, "resource");
    let location_id = idempotent_id("loc", &state.principal_id, request_id, "location");
    let locator_ref_id = idempotent_id("lr", &state.principal_id, request_id, "locator");
    let workspace_root_id =
        idempotent_id("wroot", &state.principal_id, request_id, "workspace-root");
    let expected_workspace_version = request.expected_workspace_version;
    let file_identity_binding = identity.binding_record(
        location_id.clone(),
        state.runtime_id.clone(),
        state.local_incarnation_id.clone(),
        context.recorded_at.clone(),
    );
    let committed = WorkspaceRootService::new(state.store.clone())
        .add_root(AddWorkspaceRoot {
            workspace_id: request.workspace_id,
            expected_workspace_version: request.expected_workspace_version,
            principal_id: state.principal_id,
            request_id: request_id.to_owned(),
            resource_id,
            identity_digest,
            file_identity,
            location_id,
            locator_ref_id,
            workspace_root_id,
            runtime_id: state.runtime_id,
            runtime_incarnation_id: state.local_incarnation_id,
            private_locator: opened.private_locator().to_owned(),
            file_identity_binding,
            display_name: opened.display_name().to_owned(),
            watch_policy: request.watch_policy,
            replication_policy: request.replication_policy,
            event: context,
        })
        .map_err(|error| match error {
            StoreError::Conflict {
                expected: Some(expected),
                actual: Some(_),
            } if expected == expected_workspace_version => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Workspace changed; refresh it before adding a folder",
            ),
            StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Folder root conflicts with current Workspace state",
            ),
            StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace is unavailable",
            ),
            StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Folder root request is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Folder root could not be saved",
            ),
        })?;
    Ok(Json(WorkspaceRootCreatedResponse {
        workspace_id: committed.root.workspace_id,
        workspace_root_id: committed.root.workspace_root_id,
        resource_id: committed.resource.resource_id,
        display_name: committed.root.display_name,
        watch_policy: committed.root.watch_policy,
        replication_policy: committed.root.replication_policy,
        status: committed.root.status,
        location_availability: committed.location.availability,
        version: committed.root.version,
    }))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn create_workspace_root_from_native_selection(
    State(_state): State<ApiState>,
    _headers: HeaderMap,
    _body: Bytes,
) -> Result<Json<WorkspaceRootCreatedResponse>, Response> {
    Err(operator_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "UNAVAILABLE",
        "Persistent folder access is not qualified on this platform",
    ))
}

async fn list_workspaces(
    State(state): State<ApiState>,
) -> Result<Json<WorkspaceListResponse>, Response> {
    let workspaces = state.store.list_workspaces().map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace list is unavailable",
        )
    })?;
    Ok(Json(WorkspaceListResponse {
        items: workspaces
            .into_iter()
            .filter(|workspace| workspace.owner_principal_id == state.principal_id)
            .collect(),
    }))
}

async fn list_agent_installations() -> Result<Json<AgentInstallationListResponse>, Response> {
    let items = tokio::task::spawn_blocking(discover_local_installations)
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Agent inventory is unavailable",
            )
        })?;
    Ok(Json(AgentInstallationListResponse { items }))
}

fn agent_profile_response(profile: AgentProfileViewRecord) -> AgentProfileResponse {
    let mut endpoints = Vec::with_capacity(profile.endpoints.len());
    let mut observations = Vec::new();
    for endpoint_view in profile.endpoints {
        let endpoint = endpoint_view.endpoint;
        for offer in endpoint_view.offers {
            observations.push(AgentProfileObservationResponse {
                endpoint_id: endpoint.endpoint_id.clone(),
                runtime_id: offer.runtime_id,
                runtime_incarnation_id: offer.runtime_incarnation_id,
                compatible: offer.compatible,
                readiness: offer.readiness,
                observed_at: offer.observed_at,
                offer_expires_at: offer.expires_at,
                constraints: offer.constraints,
            });
        }
        endpoints.push(AgentEndpointResponse {
            endpoint_id: endpoint.endpoint_id,
            agent_profile_id: endpoint.agent_profile_id,
            protocol: endpoint.protocol,
            topology: endpoint.topology,
            protocol_version: endpoint.protocol_version,
            capabilities: endpoint.capabilities,
        });
    }
    AgentProfileResponse {
        agent_profile_id: profile.profile.agent_profile_id,
        provider_key: profile.profile.provider_key,
        display_name: profile.profile.display_name,
        endpoints,
        discovered_at: profile.profile.discovered_at,
        observations,
    }
}

fn codex_endpoint_capabilities() -> serde_json::Value {
    json!({
        "protocol": "CODEX_APP_SERVER",
        "protocol_version": null,
        "session": {"resume":true,"steer":true,"interrupt":true,"cancel":false,"fork":false},
        "input": {"text":true,"image":false,"file":false,"resources":false},
        "extension": {"mcp_stdio":false,"mcp_http":false,"skills":false,"plugins":false,"dynamic_attach":false},
        "reporting": {"tool_calls":false,"plan":false,"usage":false,"native_subagents":false,"approvals":false},
        "environment": {"cwd":true,"extra_directories":false},
        "limits": {"max_context_hint":null,"max_concurrent_sessions":null}
    })
}

fn resolve_local_executable(name: &str) -> Option<std::path::PathBuf> {
    let search_path = std::env::var_os("PATH")?;
    let mut names = vec![name.to_owned()];
    #[cfg(windows)]
    {
        if !name.contains('.') {
            names.push(format!("{name}.exe"));
            names.push(format!("{name}.cmd"));
            names.push(format!("{name}.bat"));
        }
    }
    for directory in std::env::split_paths(&search_path) {
        for candidate_name in &names {
            let candidate = directory.join(candidate_name);
            if let Ok(canonical) = std::fs::canonicalize(&candidate) {
                if canonical.is_file() {
                    return Some(canonical);
                }
            }
        }
    }
    None
}

fn codex_native_environment() -> crate::agents::NativeEnvironment {
    crate::agents::NativeEnvironment {
        home: std::env::var_os("HOME"),
        user_profile: std::env::var_os("USERPROFILE"),
        app_data: std::env::var_os("APPDATA"),
        local_app_data: std::env::var_os("LOCALAPPDATA"),
        codex_home: std::env::var_os("CODEX_HOME"),
        path: std::env::var_os("PATH"),
        system_root: std::env::var_os("SYSTEMROOT"),
        temporary_directory: Some(std::env::temp_dir().into_os_string()),
    }
}

fn operator_now_value() -> Result<String, ()> {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| ())
}

fn operator_now() -> Result<String, Response> {
    operator_now_value().map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Current time is unavailable",
        )
    })
}

fn add_seconds(timestamp: &str, seconds: i64) -> Result<String, Response> {
    let parsed =
        time::OffsetDateTime::parse(timestamp, &time::format_description::well_known::Rfc3339)
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Observation expiry could not be calculated",
                )
            })?;
    let expires = parsed
        .checked_add(time::Duration::seconds(seconds))
        .ok_or_else(|| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Observation expiry is out of range",
            )
        })?;
    expires
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Observation expiry could not be formatted",
            )
        })
}

pub(super) fn idempotency_key(headers: &HeaderMap) -> Result<String, Response> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 200
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "A valid Idempotency-Key is required",
            )
        })
}

fn parse_if_match(headers: &HeaderMap) -> Result<u64, Response> {
    let version = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().trim_matches('"').parse::<u64>())
        .transpose()
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match must contain the current aggregate version",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match is required",
            )
        })?;
    if version == 0 {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "If-Match must contain the current aggregate version",
        ));
    }
    Ok(version)
}

fn map_agent_store_error(error: storage_core::StoreError, message: &'static str) -> Response {
    match error {
        storage_core::StoreError::NotFound => {
            operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", message)
        }
        storage_core::StoreError::Conflict { .. } => {
            operator_error(StatusCode::CONFLICT, "CONFLICT", message)
        }
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            message,
        ),
        storage_core::StoreError::Integrity(_) => operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INTEGRITY_FAILURE",
            message,
        ),
        _ => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", message),
    }
}

fn publish_runtime_offer_and_notify(
    store: &SqliteWorkspaceStore,
    inventory_revision: &AtomicU64,
    offer: RuntimeOfferRecord,
    message: &'static str,
) -> Result<(), Response> {
    store
        .publish_runtime_offer(offer)
        .map_err(|error| map_agent_store_error(error, message))?;
    advance_runtime_inventory_revision(inventory_revision).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Runtime inventory revision limit has been reached",
        )
    })?;
    Ok(())
}

const MAX_SAFE_JSON_INTEGER: u64 = 9_007_199_254_740_991;

fn advance_runtime_inventory_revision(revision: &AtomicU64) -> Result<(), ()> {
    revision
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current
                .checked_add(1)
                .filter(|next| *next <= MAX_SAFE_JSON_INTEGER)
        })
        .map(|_| ())
        .map_err(|_| ())
}

async fn list_workspace_runtime_bindings(
    State(state): State<RuntimeWorkspaceBindingsApiState>,
    Path(workspace_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<RuntimeWorkspaceBindingListQuery>,
) -> Result<Json<RuntimeWorkspaceBindingPageResponse>, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Runtime Workspace binding page limit must be between 1 and 200",
        ));
    }
    let after_binding_id = if let Some(encoded) = query.cursor.as_deref() {
        if encoded.is_empty() || encoded.len() > 2048 {
            return Err(runtime_workspace_binding_cursor_invalid());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded.as_bytes())
            .map_err(|_| runtime_workspace_binding_cursor_invalid())?;
        let cursor: RuntimeWorkspaceBindingListCursor = serde_json::from_slice(&bytes)
            .map_err(|_| runtime_workspace_binding_cursor_invalid())?;
        if cursor.version != 1
            || cursor.workspace_id != workspace_id
            || cursor.limit != limit
            || !valid_runtime_workspace_binding_id(&cursor.after_binding_id)
        {
            return Err(runtime_workspace_binding_cursor_invalid());
        }
        Some(cursor.after_binding_id)
    } else {
        None
    };
    let mut items = state
        .store
        .list_workspace_runtime_bindings(storage_core::RuntimeWorkspaceBindingPageRequest {
            owner_principal_id: state.principal_id.clone(),
            workspace_id: workspace_id.clone(),
            after_binding_id,
            limit: limit + 1,
        })
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Runtime Workspace binding page is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace Runtime bindings are unavailable",
            ),
        })?;
    let has_more = items.len() > limit;
    if has_more {
        items.pop();
    }
    let next_cursor = if has_more {
        let cursor = items
            .last()
            .map(|item| {
                serde_json::to_vec(&RuntimeWorkspaceBindingListCursor {
                    version: 1,
                    workspace_id: workspace_id.clone(),
                    limit,
                    after_binding_id: item.runtime_workspace_binding_id.clone(),
                })
                .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
                .map_err(|_| {
                    operator_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL",
                        "Runtime Workspace binding cursor could not be created",
                    )
                })
            })
            .transpose()?;
        if cursor.as_ref().is_some_and(|cursor| cursor.len() > 2048) {
            return Err(operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime Workspace binding cursor exceeded its size limit",
            ));
        }
        cursor
    } else {
        None
    };
    Ok(Json(RuntimeWorkspaceBindingPageResponse {
        items,
        next_cursor,
    }))
}

fn runtime_workspace_binding_cursor_invalid() -> Response {
    operator_error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Runtime Workspace binding cursor is invalid or does not match this query",
    )
}

fn valid_runtime_workspace_binding_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

async fn get_current_local_runtime_binding(
    State(state): State<RuntimeWorkspaceBindingsApiState>,
    Path(workspace_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<RuntimeWorkspaceBindingPageResponse>, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let lookup = LocalRuntimeWorkspaceBindingLookup {
        owner_principal_id: state.principal_id.clone(),
        workspace_id,
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
    };
    let items = state
        .store
        .get_current_local_binding(lookup)
        .map_err(|error| {
            map_agent_store_error(error, "Workspace Runtime enrollment is unavailable")
        })?
        .into_iter()
        .collect();
    Ok(Json(RuntimeWorkspaceBindingPageResponse {
        items,
        next_cursor: None,
    }))
}

async fn enroll_local_runtime(
    State(state): State<ApiState>,
    Path(workspace_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    ensure_workspace_owner(&state, &workspace_id)?;
    let expected_workspace_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let now = operator_now()?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Runtime enrollment could not be initialized",
        )
    })?;
    let binding_id = new_id("rwb").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Runtime enrollment could not be initialized",
        )
    })?;
    let request_payload = json!({
        "operation": "runtime.workspace.local_enrollment.v1",
        "workspace_id": workspace_id,
        "runtime_id": state.runtime_id,
        "runtime_incarnation_id": state.local_incarnation_id,
        "expected_workspace_version": expected_workspace_version,
    });
    let binding = state
        .store
        .enroll_local_runtime(LocalRuntimeWorkspaceEnrollmentRequest {
            request: WorkspaceCreateRequest {
                principal_id: state.principal_id.clone(),
                request_id,
                request_payload,
            },
            expected_workspace_version,
            runtime_workspace_binding_id: binding_id,
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
            workspace_id,
            now,
            correlation_id,
        })
        .map_err(|error| {
            map_agent_store_error(
                error,
                "Local Runtime could not be enrolled in this Workspace",
            )
        })?;
    Ok((StatusCode::CREATED, Json(binding)).into_response())
}

async fn list_agent_profiles(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<AgentProfilePageResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let now = operator_now()?;
    let items = state
        .store
        .list_agent_profiles(&state.principal_id, &workspace_id, &now)
        .map_err(|error| map_agent_store_error(error, "Agent profiles are unavailable"))?
        .into_iter()
        .map(agent_profile_response)
        .collect();
    Ok(Json(AgentProfilePageResponse {
        items,
        next_cursor: None,
    }))
}

