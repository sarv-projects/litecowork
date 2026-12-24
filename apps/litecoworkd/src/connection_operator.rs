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

include!("connection_operator_parts/part01.rs");
