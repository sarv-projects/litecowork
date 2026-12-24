//! Authenticated local Operator routes for stored Automation definitions.
//!
//! This router exposes the Automation API over persisted aggregates. The local
//! AutomationTriggerHostWorker observes supported schedule triggers, and `/resume`
//! enables only Manual or locally parseable Schedule triggers when this Runtime holds
//! the trigger-host binding. Trigger hosting materializes ordinary READY Tasks; it
//! does not execute Task bodies.
// Route handlers intentionally return full Axum Responses to preserve status, body, and headers.
#![allow(clippy::result_large_err)]

use super::*;
use domain_responsibility::{
    Automation, AutomationDefinition, AutomationRevision, AutomationStatus,
    CommittedResponsibility, DomainError, HostConcurrencyFacts, HostSlotDecision,
    OccurrenceIdentity, OwnerCommandScope, ResponsibilityCommand, ResponsibilityService,
    SettlementWindow, SlotOutcomeReason, TestRunIdentity, TriggerDefinition,
    materialize_routine_inputs, plan_host_settlement,
};
use domain_task::{CreateStandaloneTask, TaskService};
use storage_core::{
    AutomationTaskAdmission, AutomationTestAdmission, RoutineTaskAdmission,
    RuntimeWorkspaceBindingStore, TaskStore,
};
use storage_sqlite::{
    AutomationHostContext, AutomationRevisionPage, CoworkerEventContext, DueSchedule,
    RoutineEventContext, SqliteAutomationHostStore, SqliteCoworkerStore, SqliteRoutineStore,
    TriggerHostWorkspace,
};

const MAX_AUTOMATION_BODY_BYTES: usize = 128 * 1024;

/// How late a due slot may be and still count as an ordinary on-time run.
const TRIGGER_HOST_GRACE_MS: i64 = 5 * 60 * 1000;

