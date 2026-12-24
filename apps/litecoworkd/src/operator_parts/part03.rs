fn resource_locations_response(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    headers: &HeaderMap,
    resource_id: &str,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(headers)?;
    ensure_workspace_owner_for(store, principal_id, &workspace_id)?;
    let locations = store
        .list_resource_locations(&workspace_id, resource_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource locations are unavailable",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Resource is unavailable",
            )
        })?;
    let mut response = Json(locations).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

#[cfg(test)]
mod resource_location_response_tests {
    use super::resource_locations_response;
    use axum::{
        body::to_bytes,
        http::{HeaderMap, HeaderValue, StatusCode, header},
    };
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::{fs, sync::Arc, time::Duration};
    use storage_core::{BlobPurpose, StoreError};
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
        WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    const OWNER: &str = "location-route-owner";
    const FOREIGN_PRINCIPAL: &str = "location-route-foreign";
    const WORKSPACE_A: &str = "location-route-workspace-a";
    const WORKSPACE_B: &str = "location-route-workspace-b";
    const RESOURCE_B: &str = "location-route-resource-b";
    const RESOURCE_EMPTY: &str = "location-route-resource-empty";
    const REVISION_B: &str = "location-route-revision-b";
    const LOCATION_B: &str = "location-route-location-b";
    const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const NOW: &str = "2026-10-10T10:00:00Z";

