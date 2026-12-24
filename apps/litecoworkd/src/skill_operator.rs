//! Authenticated local Operator routes for Skills, SkillProposals, and
//! demonstration capture.
//!
//! Authority: [`docs/API.md`](../../../docs/API.md),
//! [`docs/CAPABILITY-FABRIC.md`](../../../docs/CAPABILITY-FABRIC.md),
//! [`docs/CAPABILITY-INVOCATIONS.md`](../../../docs/CAPABILITY-INVOCATIONS.md),
//! [`docs/LEARNING.md`](../../../docs/LEARNING.md).
//!
//! Every route is Workspace-scoped and owner-authenticated. Approving a
//! SkillProposal records the owner's decision only: it never installs a
//! package, never activates a Skill, and never grants authority. Package
//! publication stays with LiteSPM, whose package contract is not published, so
//! the routes report that publication is blocked instead of simulating it.

#![allow(clippy::result_large_err)] // Handlers return full Axum Responses to preserve status, body, and headers.

use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use storage_core::{
    ArtifactReadStore, DemonstrationCaptureConsent, DemonstrationCapturePolicy,
    DemonstrationSessionRecord, DemonstrationStatus, EnvironmentStore, EventDraft,
    McpAppBridgeEnvelope, McpAppCsp, McpAppFramePolicy, McpAppFrameRecord,
    RuntimeCapabilityHostPageRequest, RuntimeCapabilityRef, SensitiveRegionPolicy,
    SkillCapabilityRef, SkillGuardError, SkillKind, SkillOrigin, SkillProposalDecision,
    SkillProposalRecord, SkillProposalReviewer, SkillProposalSource, SkillProposalStatus,
    SkillRecord, SkillRedactionStatus, SkillRedactionSummary, SkillRevision, SkillStatus,
    build_app_frame, derive_skill_proposal_draft, validate_app_bridge_message,
};
use storage_sqlite::{
    AppFrameCreateRequest, DemonstrationAppendOutcome, DemonstrationAppendRequest,
    DemonstrationCreateRequest, DemonstrationTransition, DemonstrationTransitionRequest,
    SkillEventContext, SkillMutationRequest, SkillProposalCreateRequest,
    SkillProposalReviewRequest, SqliteEnvironmentStore, SqliteSkillStore,
};

const MAX_BODY_BYTES: usize = 256 * 1024;
const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 200;

pub(super) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/skills", get(list_skills).post(create_skill))
        .route("/v1/skills/{skill_id}", get(get_skill).put(revise_skill))
        .route(
            "/v1/skill-proposals",
            get(list_skill_proposals).post(create_skill_proposal),
        )
        .route(
            "/v1/skill-proposals/{proposal_id}/approve",
            post(approve_skill_proposal),
        )
        .route(
            "/v1/skill-proposals/{proposal_id}/reject",
            post(reject_skill_proposal),
        )
        .route("/v1/demonstrations", post(start_demonstration))
        .route(
            "/v1/demonstrations/{demonstration_id}/actions",
            post(append_demonstration_action),
        )
        .route(
            "/v1/demonstrations/{demonstration_id}/complete",
            post(complete_demonstration),
        )
        .route(
            "/v1/demonstrations/{demonstration_id}/pause",
            post(pause_demonstration),
        )
        .route(
            "/v1/demonstrations/{demonstration_id}/resume",
            post(resume_demonstration),
        )
        .route(
            "/v1/demonstrations/{demonstration_id}/abort",
            post(abort_demonstration),
        )
        .route("/v1/mcp-apps/frames", post(issue_app_frame))
        .route("/v1/mcp-apps/messages", post(validate_app_message))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

// ---------------------------------------------------------------------------
// Wire shapes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillProposalQuery {
    status: Option<SkillProposalStatus>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

/// The capability identity one Skill revision is pinned to.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SkillCapabilityRefBody {
    capability_id: String,
    identity_kind: String,
    source: String,
    package_version: Option<String>,
    digest: String,
    component: String,
}

/// One immutable Skill revision as the owner writes it.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SkillRevisionBody {
    title: String,
    summary: String,
    manifest_digest: String,
    content_digest: String,
    content_ref: String,
    declared_capabilities: Vec<String>,
    declared_requirements: Vec<String>,
}