pub(super) fn router() -> Router<ApiState> {
    Router::new()
        .route(
            "/v1/automations",
            get(list_automations).post(create_automation),
        )
        .route(
            "/v1/automations/{automation_id}",
            get(get_automation).patch(revise_automation),
        )
        .route(
            "/v1/automations/{automation_id}/revisions",
            get(list_automation_revisions),
        )
        .route(
            "/v1/automations/{automation_id}/occurrences",
            get(list_automation_occurrences),
        )
        .route(
            "/v1/automations/{automation_id}/health",
            get(get_automation_health),
        )
        .route(
            "/v1/automations/{automation_id}/pause",
            post(pause_automation),
        )
        .route(
            "/v1/automations/{automation_id}/resume",
            post(resume_automation),
        )
        .route(
            "/v1/automations/{automation_id}/disable",
            post(disable_automation),
        )
        .route(
            "/v1/automations/{automation_id}/run",
            post(run_automation_now),
        )
        .route(
            "/v1/automations/{automation_id}/test-runs",
            post(run_automation_test),
        )
        .route(
            "/v1/automations/host/settle",
            post(settle_automation_triggers),
        )
        .layer(DefaultBodyLimit::max(MAX_AUTOMATION_BODY_BYTES))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationCursor {
    version: u32,
    workspace_id: String,
    updated_at: String,
    automation_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationRevisionCursor {
    version: u32,
    workspace_id: String,
    automation_id: String,
    before_revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationRevisionQuery {
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationOccurrenceQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAutomationBody {
    workspace_id: String,
    name: String,
    routine_id: String,
    routine_revision: u64,
    triggers: Vec<domain_responsibility::TriggerSpec>,
    execution_policy: domain_responsibility::AutomationExecutionPolicy,
    coworker_ref: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviseAutomationBody {
    name: String,
    routine_id: String,
    routine_revision: u64,
    triggers: Vec<domain_responsibility::TriggerSpec>,
    execution_policy: domain_responsibility::AutomationExecutionPolicy,
    coworker_ref: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunAutomationBody {
    automation_revision: u64,
    inputs: serde_json::Value,
}

#[derive(Serialize)]
struct ManualAutomationRunResponse {
    automation_id: String,
    automation_revision: u64,
    trigger_id: String,
    occurrence_id: String,
    occurrence_version: u64,
    occurrence_status: &'static str,
    task: storage_core::TaskView,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunAutomationTestBody {
    automation_revision: u64,
    inputs: serde_json::Value,
}

#[derive(Serialize)]
struct AutomationTestRunResponse {
    test_run_id: String,
    automation_id: String,
    automation_revision: u64,
    task: storage_core::TaskView,
}

fn parse_coworker_ref(
    value: serde_json::Value,
) -> Result<Option<domain_responsibility::CoworkerRevisionRef>, Response> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(object) = value.as_object() else {
        return Err(invalid());
    };
    let Some(coworker_id) = object
        .get("coworker_id")
        .and_then(serde_json::Value::as_str)
    else {
        return Err(invalid());
    };
    let Some(revision) = object.get("revision").and_then(serde_json::Value::as_u64) else {
        return Err(invalid());
    };
    if object.len() != 2 || !valid_id(coworker_id) || revision == 0 {
        return Err(invalid());
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|_| invalid())
}

#[derive(Serialize)]
struct AutomationPageResponse {
    items: Vec<Automation>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct AutomationRevisionPageResponse {
    items: Vec<AutomationRevision>,
    next_cursor: Option<String>,
}

fn invalid() -> Response {
    operator_error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Automation request is invalid",
    )
}

fn unavailable() -> Response {
    operator_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "DEPENDENCY_UNAVAILABLE",
        "Automation storage is unavailable",
    )
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn domain_error(error: DomainError) -> Response {
    match error {
        DomainError::NotFound => operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Automation or pinned dependency is unavailable",
        ),
        DomainError::Unauthorized => operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ),
        DomainError::AlreadyExists
        | DomainError::VersionConflict
        | DomainError::IdempotencyConflict
        | DomainError::TriggerSourceChanged => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Automation version or idempotency key conflicts with current state",
        ),
        DomainError::AutomationDisabled => operator_error(
            StatusCode::CONFLICT,
            "AUTOMATION_DISABLED",
            "Disabled Automations cannot be changed",
        ),
        DomainError::AutomationNotPaused => operator_error(
            StatusCode::CONFLICT,
            "AUTOMATION_NOT_PAUSED",
            "Pause this Automation before changing its definition",
        ),
        DomainError::RoutineArchived => operator_error(
            StatusCode::CONFLICT,
            "ROUTINE_ARCHIVED",
            "The pinned Routine is unavailable for activation",
        ),
        DomainError::CoworkerInactive => operator_error(
            StatusCode::CONFLICT,
            "COWORKER_PAUSED",
            "The pinned Coworker is paused",
        ),
        DomainError::ReconciliationRequired => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Automation activation requires a trigger host and occurrence reconciliation service that is not available",
        ),
        DomainError::TriggerUnsupported => operator_error(
            StatusCode::BAD_REQUEST,
            "TRIGGER_UNSUPPORTED",
            "This trigger type is not supported by the local Automation service",
        ),
        DomainError::WorkspaceArchived => operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces are read-only",
        ),
        DomainError::InvalidDefinition => invalid(),
        DomainError::VersionOverflow
        | DomainError::Storage
        | DomainError::CoworkerArchived
        | DomainError::ArchiveBlocked => unavailable(),
    }
}

fn adapter(state: &ApiState, correlation_id: &str) -> Result<SqliteCoworkerStore, Response> {
    let event = event_context(&state.runtime_id, correlation_id).map_err(|_| unavailable())?;
    SqliteCoworkerStore::new(
        state.store.clone(),
        CoworkerEventContext {
            event_id: event.event_id,
            origin_runtime_id: event.origin_runtime_id,
            hlc_timestamp: event.hlc_timestamp,
            correlation_id: event.correlation_id,
            causation_id: event.causation_id,
            recorded_at: event.recorded_at,
        },
    )
    .map_err(domain_error)
}

fn automation_view(automation: Automation, workspace_id: &str) -> Result<Automation, Response> {
    if automation.workspace_id != workspace_id
        || automation.current_revision == 0
        || automation.version == 0
    {
        return Err(unavailable());
    }
    Ok(automation)
}

fn parse_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    if body.len() > MAX_AUTOMATION_BODY_BYTES {
        return Err(operator_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Automation request exceeds the local body limit",
        ));
    }
    serde_json::from_slice(body).map_err(|_| invalid())
}