    #[derive(Clone)]
    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([37_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown test key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        store: SqliteWorkspaceStore,
    }

    fn event(event_id: &str) -> EventContext {
        EventContext {
            event_id: event_id.to_owned(),
            origin_runtime_id: "location-route-runtime".to_owned(),
            hlc_timestamp: NOW.to_owned(),
            correlation_id: format!("correlation-{event_id}"),
            causation_id: None,
            recorded_at: NOW.to_owned(),
        }
    }

    fn workspace_headers(workspace_id: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-workspace-id",
            HeaderValue::from_str(workspace_id).expect("valid test Workspace header"),
        );
        headers
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().expect("temporary fixture directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                .expect("private fixture directory");
        }
        let database = directory.path().join("state.sqlite3");
        let blobs = Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys));
        let store = SqliteWorkspaceStore::open(
            &database,
            blobs,
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        for (workspace_id, event_id) in [
            (WORKSPACE_A, "location-route-workspace-a-created"),
            (WORKSPACE_B, "location-route-workspace-b-created"),
        ] {
            WorkspaceService::new(store.clone())
                .create(CreateWorkspace {
                    workspace_id: workspace_id.to_owned(),
                    name: format!("Location route {workspace_id}"),
                    owner_principal_id: OWNER.to_owned(),
                    event: event(event_id),
                })
                .expect("Workspace commits");
        }

        let mut connection = Connection::open(&database).expect("fixture database opens");
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .expect("foreign keys enabled");
        let transaction = connection.transaction().expect("fixture transaction");
        transaction
            .execute(
                "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,current_revision_id,sensitivity,context_document_json,provenance_json,created_at,updated_at,version)
                 VALUES (?1,?2,'FILE','{}','private-name.txt',?3,'PERSONAL',NULL,'{}',?4,?4,1)",
                rusqlite::params![RESOURCE_B, WORKSPACE_B, REVISION_B, NOW],
            )
            .expect("Resource fixture");
        transaction
            .execute(
                "INSERT INTO resource_revisions(resource_revision_id,resource_id,content_digest,size_bytes,media_type,observed_at,created_by_json)
                 VALUES (?1,?2,?3,12,'text/plain',?4,'{}')",
                rusqlite::params![REVISION_B, RESOURCE_B, DIGEST, NOW],
            )
            .expect("revision fixture");
        transaction
            .execute(
                "INSERT INTO resource_locations(location_id,resource_id,provider_ref,locator_ref_id,availability,writable,observed_revision_id,observed_digest,observed_at,last_checked_at)
                 VALUES (?1,?2,'private-provider-ref','opaque-private-locator','AVAILABLE',0,?3,?4,?5,?5)",
                rusqlite::params![LOCATION_B, RESOURCE_B, REVISION_B, DIGEST, NOW],
            )
            .expect("location fixture");
        transaction
            .execute(
                "INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,current_revision_id,sensitivity,context_document_json,provenance_json,created_at,updated_at,version)
                 VALUES (?1,?2,'FILE','{}','empty.txt',NULL,'PERSONAL',NULL,'{}',?3,?3,1)",
                rusqlite::params![RESOURCE_EMPTY, WORKSPACE_B, NOW],
            )
            .expect("Resource without locations fixture");
        transaction.commit().expect("fixture commits");
        Fixture {
            _directory: directory,
            store,
        }
    }

    #[tokio::test]
    async fn resource_location_response_authorizes_scopes_and_is_noncacheable_public_json() {
        let fixture = fixture();
        let missing_workspace =
            resource_locations_response(&fixture.store, OWNER, &HeaderMap::new(), RESOURCE_B)
                .expect_err("Workspace must be explicit");
        assert_eq!(missing_workspace.status(), StatusCode::BAD_REQUEST);

        let forbidden = resource_locations_response(
            &fixture.store,
            FOREIGN_PRINCIPAL,
            &workspace_headers(WORKSPACE_B),
            RESOURCE_B,
        )
        .expect_err("foreign principal cannot read a Workspace");
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

        let hidden = resource_locations_response(
            &fixture.store,
            OWNER,
            &workspace_headers(WORKSPACE_A),
            RESOURCE_B,
        )
        .expect_err("Resource outside selected Workspace is hidden");
        assert_eq!(hidden.status(), StatusCode::NOT_FOUND);

        let missing_resource = resource_locations_response(
            &fixture.store,
            OWNER,
            &workspace_headers(WORKSPACE_B),
            "missing-location-route-resource",
        )
        .expect_err("absent Resource is not disclosed as an empty list");
        assert_eq!(missing_resource.status(), StatusCode::NOT_FOUND);

        let response = resource_locations_response(
            &fixture.store,
            OWNER,
            &workspace_headers(WORKSPACE_B),
            RESOURCE_B,
        )
        .expect("owner reads Resource location");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = to_bytes(response.into_body(), 4096)
            .await
            .expect("small location response");
        let actual: Value = serde_json::from_slice(&body).expect("location JSON");
        assert_eq!(
            actual,
            json!([{
                "location_id": LOCATION_B,
                "resource_id": RESOURCE_B,
                "runtime_id": null,
                "environment_id": null,
                "connection_id": null,
                "availability": "AVAILABLE",
                "writable": false,
                "observed_revision_id": REVISION_B,
                "observed_digest": DIGEST,
                "observed_at": NOW,
                "last_checked_at": NOW,
                "freshness": "CURRENT"
            }])
        );
        let serialized = serde_json::to_string(&actual).expect("response JSON serializes");
        assert!(!serialized.contains("private-provider-ref"));
        assert!(!serialized.contains("opaque-private-locator"));
        assert!(!serialized.contains("locator_ref_id"));
        assert!(!serialized.contains("provider_ref"));

        let empty_response = resource_locations_response(
            &fixture.store,
            OWNER,
            &workspace_headers(WORKSPACE_B),
            RESOURCE_EMPTY,
        )
        .expect("owner reads Resource with no committed locations");
        assert_eq!(empty_response.status(), StatusCode::OK);
        assert_eq!(
            empty_response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = to_bytes(empty_response.into_body(), 4096)
            .await
            .expect("small empty location response");
        assert_eq!(body.as_ref(), b"[]");
    }
}

