//! Authenticated Connection projections for Feature 006 (006-T12 partial).
//! List/get/disconnect never return SecretRef IDs or token material. Device-auth begin
//! and cancel are mounted; poll remains open.

#![allow(clippy::result_large_err)]

use super::*;
use storage_core::CapabilityDispatchStore;
use storage_sqlite::{ConnectionProjection, SqliteCapabilityDispatchStore, SqliteConnectionStore};

#[derive(Clone)]
struct ConnectionsApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    connection_service: Arc<crate::connection_service::ConnectionService>,
}

impl FromRef<ApiState> for ConnectionsApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            connection_service: Arc::clone(&state.connection_service),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionPageQuery {
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Serialize)]
struct ConnectionView {
    connection_id: String,
    workspace_id: String,
    external_provider_ref: String,
    account_ref: Option<String>,
    status: String,
    remote_revocation: String,
    created_at: String,
    updated_at: String,
    version: u64,
}

#[derive(Serialize)]
struct ConnectionPageResponse {
    items: Vec<ConnectionView>,
    next_cursor: Option<String>,
}

pub(super) fn routes() -> Router<ApiState> {
    routes_with_state::<ApiState>()
}

fn routes_with_state<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    ConnectionsApiState: FromRef<S>,
{
    Router::new()
        .route("/v1/connections", get(list_connections))
        .route("/v1/connections/{connection_id}", get(get_connection))
        .route(
            "/v1/connections/{connection_id}/disconnect",
            post(disconnect_connection),
        )
        .route(
            "/v1/connections/{connection_id}/grants",
            post(issue_connector_read_grant),
        )
        .route(
            "/v1/connections/{connection_id}/golden-read",
            post(request_golden_read),
        )
        .route(
            "/v1/connections/{connection_id}/golden-write",
            post(request_golden_write),
        )
        .route(
            "/v1/connections/device-authorization",
            post(begin_device_authorization),
        )
        .route(
            "/v1/connections/device-authorization/availability",
            get(device_authorization_availability),
        )
        .route(
            "/v1/connections/device-authorization/{auth_attempt_id}/poll",
            post(poll_device_authorization),
        )
        .route(
            "/v1/connections/device-authorization/{auth_attempt_id}/cancel",
            post(cancel_device_authorization),
        )
        .route_layer(middleware::from_fn(authenticate))
        .route_layer(middleware::from_fn(no_store_middleware))
}

fn connection_view(record: ConnectionProjection) -> ConnectionView {
    ConnectionView {
        connection_id: record.connection_id,
        workspace_id: record.workspace_id,
        external_provider_ref: record.external_provider_ref,
        account_ref: record.account_ref,
        status: record.status,
        remote_revocation: record.remote_revocation,
        created_at: record.created_at,
        updated_at: record.updated_at,
        version: record.version,
    }
}

fn valid_connection_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

async fn no_store_middleware(request: Request<Body>, next: Next) -> Response {
    no_store(next.run(request).await)
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn list_connections(
    State(state): State<ConnectionsApiState>,
    headers: HeaderMap,
    query: Result<Query<ConnectionPageQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    let Query(query) = match query {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Connection page query is invalid",
            ));
        }
    };
    if query.cursor.is_some() {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection page cursors are not supported yet",
        ));
    }
    let limit = query.limit.unwrap_or(50);
    let status = query.status;
    let store = SqliteConnectionStore::new(state.store);
    match tokio::task::spawn_blocking(move || {
        store.list_connection_projections(&workspace_id, status.as_deref(), limit)
    })
    .await
    {
        Ok(Ok(items)) => no_store(
            Json(ConnectionPageResponse {
                items: items.into_iter().map(connection_view).collect(),
                next_cursor: None,
            })
            .into_response(),
        ),
        Ok(Err(storage_core::StoreError::Invalid(_))) => no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection page query is invalid",
        )),
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connections are unavailable",
        )),
    }
}

#[derive(Serialize)]
struct DeviceAuthorizationStateView {
    auth_attempt_id: String,
    version: u64,
    state: String,
    connection_id: Option<String>,
}

#[derive(Serialize)]
struct DeviceAuthorizationAvailabilityView {
    app_client_configured: bool,
    keystore: String,
}

/// Non-secret Connect readiness for Discover. Never starts an AuthAttempt.
async fn device_authorization_availability(
    State(state): State<ConnectionsApiState>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = selected_workspace(&headers) {
        return no_store(response);
    }
    let availability = state
        .connection_service
        .device_authorization_availability();
    no_store(
        Json(DeviceAuthorizationAvailabilityView {
            app_client_configured: availability.app_client_configured,
            keystore: availability.keystore,
        })
        .into_response(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BeginConnectionDeviceAuthorizationBody {
    workspace_id: String,
    #[serde(default)]
    provider_ref: Option<String>,
}

#[derive(Serialize)]
struct DeviceAuthorizationView {
    auth_attempt_id: String,
    version: u64,
    state: String,
    verification_uri: String,
    user_code: String,
    expires_at: String,
    poll_interval_seconds: u32,
    requested_permissions: Vec<String>,
}

/// Begin GitHub App device authorization. Fail-closed without App client ID/keystore.
async fn begin_device_authorization(
    State(state): State<ConnectionsApiState>,
    headers: HeaderMap,
    body: Result<Json<BeginConnectionDeviceAuthorizationBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    let request_id = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Connection device-authorization body is invalid",
            ));
        }
    };
    if body.workspace_id != workspace_id {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "workspace_id must match X-Workspace-ID",
        ));
    }
    if let Some(provider_ref) = body.provider_ref.as_deref() {
        if provider_ref != "github.app" {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Only the github.app provider is supported for device authorization",
            ));
        }
    }
    if let Err(error) = state.connection_service.begin_is_available() {
        let _ = error;
        return no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "GitHub App device authorization is not configured on this Runtime",
        ));
    }
    let auth_attempt_id = format!("auth_attempt_{}", hex::encode({
        let mut bytes = [0_u8; 16];
        if getrandom::fill(&mut bytes).is_err() {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Secure entropy is unavailable",
            ));
        }
        bytes
    }));
    let service = Arc::clone(&state.connection_service);
    let principal_id = state.principal_id.clone();
    match service
        .begin_device_authorization(&workspace_id, &principal_id, &auth_attempt_id, &request_id)
        .await
    {
        Ok(view) => no_store(
            (
                StatusCode::CREATED,
                Json(DeviceAuthorizationView {
                    auth_attempt_id: view.auth_attempt_id,
                    version: view.version,
                    state: "PENDING".to_owned(),
                    verification_uri: view.verification_uri,
                    user_code: view.user_code,
                    expires_at: view.expires_at,
                    poll_interval_seconds: view.interval_seconds,
                    requested_permissions: vec!["issues:write".to_owned()],
                }),
            )
                .into_response(),
        ),
        Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "GitHub App device authorization is unavailable",
        )),
    }
}

async fn poll_device_authorization(
    State(state): State<ConnectionsApiState>,
    Path(auth_attempt_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) = idempotency_key(&headers) {
        return no_store(response);
    }
    let expected_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&auth_attempt_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "AuthAttempt identifier is invalid",
        ));
    }
    let connection_id = format!("connection_{}", hex::encode({
        let mut bytes = [0_u8; 16];
        if getrandom::fill(&mut bytes).is_err() {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Secure entropy is unavailable",
            ));
        }
        bytes
    }));
    let service = Arc::clone(&state.connection_service);
    match service
        .poll_device_authorization(
            &workspace_id,
            &auth_attempt_id,
            expected_version,
            &connection_id,
            &storage_sqlite::OsSecretStore,
        )
        .await
    {
        Ok(crate::connection_service::DeviceAuthorizationState::Pending) => no_store(
            Json(DeviceAuthorizationStateView {
                auth_attempt_id,
                version: expected_version,
                state: "PENDING".to_owned(),
                connection_id: None,
            })
            .into_response(),
        ),
        Ok(crate::connection_service::DeviceAuthorizationState::Authorized { connection_id }) => {
            no_store(
                Json(DeviceAuthorizationStateView {
                    auth_attempt_id,
                    version: expected_version.saturating_add(1),
                    state: "AUTHORIZED".to_owned(),
                    connection_id: Some(connection_id),
                })
                .into_response(),
            )
        }
        Ok(crate::connection_service::DeviceAuthorizationState::Cancelled) => no_store(
            Json(DeviceAuthorizationStateView {
                auth_attempt_id,
                version: expected_version.saturating_add(1),
                state: "CANCELLED".to_owned(),
                connection_id: None,
            })
            .into_response(),
        ),
        Ok(crate::connection_service::DeviceAuthorizationState::Denied) => no_store(
            Json(DeviceAuthorizationStateView {
                auth_attempt_id,
                version: expected_version.saturating_add(1),
                state: "DENIED".to_owned(),
                connection_id: None,
            })
            .into_response(),
        ),
        Ok(crate::connection_service::DeviceAuthorizationState::Expired) => no_store(
            Json(DeviceAuthorizationStateView {
                auth_attempt_id,
                version: expected_version.saturating_add(1),
                state: "EXPIRED".to_owned(),
                connection_id: None,
            })
            .into_response(),
        ),
        Err(crate::connection_service::ConnectError::MissingAppClientId)
        | Err(crate::connection_service::ConnectError::KeystoreUnavailable) => {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "GitHub App device authorization is not configured on this Runtime",
            ))
        }
        Err(crate::connection_service::ConnectError::AuthAttemptNotFound) => {
            no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "AuthAttempt is unavailable",
            ))
        }
        Err(crate::connection_service::ConnectError::AuthAttemptConflict) => {
            no_store(operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "AuthAttempt version does not match If-Match",
            ))
        }
        Err(crate::connection_service::ConnectError::Denied) => no_store(operator_error(
            StatusCode::CONFLICT,
            "INVALID_ARGUMENT",
            "Device authorization was denied",
        )),
        Err(crate::connection_service::ConnectError::Expired)
        | Err(crate::connection_service::ConnectError::Cancelled) => no_store(operator_error(
            StatusCode::CONFLICT,
            "INVALID_ARGUMENT",
            "Device authorization is no longer pending",
        )),
        Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Device authorization poll is unavailable",
        )),
    }
}