fn idempotency_key(headers: &HeaderMap) -> Result<String, Response> {
    super::idempotency_key(headers)
}

fn expected_version(headers: &HeaderMap) -> Result<u64, Response> {
    let text = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(invalid)?
        .trim();
    let text = if text.starts_with('"') && text.ends_with('"') && text.len() >= 2 {
        &text[1..text.len() - 1]
    } else {
        text
    };
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    text.parse::<u64>()
        .ok()
        .filter(|version| *version > 0)
        .ok_or_else(invalid)
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn decode_cursor(encoded: &str, workspace: &str) -> Result<(String, String), Response> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let cursor: AutomationCursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.version != 1
        || cursor.workspace_id != workspace
        || !valid_id(&cursor.automation_id)
        || cursor.updated_at.len() > 64
        || time::OffsetDateTime::parse(
            &cursor.updated_at,
            &time::format_description::well_known::Rfc3339,
        )
        .is_err()
    {
        return Err(invalid());
    }
    Ok((cursor.updated_at, cursor.automation_id))
}

fn decode_revision_cursor(
    encoded: &str,
    workspace: &str,
    automation_id: &str,
) -> Result<u64, Response> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let cursor: AutomationRevisionCursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.version != 1
        || cursor.workspace_id != workspace
        || cursor.automation_id != automation_id
        || cursor.before_revision == 0
    {
        return Err(invalid());
    }
    Ok(cursor.before_revision)
}

fn execute(
    state: &ApiState,
    workspace: &Workspace,
    request_id: String,
    command: ResponsibilityCommand,
    response_status: StatusCode,
) -> Result<Response, Response> {
    let correlation = idempotent_id("cor", &state.principal_id, &request_id, "correlation");
    let store = adapter(state, &correlation)?;
    let result = ResponsibilityService::new(store.clone())
        .execute(
            &OwnerCommandScope {
                principal_id: state.principal_id.clone(),
                workspace_id: workspace.workspace_id.clone(),
                request_id,
            },
            command,
        )
        .map_err(domain_error)?;
    let CommittedResponsibility::Automation(head) = result else {
        return Err(unavailable());
    };
    // Reads and replay reconstruct the exact revision pinned by this command result.
    let revision = store
        .get_automation_revision(
            &state.principal_id,
            &workspace.workspace_id,
            &head.automation_id,
            head.current_revision,
        )
        .map_err(domain_error)?
        .ok_or_else(unavailable)?;
    if revision.revision != head.current_revision {
        return Err(unavailable());
    }
    ensure_workspace_owner(state, &workspace.workspace_id)?;
    let mut response = (
        response_status,
        Json(automation_view(head, &workspace.workspace_id)?),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&correlation) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

async fn list_automations(
    State(state): State<ApiState>,
    headers: HeaderMap,
    query: Result<Query<AutomationQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let Query(query) = query.map_err(|_| invalid())?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(invalid());
    }
    let after = query
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, &workspace.workspace_id))
        .transpose()?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let page = store
        .list_automations(
            &state.principal_id,
            &workspace.workspace_id,
            None,
            after,
            limit,
        )
        .map_err(domain_error)?;
    let items = page
        .items
        .into_iter()
        .map(|(head, revision)| {
            if revision.automation_id != head.automation_id
                || revision.revision != head.current_revision
            {
                return Err(unavailable());
            }
            automation_view(head, &workspace.workspace_id)
        })
        .collect::<Result<Vec<_>, _>>()?;
    ensure_workspace_owner(&state, &workspace.workspace_id)?;
    let next_cursor = page
        .next
        .map(|(updated_at, automation_id)| {
            serde_json::to_vec(&AutomationCursor {
                version: 1,
                workspace_id: workspace.workspace_id.clone(),
                updated_at,
                automation_id,
            })
            .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        })
        .transpose()
        .map_err(|_| unavailable())?;
    let mut response = Json(AutomationPageResponse { items, next_cursor }).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn get_automation(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let (head, revision) = store
        .get_automation(&state.principal_id, &workspace.workspace_id, &id)
        .map_err(domain_error)?
        .ok_or_else(|| domain_error(DomainError::NotFound))?;
    if revision.automation_id != head.automation_id || revision.revision != head.current_revision {
        return Err(unavailable());
    }
    ensure_workspace_owner(&state, &workspace.workspace_id)?;
    Ok(no_store(
        Json(automation_view(head, &workspace.workspace_id)?).into_response(),
    ))
}

