use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD},
};
use operator_ipc::{
    BudgetedBody, DEFAULT_MAX_IN_FLIGHT_BODY_BYTES, InFlightBodyBudget, LogicalHeader,
    MAX_BODY_BYTES, PROTOCOL_VERSION, RequestFrame, RequestHeader, ResponseFrame, StreamMessage,
};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Emitter, Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

mod agent_binding_bridge;
mod agent_control_bridge;
mod agent_quota_bridge;
mod agent_registry_bridge;
mod approval_bridge;
mod artifact_bridge;
mod automation_bridge;
mod context_document_deletion_bridge;
mod connection_bridge;
mod conversation_bridge;
mod conversation_create_journal;
mod conversation_stream_bridge;
mod coworker_bridge;
mod delegation_profile_bridge;
mod delegation_profile_write_bridge;
mod discover_bridge;
mod goal_bridge;
mod needs_you_bridge;
mod notification_bridge;
mod presentation_bridge;
mod resource_location_bridge;
mod resource_save_bridge;
mod shell_window_bridge;
mod routine_bridge;
mod runtime_lifecycle_bridge;
mod suggestions_bridge;
mod wave8_bridge;
#[cfg(target_os = "linux")]
mod systemd_user_service;
mod task_execution_bridge;
mod user_request_bridge;
#[cfg(all(test, unix))]
mod workspace_instruction_bridge_tests;
mod workspace_root_observation_bridge;
#[cfg(test)]
mod workspace_root_scan_bridge_tests;
mod zip_intake_bridge;

#[cfg(unix)]
use operator_ipc::unix::{AuthenticatedUnixConnection, PeerCredentials, UnixEndpoint};
#[cfg(windows)]
use operator_ipc::windows::{AuthenticatedWindowsConnection, WindowsEndpoint};
#[cfg(any(unix, windows))]
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

#[cfg(any(unix, windows))]
static OPERATOR_REQUEST_SEQUENCE: AtomicU64 = AtomicU64::new(1);
#[cfg(any(unix, windows))]
static OPERATOR_IPC_RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
#[cfg(any(unix, windows))]
static OPERATOR_IPC_BODY_BUDGET: OnceLock<Arc<InFlightBodyBudget>> = OnceLock::new();

const RUNTIME_STARTUP_DEADLINE: Duration = Duration::from_secs(15);
const RUNTIME_STATUS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const STATUS_COMMAND_PROBE_TIMEOUT: Duration = Duration::from_millis(2000);
const OPERATOR_READINESS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_RUNTIME_STATUS_BYTES: usize = 1024 * 1024;
const MAX_TASK_INPUT_REFS: usize = 256;
const MAX_INSTRUCTION_PARENTS: usize = 256;

#[cfg(any(unix, windows))]
static WORKSPACE_ROOT_REQUEST_KEY: OnceLock<Result<[u8; 32], String>> = OnceLock::new();

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeStatus {
    state: String,
    runtime_id: Option<String>,
    local_incarnation_id: Option<String>,
    blockers: Vec<String>,
    last_shutdown_clean: Option<bool>,
    process_running: bool,
    operator_ready: bool,
    daemon_available: bool,
    detail: Option<String>,
}