async fn cancel_device_authorization(
    State(state): State<ConnectionsApiState>,
    Path(auth_attempt_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) = idempotency_key(&headers) {
        return no_store(response);
    }
    let expected_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&auth_attempt_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "AuthAttempt identifier is invalid",
        ));
    }
    // Route through ConnectionService so live_device_codes is cleared with the DB row.
    let service = Arc::clone(&state.connection_service);
    match service.cancel_device_authorization(&workspace_id, &auth_attempt_id, expected_version) {
        Ok(crate::connection_service::DeviceAuthorizationState::Cancelled) => no_store(
            Json(DeviceAuthorizationStateView {
                auth_attempt_id,
                version: expected_version.saturating_add(1),
                state: "CANCELLED".to_owned(),
                connection_id: None,
            })
            .into_response(),
        ),
        Ok(_) => no_store(operator_error(
            StatusCode::CONFLICT,
            "INVALID_ARGUMENT",
            "AuthAttempt cannot be cancelled in its current state",
        )),
        Err(crate::connection_service::ConnectError::AuthAttemptNotFound) => {
            no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "AuthAttempt is unavailable",
            ))
        }
        Err(crate::connection_service::ConnectError::AuthAttemptConflict) => {
            no_store(operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "AuthAttempt version does not match If-Match",
            ))
        }
        Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connections are unavailable",
        )),
    }
}

async fn get_connection(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let store = SqliteConnectionStore::new(state.store);
    match tokio::task::spawn_blocking(move || {
        store.get_connection_projection(&workspace_id, &connection_id)
    })
    .await
    {
        Ok(Ok(record)) => no_store(Json(connection_view(record)).into_response()),
        Ok(Err(storage_core::StoreError::NotFound)) => no_store(operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Connection is unavailable",
        )),
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connections are unavailable",
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoldenReadBody {
    repository_owner: String,
    repository_name: String,
}

/// Fail-closed golden read until connector grant + Invocation admission + token broker
/// are wired for this Connection. Never invents issues or provider success.
async fn request_golden_read(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<GoldenReadBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) = idempotency_key(&headers) {
        return no_store(response);
    }
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden read body is invalid",
            ));
        }
    };
    let store = SqliteConnectionStore::new(state.store.clone());
    let grant_store = SqliteConnectionStore::new(state.store.clone());
    let secret_lookup_store = SqliteConnectionStore::new(state.store.clone());
    let repository_owner = body.repository_owner.clone();
    let repository_name = body.repository_name.clone();
    let connection_for_grant = connection_id.clone();
    let workspace_for_grant = workspace_id.clone();
    let projection = match tokio::task::spawn_blocking(move || {
        store.get_connection_projection(&workspace_id, &connection_id)
    })
    .await
    {
        Ok(Ok(record)) => record,
        Ok(Err(storage_core::StoreError::NotFound)) => {
            return no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Connection is unavailable",
            ));
        }
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Connections are unavailable",
            ));
        }
    };
    let observed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned());
    let observed_at_for_grant = observed_at.clone();
    let durable_grant = match tokio::task::spawn_blocking(move || {
        grant_store.find_active_connector_read_grant(
            &workspace_for_grant,
            &connection_for_grant,
            &repository_owner,
            &repository_name,
            &observed_at_for_grant,
        )
    })
    .await
    {
        Ok(Ok(grant)) => grant,
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Connector grants are unavailable",
            ));
        }
    };
    let broker_grant = durable_grant.as_ref().map(|grant| crate::capability_broker::ConnectorReadGrant {
        connection_id: grant.connection_id.clone(),
        operation_id: grant.operation_id.clone(),
        repository_owner: grant.repository_owner.clone(),
        repository_name: grant.repository_name.clone(),
        expires_at: grant.expires_at.clone(),
    });
    match crate::capability_broker::authorize_golden_read(
        &projection.status,
        broker_grant.as_ref(),
        &projection.connection_id,
        &body.repository_owner,
        &body.repository_name,
    ) {
        Err(crate::capability_broker::BrokerError::ConnectionNotConnected) => {
            no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connection is not CONNECTED for golden read",
            ))
        }
        Err(crate::capability_broker::BrokerError::MissingGrant)
        | Err(crate::capability_broker::BrokerError::RepositoryScopeMismatch)
        | Err(crate::capability_broker::BrokerError::InvalidRepository) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Golden read requires an explicit connector read grant and Invocation admission",
        )),
        Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Golden read is unavailable",
        )),
        Ok(()) => {
            // Prove opaque access SecretRef custody + OS keystore resolve before
            // Invocation admission. Never returns SecretRef ids or token bytes.
            let connection_for_secret = projection.connection_id.clone();
            let workspace_for_secret = projection.workspace_id.clone();
            let access_ref = match tokio::task::spawn_blocking(move || {
                secret_lookup_store.find_connected_access_secret_ref_id(
                    &workspace_for_secret,
                    &connection_for_secret,
                )
            })
            .await
            {
                Ok(Ok(value)) => value,
                Ok(Err(_)) | Err(_) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden read token custody is unavailable",
                    ));
                }
            };
            if access_ref.is_none() {
                return no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden read requires token custody before Invocation admission",
                ));
            }
            let _ = access_ref;
            let service = Arc::clone(&state.connection_service);
            let workspace_for_resolve = projection.workspace_id.clone();
            let connection_for_resolve = projection.connection_id.clone();
            match tokio::task::spawn_blocking(move || {
                service.prove_access_token_resolvable(
                    &workspace_for_resolve,
                    &connection_for_resolve,
                )
            })
            .await
            {
                Ok(Ok(())) => {
                    // Token custody resolved. Create under the durable grant's live
                    // Conversation/Task-planning authority, then Effect-free DISPATCH.
                    // Never invent issues when authority or writers refuse.
                    let Some(stored_grant) = durable_grant else {
                        return no_store(operator_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "DEPENDENCY_UNAVAILABLE",
                            "Golden read requires an explicit connector read grant and Invocation admission",
                        ));
                    };
                    let capability_ref = match serde_json::from_str::<serde_json::Value>(
                        &stored_grant.capability_ref_json,
                    ) {
                        Ok(value) if value.is_object() => value,
                        _ => {
                            return no_store(operator_error(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "DEPENDENCY_UNAVAILABLE",
                                "Golden read grant CapabilityRef is unavailable",
                            ));
                        }
                    };
                    let request_digest = {
                        let bytes = match serde_json::to_vec(&serde_json::json!({
                            "connection_id": projection.connection_id,
                            "operation": stored_grant.operation_id,
                            "repository_name": body.repository_name,
                            "repository_owner": body.repository_owner,
                        })) {
                            Ok(value) => value,
                            Err(_) => {
                                return no_store(operator_error(
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    "DEPENDENCY_UNAVAILABLE",
                                    "Golden read request digest is unavailable",
                                ));
                            }
                        };
                        use sha2::{Digest, Sha256};
                        format!("sha256:{}", hex::encode(Sha256::digest(&bytes)))
                    };
                    let idempotency = match headers
                        .get("idempotency-key")
                        .and_then(|value| value.to_str().ok())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        Some(value) => value.to_owned(),
                        None => {
                            return no_store(operator_error(
                                StatusCode::BAD_REQUEST,
                                "INVALID_ARGUMENT",
                                "Idempotency-Key is required",
                            ));
                        }
                    };
                    let invocation_id = format!("inv_golden_read_{}", idempotency);
                    let create_request_id = format!("golden-read-create:{idempotency}");
                    let dispatch_request_id = format!("golden-read-dispatch:{idempotency}");
                    let observed = observed_at.clone();
                    let runtime_id = state.runtime_id.clone();
                    let incarnation_id = state.local_incarnation_id.clone();
                    let workspace_for_create = projection.workspace_id.clone();
                    let create_store = state.store.clone();
                    let create_commit =
                        storage_core::CreateEffectFreeCapabilityInvocationCommit {
                            workspace_id: workspace_for_create.clone(),
                            runtime_id: runtime_id.clone(),
                            runtime_incarnation_id: incarnation_id.clone(),
                            request_id: create_request_id,
                            invocation_id: invocation_id.clone(),
                            capability_grant_id: stored_grant.capability_grant_id.clone(),
                            scope_kind: stored_grant.scope_kind.clone(),
                            conversation_id: stored_grant.conversation_id.clone(),
                            task_id: stored_grant.task_id.clone(),
                            capability_ref,
                            operation: stored_grant.operation_id.clone(),
                            request_digest: request_digest.clone(),
                            execution_method: "STRUCTURED_API".to_owned(),
                            event: storage_core::CapabilityInvocationEventContext {
                                event_id: format!("event-golden-read-create-{idempotency}"),
                                origin_runtime_id: runtime_id.clone(),
                                origin_runtime_incarnation_id: incarnation_id.clone(),
                                hlc_timestamp: observed.clone(),
                                correlation_id: format!("corr-golden-read-{idempotency}"),
                                causation_id: None,
                                recorded_at: observed.clone(),
                            },
                        };
                    let created = match tokio::task::spawn_blocking(move || {
                        SqliteCapabilityDispatchStore::new(create_store)
                            .create_effect_free_capability_invocation(create_commit)
                    })
                    .await
                    {
                        Ok(Ok(committed)) => committed,
                        Ok(Err(storage_core::StoreError::Invalid(message)))
                            if message.contains(
                                "EFFECT_FREE_INVOCATION_CREATE_AUTHORITY_MISSING",
                            ) =>
                        {
                            return no_store(operator_error(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "DEPENDENCY_UNAVAILABLE",
                                "Golden read requires live Conversation or Task-planning Invocation authority",
                            ));
                        }
                        Ok(Err(_)) | Err(_) => {
                            return no_store(operator_error(
                                StatusCode::SERVICE_UNAVAILABLE,
                                "DEPENDENCY_UNAVAILABLE",
                                "Golden read Invocation create is unavailable",
                            ));
                        }
                    };
                    let expected_version = created.invocation.version;
                    let dispatch_store = state.store.clone();
                    let dispatch_commit =
                        storage_core::AdmitEffectFreeInvocationDispatchCommit {
                            workspace_id: workspace_for_create,
                            runtime_id: runtime_id.clone(),
                            runtime_incarnation_id: incarnation_id.clone(),
                            request_id: dispatch_request_id,
                            invocation_id,
                            expected_invocation_version: expected_version,
                            event: storage_core::CapabilityInvocationEventContext {
                                event_id: format!("event-golden-read-dispatch-{idempotency}"),
                                origin_runtime_id: runtime_id,
                                origin_runtime_incarnation_id: incarnation_id,
                                hlc_timestamp: observed.clone(),
                                correlation_id: format!("corr-golden-read-dispatch-{idempotency}"),
                                causation_id: Some(created.event.event_id.clone()),
                                recorded_at: observed,
                            },
                        };
                    match tokio::task::spawn_blocking(move || {
                        SqliteCapabilityDispatchStore::new(dispatch_store)
                            .admit_effect_free_invocation_dispatch(dispatch_commit)
                    })
                    .await
                    {
                        Ok(Ok(_dispatched)) => {
                            let service = Arc::clone(&state.connection_service);
                            let workspace_for_get = projection.workspace_id.clone();
                            let connection_for_get = projection.connection_id.clone();
                            let owner = body.repository_owner.clone();
                            let name = body.repository_name.clone();
                            match service
                                .brokered_golden_issues_read(
                                    &workspace_for_get,
                                    &connection_for_get,
                                    &owner,
                                    &name,
                                )
                                .await
                            {
                                Ok(result) => no_store(
                                    (
                                        StatusCode::OK,
                                        Json(serde_json::json!({
                                            "connection_id": result.connection_id,
                                            "repository": result.repository,
                                            "operation_id": result.operation_id,
                                            "http_status": result.http_status,
                                            "body_bytes": result.body_bytes,
                                            "truncated": result.truncated,
                                        })),
                                    )
                                        .into_response(),
                                ),
                                Err(crate::connection_service::ConnectError::KeystoreUnavailable)
                                | Err(crate::connection_service::ConnectError::Storage(_)) => {
                                    no_store(operator_error(
                                        StatusCode::SERVICE_UNAVAILABLE,
                                        "DEPENDENCY_UNAVAILABLE",
                                        "Golden read token resolve failed during brokered GET",
                                    ))
                                }
                                Err(crate::connection_service::ConnectError::Broker(_)) => {
                                    no_store(operator_error(
                                        StatusCode::SERVICE_UNAVAILABLE,
                                        "DEPENDENCY_UNAVAILABLE",
                                        "Golden read brokered GET is unavailable",
                                    ))
                                }
                                Err(_) => no_store(operator_error(
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    "DEPENDENCY_UNAVAILABLE",
                                    "Golden read brokered GET failed",
                                )),
                            }
                        }
                        Ok(Err(_)) | Err(_) => no_store(operator_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "DEPENDENCY_UNAVAILABLE",
                            "Golden read Effect-free Invocation dispatch is unavailable",
                        )),
                    }
                }
                Ok(Err(crate::connection_service::ConnectError::KeystoreUnavailable))
                | Ok(Err(crate::connection_service::ConnectError::Storage(_))) => {
                    no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden read token resolve failed before Invocation admission",
                    ))
                }
                Ok(Err(_)) | Err(_) => no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden read token resolve is unavailable",
                )),
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoldenWriteBody {
    repository_owner: String,
    repository_name: String,
    issue_number: u64,
    body: String,
}

