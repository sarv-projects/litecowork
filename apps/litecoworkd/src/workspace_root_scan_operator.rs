use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use domain_workspace::{ScanWorkspaceRoot, WorkspaceRootService};
use serde::{Deserialize, Serialize};
use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "windows"))]
use storage_core::{
    LocalFileIdentityBindingRecord, LocalResourceLocationBindingRecord, ResourceLocationRecord,
    ResourceRecord, WorkspaceRootFileMembershipCandidate, WorkspaceRootFileObservation,
};
use storage_core::{
    RootObservationFreshness, RootObservationSearchRequest, WorkspaceRootObservationStore,
};
use storage_core::{
    StateStore, WorkspaceRootRevalidationBindings, WorkspaceRootScanResult, WorkspaceRootScanStatus,
};

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[derive(Debug)]
enum ScanBlockingError {
    Directory(crate::local_filesystem::LocalDirectoryError),
    DeadlineExceeded,
    IdentityUnavailable,
    RootChanged,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
static WORKSPACE_ROOT_SCAN_ADMISSION: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)));

#[cfg(any(target_os = "linux", target_os = "windows"))]
const MAX_SCAN_TIME: Duration = Duration::from_secs(8);
#[cfg(any(target_os = "linux", target_os = "windows"))]
// Reserve part of the total cooperative limit so TIME_LIMIT partials can still receive
// the mandatory saved-path identity fence before a summary is prepared.
const MAX_FINAL_IDENTITY_FENCE_TIME: Duration = Duration::from_secs(1);

pub(super) fn routes() -> Router<super::ApiState> {
    Router::new()
        .route(
            "/v1/workspace-roots/{workspace_root_id}/scan",
            post(scan_workspace_root),
        )
        .route(
            "/v1/workspace-roots/{workspace_root_id}/observations",
            get(search_workspace_root_observations),
        )
        // Folder scans and observed-file metadata are private Workspace/path state. Stamp
        // every response, including idempotency, version and admission failures, no-store.
        .route_layer(middleware::from_fn(root_scan_no_store))
}