/// The body of a Skill definition write.
///
/// The body never carries a status: the host derives the persistable status
/// from [`storage_core::evaluate_skill_definition_write`], so a client cannot
/// promote a definition into the loadable state.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteSkillBody {
    skill_id: Option<String>,
    kind: SkillKind,
    capability_ref: SkillCapabilityRefBody,
    revision: SkillRevisionBody,
}

/// The body of an MCP App frame request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAppFrameBody {
    /// The Runtime-observed MCP capability host that publishes the App.
    host_instance_id: String,
    /// The CSP domains the App itself declared.
    csp: McpAppCsp,
    /// Optional Task scope for the frame.
    task_id: Option<String>,
    /// How long the frame stays alive.
    ttl_seconds: u32,
}

/// The body of one App bridge message.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppBridgeMessageBody {
    frame_id: String,
    origin: String,
    nonce: String,
    method: String,
    payload: Value,
}

/// The body of one observed demonstration step.
///
/// The body carries a semantic description of the step. A raw pointer or
/// coordinate is never the sole authority, and the observed value is dropped by
/// the storage layer when the observation lands in a sensitive region.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DemonstrationActionBody {
    environment_id: String,
    sequence: u32,
    kind: String,
    target: String,
    value: Option<String>,
    sensitive: bool,
    coordinate_hint: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResourceRefBody {
    workspace_id: String,
    resource_id: String,
    revision_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSkillProposalBody {
    source_task_id: String,
    source_artifact_id: String,
    draft_resource_ref: ResourceRefBody,
    draft_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartDemonstrationBody {
    workspace_id: String,
    environment_id: String,
    consent_semantic_capture: bool,
    capture_policy: DemonstrationCapturePolicyBody,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DemonstrationCapturePolicyBody {
    max_duration_ms: u32,
    max_actions: u32,
    max_trace_bytes: u32,
    allowed_environment_class: String,
    sensitive_region_policy: SensitiveRegionPolicy,
}

#[derive(Serialize)]
struct ResourceRefView {
    workspace_id: String,
    resource_id: String,
    revision_id: Option<String>,
}

/// The authenticated principal behind an owner decision.
///
/// The published contract models an approver as a principal reference, never
/// as a bare identifier that could be confused with a machine principal.
#[derive(Serialize, Debug, PartialEq)]
struct PrincipalRefView {
    principal_id: String,
    kind: String,
}

#[derive(Serialize)]
struct SkillProposalView {
    skill_proposal_id: String,
    workspace_id: String,
    source: SkillProposalSource,
    source_task_id: String,
    source_artifact_id: String,
    draft_resource_ref: ResourceRefView,
    draft_digest: String,
    redaction_status: SkillRedactionStatus,
    status: SkillProposalStatus,
    approved_by: Option<PrincipalRefView>,
    published_capability_ref: Option<Value>,
    placeholders: Vec<Value>,
    declared_capabilities: Vec<String>,
    drift: Option<Value>,
    created_at: String,
    updated_at: String,
    version: u64,
}

#[derive(Serialize)]
struct SkillProposalPageView {
    items: Vec<SkillProposalView>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct DemonstrationCapturePolicyView {
    max_duration_ms: u32,
    max_actions: u32,
    max_trace_bytes: u32,
    allowed_environment_class: String,
    sensitive_region_policy: SensitiveRegionPolicy,
}

#[derive(Serialize)]
struct DemonstrationSessionView {
    demonstration_session_id: String,
    workspace_id: String,
    environment_id: String,
    status: DemonstrationStatus,
    capture_policy: DemonstrationCapturePolicyView,
    captured_action_count: u32,
    captured_trace_bytes: u32,
    started_at: String,
    completed_at: Option<String>,
    trace_resource_id: Option<String>,
    skill_proposal_id: Option<String>,
    version: u64,
}

/// One Skill definition as the owner sees it.
#[derive(Serialize)]
struct SkillView {
    skill_id: String,
    workspace_id: String,
    kind: SkillKind,
    status: SkillStatus,
    capability_ref: SkillCapabilityRefBody,
    current_revision: u64,
    /// The current immutable revision. Never inline instruction text.
    revision: Option<SkillRevisionView>,
    created_at: String,
    updated_at: String,
    version: u64,
}

/// One immutable Skill revision as the owner sees it.
#[derive(Serialize)]
struct SkillRevisionView {
    revision: u64,
    title: String,
    summary: String,
    manifest_digest: String,
    content_digest: String,
    content_ref: String,
    declared_capabilities: Vec<String>,
    declared_requirements: Vec<String>,
    created_at: String,
    created_by: String,
}

#[derive(Serialize)]
struct SkillPageView {
    items: Vec<SkillView>,
    next_cursor: Option<String>,
}

/// One host-issued MCP App frame.
///
/// The nonce is the host-issued per-frame secret the desktop injects into the
/// isolated frame. It is bound to exactly one frame instance.
#[derive(Serialize)]
struct AppFrameView {
    frame_id: String,
    workspace_id: String,
    origin: String,
    sandbox: Vec<String>,
    csp: String,
    connect_domains: Vec<String>,
    resource_domains: Vec<String>,
    bridge_methods: Vec<String>,
    server_identity: String,
    resource_uri: String,
    content_digest: String,
    package_version: Option<String>,
    task_id: Option<String>,
    expires_at: String,
    nonce: String,
}

/// One accepted App bridge message.
#[derive(Serialize)]
struct AppBridgeRequestView {
    frame_id: String,
    method: String,
    payload: Value,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn invalid() -> Response {
    operator_error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Skill request is invalid",
    )
}

fn unavailable() -> Response {
    operator_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "DEPENDENCY_UNAVAILABLE",
        "Skill storage is unavailable",
    )
}

fn not_found() -> Response {
    operator_error(
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
        "Skill record is unavailable",
    )
}

fn conflict() -> Response {
    operator_error(
        StatusCode::CONFLICT,
        "CONFLICT",
        "Skill version or idempotency key conflicts with current state",
    )
}

fn forbidden() -> Response {
    operator_error(
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
        "Workspace access is unavailable",
    )
}

/// A deterministic domain rejection, reported with its stable reason code.
fn invalid_guard(error: SkillGuardError) -> Response {
    operator_error_with_details(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Skill request is invalid",
        Some(json!({"reason": error.reason_code()})),
    )
}

fn storage_error(error: StoreError) -> Response {
    match error {
        StoreError::NotFound => not_found(),
        StoreError::Conflict { .. } | StoreError::IdempotencyConflict => conflict(),
        StoreError::Invalid(message) => operator_error_with_details(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Skill request is invalid",
            Some(json!({"reason": message})),
        ),
        _ => unavailable(),
    }
}

fn adapter(state: &ApiState, correlation_id: &str) -> Result<SqliteSkillStore, Response> {
    let event = event_context(&state.runtime_id, correlation_id).map_err(|_| unavailable())?;
    SqliteSkillStore::new(
        state.store.clone(),
        SkillEventContext {
            event_id: event.event_id,
            origin_runtime_id: event.origin_runtime_id,
            hlc_timestamp: event.hlc_timestamp,
            correlation_id: event.correlation_id,
            causation_id: event.causation_id,
            recorded_at: event.recorded_at,
        },
    )
    .map_err(|_| unavailable())
}

fn parse_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    if body.len() > MAX_BODY_BYTES {
        return Err(operator_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Skill request exceeds the local body limit",
        ));
    }
    serde_json::from_slice(body).map_err(|_| invalid())
}

fn expected_version(headers: &HeaderMap) -> Result<u64, Response> {
    let text = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(invalid)?
        .trim();
    let text = text.trim_matches('"');
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    text.parse::<u64>()
        .ok()
        .filter(|version| *version > 0)
        .ok_or_else(invalid)
}

fn valid_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn decode_cursor(
    encoded: &str,
    workspace: &str,
    scope: &str,
) -> Result<(String, String), Response> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let cursor: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let version = cursor
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let cursor_workspace = cursor
        .get("workspace_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let cursor_scope = cursor
        .get("scope")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let created_at = cursor
        .get("created_at")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let entity_id = cursor
        .get("entity_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if version != 1
        || cursor_workspace != workspace
        || cursor_scope != scope
        || !valid_id(&entity_id)
        || created_at.len() > 64
    {
        return Err(invalid());
    }
    Ok((created_at, entity_id))
}

fn encode_cursor(
    workspace: &str,
    scope: &str,
    created_at: &str,
    entity_id: &str,
) -> Result<String, Response> {
    let bytes = serde_json::to_vec(&json!({
        "version": 1,
        "workspace_id": workspace,
        "scope": scope,
        "created_at": created_at,
        "entity_id": entity_id,
    }))
    .map_err(|_| unavailable())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn page_limit(limit: Option<usize>) -> Result<usize, Response> {
    let limit = limit.unwrap_or(DEFAULT_PAGE_LIMIT);
    if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
        return Err(invalid());
    }
    Ok(limit)
}

fn proposal_view(proposal: &SkillProposalRecord) -> SkillProposalView {
    SkillProposalView {
        skill_proposal_id: proposal.proposal_id.clone(),
        workspace_id: proposal.workspace_id.clone(),
        source: proposal.source,
        source_task_id: proposal.source_task_id.clone(),
        source_artifact_id: proposal.source_artifact_id.clone(),
        draft_resource_ref: ResourceRefView {
            workspace_id: proposal.workspace_id.clone(),
            resource_id: proposal.draft_resource_ref.clone(),
            revision_id: None,
        },
        draft_digest: proposal.draft_digest.clone(),
        redaction_status: proposal.redaction.status,
        status: proposal.status,
        approved_by: proposal
            .approved_by
            .as_ref()
            .map(|principal_id| PrincipalRefView {
                principal_id: principal_id.clone(),
                kind: "USER".to_owned(),
            }),
        published_capability_ref: None,
        placeholders: proposal
            .placeholders
            .iter()
            .map(|placeholder| {
                json!({
                    "name": placeholder.name,
                    "kind": placeholder.kind,
                    "sample": placeholder.sample,
                })
            })
            .collect(),
        declared_capabilities: proposal.declared_capabilities.clone(),
        drift: proposal.drift.as_ref().map(|drift| {
            json!({
                "expected_manifest_digest": drift.expected_manifest_digest,
                "observed_manifest_digest": drift.observed_manifest_digest,
                "drifted_resources": drift.drifted_resources,
                "detected_at": drift.detected_at,
            })
        }),
        created_at: proposal.created_at.clone(),
        updated_at: proposal.updated_at.clone(),
        version: proposal.version,
    }
}

fn skill_view(skill: &SkillRecord) -> SkillView {
    SkillView {
        skill_id: skill.skill_id.clone(),
        workspace_id: skill.workspace_id.clone(),
        kind: skill.kind,
        status: skill.status,
        capability_ref: SkillCapabilityRefBody {
            capability_id: skill.capability_ref.capability_id.clone(),
            identity_kind: skill.capability_ref.identity_kind.clone(),
            source: skill.capability_ref.source.clone(),
            package_version: skill.capability_ref.package_version.clone(),
            digest: skill.capability_ref.digest.clone(),
            component: skill.capability_ref.component.clone(),
        },
        current_revision: skill.current_revision,
        revision: skill
            .current_revision_record()
            .map(|revision| SkillRevisionView {
                revision: revision.revision,
                title: revision.title.clone(),
                summary: revision.summary.clone(),
                manifest_digest: revision.manifest_digest.clone(),
                content_digest: revision.content_digest.clone(),
                content_ref: revision.content_ref.clone(),
                declared_capabilities: revision.declared_capabilities.clone(),
                declared_requirements: revision.declared_requirements.clone(),
                created_at: revision.created_at.clone(),
                created_by: revision.created_by.clone(),
            }),
        created_at: skill.created_at.clone(),
        updated_at: skill.updated_at.clone(),
        version: skill.version,
    }
}

fn demonstration_view(session: &DemonstrationSessionRecord) -> DemonstrationSessionView {
    DemonstrationSessionView {
        demonstration_session_id: session.session_id.clone(),
        workspace_id: session.workspace_id.clone(),
        environment_id: session.environment_id.clone(),
        status: session.status,
        capture_policy: DemonstrationCapturePolicyView {
            max_duration_ms: session.capture_policy.max_duration_ms,
            max_actions: session.capture_policy.max_actions,
            max_trace_bytes: session.capture_policy.max_trace_bytes,
            allowed_environment_class: session.capture_policy.allowed_environment_class.clone(),
            sensitive_region_policy: session.capture_policy.sensitive_region_policy,
        },
        captured_action_count: session.captured_action_count,
        captured_trace_bytes: session.captured_trace_bytes,
        started_at: session.started_at.clone(),
        completed_at: session.completed_at.clone(),
        trace_resource_id: session.trace_resource_id.clone(),
        skill_proposal_id: session.skill_proposal_id.clone(),
        version: session.version,
    }
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

// ---------------------------------------------------------------------------
// Skill definition routes
// ---------------------------------------------------------------------------

async fn list_skills(
    State(state): State<ApiState>,
    headers: HeaderMap,
    query: Result<Query<SkillQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let Query(query) = query.map_err(|_| invalid())?;
    let limit = page_limit(query.limit)?;
    let after = query
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, &workspace.workspace_id, "skill"))
        .transpose()?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let page = {
        let list_store = store.clone();
        let list_principal_id = state.principal_id.clone();
        let list_workspace_id = workspace.workspace_id.clone();
        tokio::task::spawn_blocking(move || {
            list_store
                .list_skills(&list_principal_id, &list_workspace_id, after, limit)
                .map_err(storage_error)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    let items: Vec<SkillView> = page.items.iter().map(skill_view).collect();
    let next_cursor = match page.next {
        Some((created_at, entity_id)) => Some(encode_cursor(
            &workspace.workspace_id,
            "skill",
            &created_at,
            &entity_id,
        )?),
        None => None,
    };
    Ok(no_store(
        Json(SkillPageView { items, next_cursor }).into_response(),
    ))
}

async fn get_skill(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(skill_id): Path<String>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&skill_id) {
        return Err(invalid());
    }
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let skill = {
        let get_store = store.clone();
        let get_principal_id = state.principal_id.clone();
        let get_workspace_id = workspace.workspace_id.clone();
        let get_skill_id = skill_id.clone();
        tokio::task::spawn_blocking(move || {
            get_store
                .get_skill(&get_principal_id, &get_workspace_id, &get_skill_id)
                .map_err(storage_error)?
                .ok_or_else(not_found)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    Ok(no_store(Json(skill_view(&skill)).into_response()))
}

async fn create_skill(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let body: WriteSkillBody = parse_body(&body)?;
    let request_id = super::idempotency_key(&headers)?;
    let skill_id = match body.skill_id.as_deref() {
        Some(skill_id) => {
            if !valid_id(skill_id) {
                return Err(invalid());
            }
            skill_id.to_owned()
        }
        None => idempotent_id(
            "skl",
            &state.principal_id,
            &request_id,
            &format!("skill.create.{}", workspace.workspace_id),
        ),
    };
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let now = store.recorded_at();
    let revision = SkillRevision {
        revision: 1,
        title: body.revision.title,
        summary: body.revision.summary,
        manifest_digest: body.revision.manifest_digest,
        content_digest: body.revision.content_digest,
        content_ref: body.revision.content_ref,
        declared_capabilities: body.revision.declared_capabilities,
        declared_requirements: body.revision.declared_requirements,
        origin: SkillOrigin::LocalProposal {
            proposal_id: format!("owner-authored:{}", skill_id),
        },
        created_at: now.clone(),
        created_by: state.principal_id.clone(),
    };
    // A new definition is always held as a draft. No client-supplied status can
    // promote it: the loadable state needs a scoped CapabilityGrant.
    let status = storage_core::evaluate_skill_definition_write(None, SkillStatus::Draft)
        .map_err(invalid_guard)?;
    let skill = SkillRecord {
        skill_id: skill_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        kind: body.kind,
        status,
        capability_ref: SkillCapabilityRef {
            capability_id: body.capability_ref.capability_id,
            identity_kind: body.capability_ref.identity_kind,
            source: body.capability_ref.source,
            package_version: body.capability_ref.package_version,
            digest: body.capability_ref.digest,
            component: body.capability_ref.component,
        },
        current_revision: 1,
        revisions: vec![revision],
        created_at: now.clone(),
        updated_at: now,
        version: 1,
    };
    let request = SkillMutationRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "skill.create.v1",
            "workspace_id": workspace.workspace_id,
            "skill_id": skill_id,
            "kind": skill.kind,
            "capability_id": skill.capability_ref.capability_id,
        }),
        expected_version: None,
        skill,
    };
    let create_store = store.clone();
    let committed =
        tokio::task::spawn_blocking(move || create_store.put_skill(request).map_err(storage_error))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "The local workspace store is unavailable",
                )
            })??;
    Ok(no_store(
        (StatusCode::CREATED, Json(skill_view(&committed.skill))).into_response(),
    ))
}