/// Golden write settle fence: CONNECTED + exact APPROVED Needs You digest, then
/// token-resolve proof. Never invents a provider comment. Effect admission and
/// brokered POST remain closed until Attempt-scoped dispatch is mounted.
async fn request_golden_write(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<GoldenWriteBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    let idempotency = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden write body is invalid",
            ));
        }
    };
    let store = SqliteConnectionStore::new(state.store.clone());
    let workspace_for_projection = workspace_id.clone();
    let connection_for_projection = connection_id.clone();
    let projection = match tokio::task::spawn_blocking(move || {
        store.get_connection_projection(&workspace_for_projection, &connection_for_projection)
    })
    .await
    {
        Ok(Ok(record)) => record,
        Ok(Err(storage_core::StoreError::NotFound)) => {
            return no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Connection is unavailable",
            ));
        }
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Connections are unavailable",
            ));
        }
    };
    // Idempotency-bound Invocation id so Approval digests stay stable across
    // Needs You resolve → golden-write settle without inventing provider state.
    let invocation_id = format!("inv_golden_write_{idempotency}");
    let request = crate::capability_broker::GoldenWriteRequest {
        connection_id: projection.connection_id.clone(),
        repository_owner: body.repository_owner,
        repository_name: body.repository_name,
        issue_number: body.issue_number,
        body: body.body,
        invocation_id,
    };
    let required_digest = match crate::capability_broker::golden_write_action_digest(&request) {
        Ok(digest) => digest,
        Err(crate::capability_broker::BrokerError::BodyOverBound)
        | Err(crate::capability_broker::BrokerError::InvalidRepository)
        | Err(crate::capability_broker::BrokerError::InvalidIssueNumber) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden write body or target is invalid",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write digest is unavailable",
            ));
        }
    };
    // Attempt-scoped approvals bind by dispatch target digest (A-80), while
    // conversation approvals bind by golden action digest. Resolve both
    // before policy evaluation so either fence can authorize the attempt path.
    let attempt_approval = {
        use sha2::{Digest, Sha256};
        let target_digest = crate::capability_broker::prepare_golden_write_body(&request)
            .ok()
            .and_then(|tagged| {
                let target = serde_json::json!({
                    "kind": "CONNECTOR_WRITE",
                    "connection_id": projection.connection_id,
                    "repository_owner": request.repository_owner,
                    "repository_name": request.repository_name,
                    "issue_number": request.issue_number,
                    "body_digest": format!("sha256:{}", hex::encode(Sha256::digest(tagged.as_bytes()))),
                });
                serde_json_canonicalizer::to_vec(&target)
                    .ok()
                    .map(|bytes| format!("sha256:{}", hex::encode(Sha256::digest(&bytes))))
            });
        match target_digest {
            Some(target_digest) => {
                let owner_for_attempt = state.principal_id.clone();
                let workspace_for_attempt = workspace_id.clone();
                let approval_store_for_attempt = state.store.clone();
                match tokio::task::spawn_blocking(move || {
                    storage_sqlite::SqliteApprovalStore::new(approval_store_for_attempt)
                        .find_approved_attempt_golden_write_context(
                            &owner_for_attempt,
                            &workspace_for_attempt,
                            "github.issues.comment.create",
                            &target_digest,
                        )
                })
                .await
                {
                    Ok(Ok(value)) => value,
                    Ok(Err(_)) | Err(_) => {
                        return no_store(operator_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "DEPENDENCY_UNAVAILABLE",
                            "Golden write Approval lookup is unavailable",
                        ));
                    }
                }
            }
            None => None,
        }
    };
    let owner_id = state.principal_id.clone();
    let workspace_for_approval = workspace_id.clone();
    let digest_for_approval = required_digest.clone();
    let approval_store = state.store.clone();
    let approved = match tokio::task::spawn_blocking(move || {
        storage_sqlite::SqliteApprovalStore::new(approval_store).find_approved_context_by_action_digest(
            &owner_id,
            &workspace_for_approval,
            &digest_for_approval,
        )
    })
    .await
    {
        Ok(Ok(value)) => value,
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write Approval lookup is unavailable",
            ));
        }
    };
    let trust_policy = crate::trust::PolicyEngine::core_v1();
    let policy_evaluation = crate::trust::evaluate_golden_write_policy(
        &trust_policy,
        &crate::trust::GoldenWritePolicyInput {
            workspace_id: workspace_id.clone(),
            owner_principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
            connection_id: projection.connection_id.clone(),
            connection_status: projection.status.clone(),
            invocation_id: request.invocation_id.clone(),
            action_digest: required_digest.clone(),
            approval_status: (approved.is_some() || attempt_approval.is_some())
                .then_some(crate::trust::ApprovalStatus::Approved),
            execution_method: crate::trust::ExecutionMethod::StructuredApi,
        },
    );
    match policy_evaluation.decision() {
        crate::trust::DecisionKind::Deny => {
            if matches!(
                policy_evaluation.reason_code(),
                crate::trust::ReasonCode::GrantNotActive
                    | crate::trust::ReasonCode::ActivationNotActive
            ) {
                return no_store(operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Connection is not CONNECTED for golden write",
                ));
            }
            return no_store(operator_error(
                StatusCode::FORBIDDEN,
                "POLICY_DENIED",
                "Trust policy denied golden write request",
            ));
        }
        crate::trust::DecisionKind::RequireApproval
            if approved.is_none() && attempt_approval.is_none() => {
            return no_store(operator_error(
                StatusCode::FORBIDDEN,
                "APPROVAL_REQUIRED",
                "Golden write requires exact Needs You Approval for the action digest",
            ));
        }
        crate::trust::DecisionKind::RequireApproval | crate::trust::DecisionKind::Allow => {}
    }
    match crate::capability_broker::authorize_golden_write(
        &projection.status,
        &request,
        (approved.is_some() || attempt_approval.is_some())
            .then_some(required_digest.as_str()),
        false,
    ) {
        Err(crate::capability_broker::BrokerError::ConnectionNotConnected) => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connection is not CONNECTED for golden write",
            ));
        }
        Err(crate::capability_broker::BrokerError::MissingApproval)
        | Err(crate::capability_broker::BrokerError::ApprovalDigestMismatch) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write requires exact Needs You Approval for the action digest",
            ));
        }
        Err(crate::capability_broker::BrokerError::BodyOverBound)
        | Err(crate::capability_broker::BrokerError::InvalidRepository)
        | Err(crate::capability_broker::BrokerError::InvalidIssueNumber) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden write body or target is invalid",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write is unavailable",
            ));
        }
        Ok(_) => {}
    }
    // Attempt-scoped approvals (A-80: Task writes require an admitted
    // Environment and effect-bound dispatch) fail closed here until the
    // attempt-scoped Effect admission path is mounted; never claim or POST
    // an attempt-bound approval through the conversation path.
    if let Some((approval_id_bound, task_id_bound, attempt_id)) = attempt_approval
        .clone()
        .or_else(|| {
            approved
                .clone()
                .and_then(|(id, task, att)| att.map(|attempt| (id, task, attempt)))
        })
    {
        return attempt_golden_write_admission(
            &state,
            &projection,
            &request,
            &required_digest,
            &approval_id_bound,
            &task_id_bound,
            &attempt_id,
            &idempotency,
        )
        .await;
    }
    // Approval fence passed. Prove token custody, then atomically claim the single-use
    // Approval under Idempotency-Key deduplication before executing the brokered POST.
    let service = Arc::clone(&state.connection_service);
    let workspace_for_resolve = projection.workspace_id.clone();
    let connection_for_resolve = projection.connection_id.clone();
    match tokio::task::spawn_blocking(move || {
        service.prove_access_token_resolvable(&workspace_for_resolve, &connection_for_resolve)
    })
    .await
    {
        Ok(Ok(())) => {
            let claim_store = state.store.clone();
            let claim_owner = state.principal_id.clone();
            let claim_workspace = workspace_id.clone();
            let claim_digest = required_digest.clone();
            let claim_idempotency = idempotency.clone();
            let claim_now = match time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
            {
                Ok(value) => value,
                Err(_) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Runtime clock is unavailable",
                    ));
                }
            };
            match tokio::task::spawn_blocking(move || {
                storage_sqlite::SqliteApprovalStore::new(claim_store).claim_approved_golden_write(
                    &claim_owner,
                    &claim_workspace,
                    &claim_digest,
                    &claim_idempotency,
                    &claim_now,
                )
            })
            .await
            {
                Ok(Ok(Some(_claimed_approval_id))) => {}
                Ok(Err(storage_core::StoreError::IdempotencyConflict)) => {
                    return no_store(operator_error(
                        StatusCode::CONFLICT,
                        "IDEMPOTENCY_CONFLICT",
                        "Idempotency-Key was already used for a different golden write request",
                    ));
                }
                Ok(Err(storage_core::StoreError::Invalid(ref msg)))
                    if msg == "APPROVAL_ALREADY_CONSUMED" =>
                {
                    return no_store(operator_error(
                        StatusCode::CONFLICT,
                        "APPROVAL_ALREADY_CONSUMED",
                        "Golden write Approval has already been consumed and cannot be replayed",
                    ));
                }
                Ok(Ok(None)) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write requires an unconsumed Needs You Approval for the action digest",
                    ));
                }
                Ok(Err(_)) | Err(_) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write Approval consumption is unavailable",
                    ));
                }
            }

            let service = Arc::clone(&state.connection_service);
            match service
                .brokered_golden_issue_comment_post(
                    &projection.workspace_id,
                    &request,
                    &required_digest,
                )
                .await
            {
                Ok(result) => no_store(
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "connection_id": result.connection_id,
                            "repository": result.repository,
                            "issue_number": result.issue_number,
                            "operation_id": result.operation_id,
                            "invocation_id": result.invocation_id,
                            "action_digest": result.action_digest,
                            "http_status": result.http_status,
                            "body_bytes": result.body_bytes,
                        })),
                    )
                        .into_response(),
                ),
                Err(crate::connection_service::ConnectError::KeystoreUnavailable)
                | Err(crate::connection_service::ConnectError::Storage(_)) => {
                    no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write token resolve failed during brokered POST",
                    ))
                }
                Err(crate::connection_service::ConnectError::Broker(_)) => {
                    no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write brokered POST is unavailable",
                    ))
                }
                Err(_) => no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write brokered POST failed",
                )),
            }
        }
        Ok(Err(crate::connection_service::ConnectError::KeystoreUnavailable))
        | Ok(Err(crate::connection_service::ConnectError::Storage(_))) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Golden write token resolve failed before Effect admission",
        )),
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Golden write token resolve is unavailable",
        )),
    }
}