async fn list_automation_revisions(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: Result<Query<AutomationRevisionQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    let Query(query) = query.map_err(|_| invalid())?;
    let before_revision = query
        .cursor
        .as_deref()
        .map(|cursor| decode_revision_cursor(cursor, &workspace.workspace_id, &id))
        .transpose()?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let page: AutomationRevisionPage = store
        .list_automation_revisions(
            &state.principal_id,
            &workspace.workspace_id,
            &id,
            before_revision,
            50,
        )
        .map_err(domain_error)?;
    if page
        .items
        .iter()
        .any(|revision| revision.automation_id != id || revision.revision == 0)
    {
        return Err(unavailable());
    }
    let next_cursor = page
        .next
        .map(|before_revision| {
            serde_json::to_vec(&AutomationRevisionCursor {
                version: 1,
                workspace_id: workspace.workspace_id.clone(),
                automation_id: id.clone(),
                before_revision,
            })
            .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        })
        .transpose()
        .map_err(|_| unavailable())?;
    ensure_workspace_owner(&state, &workspace.workspace_id)?;
    let mut response = Json(AutomationRevisionPageResponse {
        items: page.items,
        next_cursor,
    })
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// One persisted occurrence in an Automation's run history.
#[derive(Serialize)]
struct AutomationOccurrenceView {
    occurrence_id: String,
    automation_id: String,
    automation_revision: u64,
    routine_id: String,
    routine_revision: u64,
    trigger_id: String,
    trigger_host_runtime_id: String,
    occurrence_key: String,
    version: u64,
    claim_epoch: u64,
    claim_expires_at: Option<String>,
    status: String,
    task_id: Option<String>,
    scheduled_for: Option<String>,
    covered_misfire_range: Option<serde_json::Value>,
    trigger_input_ref: Option<serde_json::Value>,
    trigger_payload_digest: Option<String>,
    blockers: Vec<serde_json::Value>,
    created_at: String,
    updated_at: String,
}

/// The bounded run history of one Automation.
#[derive(Serialize)]
struct AutomationOccurrencePageResponse {
    items: Vec<AutomationOccurrenceView>,
    next_cursor: Option<String>,
}

/// The opaque keyset cursor of one occurrence page.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationOccurrenceCursor {
    version: u32,
    workspace_id: String,
    automation_id: String,
    created_at: String,
    occurrence_id: String,
}