/// Owner-only revocation/restoration. This transition fences new content-read
/// admissions through the Resource status check; it does not claim to stop a native
/// AgentSession that may already have received this content.
async fn set_context_document_status(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
    Json(body): Json<SetContextDocumentStatusBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    // Keep the principal/Workspace ownership check here, but let ResourceService and
    // SQLite resolve an existing idempotency receipt before rejecting a new mutation
    // against an archived Workspace.
    ensure_workspace_owner(&state, &workspace_id)?;
    let target_status = parse_context_document_owner_status(&body.status).ok_or_else(|| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Only ACTIVE and REVOKED ContextDocument status transitions are currently available",
        )
    })?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument status update could not be initialized",
        )
    })?;
    let event = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument status update could not be initialized",
        )
    })?;
    let command = SetContextDocumentStatusCommand {
        workspace_id,
        resource_id,
        principal_id: state.principal_id.clone(),
        request_id,
        expected_version,
        target_status,
        event,
    };
    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        ResourceService::new(store).set_context_document_status(command)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument status update did not complete",
        )
    })?
    .map_err(|error| match error {
        StoreError::NotFound => operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "ContextDocument is unavailable",
        ),
        StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_CONFLICT",
            "ContextDocument status or Resource version changed; reload and retry",
        ),
        StoreError::Invalid(message) if message.contains("archived Workspace") => operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces are read-only",
        ),
        StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "ContextDocument status request is invalid",
        ),
        StoreError::Integrity(_) => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "ContextDocument status could not be verified",
        ),
        _ => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "ContextDocument status storage is unavailable",
        ),
    })?;
    let mut response = Json(committed.resource).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Owner admission seals the local target manifest and stores its exact replay response.
async fn begin_context_document_deletion(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        != Some("application/json")
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "ContextDocument deletion requires application/json",
        ));
    }
    let request: Value = serde_json::from_slice(&body).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "ContextDocument deletion request must be an empty JSON object",
        )
    })?;
    if !request.as_object().is_some_and(serde_json::Map::is_empty) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "ContextDocument deletion request must be an empty JSON object",
        ));
    }
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument deletion could not be initialized",
        )
    })?;
    let event = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument deletion could not be initialized",
        )
    })?;
    let command = BeginContextDocumentPurge {
        workspace_id,
        resource_id,
        principal_id: state.principal_id.clone(),
        request_id,
        expected_version,
        event,
    };
    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        ResourceService::new(store).begin_context_document_purge(command)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument deletion did not complete",
        )
    })?
    .map_err(context_document_deletion_store_error)?;
    let mut response = (StatusCode::ACCEPTED, Json(committed.status)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn get_context_document_deletion(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let principal_id = state.principal_id.clone();
    let store = state.store.clone();
    let status = tokio::task::spawn_blocking(move || {
        ResourceService::new(store).get_context_document_deletion_status(
            &workspace_id,
            &resource_id,
            &principal_id,
        )
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "ContextDocument deletion status could not be read",
        )
    })?
    .map_err(context_document_deletion_store_error)?
    .ok_or_else(|| {
        operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "ContextDocument is unavailable",
        )
    })?;
    let mut response = Json(status).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn context_document_deletion_store_error(error: StoreError) -> Response {
    match error {
        StoreError::NotFound => operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "ContextDocument is unavailable",
        ),
        StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_CONFLICT",
            "ContextDocument deletion or Resource version changed; reload and retry",
        ),
        StoreError::Invalid(message) if message.contains("archived Workspace") => operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces are read-only",
        ),
        StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "ContextDocument deletion request is invalid",
        ),
        StoreError::Integrity(_) => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "ContextDocument deletion could not be verified",
        ),
        _ => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "ContextDocument deletion storage is unavailable",
        ),
    }
}

fn parse_context_document_owner_status(value: &str) -> Option<ContextDocumentOwnerStatus> {
    match value {
        "ACTIVE" => Some(ContextDocumentOwnerStatus::Active),
        "REVOKED" => Some(ContextDocumentOwnerStatus::Revoked),
        _ => None,
    }
}