/// Attempt-scoped golden write admission (A-80: admitted Environment required).
///
/// Flow: RUNNING Attempt + READY Environment + active connector write grant
/// -> ensure activation -> create Invocation -> propose Effect -> admit
/// dispatch (consumes the exact Approval) -> brokered POST -> effect
/// Acknowledged on success, Ambiguous on transport failure. The approval is
/// consumed by dispatch admission, never by the conversation claim path.
#[allow(clippy::too_many_arguments)]
async fn attempt_golden_write_admission(
    state: &ConnectionsApiState,
    projection: &storage_sqlite::ConnectionProjection,
    request: &crate::capability_broker::GoldenWriteRequest,
    required_digest: &str,
    approval_id: &str,
    task_id: &str,
    attempt_id: &str,
    idempotency: &str,
) -> Response {
    use sha2::{Digest, Sha256};
    use storage_core::{
        EffectEvidenceStore as _, EnvironmentStore as _, StepAttemptStore as _, TaskStore as _,
    };
    use storage_sqlite::{
        SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore, SqliteEnvironmentStore,
        SqliteStepAttemptStore,
    };

    let workspace_id = projection.workspace_id.clone();
    let connection_id = projection.connection_id.clone();
    let now = match time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
    {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Runtime clock is unavailable",
            ));
        }
    };
    let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let canonical_digest = |value: &serde_json::Value| -> Option<String> {
        serde_json_canonicalizer::to_vec(value)
            .ok()
            .map(|bytes| digest_hex(&bytes))
    };

    // Attempt + Environment + lease pins.
    let attempts_store = SqliteStepAttemptStore::new(state.store.clone());
    let attempt = match attempts_store.get_step_attempt(&workspace_id, task_id, attempt_id) {
        Ok(Some(attempt)) => attempt,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Attempt is unavailable for golden write",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt lookup is unavailable for golden write",
            ));
        }
    };
    if attempt.status != storage_core::AttemptState::Running {
        return no_store(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt is not RUNNING for golden write",
        ));
    }
    let environment_store = SqliteEnvironmentStore::new(state.store.clone());
    let environment = match environment_store.get_environment(&workspace_id, &attempt.environment_id)
    {
        Ok(Some(environment)) => environment,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt Environment is not admitted for golden write",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt Environment lookup is unavailable for golden write",
            ));
        }
    };
    if !matches!(
        environment.status(),
        domain_environment::environment::EnvironmentStatus::Ready
            | domain_environment::environment::EnvironmentStatus::Busy
    ) {
        return no_store(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt Environment is not READY for golden write",
        ));
    }
    let lease_id = match attempt.execution_lease_id.as_deref() {
        Some(lease_id) => lease_id.to_owned(),
        None => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt has no ExecutionLease for golden write",
            ));
        }
    };
    let lease = match attempts_store.get_execution_lease(&workspace_id, task_id, &lease_id) {
        Ok(Some(lease)) => lease,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt ExecutionLease is unavailable for golden write",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt ExecutionLease lookup is unavailable for golden write",
            ));
        }
    };
    if lease.state != storage_core::ExecutionLeaseState::Active {
        return no_store(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt ExecutionLease is not ACTIVE for golden write",
        ));
    }
    let fence = storage_core::EffectFenceBinding {
        lease_id: lease.lease_id.clone(),
        epoch: lease.epoch,
        fencing_token_digest: lease.fencing_token_digest.clone(),
    };

    // Connector write grant (attempt-scoped).
    let connection_store = storage_sqlite::SqliteConnectionStore::new(state.store.clone());
    let grant = match connection_store.find_active_connector_write_grant(
        &workspace_id,
        &connection_id,
        task_id,
        attempt_id,
        &request.repository_owner,
        &request.repository_name,
        &now,
    ) {
        Ok(Some(grant)) => grant,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write requires an active connector write grant",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write grant lookup is unavailable",
            ));
        }
    };
    let capability_ref: serde_json::Value =
        match serde_json::from_str::<serde_json::Value>(&grant.capability_ref_json) {
            Ok(value) if value.is_object() => value,
            _ => {
                return no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write grant CapabilityRef is unavailable",
                ));
            }
        };

    // Token custody proof before any admission write (matches conversation order).
    let service = Arc::clone(&state.connection_service);
    let ws_prove = workspace_id.clone();
    let conn_prove = connection_id.clone();
    match tokio::task::spawn_blocking(move || {
        service.prove_access_token_resolvable(&ws_prove, &conn_prove)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(crate::connection_service::ConnectError::KeystoreUnavailable))
        | Ok(Err(crate::connection_service::ConnectError::Storage(_))) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write token resolve failed before Effect admission",
            ));
        }
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write token resolve is unavailable",
            ));
        }
    }

    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    let effect_id = format!("eff_golden_write_{idempotency}");
    let activation_id = format!("act_golden_write_{idempotency}");
    let invocation_id = request.invocation_id.clone();
    let correlation_id = format!("corr-golden-write-{idempotency}");
    let invocation_event_id = format!("event-golden-write-create-{idempotency}");
    let effect_event_id = format!("event-golden-write-effect-{idempotency}");
    let approval_use_event_id = format!("event-golden-write-use-{idempotency}");
    let operation = "github.issues.comment.create";

    // Ensure activation -> create invocation -> propose effect -> admit.
    let admission = (|| -> Result<(String, u64), Response> {
        let ensured = dispatch_store
            .ensure_attempt_capability_activation(
                storage_core::EnsureAttemptCapabilityActivationCommit {
                    workspace_id: workspace_id.clone(),
                    runtime_id: state.runtime_id.clone(),
                    runtime_incarnation_id: state.local_incarnation_id.clone(),
                    request_id: format!("golden-write-ensure:{idempotency}"),
                    activation_id: activation_id.clone(),
                    task_id: task_id.to_owned(),
                    attempt_id: attempt_id.to_owned(),
                    capability_ref: capability_ref.clone(),
                    mode: "STRUCTURED_API".to_owned(),
                    recorded_at: now.clone(),
                },
            )
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Activation ensure is unavailable",
                ))
            })?;
        let request_digest = canonical_digest(&serde_json::json!({
            "operation": operation,
            "invocation_id": invocation_id,
            "attempt_id": attempt_id,
            "action_digest": required_digest,
        }))
        .ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write request digest is unavailable",
            ))
        })?;
        let created = dispatch_store
            .create_attempt_capability_invocation(
                storage_core::CreateAttemptCapabilityInvocationCommit {
                    workspace_id: workspace_id.clone(),
                    runtime_id: state.runtime_id.clone(),
                    runtime_incarnation_id: state.local_incarnation_id.clone(),
                    request_id: format!("golden-write-create:{idempotency}"),
                    invocation_id: invocation_id.clone(),
                    capability_grant_id: grant.capability_grant_id.clone(),
                    task_id: task_id.to_owned(),
                    attempt_id: attempt_id.to_owned(),
                    capability_ref: capability_ref.clone(),
                    operation: operation.to_owned(),
                    request_digest: request_digest.clone(),
                    execution_method: "STRUCTURED_API".to_owned(),
                    event: storage_core::CapabilityInvocationEventContext {
                        event_id: invocation_event_id.clone(),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: None,
                        recorded_at: now.clone(),
                    },
                },
            )
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Invocation create is unavailable",
                ))
            })?;
        let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
        let target = serde_json::json!({
            "kind": "CONNECTOR_WRITE",
            "connection_id": connection_id,
            "repository_owner": request.repository_owner,
            "repository_name": request.repository_name,
            "issue_number": request.issue_number,
            "body_digest": digest_hex(
                crate::capability_broker::prepare_golden_write_body(request)
                    .map_err(|_| {
                        no_store(operator_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "DEPENDENCY_UNAVAILABLE",
                            "Golden write digest is unavailable",
                        ))
                    })?
                    .as_bytes(),
            ),
        });
        let effect = domain_effects::EffectRecord {
            effect_id: effect_id.clone(),
            task_id: task_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            capability_ref: Some(capability_ref.clone()),
            operation: operation.to_owned(),
            target: target.clone(),
            idempotency_key: None,
            state: domain_effects::EffectState::Proposed,
            request_digest: request_digest.clone(),
            capability_invocation_id: invocation_id.clone(),
            execution_method: domain_effects::ExecutionMethod::StructuredApi,
            dispatch_ordinal: 0,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            version: 1,
        };
        effect_store
            .propose_effect(storage_core::ProposeEffectCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-propose:{idempotency}"),
                fence: fence.clone(),
                effect,
                event: storage_core::EffectEvidenceEventContext {
                    event_id: effect_event_id.clone(),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: Some(invocation_event_id.clone()),
                    recorded_at: now.clone(),
                },
            })
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Effect propose is unavailable",
                ))
            })?;
        let policy_version = crate::trust::PolicyEngine::core_v1()
            .version()
            .ok_or_else(|| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Trust policy is unavailable",
                ))
            })?;
        let target_digest = canonical_digest(&target).ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write target digest is unavailable",
            ))
        })?;
        let action_digest = canonical_digest(&serde_json::json!({
            "capability_ref": capability_ref,
            "operation": operation,
            "target_digest": target_digest,
            "execution_method": "STRUCTURED_API",
            "effect_id": effect_id,
        }))
        .ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write action digest is unavailable",
            ))
        })?;
        let scope_digest = canonical_digest(&serde_json::json!({
            "workspace_id": workspace_id,
            "scope": {
                "kind": "ATTEMPT_EXECUTION",
                "task_id": task_id,
                "attempt_id": attempt_id,
            },
        }))
        .ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write scope digest is unavailable",
            ))
        })?;
        let admitted = dispatch_store
            .admit_capability_dispatch(storage_core::AdmitCapabilityDispatchCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-dispatch:{idempotency}"),
                invocation_id: invocation_id.clone(),
                expected_invocation_version: created.invocation.version,
                effect_id: effect_id.clone(),
                expected_effect_version: 1,
                approval_id: approval_id.to_owned(),
                approval_use_id: format!("use_golden_write_{idempotency}"),
                trust_decision: storage_core::TrustDispatchDecision {
                    decision: "REQUIRE_APPROVAL".to_owned(),
                    reason_code: "APPROVAL_REQUIRED".to_owned(),
                    policy_id: policy_version.policy_id.clone(),
                    policy_revision: policy_version.revision,
                    policy_content_digest: policy_version.content_digest.clone(),
                    request_digest: request_digest.clone(),
                    action_digest,
                    scope_digest,
                    invocation_id: invocation_id.clone(),
                    capability_grant_id: grant.capability_grant_id.clone(),
                    activation_id: ensured.activation_id.clone(),
                    effect_id: effect_id.clone(),
                },
                events: storage_core::CapabilityDispatchEvents {
                    invocation: storage_core::CapabilityInvocationEventContext {
                        event_id: format!("event-golden-write-dispatch-{idempotency}"),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: Some(invocation_event_id.clone()),
                        recorded_at: now.clone(),
                    },
                    effect: storage_core::EffectEvidenceEventContext {
                        event_id: format!("event-golden-write-effect-dispatch-{idempotency}"),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: Some(invocation_event_id.clone()),
                        recorded_at: now.clone(),
                    },
                    approval_use: storage_core::EffectEvidenceEventContext {
                        event_id: approval_use_event_id.clone(),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: Some(effect_event_id.clone()),
                        recorded_at: now.clone(),
                    },
                },
            })
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Effect admission is unavailable",
                ))
            })?;
        Ok((effect_id.clone(), admitted.effect_version))
    })();
    let (effect_id, effect_version) = match admission {
        Ok(value) => value,
        Err(response) => return response,
    };

    // Brokered POST outside the admission transaction.
    let service = Arc::clone(&state.connection_service);
    let post_result = service
        .brokered_golden_issue_comment_post(&workspace_id, request, required_digest)
        .await;
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    match post_result {
        Ok(result) => {
            let _ = effect_store.transition_effect(storage_core::TransitionEffectCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-ack:{idempotency}"),
                effect_id: effect_id.clone(),
                expected_version: effect_version,
                next_state: domain_effects::EffectState::Acknowledged,
                fence: Some(fence.clone()),
                metadata: storage_core::EffectTransitionMetadata {
                    result_ref: Some(serde_json::json!({
                        "comment_id": result.comment_id,
                        "http_status": result.http_status,
                    })),
                    observed_state: None,
                    observation_evidence_ref: None,
                    verification_ref: None,
                    retry_authorization: None,
                    failure_code: None,
                    failure_retryable: None,
                    failure_digest: None,
                    ambiguity_reason_digest: None,
                },
                event: storage_core::EffectEvidenceEventContext {
                    event_id: format!("event-golden-write-ack-{idempotency}"),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: now.clone(),
                },
            });
            no_store(
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "connection_id": result.connection_id,
                        "repository": result.repository,
                        "issue_number": result.issue_number,
                        "operation_id": result.operation_id,
                        "invocation_id": result.invocation_id,
                        "action_digest": result.action_digest,
                        "http_status": result.http_status,
                        "body_bytes": result.body_bytes,
                        "effect_id": effect_id,
                        "comment_id": result.comment_id,
                    })),
                )
                    .into_response(),
            )
        }
        Err(_) => {
            let reason_digest = canonical_digest(&serde_json::json!({
                "reason_code": "BROKER_POST_FAILED",
                "effect_id": effect_id,
            }))
            .unwrap_or_default();
            let _ = effect_store.transition_effect(storage_core::TransitionEffectCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-ambiguous:{idempotency}"),
                effect_id: effect_id.clone(),
                expected_version: effect_version,
                next_state: domain_effects::EffectState::Ambiguous,
                fence: Some(fence.clone()),
                metadata: storage_core::EffectTransitionMetadata {
                    result_ref: None,
                    observed_state: None,
                    observation_evidence_ref: None,
                    verification_ref: None,
                    retry_authorization: None,
                    failure_code: None,
                    failure_retryable: None,
                    failure_digest: None,
                    ambiguity_reason_digest: Some(reason_digest),
                },
                event: storage_core::EffectEvidenceEventContext {
                    event_id: format!("event-golden-write-ambiguous-{idempotency}"),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: now.clone(),
                },
            });
            no_store(operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write brokered POST failed; effect is AMBIGUOUS pending reconciliation",
                Some(serde_json::json!({
                    "effect_id": effect_id,
                    "effect_state": "AMBIGUOUS",
                })),
            ))
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueConnectorReadGrantBody {
    conversation_id: String,
    repository_owner: String,
    repository_name: String,
    #[serde(default)]
    expires_at: Option<String>,
}