/// Reads the occurrence history of one Automation.
///
/// The history reports the persisted occurrence state and the ordinary Task it
/// links. A schedule that has no future slot is not evidence that the Tasks it
/// produced succeeded: the Task outcome stays a separate fact.
async fn list_automation_occurrences(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: Result<Query<AutomationOccurrenceQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    let Query(query) = query.map_err(|_| invalid())?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(invalid());
    }
    ensure_workspace_owner(&state, &workspace.workspace_id)?;
    let after = query
        .cursor
        .as_deref()
        .map(|cursor| decode_occurrence_cursor(cursor, &workspace.workspace_id, &id))
        .transpose()?;
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| unavailable())?;
    let host = SqliteAutomationHostStore::new(
        state.store.clone(),
        AutomationHostContext {
            origin_runtime_id: state.runtime_id.clone(),
            recorded_at,
        },
    )
    .map_err(|_| unavailable())?;
    let rows = host
        .list_occurrence_page(&workspace.workspace_id, &id, after, limit + 1)
        .map_err(|_| unavailable())?;
    let more = rows.len() > limit;
    let items = rows
        .into_iter()
        .take(limit)
        .map(|item| AutomationOccurrenceView {
            occurrence_id: item.occurrence_id,
            automation_id: item.automation_id,
            automation_revision: item.automation_revision,
            routine_id: item.routine_id,
            routine_revision: item.routine_revision,
            trigger_id: item.trigger_id,
            trigger_host_runtime_id: item.trigger_host_runtime_id,
            occurrence_key: item.occurrence_key,
            version: item.version,
            claim_epoch: item.claim_epoch,
            claim_expires_at: item.claim_expires_at,
            status: item.status,
            task_id: item.task_id,
            scheduled_for: item.scheduled_for,
            covered_misfire_range: item.covered_misfire_range,
            trigger_input_ref: item.trigger_input_ref,
            trigger_payload_digest: item.trigger_payload_digest,
            blockers: item.blockers,
            created_at: item.created_at,
            updated_at: item.updated_at,
        })
        .collect::<Vec<_>>();
    let next_cursor = if more {
        items
            .last()
            .map(|item| {
                serde_json::to_vec(&AutomationOccurrenceCursor {
                    version: 1,
                    workspace_id: workspace.workspace_id.clone(),
                    automation_id: id.clone(),
                    created_at: item.created_at.clone(),
                    occurrence_id: item.occurrence_id.clone(),
                })
                .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
            })
            .transpose()
            .map_err(|_| unavailable())?
    } else {
        None
    };
    let mut response =
        Json(AutomationOccurrencePageResponse { items, next_cursor }).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Decodes the opaque occurrence page cursor of one Automation.
fn decode_occurrence_cursor(
    cursor: &str,
    workspace_id: &str,
    automation_id: &str,
) -> Result<(String, String), Response> {
    let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
    let decoded: AutomationOccurrenceCursor =
        serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if decoded.version != 1
        || decoded.workspace_id != workspace_id
        || decoded.automation_id != automation_id
        || decoded.created_at.trim().is_empty()
        || decoded.occurrence_id.trim().is_empty()
    {
        return Err(invalid());
    }
    Ok((decoded.created_at, decoded.occurrence_id))
}

/// Reads the read-only health projection of one Automation.
///
/// The projection never repairs, never re-enables, and never advances a
/// cursor. It reports the host readiness, the occurrence counters, and the
/// drift state of the pinned Routine revision.
async fn get_automation_health(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    ensure_workspace_owner(&state, &workspace.workspace_id)?;
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| unavailable())?;
    let host = SqliteAutomationHostStore::new(
        state.store.clone(),
        AutomationHostContext {
            origin_runtime_id: state.runtime_id.clone(),
            recorded_at,
        },
    )
    .map_err(|_| unavailable())?;
    let facts = host
        .health_facts(&workspace.workspace_id, &id)
        .map_err(|_| unavailable())?
        .ok_or_else(|| domain_error(DomainError::NotFound))?;
    let projection = automation_health_projection(&facts)?;
    Ok(no_store(Json(projection).into_response()))
}