async fn get_resource_upload(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(upload_id): Path<String>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let store = state.store.clone();
    let session = tokio::task::spawn_blocking(move || store.get(&workspace_id, &upload_id))
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Upload progress is unavailable",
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
    let mut response = Json(session).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn expire_due_upload_sessions(state: &ApiState) {
    let now = match time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
    {
        Ok(value) => value,
        Err(_) => return,
    };
    let store = state.store.clone();
    let now_for_expiry = now.clone();
    let sessions =
        match tokio::task::spawn_blocking(move || store.list_expired(&now_for_expiry, 100)).await {
            Ok(Ok(sessions)) => sessions,
            _ => {
                eprintln!("litecoworkd: expired upload-session scan deferred; it will retry");
                Vec::new()
            }
        };
    for session in sessions {
        let _ = expire_upload_if_due(state, session).await;
    }

    // ResourceUploadStore serializes the claim and reference check with chunk receipt
    // transactions. The daemon process lock guarantees a single periodic collector;
    // durable DELETING fences let the next daemon incarnation retry after a crash.
    let store = state.store.clone();
    let upload_gc_now = now.clone();
    let collected =
        tokio::task::spawn_blocking(move || store.collect_orphan_chunks(&upload_gc_now, 100)).await;
    if !matches!(collected, Ok(Ok(_))) {
        // Keep cleanup failure non-fatal. Any claimed object stays fenced and is retried
        // by the next bounded sweep; uploads and other Operator requests continue.
        eprintln!("litecoworkd: encrypted upload-chunk cleanup deferred; it will retry");
    }

    // The domain reconciler invokes both collectors once, then conditionally records
    // exact target receipts. Each potential event gets its own fresh identity.
    let store = state.store.clone();
    let runtime_id = state.runtime_id.clone();
    let reconciled = tokio::task::spawn_blocking(move || {
        ResourceService::new(store).reconcile_context_document_purges(&now, 100, || {
            let correlation_id = new_id("cor").map_err(|_| {
                StoreError::Invalid("could not create purge event identity".to_owned())
            })?;
            let event = event_context(&runtime_id, &correlation_id).map_err(|_| {
                StoreError::Invalid("could not create purge event context".to_owned())
            })?;
            Ok(ContextDocumentStatusEventContext {
                event_id: event.event_id,
                origin_runtime_id: event.origin_runtime_id,
                hlc_timestamp: event.hlc_timestamp,
                correlation_id: event.correlation_id,
                causation_id: event.causation_id,
                recorded_at: event.recorded_at,
            })
        })
    })
    .await;
    match reconciled {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            let category = match error {
                StoreError::Integrity(_) | StoreError::CorruptSchema(_) => "integrity failure",
                StoreError::Invalid(_) => "invalid reconciliation state",
                StoreError::Conflict { .. } => "concurrent state change",
                _ => "storage or provider failure",
            };
            eprintln!(
                "litecoworkd: ContextDocument purge reconciliation deferred ({category}); it will retry"
            );
        }
        Err(_) => eprintln!(
            "litecoworkd: ContextDocument purge reconciliation task failed; it will retry"
        ),
    }
}