#[derive(Serialize)]
struct ConnectorReadGrantView {
    capability_grant_id: String,
    connection_id: String,
    conversation_id: Option<String>,
    operation_id: String,
    repository_owner: String,
    repository_name: String,
    expires_at: String,
}

/// Owner-issue ACTIVE connector read grant. CONNECTED alone never invents a grant.
async fn issue_connector_read_grant(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<IssueConnectorReadGrantBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return no_store(response);
    }
    let request_id = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Connector read grant body is invalid",
            ));
        }
    };
    if body.conversation_id.trim().is_empty()
        || body.repository_owner.trim().is_empty()
        || body.repository_name.trim().is_empty()
        || body.conversation_id.len() > 200
        || body.repository_owner.len() > 200
        || body.repository_name.len() > 200
    {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connector read grant fields are invalid",
        ));
    }
    let expires_at = body
        .expires_at
        .unwrap_or_else(|| "2099-01-01T00:00:00Z".to_owned());
    let mut grant_bytes = [0_u8; 16];
    if getrandom::fill(&mut grant_bytes).is_err() {
        return no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Secure entropy is unavailable",
        ));
    }
    let capability_grant_id = format!("grant_{}", hex::encode(grant_bytes));
    let created_at = {
        let now = time::OffsetDateTime::now_utc();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
        )
    };
    let store = SqliteConnectionStore::new(state.store);
    let principal_id = state.principal_id.clone();
    match tokio::task::spawn_blocking(move || {
        store.issue_connector_read_grant(
            &workspace_id,
            &principal_id,
            &connection_id,
            &body.conversation_id,
            &body.repository_owner,
            &body.repository_name,
            &request_id,
            &capability_grant_id,
            &expires_at,
            &created_at,
        )
    })
    .await
    {
        Ok(Ok(grant)) => no_store(
            (
                StatusCode::CREATED,
                Json(ConnectorReadGrantView {
                    capability_grant_id: grant.capability_grant_id,
                    connection_id: grant.connection_id,
                    conversation_id: grant.conversation_id,
                    operation_id: grant.operation_id,
                    repository_owner: grant.repository_owner,
                    repository_name: grant.repository_name,
                    expires_at: grant.expires_at,
                }),
            )
                .into_response(),
        ),
        Ok(Err(storage_core::StoreError::Invalid(message)))
            if message.contains("CONNECTED Connection") =>
        {
            no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connector read grant requires a CONNECTED Connection",
            ))
        }
        Ok(Err(storage_core::StoreError::Invalid(message)))
            if message.contains("Conversation") =>
        {
            no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connector read grant requires a Conversation in this Workspace",
            ))
        }
        Ok(Err(storage_core::StoreError::Invalid(_))) => no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connector read grant request is invalid",
        )),
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connector read grant could not be issued",
        )),
    }
}