#[tauri::command]
async fn get_runtime_status(app: AppHandle) -> Result<RuntimeStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let deadline = Instant::now() + RUNTIME_STATUS_PROBE_TIMEOUT;
        let mut status = runtime_status_until(&app, deadline);
        #[cfg(target_os = "linux")]
        if let Err(error) = app
            .path()
            .config_dir()
            .map_err(|_| "LiteCowork user configuration directory is unavailable".to_owned())
            .and_then(|config_dir| {
                let state_dir = app.path().app_data_dir().map_err(|_| {
                    "LiteCowork application data directory is unavailable".to_owned()
                })?;
                let daemon = daemon_executable(&app)?;
                systemd_user_service::verify_active(&config_dir, &daemon, &state_dir, deadline)
            })
        {
            // Keep API readiness separate from execution-service readiness. The
            // authenticated Operator API may answer while Linux's delegated unit
            // contract is unverified; do not present that as a fully ready Runtime.
            status.state = "DEGRADED".to_owned();
            if !status
                .blockers
                .iter()
                .any(|blocker| blocker == "LINUX_SYSTEMD_SERVICE_UNVERIFIED")
            {
                status
                    .blockers
                    .push("LINUX_SYSTEMD_SERVICE_UNVERIFIED".to_owned());
            }
            let api_detail = status.detail.take();
            status.detail = Some(match api_detail {
                Some(detail) => {
                    format!("{detail}; {error}. Linux delegated containment is unavailable")
                }
                None => format!("{error}. Linux delegated containment is unavailable"),
            });
        }
        status
    })
    .await
    .map_err(|_| "Runtime status operation did not complete".to_owned())
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceView {
    workspace_id: String,
    name: String,
    replication_policy: String,
    default_agent_binding_id: Option<String>,
    primary_coworker_id: Option<String>,
    status: String,
    version: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRootView {
    workspace_id: String,
    workspace_root_id: String,
    resource_id: String,
    display_name: String,
    watch_policy: String,
    replication_policy: String,
    status: String,
    location_availability: String,
    version: u64,
}

#[derive(serde::Deserialize)]
struct WorkspaceRootWire {
    workspace_id: String,
    workspace_root_id: String,
    resource_id: String,
    display_name: String,
    watch_policy: String,
    replication_policy: String,
    status: String,
    location_availability: String,
    version: u64,
}

impl From<WorkspaceRootWire> for WorkspaceRootView {
    fn from(root: WorkspaceRootWire) -> Self {
        Self {
            workspace_id: root.workspace_id,
            workspace_root_id: root.workspace_root_id,
            resource_id: root.resource_id,
            display_name: root.display_name,
            watch_policy: root.watch_policy,
            replication_policy: root.replication_policy,
            status: root.status,
            location_availability: root.location_availability,
            version: root.version,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRootPageView {
    items: Vec<WorkspaceRootView>,
    next_cursor: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRootPageWire {
    items: Vec<WorkspaceRootWire>,
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRootScanView {
    workspace_id: String,
    workspace_root_id: String,
    request_id: String,
    root_version: u64,
    status: WorkspaceRootScanStatus,
    entries_examined: u32,
    files_observed: u32,
    partial_reason: Option<String>,
    completed_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum WorkspaceRootScanStatus {
    Complete,
    Partial,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceRootScanWire {
    workspace_id: String,
    workspace_root_id: String,
    request_id: String,
    root_version: u64,
    status: String,
    entries_examined: u32,
    files_observed: u32,
    partial_reason: Option<String>,
    completed_at: String,
}

#[derive(serde::Deserialize)]
struct WorkspaceListWire {
    items: Vec<WorkspaceWire>,
}

#[derive(serde::Deserialize)]
struct WorkspaceWire {
    workspace_id: String,
    name: String,
    replication_policy: String,
    default_agent_binding_id: Option<String>,
    primary_coworker_id: Option<String>,
    status: String,
    version: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentInstallationView {
    agent_id: String,
    display_name: String,
    protocol_candidate: String,
    installation: String,
    version: Option<String>,
    authentication: String,
    session_readiness: String,
}

#[derive(serde::Deserialize)]
struct AgentInstallationListWire {
    items: Vec<AgentInstallationWire>,
}

#[derive(serde::Deserialize)]
struct AgentInstallationWire {
    agent_id: String,
    display_name: String,
    protocol_candidate: String,
    installation: String,
    version: Option<String>,
    authentication: String,
    session_readiness: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentEndpointView {
    endpoint_id: String,
    agent_profile_id: String,
    protocol: String,
    topology: String,
    protocol_version: Option<String>,
    capabilities: serde_json::Value,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentProfileObservationView {
    endpoint_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    compatible: bool,
    readiness: String,
    observed_at: String,
    offer_expires_at: String,
    constraints: serde_json::Value,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentProfileView {
    agent_profile_id: String,
    provider_key: String,
    display_name: String,
    endpoints: Vec<AgentEndpointView>,
    discovered_at: String,
    observations: Vec<AgentProfileObservationView>,
}

#[derive(serde::Deserialize)]
struct AgentEndpointWire {
    endpoint_id: String,
    agent_profile_id: String,
    protocol: String,
    topology: String,
    protocol_version: Option<String>,
    capabilities: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct AgentProfileObservationWire {
    endpoint_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    compatible: bool,
    readiness: String,
    observed_at: String,
    offer_expires_at: String,
    constraints: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct AgentProfileWire {
    agent_profile_id: String,
    provider_key: String,
    display_name: String,
    endpoints: Vec<AgentEndpointWire>,
    discovered_at: String,
    observations: Vec<AgentProfileObservationWire>,
}

#[derive(serde::Deserialize)]
struct AgentProfilePageWire {
    items: Vec<AgentProfileWire>,
    next_cursor: Option<String>,
}

impl From<AgentProfileWire> for AgentProfileView {
    fn from(profile: AgentProfileWire) -> Self {
        Self {
            agent_profile_id: profile.agent_profile_id,
            provider_key: profile.provider_key,
            display_name: profile.display_name,
            endpoints: profile
                .endpoints
                .into_iter()
                .map(|endpoint| AgentEndpointView {
                    endpoint_id: endpoint.endpoint_id,
                    agent_profile_id: endpoint.agent_profile_id,
                    protocol: endpoint.protocol,
                    topology: endpoint.topology,
                    protocol_version: endpoint.protocol_version,
                    capabilities: endpoint.capabilities,
                })
                .collect(),
            discovered_at: profile.discovered_at,
            observations: profile
                .observations
                .into_iter()
                .map(|observation| AgentProfileObservationView {
                    endpoint_id: observation.endpoint_id,
                    runtime_id: observation.runtime_id,
                    runtime_incarnation_id: observation.runtime_incarnation_id,
                    compatible: observation.compatible,
                    readiness: observation.readiness,
                    observed_at: observation.observed_at,
                    offer_expires_at: observation.offer_expires_at,
                    constraints: observation.constraints,
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentProfilePageView {
    items: Vec<AgentProfileView>,
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentBindingView {
    agent_binding_id: String,
    workspace_id: String,
    agent_profile_id: String,
    runtime_id: Option<String>,
    endpoint_selection_policy: serde_json::Value,
    auth_ref: Option<serde_json::Value>,
    configuration: serde_json::Value,
    enabled: bool,
    lead_eligible: bool,
    created_at: String,
    version: u64,
}

#[derive(serde::Deserialize)]
struct AgentBindingWire {
    agent_binding_id: String,
    workspace_id: String,
    agent_profile_id: String,
    runtime_id: Option<String>,
    endpoint_selection_policy: serde_json::Value,
    auth_ref: Option<serde_json::Value>,
    configuration: serde_json::Value,
    enabled: bool,
    lead_eligible: bool,
    created_at: String,
    version: u64,
}

#[derive(serde::Deserialize)]
struct AgentBindingPageWire {
    items: Vec<AgentBindingWire>,
    next_cursor: Option<String>,
}

impl From<AgentBindingWire> for AgentBindingView {
    fn from(binding: AgentBindingWire) -> Self {
        Self {
            agent_binding_id: binding.agent_binding_id,
            workspace_id: binding.workspace_id,
            agent_profile_id: binding.agent_profile_id,
            runtime_id: binding.runtime_id,
            endpoint_selection_policy: binding.endpoint_selection_policy,
            auth_ref: binding.auth_ref,
            configuration: binding.configuration,
            enabled: binding.enabled,
            lead_eligible: binding.lead_eligible,
            created_at: binding.created_at,
            version: binding.version,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentBindingPageView {
    items: Vec<AgentBindingView>,
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeWorkspaceBindingView {
    runtime_workspace_binding_id: String,
    runtime_id: String,
    workspace_id: String,
    enrollment_mode: String,
    status: String,
    roles: Vec<String>,
    created_at: String,
    activated_at: Option<String>,
    revoked_at: Option<String>,
    version: u64,
}

#[derive(serde::Deserialize)]
struct RuntimeWorkspaceBindingWire {
    runtime_workspace_binding_id: String,
    runtime_id: String,
    workspace_id: String,
    enrollment_mode: String,
    status: String,
    roles: Vec<String>,
    created_at: String,
    activated_at: Option<String>,
    revoked_at: Option<String>,
    version: u64,
}

#[derive(serde::Deserialize)]
struct RuntimeWorkspaceBindingPageWire {
    items: Vec<RuntimeWorkspaceBindingWire>,
    // The current-local endpoint returns a zero-or-one page with a null cursor.
    // Keep decoding the shared page envelope without exposing or consuming pagination.
    #[serde(rename = "next_cursor")]
    _next_cursor: Option<String>,
}

impl From<RuntimeWorkspaceBindingWire> for RuntimeWorkspaceBindingView {
    fn from(binding: RuntimeWorkspaceBindingWire) -> Self {
        Self {
            runtime_workspace_binding_id: binding.runtime_workspace_binding_id,
            runtime_id: binding.runtime_id,
            workspace_id: binding.workspace_id,
            enrollment_mode: binding.enrollment_mode,
            status: binding.status,
            roles: binding.roles,
            created_at: binding.created_at,
            activated_at: binding.activated_at,
            revoked_at: binding.revoked_at,
            version: binding.version,
        }
    }
}

impl From<AgentInstallationWire> for AgentInstallationView {
    fn from(agent: AgentInstallationWire) -> Self {
        Self {
            agent_id: agent.agent_id,
            display_name: agent.display_name,
            protocol_candidate: agent.protocol_candidate,
            installation: agent.installation,
            version: agent.version,
            authentication: agent.authentication,
            session_readiness: agent.session_readiness,
        }
    }
}

impl From<WorkspaceWire> for WorkspaceView {
    fn from(workspace: WorkspaceWire) -> Self {
        Self {
            workspace_id: workspace.workspace_id,
            name: workspace.name,
            replication_policy: workspace.replication_policy,
            default_agent_binding_id: workspace.default_agent_binding_id,
            primary_coworker_id: workspace.primary_coworker_id,
            status: workspace.status,
            version: workspace.version,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskSummaryView {
    task_id: String,
    status: String,
    objective: String,
    created_at: String,
    updated_at: String,
}

#[derive(serde::Deserialize)]
struct TaskSummaryWire {
    task_id: String,
    status: String,
    objective: String,
    created_at: String,
    updated_at: String,
}

#[derive(serde::Deserialize)]
struct TaskPageWire {
    items: Vec<TaskSummaryWire>,
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskPageView {
    items: Vec<TaskSummaryView>,
    next_cursor: Option<String>,
}

impl From<TaskSummaryWire> for TaskSummaryView {
    fn from(task: TaskSummaryWire) -> Self {
        Self {
            task_id: task.task_id,
            status: task.status,
            objective: task.objective,
            created_at: task.created_at,
            updated_at: task.updated_at,
        }
    }
}

#[derive(serde::Deserialize)]
struct TaskViewWire {
    task: TaskDetailRecordWire,
    current_spec_revision: TaskSpecDetailWire,
    #[serde(default)]
    allowed_commands: Vec<String>,
}

#[derive(serde::Deserialize)]
struct TaskDetailRecordWire {
    task_id: String,
    workspace_id: String,
    #[serde(default)]
    conversation_id: Option<String>,
    origin_coworker_id: Option<String>,
    origin_coworker_revision: Option<u64>,
    current_spec_revision: u64,
    current_plan_revision: Option<u64>,
    status: String,
    version: u64,
    created_at: String,
    updated_at: String,
}

#[derive(serde::Deserialize)]
struct TaskSpecDetailWire {
    task_id: String,
    revision: u64,
    objective: String,
    #[serde(default)]
    source_message_refs: Vec<String>,
    input_refs: Vec<PinnedResourceRefWire>,
    delegation_policy_snapshot: Option<storage_core::ResolvedDelegationPolicySnapshot>,
}

#[derive(serde::Deserialize)]
struct TaskSpecHistoryRevisionWire {
    task_id: String,
    // Workspace ownership is established by the selected-workspace Operator route;
    // this extra storage field is optional because the public schema omits it.
    workspace_id: Option<String>,
    revision: u64,
    parent_revisions: Vec<u64>,
    objective: String,
    authored_by: TaskSpecHistoryPrincipalWire,
    created_at: String,
    delegation_policy_snapshot: Option<storage_core::ResolvedDelegationPolicySnapshot>,
}

#[derive(serde::Deserialize)]
struct TaskSpecHistoryPrincipalWire {
    principal_id: String,
    kind: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskSpecHistoryRevisionView {
    task_id: String,
    workspace_id: String,
    revision: u64,
    parent_revisions: Vec<u64>,
    objective: String,
    authored_by: TaskSpecHistoryPrincipalView,
    created_at: String,
    delegation_policy_snapshot: Option<storage_core::ResolvedDelegationPolicySnapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskSpecHistoryPrincipalView {
    principal_id: String,
    kind: String,
}

impl TaskSpecHistoryRevisionView {
    fn from_wire(revision: TaskSpecHistoryRevisionWire, workspace_id: String) -> Self {
        Self {
            task_id: revision.task_id,
            workspace_id,
            revision: revision.revision,
            parent_revisions: revision.parent_revisions,
            objective: revision.objective,
            authored_by: TaskSpecHistoryPrincipalView {
                principal_id: revision.authored_by.principal_id,
                kind: revision.authored_by.kind,
            },
            created_at: revision.created_at,
            delegation_policy_snapshot: revision.delegation_policy_snapshot,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskSpecRevisionReceiptView {
    task_id: String,
    revision: u64,
    objective: String,
    delegation_policy_snapshot: Option<storage_core::ResolvedDelegationPolicySnapshot>,
}

#[derive(serde::Deserialize)]
struct TaskPlanRevisionWire {
    task_id: String,
    revision: u64,
    task_spec_revision: u64,
    steps: Vec<PlannedStepWire>,
}

#[derive(serde::Deserialize)]
struct PlannedStepWire {
    logical_key: String,
    title: String,
    objective: String,
}

#[derive(serde::Deserialize)]
struct TaskStepWire {
    step_id: String,
    task_id: String,
    plan_revision: u64,
    logical_key: Option<String>,
    title: String,
    objective: String,
    status: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlannedStepView {
    step_id: String,
    logical_key: String,
    title: String,
    objective: String,
    status: String,
}

#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct PinnedResourceRefWire {
    workspace_id: String,
    resource_id: String,
    revision_id: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PinnedResourceRefInput {
    workspace_id: String,
    resource_id: String,
    revision_id: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PinnedResourceRefView {
    workspace_id: String,
    resource_id: String,
    revision_id: String,
}

fn task_create_request_payload(
    workspace_id: &str,
    conversation_id: Option<&str>,
    source_message_refs: &[String],
    objective: &str,
    input_refs: &[PinnedResourceRefInput],
    preferred_lead_agent_binding_id: &str,
    coworker_id: Option<&str>,
    expected_coworker_version: Option<u64>,
) -> serde_json::Value {
    serde_json::json!({
        "workspace_id": workspace_id,
        "conversation_id": conversation_id,
        "source_message_refs": source_message_refs,
        "objective": objective,
        "constraints": [],
        "non_goals": [],
        "input_refs": input_refs.iter().map(|input| serde_json::json!({
            "workspace_id": input.workspace_id,
            "resource_id": input.resource_id,
            "revision_id": input.revision_id,
        })).collect::<Vec<_>>(),
        "required_outputs": [],
        "acceptance_criteria": [],
        "approvals_required": [],
        "preferred_lead_agent_binding_id": preferred_lead_agent_binding_id,
        "coworker_id": coworker_id,
        "expected_coworker_version": expected_coworker_version,
        "placement_preference": "AUTO",
    })
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskDetailView {
    task_id: String,
    workspace_id: String,
    conversation_id: Option<String>,
    source_message_refs: Vec<String>,
    origin_coworker_id: Option<String>,
    origin_coworker_revision: Option<u64>,
    current_spec_revision: u64,
    current_plan_revision: Option<u64>,
    status: String,
    task_version: u64,
    objective: String,
    input_refs: Vec<PinnedResourceRefView>,
    delegation_policy_snapshot: Option<storage_core::ResolvedDelegationPolicySnapshot>,
    allowed_commands: Vec<String>,
    plan_spec_revision: Option<u64>,
    plan_is_stale: bool,
    planned_steps: Vec<PlannedStepView>,
    created_at: String,
    updated_at: String,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum TaskPlanningBlocker {
    TaskStateNotEligible,
    PlanAlreadyAccepted,
    CurrentLeadOrEndpointUnavailable,
    TaskIsolationUnavailable,
    NativeCapabilitiesUnmediated,
    ProtocolUnqualified,
    ProcessContainmentUnqualified,
    PlanningContextResourceUnavailable,
    SessionSettlementUnavailable,
    ProviderUnsupported,
    WindowsEnvironmentProviderUnavailable,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskPlanningReadinessWire {
    task_id: String,
    task_version: u64,
    task_spec_revision: u64,
    task_status: String,
    observed_at: String,
    dispatch_available: bool,
    planning_started: bool,
    agent_session_started: bool,
    plan_created: bool,
    blockers: Vec<TaskPlanningBlocker>,
}

include!("lib_parts/part01.rs");
include!("lib_parts/part02.rs");
include!("lib_parts/part03.rs");
include!("lib_parts/part04.rs");
include!("lib_parts/part05.rs");
/// 5-second renderer-ack quit watchdog state (Phase A5).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_shell_panic_hook();
    let _single_instance_lock = prepare_desktop_shell_runtime_isolation();
    if let Err(error) = tauri::Builder::default()
        .setup(|app| {
            if let Err(tray_error) = setup_system_tray(app) {
                eprintln!("LiteCowork system tray initialization skipped: {tray_error}");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            shell_window_bridge::acknowledge_renderer_quit,
            shell_window_bridge::set_privacy_capture_protection,
            get_runtime_status,
            runtime_lifecycle_bridge::get_runtime_lifecycle,
            runtime_lifecycle_bridge::get_runtime_stop_preview,
            runtime_lifecycle_bridge::check_for_update,
            runtime_lifecycle_bridge::install_update,
            runtime_lifecycle_bridge::request_local_runtime_stop,
            list_agent_installations,
            agent_control_bridge::get_agent_control_descriptor,
            agent_control_bridge::refresh_agent_control_descriptor,
            agent_control_bridge::begin_agent_authentication,
            agent_binding_bridge::open_agent_native_configuration,
            agent_quota_bridge::get_agent_quota_observation,
            discover_bridge::discover_request,
            connection_bridge::list_connections,
            connection_bridge::disconnect_connection,
            connection_bridge::begin_connection,
            connection_bridge::probe_connection_device_authorization_availability,
            connection_bridge::poll_connection_device_authorization,
            connection_bridge::cancel_connection_device_authorization,
            connection_bridge::open_github_device_verification_uri,
            connection_bridge::issue_connector_read_grant,
            connection_bridge::request_golden_read,
            connection_bridge::request_golden_write,
            agent_registry_bridge::list_agent_registry,
            agent_registry_bridge::refresh_agent_registry,
            list_agent_profiles,
            probe_agent_profile,
            list_agent_bindings,
            create_agent_binding,
            enable_agent_binding,
            disable_agent_binding,
            list_workspace_runtime_bindings,
            enroll_local_runtime,
            list_workspaces,
            list_workspace_roots,
            scan_workspace_root,
            workspace_root_observation_bridge::search_workspace_root_observations,
            add_workspace_root,
            revoke_workspace_root,
            list_tasks,
            needs_you_bridge::list_needs_you,
            approval_bridge::get_approval_detail,
            approval_bridge::resolve_approval,
            user_request_bridge::get_user_request_detail,
            user_request_bridge::respond_user_request,
            user_request_bridge::dismiss_user_request,
            create_task,
            get_task,
            list_task_spec_revisions,
            get_task_planning_readiness,
            revise_task_spec,
            task_execution_bridge::accept_task_plan,
            task_execution_bridge::start_task_planning,
            task_execution_bridge::start_task_attempt,
            task_execution_bridge::prepare_task_attempt_isolation,
            task_execution_bridge::list_task_attempts,
            task_execution_bridge::get_task_proposed_plan,
            task_execution_bridge::list_task_effects,
            task_execution_bridge::list_task_verification_runs,
            task_execution_bridge::cancel_task,
            task_execution_bridge::pause_task,
            task_execution_bridge::resume_task,
            task_execution_bridge::steer_task,
            task_execution_bridge::recover_task_step,
            create_workspace,
            update_workspace_policy,
            archive_workspace,
            rename_workspace,
            set_workspace_default_agent_binding,
            list_workspace_instructions,
            create_workspace_instruction_revision,
            get_resource_detail,
            set_context_document_status,
            context_document_deletion_bridge::begin_context_document_deletion,
            context_document_deletion_bridge::get_context_document_deletion_status,
            list_resource_revisions,
            create_resource_revision_upload,
            commit_resource_revision_upload,
            import_resource,
            create_resource_upload,
            get_resource_upload,
            upload_resource_chunk,
            commit_resource_upload,
            list_resources,
            search_resources,
            rebuild_resource_text_index,
            preview_resource_text,
            preview_resource_text_with_provenance,
            artifact_bridge::artifact_read,
            artifact_bridge::artifact_library_command,
            conversation_bridge::list_conversations,
            conversation_bridge::search_conversations,
            conversation_bridge::list_pending_conversation_creates,
            conversation_bridge::list_pending_conversation_sends,
            conversation_bridge::create_conversation,
            conversation_bridge::create_conversation_with_first_turn,
            conversation_bridge::acknowledge_conversation_create,
            conversation_bridge::acknowledge_conversation_send,
            conversation_bridge::get_conversation,
            conversation_bridge::set_conversation_agent_binding,
            conversation_bridge::submit_conversation_turn,
            conversation_bridge::retry_conversation_turn,
            conversation_bridge::cancel_conversation_turn,
            conversation_bridge::list_conversation_turn_activity,
            conversation_bridge::get_conversation_turn_context_used,
            conversation_bridge::list_conversation_turn_permissions,
            conversation_bridge::list_workspace_live_conversation_permissions,
            conversation_bridge::reply_conversation_permission,
            conversation_bridge::get_conversation_presentation,
            conversation_bridge::get_rich_presentation,
            conversation_stream_bridge::subscribe_conversation_stream,
            conversation_stream_bridge::subscribe_task_stream,
            conversation_stream_bridge::subscribe_runtime_inventory_stream,
            conversation_stream_bridge::acknowledge_conversation_stream_frame,
            conversation_stream_bridge::unsubscribe_conversation_stream,
            artifact_bridge::artifact_save_as,
            resource_save_bridge::resource_save_as,
            artifact_bridge::artifact_edit_head,
            artifact_bridge::artifact_append_text_version,
            artifact_bridge::artifact_create,
            artifact_bridge::artifact_capabilities,
            automation_bridge::automation_request,
            coworker_bridge::coworker_request,
            delegation_profile_bridge::list_delegation_profiles,
            delegation_profile_bridge::list_delegation_profile_revisions,
            delegation_profile_bridge::get_delegation_profile_performance,
            delegation_profile_write_bridge::create_delegation_profile,
            delegation_profile_write_bridge::revise_delegation_profile,
            delegation_profile_write_bridge::duplicate_delegation_profile,
            goal_bridge::goal_request,
            notification_bridge::notification_request,
            suggestions_bridge::list_suggestions,
            suggestions_bridge::suggestion_owner_action,
            suggestions_bridge::accept_suggestion_task,
            suggestions_bridge::list_suggestion_preferences,
            suggestions_bridge::set_suggestion_preference,
            presentation_bridge::get_task_presentation,
            presentation_bridge::get_task_progress,
            routine_bridge::routine_request,
            zip_intake_bridge::get_zip_intake_readiness,
            wave8_bridge::wave8_get_status,
            wave8_bridge::wave8_cua_observe,
            wave8_bridge::wave8_cua_takeover,
            wave8_bridge::wave8_cdp_discover,
            wave8_bridge::wave8_brain_get,
            wave8_bridge::wave8_brain_put,
            wave8_bridge::wave8_terminal_exec,
            start_local_runtime
        ])
        .run(tauri::generate_context!())
    {
        eprintln!("LiteCowork desktop shell failed to start: {error}");
        std::process::exit(1);
    }
}

include!("lib_tests.rs");