async fn put_resource_upload_chunk(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path((upload_id, chunk_index)): Path<(String, u64)>,
    body: Bytes,
) -> Result<StatusCode, Response> {
    const MAX_CHUNK: usize = 4 * 1024 * 1024;
    if body.is_empty() || body.len() > MAX_CHUNK {
        return Err(operator_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Upload chunks must contain between 1 byte and 4 MiB",
        ));
    }
    let workspace_id = selected_workspace(&headers)?;
    let workspace = ensure_workspace_owner(&state, &workspace_id)?;
    let request_id = idempotency_key(&headers)?;
    let content_range = headers
        .get(header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Content-Range is invalid",
            )
        })?;
    let supplied_digest = headers
        .get("x-chunk-sha256")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Chunk digest is invalid",
            )
        })?;
    if sha256_digest(&body) != format!("sha256:{supplied_digest}") {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INTEGRITY_FAILURE",
            "Chunk digest does not match its content",
        ));
    }
    let store = state.store.clone();
    let scoped_workspace = workspace_id.clone();
    let lookup_upload_id = upload_id.clone();
    let found =
        tokio::task::spawn_blocking(move || store.get(&scoped_workspace, &lookup_upload_id))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Upload session is unavailable",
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
    if found.workspace_id != workspace_id {
        return Err(operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Upload session is unavailable",
        ));
    }
    let receipt_request = ResourceUploadChunkReceiptRequest {
        workspace_id: workspace_id.clone(),
        upload_id: upload_id.clone(),
        request_id: request_id.to_owned(),
        chunk_index,
        content_range: ResourceUploadContentRange {
            start_offset: content_range.0,
            end_offset_inclusive: content_range.1,
            total_size_bytes: content_range.2,
        },
        sha256: format!("sha256:{supplied_digest}"),
    };
    let store = state.store.clone();
    let exact_receipt =
        tokio::task::spawn_blocking(move || store.get_chunk_receipt(&receipt_request))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Upload receipt is unavailable",
                )
            })?
            .map_err(upload_store_error)?;
    if exact_receipt {
        return Ok(StatusCode::NO_CONTENT);
    }
    if workspace.status != "ACTIVE" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces are read-only",
        ));
    }
    let received_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Chunk could not be accepted",
            )
        })?;
    let found = expire_upload_if_due(&state, found).await?;
    if found.state == ResourceUploadState::Expired {
        return Err(operator_error(
            StatusCode::GONE,
            "UPLOAD_EXPIRED",
            "Upload session has expired",
        ));
    }
    let chunk = ResourceUploadChunkInput {
        upload_id: upload_id.clone(),
        chunk_index,
        request_id: request_id.to_owned(),
        content_range: ResourceUploadContentRange {
            start_offset: content_range.0,
            end_offset_inclusive: content_range.1,
            total_size_bytes: content_range.2,
        },
        sha256: format!("sha256:{supplied_digest}"),
        content: body.to_vec(),
        received_at,
        lifecycle_event: {
            let correlation_id = new_id("cor").map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Chunk transfer could not be initialized",
                )
            })?;
            let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Chunk transfer could not be initialized",
                )
            })?;
            storage_core::EventDraft {
                event_id: context.event_id,
                workspace_id: workspace_id.clone(),
                entity_type: "ResourceUpload".to_owned(),
                entity_id: upload_id.clone(),
                origin_runtime_id: context.origin_runtime_id,
                entity_revision: found.version.saturating_add(1),
                hlc_timestamp: context.hlc_timestamp,
                correlation_id: context.correlation_id,
                causation_id: None,
                schema_version: 1,
                event_type: "resource.upload.status.changed.v1".to_owned(),
                payload: json!({}),
                recorded_at: context.recorded_at,
            }
        },
    };
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.put_chunk(chunk))
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Chunk transfer did not complete",
            )
        })?
        .map_err(upload_store_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn commit_resource_upload(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(upload_id): Path<String>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let workspace = ensure_workspace_owner(&state, &workspace_id)?;
    let request_id = idempotency_key(&headers)?;
    let store = state.store.clone();
    let scoped_workspace = workspace_id.clone();
    let scoped_upload_id = upload_id.clone();
    let session =
        tokio::task::spawn_blocking(move || store.get(&scoped_workspace, &scoped_upload_id))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Upload session is unavailable",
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
    if session.state == ResourceUploadState::Committed {
        let committed = state
            .store
            .resolve_commit_receipt(&state.principal_id, &request_id, &session)
            .map_err(|error| match error {
                storage_core::StoreError::IdempotencyConflict => operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Idempotency-Key was reused with a different upload commit request",
                ),
                error => upload_store_error(error),
            })?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::CONFLICT,
                    "RESOURCE_CONFLICT",
                    "The committed upload has no replayable receipt; review the Resource before retrying",
                )
            })?;
        let correlation_id = committed.event.correlation_id.clone();
        let mut response = (
            StatusCode::CREATED,
            Json(CommittedResourceResponse {
                resource: committed.resource,
                revision: committed.revision,
                event: committed.event,
            }),
        )
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        if let Ok(value) = header::HeaderValue::from_str(&correlation_id) {
            response
                .headers_mut()
                .insert(header::HeaderName::from_static("x-correlation-id"), value);
        }
        return Ok(response);
    }
    if workspace.status != "ACTIVE" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces are read-only",
        ));
    }
    let session = expire_upload_if_due(&state, session).await?;
    if session.state == ResourceUploadState::Expired {
        return Err(operator_error(
            StatusCode::GONE,
            "UPLOAD_EXPIRED",
            "Upload session has expired",
        ));
    }
    if session.state == ResourceUploadState::Failed {
        return Err(operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INTEGRITY_FAILURE",
            "Upload content failed verification; start a new upload",
        ));
    }
    let expected_digest = session.expected_digest.as_deref().ok_or_else(|| {
        operator_error(StatusCode::CONFLICT, "RESOURCE_CONFLICT", "This older upload has no whole-file digest and cannot be safely resumed or committed; start a new upload")
    })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource commit could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource commit could not be initialized",
        )
    })?;
    let revision_upload = session.resource_id.is_some();
    let resource_id = match session.resource_id.as_deref() {
        Some(resource_id) => resource_id.to_owned(),
        None => new_id("res").map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource commit could not be initialized",
            )
        })?,
    };
    let revision_id = new_id("rrev").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource commit could not be initialized",
        )
    })?;
    let resource = if revision_upload {
        let current = state
            .store
            .get_resource_record(&workspace_id, &resource_id)
            .map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Resource is unavailable",
                )
            })?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Resource is unavailable",
                )
            })?;
        if Some(current.version) != session.expected_resource_version
            || current.display_name != session.display_name
        {
            return Err(operator_error(
                StatusCode::CONFLICT,
                "RESOURCE_CONFLICT",
                "Resource changed after this revision upload was created",
            ));
        }
        ResourceRecord {
            current_revision_id: Some(revision_id.clone()),
            updated_at: context.recorded_at.clone(),
            version: current.version.checked_add(1).ok_or_else(|| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Resource version overflow",
                )
            })?,
            ..current
        }
    } else {
        let mut provenance = json!({"source_inputs":[], "transformations":[], "tool_reports":[]});
        if let Some(folder_import) = &session.folder_import {
            provenance["folder_import"] = json!({"relative_path": folder_import.relative_path});
        }
        ResourceRecord {
            resource_id: resource_id.clone(),
            workspace_id: workspace_id.clone(),
            kind: "FILE".to_owned(),
            provider_identity: json!({"provider_instance_id":"litecowork.local-upload", "stable_object_id":resource_id, "identity_confidence":"WEAK"}),
            identity_digest: None,
            display_name: session.display_name.clone(),
            current_revision_id: Some(revision_id.clone()),
            sensitivity: "PERSONAL".to_owned(),
            provenance,
            created_at: context.recorded_at.clone(),
            updated_at: context.recorded_at.clone(),
            version: 1,
        }
    };
    let revision = ResourceRevisionRecord {
        resource_revision_id: revision_id.clone(),
        resource_id: resource_id.clone(),
        parent_revision_ids: session.parent_revision_ids.clone(),
        provider_revision: None,
        content_digest: Some(expected_digest.to_owned()),
        size_bytes: Some(session.expected_size_bytes),
        media_type: Some(session.media_type.clone()),
        observed_at: context.recorded_at.clone(),
        created_by: json!({"principal_id":state.principal_id.clone(), "kind":"USER"}),
    };
    let event = storage_core::EventDraft {
        event_id: context.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "Resource".to_owned(),
        entity_id: resource_id.clone(),
        origin_runtime_id: context.origin_runtime_id,
        entity_revision: resource.version,
        hlc_timestamp: context.hlc_timestamp,
        correlation_id: context.correlation_id.clone(),
        causation_id: None,
        schema_version: 1,
        event_type: (if revision_upload {
            "resource.revision.created.v1"
        } else if session.folder_import.is_some() {
            "resource.created.v2"
        } else {
            "resource.created.v1"
        })
        .to_owned(),
        payload: if revision_upload {
            json!({"resource_id":resource_id, "resource_revision_id":revision_id, "parent_revision_ids":revision.parent_revision_ids, "content_digest":expected_digest, "size_bytes":session.expected_size_bytes, "media_type":session.media_type, "created_by":revision.created_by, "aggregate_version":resource.version})
        } else {
            json!({"resource_id":resource_id, "workspace_id":workspace_id, "kind":"FILE", "provenance":resource.provenance.clone(), "aggregate_version":1})
        },
        recorded_at: context.recorded_at,
    };
    let upload_status_event = if session.state == ResourceUploadState::ContentReceived {
        let lifecycle_context =
            event_context(&state.runtime_id, &correlation_id).map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Resource commit could not be initialized",
                )
            })?;
        let aggregate_version = session.version.checked_add(1).ok_or_else(|| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource commit could not be initialized",
            )
        })?;
        Some(storage_core::EventDraft {
            event_id: lifecycle_context.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "ResourceUpload".to_owned(),
            entity_id: session.upload_id.clone(),
            origin_runtime_id: lifecycle_context.origin_runtime_id,
            entity_revision: aggregate_version,
            hlc_timestamp: lifecycle_context.hlc_timestamp,
            correlation_id: lifecycle_context.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "resource.upload.status.changed.v1".to_owned(),
            payload: json!({
                "upload_id": session.upload_id,
                "from": "CONTENT_RECEIVED",
                "to": "COMMITTED",
                "resource_id": resource_id,
                "aggregate_version": aggregate_version
            }),
            recorded_at: lifecycle_context.recorded_at,
        })
    } else {
        None
    };
    let upload_failure_event = if session.state == ResourceUploadState::ContentReceived {
        let lifecycle_context =
            event_context(&state.runtime_id, &correlation_id).map_err(|_| {
                operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Resource commit could not be initialized",
                )
            })?;
        let aggregate_version = session.version.checked_add(1).ok_or_else(|| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource commit could not be initialized",
            )
        })?;
        Some(storage_core::EventDraft {
            event_id: lifecycle_context.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "ResourceUpload".to_owned(),
            entity_id: session.upload_id.clone(),
            origin_runtime_id: lifecycle_context.origin_runtime_id,
            entity_revision: aggregate_version,
            hlc_timestamp: lifecycle_context.hlc_timestamp,
            correlation_id: lifecycle_context.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "resource.upload.status.changed.v1".to_owned(),
            payload: json!({
                "upload_id": session.upload_id,
                "from": "CONTENT_RECEIVED",
                "to": "FAILED",
                "reason_code": "UPLOAD_CONTENT_INTEGRITY_FAILED",
                "aggregate_version": aggregate_version
            }),
            recorded_at: lifecycle_context.recorded_at,
        })
    } else {
        None
    };
    let store = state.store.clone();
    let upload_id = session.upload_id.clone();
    let request = WorkspaceCreateRequest {
        principal_id: state.principal_id.clone(),
        request_id: request_id.to_owned(),
        request_payload: json!({"operation":"resource.upload.commit.v1", "upload_id":session.upload_id.clone()}),
    };
    let committed = tokio::task::spawn_blocking(move || store.commit(request, &upload_id, resource, revision, event, upload_status_event, upload_failure_event)).await
        .map_err(|_| operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Resource commit did not complete"))?
        .map_err(|error| match error {
            storage_core::StoreError::IdempotencyConflict => operator_error(StatusCode::CONFLICT, "CONFLICT", "Idempotency-Key was reused with a different upload commit request"),
            storage_core::StoreError::Conflict { .. } if revision_upload => operator_error(StatusCode::CONFLICT, "RESOURCE_CONFLICT", "Resource changed while the revision was uploading; start a new revision upload from current heads"),
            storage_core::StoreError::Conflict { .. } => operator_error(StatusCode::CONFLICT, "RESOURCE_CONFLICT", "Resource commit conflicts with the current upload or Workspace state"),
            storage_core::StoreError::Invalid(message) if message.contains("ContextDocument is not active") => operator_error(StatusCode::CONFLICT, "CONTEXT_DOCUMENT_NOT_ACTIVE", "This ContextDocument is no longer active"),
            other => upload_store_error(other),
        })?;
    let correlation_id = committed.event.correlation_id.clone();
    let mut response = (
        StatusCode::CREATED,
        Json(CommittedResourceResponse {
            resource: committed.resource,
            revision: committed.revision,
            event: committed.event,
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