async fn disconnect_connection(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) = idempotency_key(&headers) {
        return no_store(response);
    }
    let expected_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let service = Arc::clone(&state.connection_service);
    match tokio::task::spawn_blocking(move || {
        service.disconnect_connection(
            &workspace_id,
            &connection_id,
            expected_version,
            &storage_sqlite::OsSecretStore,
        )
    })
    .await
    {
        Ok(Ok(outcome)) => {
            let mut response = no_store(Json(connection_view(outcome.projection)).into_response());
            if outcome.keystore_cleanup_failed {
                response.headers_mut().insert(
                    axum::http::HeaderName::from_static("x-litecowork-secret-cleanup"),
                    HeaderValue::from_static("FAILED"),
                );
            }
            response
        }
        Ok(Err(crate::connection_service::ConnectError::ConnectionNotFound)) => {
            no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Connection is unavailable",
            ))
        }
        Ok(Err(crate::connection_service::ConnectError::ConnectionConflict)) => {
            no_store(operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "Connection version does not match If-Match",
            ))
        }
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connections are unavailable",
        )),
    }
}

#[cfg(test)]
mod connection_operator_projection_tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::FromRef;
    use axum::http::{HeaderValue, Request};
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use storage_core::BlobPurpose;
    use storage_sqlite::{
        AuthAttemptPurpose, AuthAttemptRecord, AuthAttemptState, FileBlobStore, SqliteConfig,
        SqliteConnectionStore, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    #[derive(Clone)]
    struct TestApiState {
        store: SqliteWorkspaceStore,
        principal_id: String,
        runtime_id: String,
        local_incarnation_id: String,
        connection_service: Arc<crate::connection_service::ConnectionService>,
    }

    impl FromRef<TestApiState> for ConnectionsApiState {
        fn from_ref(state: &TestApiState) -> Self {
            Self {
                store: state.store.clone(),
                principal_id: state.principal_id.clone(),
                runtime_id: state.runtime_id.clone(),
                local_incarnation_id: state.local_incarnation_id.clone(),
                connection_service: Arc::clone(&state.connection_service),
            }
        }
    }

    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([7_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            if version != 1 {
                return Err(storage_core::StoreError::Blob(
                    "unknown Connection route test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn test_router() -> (Router, tempfile::TempDir, String) {
        test_router_inner(None)
    }

    fn test_router_with_fake_broker(
        fake: crate::brokered_http::FakeBrokerExchange,
    ) -> (Router, tempfile::TempDir, String) {
        test_router_inner(Some(fake))
    }

    fn test_router_inner(
        fake: Option<crate::brokered_http::FakeBrokerExchange>,
    ) -> (Router, tempfile::TempDir, String) {
        let directory = tempfile::tempdir().expect("connection route fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict route fixture directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-conn-route".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Connection route".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-conn-route".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-conn-route".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connections = SqliteConnectionStore::new(store.clone());
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_route_1".to_owned(),
                workspace_id: workspace_id.clone(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-route-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("pending");
        let access = format!("secret_{}", "c".repeat(64));
        let refresh = format!("secret_{}", "d".repeat(64));
        connections
            .stage_token_custody_pending(
                &workspace_id,
                "auth_attempt_route_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                &workspace_id,
                "auth_attempt_route_1",
                2,
                "connection-route-1",
                Some("acct-1"),
            )
            .expect("commit");
        let connection_service = Arc::new(match &fake {
            Some(fake) => crate::connection_service::ConnectionService::with_fake_broker_for_test(
                SqliteConnectionStore::new(store.clone()),
                fake.clone(),
                &workspace_id,
                &access,
                b"test-token",
            )
            .expect("fake connection service"),
            None => crate::connection_service::ConnectionService::new_with_store(
                None,
                SqliteConnectionStore::new(store.clone()),
            )
            .expect("connection service"),
        });
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store,
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            connection_service,
        });
        (router, directory, workspace_id)
    }

    #[tokio::test]
    async fn connection_list_and_get_require_auth_and_omit_secret_refs() {
        let (router, _directory, workspace_id) = test_router();
        let unauth = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/connections")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let mut listed = Request::builder()
            .uri("/v1/connections?status=CONNECTED")
            .body(Body::empty())
            .expect("request");
        listed.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        listed.extensions_mut().insert(AuthenticatedLocalPeer);
        let listed = router
            .clone()
            .oneshot(listed)
            .await
            .expect("list response");
        assert_eq!(listed.status(), StatusCode::OK);
        assert_eq!(listed.headers()[header::CACHE_CONTROL], "no-store");
        let listed_body = axum::body::to_bytes(listed.into_body(), 64 * 1024)
            .await
            .expect("body");
        let listed_text = String::from_utf8(listed_body.to_vec()).expect("utf8");
        assert!(listed_text.contains("connection-route-1"));
        assert!(!listed_text.contains("secret_"));
        assert!(!listed_text.contains("secret_refs"));

        let mut got = Request::builder()
            .uri("/v1/connections/connection-route-1")
            .body(Body::empty())
            .expect("request");
        got.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        got.extensions_mut().insert(AuthenticatedLocalPeer);
        let got = router.oneshot(got).await.expect("get response");
        assert_eq!(got.status(), StatusCode::OK);
        let got_body = axum::body::to_bytes(got.into_body(), 64 * 1024)
            .await
            .expect("body");
        let got_json: serde_json::Value = serde_json::from_slice(&got_body).expect("json");
        assert_eq!(got_json["status"], "CONNECTED");
        assert_eq!(got_json["account_ref"], "acct-1");
        assert!(got_json.get("secret_refs_json").is_none());
    }

    #[tokio::test]
    async fn device_authorization_begin_fails_closed_and_cancel_is_version_fenced() {
        let (router, _directory, workspace_id) = test_router();
        let mut begin = Request::builder()
            .method("POST")
            .uri("/v1/connections/device-authorization")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-begin-1")
            .body(Body::from(r#"{"workspace_id":"workspace-conn-route"}"#))
            .expect("request");
        begin.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        begin.extensions_mut().insert(AuthenticatedLocalPeer);
        let begin = router
            .clone()
            .oneshot(begin)
            .await
            .expect("begin response");
        assert_eq!(begin.status(), StatusCode::SERVICE_UNAVAILABLE);

        let mut poll = Request::builder()
            .method("POST")
            .uri("/v1/connections/device-authorization/auth_attempt_missing/poll")
            .header("idempotency-key", "idem-poll-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        poll.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        poll.extensions_mut().insert(AuthenticatedLocalPeer);
        let poll = router
            .clone()
            .oneshot(poll)
            .await
            .expect("poll response");
        // No App client ID → fail closed before inventing provider state.
        assert_eq!(poll.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(poll.headers()[header::CACHE_CONTROL], "no-store");

        let mut cancel = Request::builder()
            .method("POST")
            .uri("/v1/connections/device-authorization/auth_attempt_missing/cancel")
            .header("idempotency-key", "idem-cancel-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        cancel.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        cancel.extensions_mut().insert(AuthenticatedLocalPeer);
        let cancel = router.oneshot(cancel).await.expect("cancel response");
        assert_eq!(cancel.status(), StatusCode::NOT_FOUND);
        assert_eq!(cancel.headers()[header::CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn disconnect_connection_commits_revoked_with_owner_action_required() {
        let (router, _directory, workspace_id) = test_router();
        let mut stale = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-disconnect-stale")
            .header("if-match", "99")
            .body(Body::empty())
            .expect("request");
        stale.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        stale.extensions_mut().insert(AuthenticatedLocalPeer);
        let stale = router
            .clone()
            .oneshot(stale)
            .await
            .expect("stale disconnect");
        assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);

        let mut disconnect = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-disconnect-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        disconnect.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        disconnect.extensions_mut().insert(AuthenticatedLocalPeer);
        let disconnect = router
            .clone()
            .oneshot(disconnect)
            .await
            .expect("disconnect response");
        assert_eq!(disconnect.status(), StatusCode::OK);
        assert_eq!(disconnect.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(disconnect.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["status"], "REVOKED");
        assert_eq!(json["remote_revocation"], "OWNER_ACTION_REQUIRED");
        assert_eq!(json["version"], 2);
        assert!(!body.windows(7).any(|window| window == b"secret_"));

        let mut replay = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-disconnect-2")
            .header("if-match", "2")
            .body(Body::empty())
            .expect("request");
        replay.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        replay.extensions_mut().insert(AuthenticatedLocalPeer);
        let replay = router.oneshot(replay).await.expect("replay");
        assert_eq!(replay.status(), StatusCode::OK);
        let replay_body = axum::body::to_bytes(replay.into_body(), 64 * 1024)
            .await
            .expect("body");
        let replay_json: serde_json::Value =
            serde_json::from_slice(&replay_body).expect("json");
        assert_eq!(replay_json["status"], "REVOKED");
        assert_eq!(replay_json["version"], 2);
    }

    #[tokio::test]
    async fn golden_read_fails_closed_without_connector_grant() {
        let (router, _directory, workspace_id) = test_router();
        let mut read = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-read")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-golden-read-1")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello"}"#,
            ))
            .expect("request");
        read.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        read.extensions_mut().insert(AuthenticatedLocalPeer);
        let read = router.oneshot(read).await.expect("golden read");
        // CONNECTED fixture without durable connector grant must not invent provider success.
        assert_eq!(read.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(read.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(read.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("connector read grant"),
            "missing-grant path: {json}"
        );
    }

    #[tokio::test]
    async fn golden_read_with_durable_grant_still_fails_closed_without_invocation() {
        let (router, directory, workspace_id) = test_router();
        {
            let connection = rusqlite::Connection::open(directory.path().join("state.sqlite3"))
                .expect("open fixture db");
            connection
                .execute(
                    "INSERT INTO conversations(conversation_id, workspace_id, created_at, version)
                     VALUES ('conversation-route-grant', ?1, '2026-11-29T00:00:00Z', 1)",
                    [&workspace_id],
                )
                .expect("seed conversation");
            connection
                .execute(
                    "INSERT INTO capability_grants(
                        capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                        capability_ref_json, allowed_operations_json, resource_scope_json,
                        secret_refs_json, granted_by_json, expires_at, status, created_at, version
                     ) VALUES (
                        'grant-route-1', 'CONVERSATION', 'conversation-route-grant', NULL, NULL,
                        '{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-route-1\"}',
                        '[\"github.issues.read\"]',
                        '{\"connection_id\":\"connection-route-1\",\"repository_owner\":\"octo\",\"repository_name\":\"hello\"}',
                        '[]', '{\"kind\":\"USER\",\"principal_id\":\"principal-1\"}',
                        '2099-01-01T00:00:00Z', 'ACTIVE', '2026-11-29T00:00:00Z', 1
                     )",
                    [],
                )
                .expect("seed grant");
        }

        let mut read = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-read")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-golden-read-granted")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello"}"#,
            ))
            .expect("request");
        read.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        read.extensions_mut().insert(AuthenticatedLocalPeer);
        let read = router.oneshot(read).await.expect("golden read");
        assert_eq!(read.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(read.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("token resolve failed"),
            "granted path with SQLite SecretRef but no keyring bytes should fail resolve: {json}"
        );
        assert!(!body.windows(7).any(|window| window == b"secret_"));
    }

    #[tokio::test]
    async fn golden_write_fails_closed_without_approval() {
        let (router, _directory, workspace_id) = test_router();
        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-golden-write-1")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::FORBIDDEN);
        assert_eq!(write.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["code"], "APPROVAL_REQUIRED");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Needs You Approval"),
            "missing-approval path: {json}"
        );
    }

    #[tokio::test]
    async fn golden_write_with_approved_digest_still_fails_closed_without_effect_admission() {
        let (router, directory, workspace_id) = test_router();
        let idempotency = "idem-golden-write-approved";
        let request = crate::capability_broker::GoldenWriteRequest {
            connection_id: "connection-route-1".to_owned(),
            repository_owner: "octo".to_owned(),
            repository_name: "hello".to_owned(),
            issue_number: 1,
            body: "hi".to_owned(),
            invocation_id: format!("inv_golden_write_{idempotency}"),
        };
        let digest = crate::capability_broker::golden_write_action_digest(&request).expect("digest");
        {
            let connection = rusqlite::Connection::open(directory.path().join("state.sqlite3"))
                .expect("open fixture db");
            connection
                .pragma_update(None, "foreign_keys", "OFF")
                .expect("disable fixture-only foreign keys");
            connection
                .execute(
                    "INSERT INTO tasks(
                        task_id, workspace_id, current_spec_revision, status,
                        lead_agent_binding_id, priority, created_by_json,
                        created_at, updated_at, version
                     ) VALUES (
                        'task-golden-write-1', ?1, 1, 'READY',
                        'fixture-agent-binding', 'NORMAL',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:00:00Z', '2026-11-29T00:00:00Z', 1
                     )",
                    [&workspace_id],
                )
                .expect("seed task");
            connection
                .execute(
                    "INSERT INTO approvals(
                        approval_id, task_id, kind, action_summary, target_ref_json,
                        scope_digest, action_digest, risk, required_assurance, status,
                        requested_at, resolved_by_json, resolved_at, version
                     ) VALUES (
                        'approval-golden-write-1', 'task-golden-write-1',
                        'github.issues.comment.create', 'Post approved issue comment',
                        '{\"capability_ref\":{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-route-1\"},\"target_digest\":null,\"execution_method\":\"STRUCTURED_API\",\"effect_id\":null}',
                        ?1, ?2, 'SENSITIVE', 'APPROVE_SENSITIVE', 'APPROVED',
                        '2026-11-29T00:00:00Z',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:01:00Z', 2
                     )",
                    rusqlite::params![digest.clone(), digest],
                )
                .expect("seed approved");
        }

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let message = json["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("token resolve failed")
                || message.contains("Effect admission and brokered POST"),
            "approved settle must advance past MissingApproval without inventing comments: {json}"
        );
        assert!(!message.contains("Needs You Approval"));
        assert!(!body.windows(7).any(|window| window == b"secret_"));
    }

    #[tokio::test]
    async fn golden_write_attempt_scoped_approval_without_live_attempt_fails_closed() {
        let (router, directory, workspace_id) = test_router();
        let idempotency = "idem-golden-write-attempt";
        let request = crate::capability_broker::GoldenWriteRequest {
            connection_id: "connection-route-1".to_owned(),
            repository_owner: "octo".to_owned(),
            repository_name: "hello".to_owned(),
            issue_number: 1,
            body: "hi".to_owned(),
            invocation_id: format!("inv_golden_write_{idempotency}"),
        };
        let digest =
            crate::capability_broker::golden_write_action_digest(&request).expect("digest");
        {
            let connection =
                rusqlite::Connection::open(directory.path().join("state.sqlite3"))
                    .expect("open fixture db");
            connection
                .pragma_update(None, "foreign_keys", "OFF")
                .expect("disable fixture-only foreign keys");
            connection
                .execute(
                    "INSERT INTO tasks(
                        task_id, workspace_id, current_spec_revision, status,
                        lead_agent_binding_id, priority, created_by_json,
                        created_at, updated_at, version
                     ) VALUES (
                        'task-golden-write-2', ?1, 1, 'READY',
                        'fixture-agent-binding', 'NORMAL',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:00:00Z', '2026-11-29T00:00:00Z', 1
                     )",
                    [&workspace_id],
                )
                .expect("seed task");
            connection
                .execute(
                    "INSERT INTO approvals(
                        approval_id, task_id, requested_by_attempt, kind, action_summary, target_ref_json,
                        scope_digest, action_digest, risk, required_assurance, status,
                        requested_at, resolved_by_json, resolved_at, version
                     ) VALUES (
                        'approval-golden-write-2', 'task-golden-write-2', 'attempt-golden-1',
                        'github.issues.comment.create', 'Post approved issue comment',
                        '{\"capability_ref\":{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-route-1\"},\"target_digest\":null,\"execution_method\":\"STRUCTURED_API\",\"effect_id\":null}',
                        ?1, ?2, 'SENSITIVE', 'APPROVE_SENSITIVE', 'APPROVED',
                        '2026-11-29T00:00:00Z',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:01:00Z', 2
                     )",
                    rusqlite::params![digest.clone(), digest],
                )
                .expect("seed attempt-scoped approved");
        }

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let message = json["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("Attempt is unavailable for golden write"),
            "attempt-scoped approval without a live Attempt must fail closed: {json}"
        );
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let status: String = connection
            .query_row(
                "SELECT status FROM approvals WHERE approval_id='approval-golden-write-2'",
                [],
                |row| row.get(0),
            )
            .expect("read approval status");
        assert_eq!(status, "APPROVED", "approval must remain unconsumed");
        let uses: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM approval_uses WHERE approval_id='approval-golden-write-2'",
                [],
                |row| row.get(0),
            )
            .expect("count approval uses");
        assert_eq!(uses, 0, "no approval use may be claimed");
    }

    fn seed_attempt_golden_write(
        directory: &tempfile::TempDir,
        workspace_id: &str,
        idempotency: &str,
    ) -> (String, String, String) {
        use sha2::{Digest, Sha256};
        let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let canonical_digest = |value: &serde_json::Value| {
            digest_hex(&serde_json_canonicalizer::to_vec(value).expect("canonical"))
        };
        let invocation_id = format!("inv_golden_write_{idempotency}");
        let tagged = format!("hi\n<!-- litecowork:{invocation_id} -->");
        let target = serde_json::json!({
            "kind": "CONNECTOR_WRITE",
            "connection_id": "connection-route-1",
            "repository_owner": "octo",
            "repository_name": "hello",
            "issue_number": 1,
            "body_digest": digest_hex(tagged.as_bytes()),
        });
        let target_digest = canonical_digest(&target);
        let scope_digest = canonical_digest(&serde_json::json!({
            "workspace_id": workspace_id,
            "scope": {
                "kind": "ATTEMPT_EXECUTION",
                "task_id": "task-golden-admit",
                "attempt_id": "attempt-golden-admit",
            },
        }));
        let effect_id = format!("eff_golden_write_{idempotency}");
        let target_ref = serde_json::json!({
            "capability_ref": {"kind": "CONNECTOR", "connection_id": "connection-route-1"},
            "target_digest": target_digest,
            "execution_method": "STRUCTURED_API",
            "effect_id": effect_id,
        });
        let action_digest = canonical_digest(&serde_json::json!({
            "task_id": "task-golden-admit",
            "attempt_id": "attempt-golden-admit",
            "action": "github.issues.comment.create",
            "target": target_ref,
            "scope_digest": scope_digest,
        }));
        let mut connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("open db");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk");
        let tx = connection.transaction().expect("seed tx");
        tx.execute_batch(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES ('runtime-local','{}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL',NULL,'{}','2026-11-30T00:00:00Z',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES ('incarnation-local','runtime-local','2026-11-30T00:00:00Z','0.1',0,'READY','2026-11-30T00:00:00Z',1);
             UPDATE runtimes SET current_incarnation_id='incarnation-local' WHERE runtime_id='runtime-local';
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES ('rwb-golden-admit','runtime-local','workspace-conn-route','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1);
             INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES ('profile-golden-admit','OPENCODE','OpenCode','2026-11-30T00:00:00Z');
             INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,protocol_version,capabilities_json) VALUES ('endpoint-golden-admit','profile-golden-admit','ACP','PROCESS_ADAPTER','1','{}');
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES ('binding-golden-admit','workspace-conn-route','profile-golden-admit','runtime-local','{}','{}',1,1,'2026-11-30T00:00:00Z',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES ('task-golden-admit','workspace-conn-route',1,1,'RUNNING','binding-golden-admit','NORMAL','{}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-golden-admit','workspace-conn-route',1,'[]','Write a comment.','[]','[]','[]','[]','[]','[]','{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}','[]','\"AUTO\"','{}','2026-11-30T00:00:00Z','{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"2026-11-30T00:00:00Z\"}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version) VALUES ('planner-golden-admit','workspace-conn-route','TASK_PLANNING','task-golden-admit',1,NULL,'binding-golden-admit','endpoint-golden-admit','runtime-local','incarnation-local','CLOSED','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',3);
             INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-golden-admit',1,1,'planner-golden-admit',NULL,'[]','2026-11-30T00:00:00Z');
             INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-golden-admit','task-golden-admit',1,'write','Write','Post comment','[]','[]','[]','RUNNING','attempt-golden-admit','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2);
             INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at,version) VALUES ('environment-golden-admit','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','workspace-conn-route','task-golden-admit','attempt-golden-admit','ATTEMPT_PRIVATE','attempt-golden-admit-environment','incarnation-local','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]','{\"cpu_millis\":1000,\"memory_bytes\":1048576,\"storage_bytes\":1073741824,\"max_processes\":null,\"max_lifetime_seconds\":null}','{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}','{\"max_wall_time_ms\":60000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":null,\"max_concurrency\":1}','EXCLUDED','{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"CONTAINER\",\"network\":\"NONE\",\"write_scope\":{\"workspace_id\":\"workspace-conn-route\",\"resource_ids\":[]}}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1);
             INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,agent_session_id,capability_grant_ids_json,execution_lease_id,failover_class,status,created_at,version) VALUES ('attempt-golden-admit','task-golden-admit','step-golden-admit','binding-golden-admit','runtime-local','incarnation-local','environment-golden-admit','session-golden-admit','[]','lease-golden-admit','SAFE_PORTABLE','RUNNING','2026-11-30T00:00:00Z',2);
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id) VALUES ('session-golden-admit','workspace-conn-route','ATTEMPT_EXECUTION','task-golden-admit',1,'attempt-golden-admit','binding-golden-admit','endpoint-golden-admit','runtime-local','incarnation-local','ACTIVE','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2,'environment-golden-admit');
             INSERT INTO execution_leases(lease_id,task_id,step_id,attempt_id,runtime_id,runtime_incarnation_id,epoch,issuer_key_version,fencing_token_digest,state,checkpoint_ref_json,acquired_at,renew_by,expires_at,version) VALUES ('lease-golden-admit','task-golden-admit','step-golden-admit','attempt-golden-admit','runtime-local','incarnation-local',1,1,'sha256:0000000000000000000000000000000000000000000000000000000000000000','ACTIVE',NULL,'2026-11-30T00:00:00Z','2099-01-01T00:00:00Z','2099-01-01T00:00:00Z',1);",
        )
        .expect("seed attempt chain");
        tx.execute(
            "INSERT INTO approvals(
                approval_id, task_id, requested_by_attempt, kind, action_summary, target_ref_json,
                scope_digest, action_digest, risk, required_assurance, status,
                requested_at, resolved_by_json, resolved_at, version
             ) VALUES (
                'approval-golden-admit', 'task-golden-admit', 'attempt-golden-admit',
                'github.issues.comment.create', 'Post approved issue comment',
                ?1, ?2, ?3, 'SENSITIVE', 'APPROVE_SENSITIVE', 'APPROVED',
                '2026-11-30T00:00:00Z',
                '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                '2026-11-30T00:01:00Z', 2
             )",
            rusqlite::params![target_ref.to_string(), scope_digest, action_digest],
        )
        .expect("seed approval");
        tx.commit().expect("seed commit");
        drop(connection);

        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("reopen store for grant");
        let connections = storage_sqlite::SqliteConnectionStore::new(store);
        let issued = connections
            .issue_connector_write_grant(
                workspace_id,
                "principal-1",
                "connection-route-1",
                "task-golden-admit",
                "attempt-golden-admit",
                "octo",
                "hello",
                &format!("req-golden-admit-grant-{idempotency}"),
                "grant-golden-admit",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("issue write grant");
        assert_eq!(issued.capability_grant_id, "grant-golden-admit");
        (invocation_id, effect_id, action_digest)
    }

    #[tokio::test]
    async fn golden_write_attempt_admission_posts_and_acknowledges_effect() {
        let fake: crate::brokered_http::FakeBrokerExchange =
            std::sync::Arc::new(|_method, _url, _purpose, _headers, _body| {
                Box::pin(async move {
                    Ok(crate::brokered_http::BrokeredHttpResponse {
                        status: 201,
                        headers: reqwest::header::HeaderMap::new(),
                        body: br#"{"id":424242}"#.to_vec(),
                    })
                })
            });
        let (router, directory, workspace_id) = test_router_with_fake_broker(fake);
        let idempotency = "idem-golden-admit-ok";
        let (invocation_id, effect_id, _digest) =
            seed_attempt_golden_write(&directory, &workspace_id, idempotency);
        assert_eq!(invocation_id, format!("inv_golden_write_{idempotency}"));

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        let status = write.status();
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024).await.expect("body");
        assert_eq!(status, StatusCode::OK, "body: {}", String::from_utf8_lossy(&body));
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["comment_id"], 424242);
        assert_eq!(json["effect_id"], effect_id);
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id=?1",
                [&effect_id],
                |row| row.get(0),
            )
            .expect("effect row");
        assert_eq!(effect_state, "ACKNOWLEDGED");
        let uses: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM approval_uses WHERE approval_id='approval-golden-admit'",
                [],
                |row| row.get(0),
            )
            .expect("count uses");
        assert_eq!(uses, 1);
    }

    #[tokio::test]
    async fn golden_write_attempt_admission_transport_failure_marks_ambiguous() {
        let fake: crate::brokered_http::FakeBrokerExchange =
            std::sync::Arc::new(|_method, _url, _purpose, _headers, _body| {
                Box::pin(async move {
                    Err(crate::brokered_http::BrokeredHttpError::Transport(
                        "boom".to_owned(),
                    ))
                })
            });
        let (router, directory, workspace_id) = test_router_with_fake_broker(fake);
        let idempotency = "idem-golden-admit-err";
        let (_invocation_id, effect_id, _digest) =
            seed_attempt_golden_write(&directory, &workspace_id, idempotency);

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::SERVICE_UNAVAILABLE);
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id=?1",
                [&effect_id],
                |row| row.get(0),
            )
            .expect("effect row");
        assert_eq!(effect_state, "AMBIGUOUS");
    }

    #[tokio::test]
    async fn disconnect_revokes_then_golden_read_and_write_fail_closed() {
        let (router, _directory, workspace_id) = test_router();
        let mut disconnect = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-revoke-then-deny")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        disconnect.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        disconnect.extensions_mut().insert(AuthenticatedLocalPeer);
        let disconnect = router
            .clone()
            .oneshot(disconnect)
            .await
            .expect("disconnect");
        assert_eq!(disconnect.status(), StatusCode::OK);
        let disconnect_body = axum::body::to_bytes(disconnect.into_body(), 64 * 1024)
            .await
            .expect("body");
        let disconnect_json: serde_json::Value =
            serde_json::from_slice(&disconnect_body).expect("json");
        assert_eq!(disconnect_json["status"], "REVOKED");
        assert_eq!(
            disconnect_json["remote_revocation"],
            "OWNER_ACTION_REQUIRED"
        );

        let mut read = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-read")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-read-after-revoke")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello"}"#,
            ))
            .expect("request");
        read.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        read.extensions_mut().insert(AuthenticatedLocalPeer);
        let read = router.clone().oneshot(read).await.expect("golden read");
        assert_eq!(read.status(), StatusCode::CONFLICT);

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-write-after-revoke")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::CONFLICT);
        assert_eq!(write.headers()[header::CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn golden_write_route_enforces_trust_policy_engine_before_dispatch() {
        let (router, _directory, workspace_id) = test_router();

        // Without Needs You Approval, PolicyEngine::core_v1() yields RequireApproval
        // and the route fails closed before token resolve or brokered POST.
        let mut unapproved = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-policy-unapproved")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        unapproved.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        unapproved.extensions_mut().insert(AuthenticatedLocalPeer);
        let response = router.oneshot(unapproved).await.expect("golden write");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["code"], "APPROVAL_REQUIRED");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Needs You Approval"),
            "expected PolicyEngine RequireApproval gate, got {json}"
        );
    }
}