async fn revise_skill(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(skill_id): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&skill_id) {
        return Err(invalid());
    }
    let body: WriteSkillBody = parse_body(&body)?;
    if body
        .skill_id
        .as_deref()
        .is_some_and(|value| value != skill_id)
    {
        return Err(invalid());
    }
    let request_id = super::idempotency_key(&headers)?;
    let expected = expected_version(&headers)?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let current = {
        let current_store = store.clone();
        let current_principal_id = state.principal_id.clone();
        let current_workspace_id = workspace.workspace_id.clone();
        let current_skill_id = skill_id.clone();
        tokio::task::spawn_blocking(move || {
            current_store
                .get_skill(
                    &current_principal_id,
                    &current_workspace_id,
                    &current_skill_id,
                )
                .map_err(storage_error)?
                .ok_or_else(not_found)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    if current.version != expected {
        return Err(conflict());
    }
    // A revision may only narrow the lifecycle. The manifest digest of the new
    // revision differs from the pinned one, so any grant that pinned the old
    // revision stops matching and the Skill is no longer loadable until it is
    // reviewed again.
    let status = storage_core::evaluate_skill_definition_write(Some(&current), current.status)
        .map_err(invalid_guard)?;
    let now = store.recorded_at();
    // The new revision follows the current head, so the pinned manifest digest
    // of the previous revision can never be reused.
    let revision_number = current.current_revision + 1;
    let mut revisions = current.revisions.clone();
    revisions.push(SkillRevision {
        revision: revision_number,
        title: body.revision.title,
        summary: body.revision.summary,
        manifest_digest: body.revision.manifest_digest,
        content_digest: body.revision.content_digest,
        content_ref: body.revision.content_ref,
        declared_capabilities: body.revision.declared_capabilities,
        declared_requirements: body.revision.declared_requirements,
        origin: current
            .current_revision_record()
            .map(|revision| revision.origin.clone())
            .unwrap_or(SkillOrigin::LocalProposal {
                proposal_id: format!("owner-authored:{}", skill_id),
            }),
        created_at: now.clone(),
        created_by: state.principal_id.clone(),
    });
    let mut skill = current.clone();
    skill.status = status;
    skill.current_revision = revision_number;
    skill.revisions = revisions;
    skill.updated_at = now;
    let request = SkillMutationRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "skill.revise.v1",
            "workspace_id": workspace.workspace_id,
            "skill_id": skill_id,
            "revision": revision_number,
            "expected_version": expected,
        }),
        expected_version: Some(expected),
        skill,
    };
    let revise_store = store.clone();
    let committed =
        tokio::task::spawn_blocking(move || revise_store.put_skill(request).map_err(storage_error))
            .await
            .map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "The local workspace store is unavailable",
                )
            })??;
    Ok(no_store(Json(skill_view(&committed.skill)).into_response()))
}