/// Builds the read-only health projection from the persisted facts.
///
/// The projection reports only what the durable records prove. A missing
/// observation is `UNKNOWN`, never `HEALTHY`, and a transient failure never
/// claims drift.
fn automation_health_projection(
    facts: &storage_sqlite::AutomationHealthFacts,
) -> Result<domain_responsibility::AutomationHealth, Response> {
    let status = match facts.status.as_str() {
        "ENABLED" => domain_responsibility::AutomationStatus::Enabled,
        "PAUSED" => domain_responsibility::AutomationStatus::Paused,
        "DISABLED" => domain_responsibility::AutomationStatus::Disabled,
        _ => return Err(unavailable()),
    };
    let routine_status = match facts.routine_status.as_str() {
        "ACTIVE" | "ARCHIVED" => facts.routine_status.clone(),
        _ => return Err(unavailable()),
    };
    let mut blockers: Vec<String> = Vec::new();
    if !facts.host_ready {
        blockers.push("TRIGGER_HOST_UNAVAILABLE".to_owned());
    }
    if routine_status != "ACTIVE" {
        blockers.push("ROUTINE_NOT_ACTIVE".to_owned());
    }
    if facts.routine_current_revision != facts.routine_revision {
        blockers.push("ROUTINE_REVISION_DRIFTED".to_owned());
    }
    let routine_health = routine_health_projection(facts)?;
    Ok(domain_responsibility::AutomationHealth {
        automation_id: facts.automation_id.clone(),
        current_revision: facts.current_revision,
        status,
        host_ready: facts.host_ready,
        blockers,
        next_occurrence_at: facts
            .next_occurrence_at
            .map(domain_responsibility::format_instant)
            .transpose()
            .map_err(|_| unavailable())?,
        last_occurrence_at: facts
            .last_occurrence_at
            .map(domain_responsibility::format_instant)
            .transpose()
            .map_err(|_| unavailable())?,
        nonterminal_occurrences: facts.nonterminal_occurrences,
        occurrence_counts: facts.counts,
        drift_state: routine_health.drift_state,
        drift_evidence_refs: routine_health.drift_evidence_refs.clone(),
        routine_health,
    })
}

/// Builds the read-only Routine health projection from the persisted facts.
///
/// The success rate uses the ten most recent terminal Tasks of the pinned
/// Routine revision. `CANCELLED` runs and nonterminal runs are excluded, and
/// fewer than three eligible runs are reported as "not enough runs yet"
/// instead of a percentage.
fn routine_health_projection(
    facts: &storage_sqlite::AutomationHealthFacts,
) -> Result<domain_responsibility::RoutineHealth, Response> {
    let mut eligible = 0_u32;
    let mut successes = 0_u32;
    let mut durations: Vec<u64> = Vec::new();
    let mut last_run_at: Option<String> = None;
    let mut last_success_at: Option<String> = None;
    for outcome in &facts.routine_tasks {
        match outcome.status.as_str() {
            "COMPLETED" => {
                eligible += 1;
                successes += 1;
                last_success_at = outcome.completed_at.clone().or(last_success_at);
                if let Some(duration) = task_duration_ms(outcome) {
                    durations.push(duration);
                }
            }
            "FAILED" | "INCOMPLETE" => {
                eligible += 1;
                if let Some(duration) = task_duration_ms(outcome) {
                    durations.push(duration);
                }
            }
            // CANCELLED runs are excluded from the rate and from the duration.
            _ => continue,
        }
        last_run_at = Some(
            outcome
                .completed_at
                .clone()
                .unwrap_or_else(|| outcome.created_at.clone()),
        );
    }
    let recent_success_rate = if eligible < 3 {
        None
    } else {
        Some(f64::from(successes) / f64::from(eligible))
    };
    let average_duration_ms = if durations.is_empty() {
        None
    } else {
        Some(
            durations
                .iter()
                .copied()
                .sum::<u64>()
                .checked_div(durations.len() as u64)
                .unwrap_or_default(),
        )
    };
    // A failed run is a warning. It never claims drift on its own, and the
    // absence of an observation never claims health.
    let transient_failures = facts
        .routine_tasks
        .iter()
        .filter(|outcome| matches!(outcome.status.as_str(), "FAILED" | "INCOMPLETE"))
        .count() as u32;
    let drift = domain_responsibility::evaluate_drift_state(&domain_responsibility::DriftInputs {
        explicit_drift_evidence: Vec::new(),
        transient_failures,
        dependencies: Vec::new(),
    });
    Ok(domain_responsibility::RoutineHealth {
        routine_id: facts.routine_id.clone(),
        current_revision: facts.routine_current_revision,
        last_run_at,
        last_success_at,
        recent_success_rate,
        sample_size: eligible,
        average_duration_ms,
        observed_costs: Vec::new(),
        required_dependency_health: Vec::new(),
        drift_state: drift,
        drift_evidence_refs: Vec::new(),
    })
}