async fn root_scan_no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RootObservationQuery {
    q: Option<String>,
    freshness: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootObservationCursor {
    version: u32,
    principal_id: String,
    workspace_id: String,
    workspace_root_id: String,
    expected_root_version: u64,
    runtime_id: String,
    runtime_incarnation_id: String,
    query: String,
    freshness: Option<String>,
    limit: usize,
    after_display_name: String,
    after_observation_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedRootObservationCursor {
    cursor: RootObservationCursor,
    integrity_tag: String,
}

#[derive(Serialize)]
struct RootObservationItem {
    observation_id: String,
    display_name: String,
    size_bytes: u64,
    modified_at: Option<String>,
    observed_at: String,
    freshness: &'static str,
    /// Canonical FILE Resource ID when the scan committed membership atomically.
    resource_id: Option<String>,
}

#[derive(Serialize)]
struct RootObservationPage {
    workspace_id: String,
    workspace_root_id: String,
    items: Vec<RootObservationItem>,
    next_cursor: Option<String>,
}

async fn search_workspace_root_observations(
    State(state): State<super::ApiState>,
    headers: HeaderMap,
    Path(workspace_root_id): Path<String>,
    query: Result<Query<RootObservationQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let workspace_id = super::selected_workspace(&headers)?;
    let expected_root_version = super::parse_if_match(&headers)?;
    let Query(query) = query.map_err(|_| observation_invalid())?;
    let limit = query.limit.unwrap_or(50);
    let search_text = query.q.unwrap_or_default();
    let freshness = query
        .freshness
        .as_deref()
        .map(parse_observation_freshness)
        .transpose()?;
    if workspace_root_id.trim().is_empty()
        || workspace_root_id.len() > 160
        || search_text.len() > 256
        || search_text.contains('\0')
        || !(1..=100).contains(&limit)
    {
        return Err(observation_invalid());
    }
    let after = query
        .cursor
        .as_deref()
        .map(|cursor| {
            decode_root_observation_cursor(
                cursor,
                &state,
                &workspace_id,
                &workspace_root_id,
                expected_root_version,
                &search_text,
                freshness,
                limit,
            )
        })
        .transpose()?;
    let request = RootObservationSearchRequest {
        owner_principal_id: state.principal_id.clone(),
        workspace_id: workspace_id.clone(),
        workspace_root_id: workspace_root_id.clone(),
        expected_root_version,
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        query: search_text.clone(),
        freshness,
        after_display_name: after
            .as_ref()
            .map(|cursor| cursor.after_display_name.clone()),
        after_observation_id: after
            .as_ref()
            .map(|cursor| cursor.after_observation_id.clone()),
        limit,
    };
    let records_store = state.store.clone();
    let mut records = tokio::task::spawn_blocking(move || {
        records_store.search_workspace_root_observations(request)
    })
    .await
    .map_err(|_| {
        super::operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })?
    .map_err(map_observation_store_error)?;
    let has_more = records.len() > limit;
    records.truncate(limit);
    let next_cursor = if has_more {
        records
            .last()
            .map(|record| {
                encode_root_observation_cursor(
                    &state,
                    RootObservationCursor {
                        version: 1,
                        principal_id: state.principal_id.clone(),
                        workspace_id: workspace_id.clone(),
                        workspace_root_id: workspace_root_id.clone(),
                        expected_root_version,
                        runtime_id: state.runtime_id.clone(),
                        runtime_incarnation_id: state.local_incarnation_id.clone(),
                        query: search_text,
                        freshness: freshness.map(|value| value.as_str().to_owned()),
                        limit,
                        after_display_name: record.display_name.clone(),
                        after_observation_id: record.observation_id.clone(),
                    },
                )
            })
            .transpose()?
    } else {
        None
    };
    let items = records
        .into_iter()
        .map(|record| RootObservationItem {
            observation_id: record.observation_id,
            display_name: record.display_name,
            size_bytes: record.size_bytes,
            modified_at: record.modified_at,
            observed_at: record.observed_at,
            freshness: record.freshness.as_str(),
            resource_id: record.resource_id,
        })
        .collect();
    let mut response = Json(RootObservationPage {
        workspace_id,
        workspace_root_id,
        items,
        next_cursor,
    })
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

fn parse_observation_freshness(value: &str) -> Result<RootObservationFreshness, Response> {
    match value {
        "CURRENT" => Ok(RootObservationFreshness::Current),
        "STALE" => Ok(RootObservationFreshness::Stale),
        "UNKNOWN" => Ok(RootObservationFreshness::Unknown),
        _ => Err(observation_invalid()),
    }
}

// Every argument is a distinct field of the cursor that must be re-bound and
// verified against the signed payload; a struct would only move the same checks.
#[allow(clippy::too_many_arguments)]
fn decode_root_observation_cursor(
    encoded: &str,
    state: &super::ApiState,
    workspace_id: &str,
    workspace_root_id: &str,
    expected_root_version: u64,
    query: &str,
    freshness: Option<RootObservationFreshness>,
    limit: usize,
) -> Result<RootObservationCursor, Response> {
    if encoded.is_empty() || encoded.len() > 4096 {
        return Err(observation_invalid());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| observation_invalid())?;
    let signed: SignedRootObservationCursor =
        serde_json::from_slice(&bytes).map_err(|_| observation_invalid())?;
    let expected_tag = root_observation_cursor_integrity_tag(state, &signed.cursor)?;
    if !cursor_tags_equal(&signed.integrity_tag, &expected_tag) {
        return Err(observation_invalid());
    }
    let cursor = signed.cursor;
    if cursor.version != 1
        || cursor.principal_id != state.principal_id
        || cursor.workspace_id != workspace_id
        || cursor.workspace_root_id != workspace_root_id
        || cursor.expected_root_version != expected_root_version
        || cursor.runtime_id != state.runtime_id
        || cursor.runtime_incarnation_id != state.local_incarnation_id
        || cursor.query != query
        || cursor.freshness != freshness.map(|value| value.as_str().to_owned())
        || cursor.limit != limit
        || cursor.after_display_name.is_empty()
        || cursor.after_display_name.len() > 1024
        || cursor.after_observation_id.len() != 71
        || !cursor.after_observation_id.starts_with("sha256:")
        || cursor.after_observation_id[7..]
            .bytes()
            .any(|byte| !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase())
    {
        return Err(observation_invalid());
    }
    Ok(cursor)
}

fn cursor_tags_equal(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

fn encode_root_observation_cursor(
    state: &super::ApiState,
    cursor: RootObservationCursor,
) -> Result<String, Response> {
    let signed = SignedRootObservationCursor {
        integrity_tag: root_observation_cursor_integrity_tag(state, &cursor)?,
        cursor,
    };
    serde_json::to_vec(&signed)
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .map_err(|_| {
            super::operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Folder search could not be completed",
            )
        })
}

fn root_observation_cursor_integrity_tag(
    state: &super::ApiState,
    cursor: &RootObservationCursor,
) -> Result<String, Response> {
    let payload = serde_json::to_vec(cursor).map_err(|_| {
        super::operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Folder search could not be completed",
        )
    })?;
    Ok(state.runtime_identity.keyed_pseudonym(
        "litecowork.operator.workspace-root-observation-cursor.v1",
        &payload,
    ))
}

fn observation_invalid() -> Response {
    super::operator_error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Folder search request is invalid",
    )
}

fn map_observation_store_error(error: storage_core::StoreError) -> Response {
    match error {
        storage_core::StoreError::NotFound => super::operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "WorkspaceRoot is unavailable",
        ),
        storage_core::StoreError::Invalid(_) => observation_invalid(),
        storage_core::StoreError::Conflict { .. } => super::operator_error(
            StatusCode::CONFLICT,
            "STALE_WORKSPACE_VERSION",
            "Folder state changed; refresh before searching",
        ),
        storage_core::StoreError::Busy => super::operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "BUSY",
            "Folder search is temporarily unavailable",
        ),
        _ => super::operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Folder search could not be completed",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyScanRequest {}

async fn scan_workspace_root(
    State(state): State<super::ApiState>,
    headers: HeaderMap,
    Path(workspace_root_id): Path<String>,
    Json(_body): Json<EmptyScanRequest>,
) -> Result<Response, Response> {
    let workspace_id = super::selected_workspace(&headers)?;
    if workspace_root_id.trim().is_empty() || workspace_root_id.len() > 160 {
        return Err(super::operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "WorkspaceRoot selection is invalid",
        ));
    }
    let workspace = {
        let preflight_store = state.store.clone();
        let preflight_workspace_id = workspace_id.clone();
        let preflight = tokio::task::spawn_blocking(move || {
            preflight_store.get_workspace(&preflight_workspace_id)
        })
        .await
        .map_err(|_| {
            super::operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?;
        map_workspace_preflight_result(preflight)?
    };
    if !workspace.is_some_and(|workspace| workspace.owner_principal_id == state.principal_id) {
        return Err(super::operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Workspace is unavailable",
        ));
    }
    let expected_version = super::parse_if_match(&headers)?;
    let request_id = super::idempotency_key(&headers)?;
    let command = ScanWorkspaceRoot {
        workspace_id: workspace_id.clone(),
        workspace_root_id: workspace_root_id.clone(),
        principal_id: state.principal_id.clone(),
        request_id,
        expected_version,
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
    };
    let receipt = {
        let receipt_store = state.store.clone();
        let receipt_command = command.clone();
        tokio::task::spawn_blocking(move || {
            WorkspaceRootService::new(receipt_store).get_scan_receipt(&receipt_command)
        })
        .await
        .map_err(|_| {
            super::operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(map_store_error)?
    };
    if let Some(result) = receipt {
        return Ok(no_store_json(result));
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (state, command);
        Err(super::operator_error(
            StatusCode::NOT_IMPLEMENTED,
            "SCAN_UNSUPPORTED_PLATFORM",
            "Metadata scanning is not available on this platform",
        ))
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        scan_local_root(state, command).await
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
async fn scan_local_root(
    state: super::ApiState,
    command: ScanWorkspaceRoot,
) -> Result<Response, Response> {
    use crate::local_filesystem::{
        LocalFileScanError, LocalFileScanLimits, LocalFileScanSummary, RuntimeIdentityKey,
    };
    #[cfg(target_os = "linux")]
    use crate::local_filesystem::{
        LocalDirectoryError, reopen_saved_directory_with_cancel, visit_regular_files_with_progress,
    };
    #[cfg(target_os = "windows")]
    use crate::local_filesystem::{reopen_saved_directory, visit_regular_files};
    use std::time::Instant;

    let candidate = {
        let candidate_store = state.store.clone();
        let candidate_command = command.clone();
        tokio::task::spawn_blocking(move || {
            WorkspaceRootService::new(candidate_store).get_scan_candidate(&candidate_command)
        })
        .await
        .map_err(|_| {
            super::operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(map_store_error)?
        .ok_or_else(|| {
            super::operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "WorkspaceRoot is unavailable",
            )
        })?
    };
    if candidate.root.workspace_id != command.workspace_id
        || candidate.root.workspace_root_id != command.workspace_root_id
        || candidate.root.version != command.expected_version
        || candidate.root.status != "ACTIVE"
        || candidate.location.availability != "AVAILABLE"
        || candidate.location.runtime_id != command.runtime_id
        || candidate.location.location_id != candidate.root.location_id
        || candidate.resource.resource_id != candidate.root.resource_id
        || candidate.resource.workspace_id != command.workspace_id
        || candidate
            .resource
            .provider_identity
            .get("provider_instance_id")
            .and_then(serde_json::Value::as_str)
            != Some("litecowork.local_filesystem")
    {
        return Err(super::operator_error(
            StatusCode::CONFLICT,
            "STALE_WORKSPACE_VERSION",
            "Folder state changed; refresh before scanning",
        ));
    }
    let (locator_binding, file_identity_binding) = match candidate.bindings {
        WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        } if locator.runtime_id == command.runtime_id
            && locator.runtime_incarnation_id == command.runtime_incarnation_id
            && file_identity.runtime_id == command.runtime_id
            && file_identity.runtime_incarnation_id == command.runtime_incarnation_id =>
        {
            (locator, file_identity)
        }
        _ => {
            return Err(super::operator_error(
                StatusCode::CONFLICT,
                "RESOURCE_IDENTITY_UNAVAILABLE",
                "The saved folder could not be verified. Check the folder or remove and add it again.",
            ));
        }
    };
    if locator_binding.location_id != candidate.root.location_id
        || file_identity_binding.location_id != candidate.root.location_id
        || locator_binding.locator_ref_id != candidate.location.locator_ref_id
    {
        return Err(super::operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_IDENTITY_UNAVAILABLE",
            "The saved folder could not be verified. Check the folder or remove and add it again.",
        ));
    }
    const MAX_ENTRIES: usize = storage_core::MAX_WORKSPACE_ROOT_SCAN_ENTRIES as usize;
    const MAX_LOCATOR_BYTES: usize = 1024 * 1024;
    let limits = LocalFileScanLimits::new(32, MAX_ENTRIES, MAX_LOCATOR_BYTES);
    let scan_permit = WORKSPACE_ROOT_SCAN_ADMISSION
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            super::operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "SCAN_UNAVAILABLE",
                "A folder scan is already using the available local scan capacity",
            )
        })?;
    let deadlines = ScanDeadlines::from_start(Instant::now());
    let private_locator = locator_binding.private_locator;
    let display_name = candidate.root.display_name.clone();
    let expected_identity_digest = candidate.resource.identity_digest.clone();
    let expected_keyed_identity = candidate
        .resource
        .provider_identity
        .get("file_identity")
        .cloned();
    let runtime_identity = state.runtime_identity.clone();
    let observed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            super::operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Folder scan response could not be prepared",
            )
        })?;
    let membership_workspace_id = command.workspace_id.clone();
    let membership_workspace_root_id = command.workspace_root_id.clone();
    let membership_runtime_id = command.runtime_id.clone();
    let membership_runtime_incarnation_id = command.runtime_incarnation_id.clone();
    let blocking = run_blocking_filesystem_work(move || {
        let _scan_permit = scan_permit;
        ensure_before_scan_deadline(deadlines.final_identity_fence)?;
        #[cfg(target_os = "linux")]
        let selection = reopen_saved_directory_with_cancel(&private_locator, &display_name, || {
            std::time::Instant::now() >= deadlines.final_identity_fence
        })
        .map_err(|error| match error {
            LocalDirectoryError::ScanDeadlineExceeded => ScanBlockingError::DeadlineExceeded,
            error => ScanBlockingError::Directory(error),
        })?;
        #[cfg(target_os = "windows")]
        let selection = reopen_saved_directory(&private_locator, &display_name)
            .map_err(ScanBlockingError::Directory)?;
        ensure_before_scan_deadline(deadlines.final_identity_fence)?;
        let live_identity = selection.identity();
        let (identity_digest, keyed_identity) = live_identity.keyed_projection(&runtime_identity);
        if !live_identity.matches_binding(&file_identity_binding)
            || expected_identity_digest.as_deref() != Some(identity_digest.as_str())
            || expected_keyed_identity.as_ref() != Some(&keyed_identity)
        {
            return Err(ScanBlockingError::IdentityUnavailable);
        }
        #[cfg(target_os = "linux")]
        match selection
            .revalidate_with_cancel(|| std::time::Instant::now() >= deadlines.final_identity_fence)
        {
            Ok(()) => {}
            Err(LocalDirectoryError::ScanDeadlineExceeded) => {
                return Err(ScanBlockingError::DeadlineExceeded);
            }
            Err(_) => return Err(ScanBlockingError::IdentityUnavailable),
        }
        #[cfg(target_os = "windows")]
        {
            ensure_before_scan_deadline(deadlines.final_identity_fence)?;
            if selection.revalidate().is_err() {
                return Err(ScanBlockingError::IdentityUnavailable);
            }
        }
        let mut progress = LocalFileScanSummary::default();
        let mut observations = Vec::new();
        let mut memberships = Vec::new();
        let mut record_entry = |entry: &crate::local_filesystem::LocalFileScanEntry| {
            let file_identity = entry.identity();
            #[cfg(target_os = "linux")]
            let (file_identity_material, raw_filesystem_instance_id, raw_file_id, platform_kind) = {
                let mut material = Vec::with_capacity(16);
                material.extend_from_slice(&file_identity.device_id().to_be_bytes());
                material.extend_from_slice(&file_identity.file_id().to_be_bytes());
                (
                    material,
                    file_identity.device_id().to_string(),
                    file_identity.file_id().to_string(),
                    "LINUX_DEVICE_INODE".to_owned(),
                )
            };
            #[cfg(target_os = "windows")]
            let (file_identity_material, raw_filesystem_instance_id, raw_file_id, platform_kind) = {
                let mut material = Vec::with_capacity(24);
                material.extend_from_slice(&file_identity.volume_serial_number().to_be_bytes());
                material.extend_from_slice(&file_identity.file_id());
                (
                    material,
                    format!("{:016x}", file_identity.volume_serial_number()),
                    hex::encode(file_identity.file_id()),
                    "WINDOWS_VOLUME_FILE_ID_128".to_owned(),
                )
            };
            let file_identity_digest = format!(
                "sha256:{}",
                runtime_identity.keyed_pseudonym(
                    "litecowork.local-filesystem.workspace-root-file.v1",
                    &file_identity_material,
                )
            );
            let observation_id = format!(
                "sha256:{}",
                runtime_identity.keyed_pseudonym(
                    "litecowork.local-filesystem.workspace-root-path.v1",
                    entry.relative_locator(),
                )
            );
            let relative_locator = entry.relative_locator().to_vec();
            let display_basename = entry.display_basename().to_owned();
            let modified_at = entry.modified_at().map(str::to_owned);
            let resource_material = format!("{membership_workspace_id}:{file_identity_digest}");
            let resource_id = format!(
                "res_file_{}",
                runtime_identity.keyed_pseudonym(
                    "litecowork.local-filesystem.workspace-root-resource.v1",
                    resource_material.as_bytes(),
                )
            );
            let location_pseudonym = root_file_location_pseudonym(
                &runtime_identity,
                &membership_workspace_root_id,
                &file_identity_digest,
                entry.relative_locator(),
            );
            let location_id = format!("loc_{location_pseudonym}");
            let locator_ref_id = format!("locref_{location_pseudonym}");
            let observation = WorkspaceRootFileObservation {
                observation_id: observation_id.clone(),
                file_identity_digest: file_identity_digest.clone(),
                resource_id: Some(resource_id.clone()),
                display_name: entry.display_basename().to_owned(),
                size_bytes: entry.size_bytes(),
                modified_at: modified_at.clone(),
                observed_at: observed_at.clone(),
                private_relative_locator: relative_locator.clone(),
            };
            observations.push(WorkspaceRootFileObservation {
                observation_id,
                file_identity_digest: file_identity_digest.clone(),
                resource_id: None,
                display_name: display_basename.clone(),
                size_bytes: entry.size_bytes(),
                modified_at,
                observed_at: observed_at.clone(),
                private_relative_locator: relative_locator.clone(),
            });
            let resource = ResourceRecord {
                resource_id: resource_id.clone(),
                workspace_id: membership_workspace_id.clone(),
                kind: "FILE".to_owned(),
                provider_identity: serde_json::json!({
                    "provider_instance_id": "litecowork.local_filesystem",
                    "stable_object_id": file_identity_digest,
                    "confidence": "FILESYSTEM_ID",
                }),
                identity_digest: Some(file_identity_digest.clone()),
                display_name: display_basename.clone(),
                current_revision_id: None,
                sensitivity: "PRIVATE".to_owned(),
                provenance: serde_json::json!({
                    "kind": "WORKSPACE_ROOT_SCAN",
                    "workspace_root_id": membership_workspace_root_id,
                }),
                created_at: observed_at.clone(),
                updated_at: observed_at.clone(),
                version: 1,
            };
            let location = ResourceLocationRecord {
                location_id: location_id.clone(),
                resource_id: resource_id.clone(),
                runtime_id: membership_runtime_id.clone(),
                locator_ref_id: locator_ref_id.clone(),
                provider_ref: "litecowork.local_filesystem".to_owned(),
                availability: "AVAILABLE".to_owned(),
                writable: false,
                observed_revision_id: None,
                observed_digest: None,
                observed_at: observed_at.clone(),
            };
            let locator_binding = LocalResourceLocationBindingRecord {
                location_id: location_id.clone(),
                locator_ref_id,
                runtime_id: membership_runtime_id.clone(),
                runtime_incarnation_id: membership_runtime_incarnation_id.clone(),
                private_locator: format!(
                    "workspace-root-relative-v1:{}:{}",
                    membership_workspace_root_id,
                    URL_SAFE_NO_PAD.encode(&relative_locator),
                ),
                observed_at: observed_at.clone(),
            };
            let file_identity_binding = LocalFileIdentityBindingRecord {
                location_id,
                runtime_id: membership_runtime_id.clone(),
                runtime_incarnation_id: membership_runtime_incarnation_id.clone(),
                raw_filesystem_instance_id,
                raw_volume_id: None,
                raw_file_id,
                raw_generation: None,
                platform_kind,
                observed_at: observed_at.clone(),
            };
            memberships.push(WorkspaceRootFileMembershipCandidate {
                observation,
                resource,
                location,
                locator_binding,
                file_identity_binding,
            });
            Ok(())
        };
        #[cfg(target_os = "linux")]
        let result = visit_regular_files_with_progress(
            &selection,
            limits,
            || Instant::now() >= deadlines.traversal,
            |entry| record_entry(&entry),
            |snapshot| progress = snapshot,
        );
        #[cfg(target_os = "windows")]
        let result = visit_regular_files(
            &selection,
            limits,
            || Instant::now() >= deadlines.traversal,
            |entry| {
                progress.entries_visited = progress.entries_visited.saturating_add(1);
                progress.files_visited = progress.files_visited.saturating_add(1);
                record_entry(entry)
            },
        );
        let result = finalize_scan_result(&selection, deadlines, result)?;
        Ok((result, progress, observations, memberships))
    })
    .await
    .map_err(|_| {
        super::operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Folder scan could not be completed",
        )
    })?;
    let (scan_result, progress, observations, memberships) = blocking.map_err(|error| match error {
        ScanBlockingError::Directory(error) => map_local_directory_error(error),
        ScanBlockingError::DeadlineExceeded => super::operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "SCAN_UNAVAILABLE",
            "The scan worker could not verify the selected folder before its time limit; retry with the same idempotency key",
        ),
        ScanBlockingError::IdentityUnavailable => super::operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_IDENTITY_UNAVAILABLE",
            "The saved folder could not be verified. Check the folder or remove and add it again.",
        ),
        ScanBlockingError::RootChanged => super::operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_IDENTITY_UNAVAILABLE",
            "The saved folder changed while it was being scanned",
        ),
    })?;
    let (status, partial_reason) = match scan_result {
        Ok(_) => (WorkspaceRootScanStatus::Complete, None),
        Err(LocalFileScanError::RootChanged) => {
            return Err(super::operator_error(
                StatusCode::CONFLICT,
                "RESOURCE_IDENTITY_UNAVAILABLE",
                "The saved folder changed while it was being scanned",
            ));
        }
        Err(LocalFileScanError::Cancelled) => (
            WorkspaceRootScanStatus::Partial,
            Some("TIME_LIMIT_REACHED".to_owned()),
        ),
        Err(LocalFileScanError::BudgetExceeded) => (
            WorkspaceRootScanStatus::Partial,
            Some("SCAN_BUDGET_REACHED".to_owned()),
        ),
        Err(LocalFileScanError::EntryChanged | LocalFileScanError::ReadFailed) => (
            WorkspaceRootScanStatus::Partial,
            Some("ENTRY_CHANGED_OR_UNREADABLE".to_owned()),
        ),
        Err(LocalFileScanError::MountBoundary) => (
            WorkspaceRootScanStatus::Partial,
            Some("MOUNT_BOUNDARY_REACHED".to_owned()),
        ),
        Err(
            LocalFileScanError::InvalidLimits
            | LocalFileScanError::OpenFailed
            | LocalFileScanError::MountIdentityUnavailable,
        ) => {
            return Err(super::operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "SCAN_UNAVAILABLE",
                "Folder metadata could not be verified safely",
            ));
        }
        #[cfg(target_os = "macos")]
        Err(LocalFileScanError::UnsupportedPlatform) => {
            return Err(super::operator_error(
                StatusCode::NOT_IMPLEMENTED,
                "SCAN_UNSUPPORTED_PLATFORM",
                "Metadata scanning is not available on this platform",
            ));
        }
    };
    let completed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            super::operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Folder scan response could not be prepared",
            )
        })?;
    let result = WorkspaceRootScanResult {
        workspace_id: command.workspace_id.clone(),
        workspace_root_id: command.workspace_root_id.clone(),
        request_id: command.request_id.clone(),
        root_version: command.expected_version,
        status,
        entries_examined: u32::try_from(progress.entries_visited).unwrap_or(u32::MAX),
        files_observed: u32::try_from(progress.files_visited).unwrap_or(u32::MAX),
        partial_reason,
        completed_at,
    };
    let committed = {
        let commit_store = state.store.clone();
        let commit_command = command.clone();
        tokio::task::spawn_blocking(move || {
            WorkspaceRootService::new(commit_store).commit_scan(
                &commit_command,
                result,
                observations,
                memberships,
            )
        })
        .await
        .map_err(|_| {
            super::operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(map_store_error)?
    };
    Ok(no_store_json(committed))
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn root_file_location_pseudonym(
    runtime_identity: &impl crate::local_filesystem::RuntimeIdentityKey,
    workspace_root_id: &str,
    file_identity_digest: &str,
    relative_locator: &[u8],
) -> String {
    let material = [
        workspace_root_id.as_bytes(),
        b"\0",
        file_identity_digest.as_bytes(),
        b"\0",
        relative_locator,
    ]
    .concat();
    runtime_identity.keyed_pseudonym(
        "litecowork.local-filesystem.workspace-root-location.v1",
        &material,
    )
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[derive(Clone, Copy)]
struct ScanDeadlines {
    traversal: std::time::Instant,
    final_identity_fence: std::time::Instant,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl ScanDeadlines {
    fn from_start(started_at: std::time::Instant) -> Self {
        let final_identity_fence = started_at + MAX_SCAN_TIME;
        Self {
            traversal: final_identity_fence - MAX_FINAL_IDENTITY_FENCE_TIME,
            final_identity_fence,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn revalidate_scan_root_before_commit(
    selection: &crate::local_filesystem::OpenedDirectorySelection,
    deadline: std::time::Instant,
) -> Result<(), ScanBlockingError> {
    #[cfg(target_os = "linux")]
    {
        match selection.revalidate_with_cancel(|| std::time::Instant::now() >= deadline) {
            Ok(()) => Ok(()),
            Err(crate::local_filesystem::LocalDirectoryError::ScanDeadlineExceeded) => {
                Err(ScanBlockingError::DeadlineExceeded)
            }
            Err(_) => Err(ScanBlockingError::RootChanged),
        }
    }
    #[cfg(target_os = "windows")]
    {
        ensure_before_scan_deadline(deadline)?;
        selection
            .revalidate()
            .map_err(|_| ScanBlockingError::RootChanged)
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn finalize_scan_result(
    selection: &crate::local_filesystem::OpenedDirectorySelection,
    deadlines: ScanDeadlines,
    result: Result<
        crate::local_filesystem::LocalFileScanSummary,
        crate::local_filesystem::LocalFileScanError,
    >,
) -> Result<
    Result<
        crate::local_filesystem::LocalFileScanSummary,
        crate::local_filesystem::LocalFileScanError,
    >,
    ScanBlockingError,
> {
    // A TIME_LIMIT partial is usable only after the required identity fence succeeds.
    // Traversal stops one second before the total deadline to reserve a bounded window
    // for this check; failure returns no scan result and therefore creates no receipt.
    revalidate_scan_root_before_commit(selection, deadlines.final_identity_fence)?;
    if std::time::Instant::now() >= deadlines.traversal && result.is_ok() {
        Ok(Err(crate::local_filesystem::LocalFileScanError::Cancelled))
    } else {
        Ok(result)
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn ensure_before_scan_deadline(deadline: std::time::Instant) -> Result<(), ScanBlockingError> {
    if std::time::Instant::now() >= deadline {
        Err(ScanBlockingError::DeadlineExceeded)
    } else {
        Ok(())
    }
}

async fn run_blocking_filesystem_work<T, F>(work: F) -> Result<T, tokio::task::JoinError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work).await
}

fn no_store_json(result: WorkspaceRootScanResult) -> Response {
    let mut response = Json(result).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn map_store_error(error: storage_core::StoreError) -> Response {
    match error {
        storage_core::StoreError::NotFound => super::operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "WorkspaceRoot is unavailable",
        ),
        storage_core::StoreError::IdempotencyConflict => super::operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "This idempotency key was already used for a different folder scan",
        ),
        storage_core::StoreError::Conflict {
            expected: Some(_),
            actual: Some(_),
        } => super::operator_error(
            StatusCode::CONFLICT,
            "STALE_WORKSPACE_VERSION",
            "Folder state changed; refresh before scanning",
        ),
        storage_core::StoreError::Conflict { .. } => super::operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "RUNTIME_UNAVAILABLE",
            "The current Runtime incarnation could not be verified",
        ),
        storage_core::StoreError::Busy => super::operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "SCAN_UNAVAILABLE",
            "Local scan storage is busy; retry this request with the same idempotency key",
        ),
        storage_core::StoreError::Invalid(_) => super::operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Folder scan request is invalid",
        ),
        _ => super::operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Folder scan could not be completed",
        ),
    }
}

fn map_workspace_preflight_result<T>(
    result: Result<T, storage_core::StoreError>,
) -> Result<T, Response> {
    result.map_err(map_store_error)
}

include!("workspace_root_scan_operator_parts/part01.rs");