// ---------------------------------------------------------------------------
// SkillProposal routes
// ---------------------------------------------------------------------------

async fn list_skill_proposals(
    State(state): State<ApiState>,
    headers: HeaderMap,
    query: Result<Query<SkillProposalQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let Query(query) = query.map_err(|_| invalid())?;
    let limit = page_limit(query.limit)?;
    let after = query
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, &workspace.workspace_id, "skill-proposal"))
        .transpose()?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let page = {
        let proposals_store = store.clone();
        let proposals_principal_id = state.principal_id.clone();
        let proposals_workspace_id = workspace.workspace_id.clone();
        let proposals_status = query.status;
        tokio::task::spawn_blocking(move || {
            proposals_store
                .list_skill_proposals(
                    &proposals_principal_id,
                    &proposals_workspace_id,
                    proposals_status,
                    after,
                    limit,
                )
                .map_err(storage_error)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    let items: Vec<SkillProposalView> = page.items.iter().map(proposal_view).collect();
    let next_cursor = match page.next {
        Some((created_at, entity_id)) => Some(encode_cursor(
            &workspace.workspace_id,
            "skill-proposal",
            &created_at,
            &entity_id,
        )?),
        None => None,
    };
    Ok(no_store(
        Json(SkillProposalPageView { items, next_cursor }).into_response(),
    ))
}

include!("skill_operator_parts/part01.rs");