/// The elapsed milliseconds of one terminal Task, when both instants parse.
fn task_duration_ms(outcome: &storage_sqlite::RoutineTaskOutcome) -> Option<u64> {
    let created = domain_responsibility::parse_instant(&outcome.created_at)?;
    let completed = domain_responsibility::parse_instant(outcome.completed_at.as_ref()?)?;
    u64::try_from(completed.checked_sub(created)?).ok()
}

async fn create_automation(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let body: CreateAutomationBody = parse_body(&body)?;
    if body.workspace_id != workspace.workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Automation Workspace does not match the selected Workspace",
        ));
    }
    let request_id = idempotency_key(&headers)?;
    let coworker_ref = parse_coworker_ref(body.coworker_ref.clone())?;
    let automation_id = idempotent_id(
        "aut",
        &state.principal_id,
        &request_id,
        &format!("automation.create.{}", workspace.workspace_id),
    );
    execute(
        &state,
        &workspace,
        request_id,
        ResponsibilityCommand::CreateAutomation {
            automation_id,
            name: body.name,
            definition: AutomationDefinition {
                routine_id: body.routine_id,
                routine_revision: body.routine_revision,
                triggers: body.triggers,
                execution_policy: body.execution_policy,
                coworker_ref,
            },
        },
        StatusCode::CREATED,
    )
}

async fn revise_automation(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    let body: ReviseAutomationBody = parse_body(&body)?;
    let definition = AutomationDefinition {
        routine_id: body.routine_id,
        routine_revision: body.routine_revision,
        triggers: body.triggers,
        execution_policy: body.execution_policy,
        coworker_ref: parse_coworker_ref(body.coworker_ref.clone())?,
    };
    execute(
        &state,
        &workspace,
        idempotency_key(&headers)?,
        ResponsibilityCommand::ReviseAutomation {
            automation_id: id,
            expected_version: expected_version(&headers)?,
            name: body.name,
            definition,
        },
        StatusCode::OK,
    )
}

async fn pause_automation(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    change_status(&state, &headers, id, AutomationStatus::Paused).await
}

async fn resume_automation(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    change_status(&state, &headers, id, AutomationStatus::Enabled).await
}

async fn disable_automation(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    change_status(&state, &headers, id, AutomationStatus::Disabled).await
}

async fn change_status(
    state: &ApiState,
    headers: &HeaderMap,
    id: String,
    status: AutomationStatus,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(state, headers)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    execute(
        state,
        &workspace,
        idempotency_key(headers)?,
        ResponsibilityCommand::SetAutomationStatus {
            automation_id: id,
            expected_version: expected_version(headers)?,
            status,
        },
        StatusCode::OK,
    )
}

include!("automation_operator_parts/part01.rs");
include!("automation_operator_parts/part02.rs");
