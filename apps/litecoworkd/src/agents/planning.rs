//! Runtime-local planning preflight. The existing native transports do not provide
//! Task isolation or lifecycle settlement, so preflight never starts a provider.
//! This gate applies only to this preflight path. Native thread/turn constructors
//! remain separately callable internal transport operations; this is not a global
//! enforcement boundary or proof that those constructors are admitted planners.

use crate::environment_isolation::IsolationAttestation;
use crate::plan_proposal_store::{
    PendingPlanProposal, PendingPlanProposalStep, PlanProposalStoreError,
    RuntimeLocalPlanProposalStore,
};
use domain_task::{
    PreparePlanningAssignment, TaskPlanningPacket, TaskService, parse_initial_plan_output,
};
use serde::Serialize;
use serde_json::json;
use storage_core::{
    AgentCatalogStore, AgentSessionStore, EventDraft, MarkStartingAgentSessionLost,
    PlanningIsolationAdmissionProof, StoreError, TaskStore,
};
use storage_sqlite::SqliteWorkspaceStore;

/// Closed planning-session tool allowlist (TASK-RUNTIME). Write, shell, MCP, network,
/// and other Trust-bypassing native tools must stay disabled/mediated (A-89).
pub(crate) const PLANNING_ALLOWED_TOOLS: &[&str] =
    &["task.read", "plan.propose", "user.clarify"];

/// Maximum lifetime of a staged pending plan proposal awaiting owner Accept.
const PENDING_PLAN_PROPOSAL_TTL_MS: i64 = 15 * 60 * 1000;

/// Qualification/admission gaps, not persisted Task blockers or public ErrorCodes.
/// These observations cannot change Task/Step/Attempt state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum PlanningDispatchBlocker {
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

/// Safe projection of a preflight, without model input or native configuration.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct LocalPlanningPreflightView {
    pub task_id: String,
    pub task_version: u64,
    pub task_spec_revision: u64,
    pub lead_agent_binding_id: String,
    pub endpoint_id: String,
    pub dispatch_available: bool,
    pub dispatch_blockers: Vec<PlanningDispatchBlocker>,
}

/// Bounded input prepared from storage. It carries no producer authority and does
/// not reserve an AgentSession, activate a Task, or create an execution Attempt.
/// No Debug/Serialize implementation: a model prompt is not diagnostic output.
pub(crate) struct LocalPlanningPreflight {
    view: LocalPlanningPreflightView,
    // Retained for the future admission path that will construct the native session.
    #[allow(dead_code)]
    packet: TaskPlanningPacket,
}

impl LocalPlanningPreflight {
    pub(crate) fn view(&self) -> &LocalPlanningPreflightView {
        &self.view
    }
    // Task/Attempt planning admission and session reservation are not integrated yet.
    #[allow(dead_code)]
    pub(crate) fn packet(&self) -> &TaskPlanningPacket {
        &self.packet
    }

    /// A mandatory check before session reservation, not after process startup.
    /// Readiness probes and installed executables cannot satisfy these boundaries.
    // Task/Attempt admission remains fail-closed until isolation and settlement are integrated.
    #[allow(dead_code)]
    pub(crate) fn require_dispatch(&self) -> Result<(), StoreError> {
        if self.view.dispatch_available {
            return Ok(());
        }
        Err(StoreError::Invalid(format!(
            "native Task planning dispatch is unavailable; blockers={}",
            self.view
                .dispatch_blockers
                .iter()
                .map(|blocker| format!("{blocker:?}"))
                .collect::<Vec<_>>()
                .join(",")
        )))
    }
}

/// Build a storage admission proof from a current ENFORCED IsolationAttestation.
/// Incomplete, expired, or non-ENFORCED rows return `None` (fail closed).
pub(crate) fn planning_isolation_admission_proof(
    attestation: &IsolationAttestation,
    evaluated_at_ms: i64,
) -> Option<PlanningIsolationAdmissionProof> {
    if !attestation.filesystem_enforcement.is_enforced()
        || !attestation.process_tree_enforcement.is_enforced()
        || !attestation.network_enforcement.is_enforced()
        || !attestation.resource_limit_enforcement.is_enforced()
        || evaluated_at_ms < attestation.observed_at_ms
        || evaluated_at_ms >= attestation.expires_at_ms
    {
        return None;
    }
    Some(PlanningIsolationAdmissionProof {
        environment_id: attestation.environment_id.clone(),
        workspace_id: attestation.workspace_id.clone(),
        task_id: attestation.task_id.clone(),
        runtime_id: attestation.runtime_id.clone(),
        runtime_incarnation_id: attestation.runtime_incarnation_id.clone(),
        filesystem_enforcement: "ENFORCED".to_owned(),
        process_tree_enforcement: "ENFORCED".to_owned(),
        network_enforcement: "ENFORCED".to_owned(),
        resource_limit_enforcement: "ENFORCED".to_owned(),
        observed_at_ms: attestation.observed_at_ms,
        expires_at_ms: attestation.expires_at_ms,
        evaluated_at_ms,
    })
}

fn isolation_attestation_clears_blocker(
    attestation: Option<&IsolationAttestation>,
    now_ms: i64,
) -> bool {
    attestation
        .and_then(|row| planning_isolation_admission_proof(row, now_ms))
        .is_some()
}

/// T04 process-scope evidence: process-tree ENFORCED on a current admission-ready
/// attestation clears ProcessContainmentUnqualified. Incomplete observations do not.
fn process_containment_cleared(
    attestation: Option<&IsolationAttestation>,
    now_ms: i64,
) -> bool {
    attestation.is_some_and(|row| {
        isolation_attestation_clears_blocker(Some(row), now_ms)
            && row.process_tree_enforcement.is_enforced()
    })
}

/// Authenticate the owner before this internal call. TaskService resolves the
/// persisted lead and fresh endpoint; storage remains the later admission authority.
/// The Runtime identity must come from litecoworkd, never the request JSON.
pub(crate) fn prepare_local_task_planning<S: TaskStore + AgentCatalogStore>(
    store: S,
    request: PreparePlanningAssignment,
    isolation_attestation: Option<&IsolationAttestation>,
    now_ms: i64,
) -> Result<LocalPlanningPreflight, StoreError> {
    let assignment = TaskService::new(store).prepare_planning_assignment(request)?;
    let packet = TaskPlanningPacket::from_assignment(&assignment)?;
    let wire_protocol = assignment
        .endpoint
        .capabilities
        .get("protocol")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&assignment.endpoint.protocol);
    let dispatch_blockers = dispatch_blockers(
        wire_protocol,
        isolation_attestation,
        now_ms,
        true,
    );
    let dispatch_available = dispatch_blockers.is_empty();
    Ok(LocalPlanningPreflight {
        view: LocalPlanningPreflightView {
            task_id: packet.task_id().to_owned(),
            task_version: packet.task_version(),
            task_spec_revision: packet.task_spec_revision(),
            lead_agent_binding_id: packet.lead_agent_binding_id().to_owned(),
            endpoint_id: assignment.endpoint.endpoint_id,
            dispatch_available,
            dispatch_blockers,
        },
        packet,
    })
}

fn conformance_at_least_code(
    evidence: crate::agents::provider_conformance::ConformanceEvidence,
) -> bool {
    matches!(
        evidence,
        crate::agents::provider_conformance::ConformanceEvidence::Code
            | crate::agents::provider_conformance::ConformanceEvidence::Integrated
            | crate::agents::provider_conformance::ConformanceEvidence::Qualified
    )
}

fn open_code_planning_row(
) -> Option<&'static crate::agents::provider_conformance::ProviderConformanceRow> {
    crate::agents::provider_conformance::provider_conformance_matrix()
        .iter()
        .find(|row| {
            row.protocol == "OPENCODE_SERVER"
                && row.production_dispatchable
                && conformance_at_least_code(row.dimensions.protocol_version)
        })
}

/// OpenCode HTTP/SSE is the only V1 Conversation row with protocol_version CODE and
/// production_dispatchable. Task planning reuses that exact harness/version declaration
/// to clear ProtocolUnqualified; other protocols stay blocked (T05 / 002-T20).
fn protocol_qualified_for_planning(protocol: &str) -> bool {
    protocol == "OPENCODE_SERVER" && open_code_planning_row().is_some()
}

/// Session settlement clears only when the Linux harness row declares cancellation/
/// quiescence and restart/reconnect at CODE+ (T05). Conversation settlement CODE is
/// not Task-planning QUALIFIED; this is the declared harness evidence gate only.
fn session_settlement_available(protocol: &str) -> bool {
    if protocol != "OPENCODE_SERVER" {
        return false;
    }
    open_code_planning_row().is_some_and(|row| {
        conformance_at_least_code(row.dimensions.cancellation_quiescence)
            && conformance_at_least_code(row.dimensions.restart_reconnect)
    })
}

/// Native permission decision for a TASK_PLANNING session. `always` is forbidden:
/// planning must not persist provider-side allow rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlanningPermissionDecision {
    /// Allow one matching allowlisted read/clarify action for this request only.
    AllowOnce,
    /// Reject the native capability. Default for every non-allowlisted action.
    Reject,
}

/// Map a native permission `action` (or tool name) onto the closed planning allowlist.
/// Unknown, empty, write, shell, MCP, edit, and network actions are Reject (A-89).
pub(crate) fn decide_planning_native_permission(action: &str) -> PlanningPermissionDecision {
    let normalized = action.trim().to_ascii_lowercase();
    match normalized.as_str() {
        // task.read
        "read" | "task.read" | "read_file" | "readfile" | "view" | "grep" | "search" | "list"
        | "glob" | "list_dir" | "listdir" => PlanningPermissionDecision::AllowOnce,
        // user.clarify — provider may surface an ask/question tool
        "ask" | "question" | "clarify" | "user.clarify" | "ask_user" | "askuser" => {
            PlanningPermissionDecision::AllowOnce
        }
        // plan.propose is structured model output, never a native filesystem/tool grant
        "plan.propose" | "plan_propose" => PlanningPermissionDecision::Reject,
        // Consequential / Trust-bypassing capabilities stay closed
        _ => PlanningPermissionDecision::Reject,
    }
}

/// Map planning policy onto the supervisor's OpenCode permission reply vocabulary.
/// Planning never uses a persistent `always` allow.
pub(crate) fn planning_permission_to_native_decision(
    action: &str,
) -> crate::agents::supervisor::NativePermissionDecision {
    match decide_planning_native_permission(action) {
        PlanningPermissionDecision::AllowOnce => {
            crate::agents::supervisor::NativePermissionDecision::AllowOnce
        }
        PlanningPermissionDecision::Reject => {
            crate::agents::supervisor::NativePermissionDecision::RejectSessionPending
        }
    }
}

fn planning_permission_policy_deny_by_default() -> bool {
    // Proven by decide_planning_native_permission: empty and write/shell/mcp reject.
    matches!(
        decide_planning_native_permission(""),
        PlanningPermissionDecision::Reject
    ) && matches!(
        decide_planning_native_permission("edit"),
        PlanningPermissionDecision::Reject
    ) && matches!(
        decide_planning_native_permission("bash"),
        PlanningPermissionDecision::Reject
    ) && matches!(
        decide_planning_native_permission("mcp"),
        PlanningPermissionDecision::Reject
    )
}

/// A-89 / TASK-RUNTIME: clear only when OpenCode declares permission allow/deny/defer
/// at CODE+ and LiteCowork enforces deny-by-default against [`PLANNING_ALLOWED_TOOLS`].
fn native_capabilities_mediated(protocol: &str) -> bool {
    if protocol != "OPENCODE_SERVER" || !planning_permission_policy_deny_by_default() {
        return false;
    }
    open_code_planning_row().is_some_and(|row| {
        conformance_at_least_code(row.dimensions.permission_allow_deny_defer)
    })
}

/// Bounded preflight packet materialization clears PlanningContextResourceUnavailable
/// for readiness. Session admission still requires the later persisted context Resource.
fn planning_context_materialized(packet_built: bool) -> bool {
    packet_built
}

fn dispatch_blockers(
    protocol: &str,
    isolation_attestation: Option<&IsolationAttestation>,
    now_ms: i64,
    packet_built: bool,
) -> Vec<PlanningDispatchBlocker> {
    let mut blockers = Vec::new();
    if !isolation_attestation_clears_blocker(isolation_attestation, now_ms) {
        blockers.push(PlanningDispatchBlocker::TaskIsolationUnavailable);
    }
    if !native_capabilities_mediated(protocol) {
        blockers.push(PlanningDispatchBlocker::NativeCapabilitiesUnmediated);
    }
    if !protocol_qualified_for_planning(protocol) {
        blockers.push(PlanningDispatchBlocker::ProtocolUnqualified);
    }
    if !process_containment_cleared(isolation_attestation, now_ms) {
        blockers.push(PlanningDispatchBlocker::ProcessContainmentUnqualified);
    }
    if !planning_context_materialized(packet_built) {
        blockers.push(PlanningDispatchBlocker::PlanningContextResourceUnavailable);
    }
    if !session_settlement_available(protocol) {
        blockers.push(PlanningDispatchBlocker::SessionSettlementUnavailable);
    }
    if !matches!(protocol, "CODEX_APP_SERVER" | "OPENCODE_SERVER") {
        blockers.push(PlanningDispatchBlocker::ProviderUnsupported);
    }
    #[cfg(windows)]
    {
        blockers.push(PlanningDispatchBlocker::WindowsEnvironmentProviderUnavailable);
    }
    blockers
}

/// Startup recovery facts for stranded TASK_PLANNING sessions (T05).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct TaskPlanningRecoveryReport {
    pub starting_sessions_released: usize,
    pub failures: usize,
}

/// Mark every durable STARTING TASK_PLANNING session LOST after daemon restart.
/// Never fabricates a plan, PlanRevision, Step, or Attempt.
pub(crate) fn recover_task_planning_sessions(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    occurred_at: &str,
) -> TaskPlanningRecoveryReport {
    let mut report = TaskPlanningRecoveryReport::default();
    let workspaces = match store.list_workspaces() {
        Ok(workspaces) => workspaces,
        Err(_) => {
            report.failures += 1;
            return report;
        }
    };
    for workspace in workspaces {
        let sessions = match store.list_starting_task_planning_sessions(
            &workspace.workspace_id,
            100,
        ) {
            Ok(sessions) => sessions,
            Err(_) => {
                report.failures += 1;
                continue;
            }
        };
        for session in sessions {
            if session.runtime_id != runtime_id {
                continue;
            }
            let Some(task_id) = session.task_id.as_deref() else {
                report.failures += 1;
                continue;
            };
            let Some(task_spec_revision) = session.task_spec_revision else {
                report.failures += 1;
                continue;
            };
            let next_version = match session.version.checked_add(1) {
                Some(version) => version,
                None => {
                    report.failures += 1;
                    continue;
                }
            };
            let event = EventDraft {
                event_id: format!(
                    "planning-recovery-{}-{}",
                    session.agent_session_id, next_version
                ),
                workspace_id: session.workspace_id.clone(),
                entity_type: "AgentSession".to_owned(),
                entity_id: session.agent_session_id.clone(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: next_version,
                hlc_timestamp: occurred_at.to_owned(),
                correlation_id: format!("planning-recovery-{runtime_id}"),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.lost.v1".to_owned(),
                payload: json!({
                    "agent_session_id": session.agent_session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id": task_id},
                    "agent_binding_id": session.agent_binding_id,
                    "endpoint_id": session.endpoint_id,
                    "runtime_id": session.runtime_id,
                    "runtime_incarnation_id": session.runtime_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "LOST",
                    "reported_at": occurred_at,
                }),
                recorded_at: occurred_at.to_owned(),
            };
            match store.mark_starting_task_planning_session_lost(MarkStartingAgentSessionLost {
                workspace_id: session.workspace_id.clone(),
                agent_session_id: session.agent_session_id.clone(),
                expected_version: session.version,
                occurred_at: occurred_at.to_owned(),
                event,
            }) {
                Ok(_) => report.starting_sessions_released += 1,
                Err(_) => report.failures += 1,
            }
        }
    }
    report
}

/// Parse native planner output and stage it for owner Accept. Malformed/oversized
/// output writes nothing. Does not create PlanRevision, Step, Attempt, or grants.
pub(crate) fn stage_plan_proposal_from_native_output(
    store: &RuntimeLocalPlanProposalStore,
    workspace_id: &str,
    task_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    agent_session_id: &str,
    task_spec_revision: u64,
    observed_at_ms: i64,
    output: &[u8],
) -> Result<PendingPlanProposal, StoreError> {
    let proposed = parse_initial_plan_output(output)?;
    let steps = proposed
        .into_iter()
        .map(|step| PendingPlanProposalStep {
            title: step.title,
            objective: step.objective,
            logical_key: Some(step.logical_key),
            dependencies: step.depends_on_logical_keys,
            required_capabilities: step.required_capabilities,
            acceptance_criteria: step.acceptance_criteria,
        })
        .collect::<Vec<_>>();
    let proposal = PendingPlanProposal {
        workspace_id: workspace_id.to_owned(),
        task_id: task_id.to_owned(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        agent_session_id: agent_session_id.to_owned(),
        task_spec_revision,
        observed_at_ms,
        expires_at_ms: observed_at_ms.saturating_add(PENDING_PLAN_PROPOSAL_TTL_MS),
        steps,
    };
    store.store(&proposal).map_err(|error| match error {
        PlanProposalStoreError::InvalidRecord(message) => StoreError::Invalid(message),
        PlanProposalStoreError::IncarnationMismatch => StoreError::Invalid(
            "plan proposal Runtime incarnation mismatch".to_owned(),
        ),
        PlanProposalStoreError::Io(message) => StoreError::Io(message),
    })?;
    Ok(proposal)
}

/// P0-06 production staging path: parse native planner output and stage it
/// in the authoritative SQLite v41 store. The proposal digest is computed
/// exactly as the former JSON store computed it (over the daemon
/// `PendingPlanProposal` record), then bound to the stored Steps. Malformed
/// output writes nothing; no PlanRevision, Step, Attempt or grant is created.
pub(crate) fn stage_plan_proposal_from_native_output_sqlite(
    store: &storage_sqlite::SqlitePendingPlanProposalStore,
    workspace_id: &str,
    task_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    agent_session_id: &str,
    task_spec_revision: u64,
    observed_at_ms: i64,
    output: &[u8],
) -> Result<storage_core::PendingPlanProposalRecord, StoreError> {
    use storage_core::PendingPlanProposalStore;
    let proposed = parse_initial_plan_output(output)?;
    let daemon_steps: Vec<PendingPlanProposalStep> = proposed
        .iter()
        .map(|step| PendingPlanProposalStep {
            title: step.title.clone(),
            objective: step.objective.clone(),
            logical_key: Some(step.logical_key.clone()),
            dependencies: step.depends_on_logical_keys.clone(),
            required_capabilities: step.required_capabilities.clone(),
            acceptance_criteria: step.acceptance_criteria.clone(),
        })
        .collect();
    let expires_at_ms = observed_at_ms.saturating_add(PENDING_PLAN_PROPOSAL_TTL_MS);
    let daemon_proposal = PendingPlanProposal {
        workspace_id: workspace_id.to_owned(),
        task_id: task_id.to_owned(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        agent_session_id: agent_session_id.to_owned(),
        task_spec_revision,
        observed_at_ms,
        expires_at_ms,
        steps: daemon_steps,
    };
    let proposal_digest = daemon_proposal
        .digest()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let recorded_at = {
        let now = time::OffsetDateTime::now_utc();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
            now.nanosecond(),
        )
    };
    let record = storage_core::PendingPlanProposalRecord {
        workspace_id: workspace_id.to_owned(),
        task_id: task_id.to_owned(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        agent_session_id: agent_session_id.to_owned(),
        task_spec_revision,
        proposal_digest,
        steps: proposed
            .into_iter()
            .map(|step| storage_core::PlannedStepRecord {
                logical_key: step.logical_key,
                title: step.title,
                objective: step.objective,
                depends_on_logical_keys: step.depends_on_logical_keys,
                required_capabilities: step.required_capabilities,
                acceptance_criteria: step.acceptance_criteria,
            })
            .collect(),
        observed_at_ms,
        expires_at_ms,
        recorded_at,
    };
    record.validate()?;
    store.stage_pending_plan_proposal(&record)?;
    Ok(record)
}

/// Failure modes of one ACP planning turn. Transport failures never stage a
/// proposal; storage failures surface the exact `StoreError`.
#[derive(Debug)]
pub(crate) enum PlanningTurnError {
    Transport(String),
    Storage(StoreError),
}

impl std::fmt::Display for PlanningTurnError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => write!(formatter, "planning turn transport: {message}"),
            Self::Storage(error) => write!(formatter, "planning turn storage: {error}"),
        }
    }
}

impl std::error::Error for PlanningTurnError {}

impl From<StoreError> for PlanningTurnError {
    fn from(error: StoreError) -> Self {
        Self::Storage(error)
    }
}

/// Execute one qualified ACP planning turn and stage its completed output
/// into the authoritative SQLite v41 proposal store (P0-06 completion wiring).
///
/// The caller owns provider/session admission *before* this call (planning
/// preflight `dispatch_blockers` must be clear and the durable
/// TASK_PLANNING session ACTIVE); this function owns the turn itself:
/// create the native ACP session, prompt it behind the closed planning
/// permission allowlist, require an `end_turn` stop so a cancelled/refused
/// turn never stages partial output, then stage via
/// `stage_plan_proposal_from_acp_outcome_sqlite`. Malformed output fails
/// closed inside staging and writes nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_acp_planning_turn(
    host: &mut crate::agents::acp_subprocess::AcpSubprocessHost,
    proposal_store: &storage_sqlite::SqlitePendingPlanProposalStore,
    workspace_root: std::path::PathBuf,
    workspace_id: &str,
    task_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    agent_session_id: &str,
    task_spec_revision: u64,
    observed_at_ms: i64,
    prompt_text: &str,
) -> Result<storage_core::PendingPlanProposalRecord, PlanningTurnError> {
    use crate::agents::acp_client::AcpStopReason;
    let native_session_id = host
        .create_session_with_mcp(&[])
        .map_err(|error| PlanningTurnError::Transport(format!("{error:?}")))?;
    let mut handler =
        crate::agents::acp_subprocess::planning_acp_handler(workspace_root);
    let outcome = host
        .prompt(&native_session_id, prompt_text, &mut handler, None)
        .map_err(|error| PlanningTurnError::Transport(format!("{error:?}")))?;
    if outcome.stop_reason != AcpStopReason::EndTurn {
        return Err(PlanningTurnError::Transport(format!(
            "planning turn ended with {:?}, not end_turn; refusing to stage partial output",
            outcome.stop_reason
        )));
    }
    let record = crate::agents::acp_subprocess::stage_plan_proposal_from_acp_outcome_sqlite(
        proposal_store,
        workspace_id,
        task_id,
        runtime_id,
        runtime_incarnation_id,
        agent_session_id,
        task_spec_revision,
        observed_at_ms,
        &outcome,
    )?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment_isolation::IsolationAttestation;
    use domain_environment::environment::EnforcementStatus;

    fn attestation(enforced: bool, expires_at_ms: i64) -> IsolationAttestation {
        let status = if enforced {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::Unknown
        };
        IsolationAttestation {
            environment_id: "environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            provider_kind: "local-bubblewrap".to_owned(),
            provider_version: "test".to_owned(),
            operating_system: "linux".to_owned(),
            operating_system_build: "test".to_owned(),
            normalized_policy_digest: "sha256:policy".to_owned(),
            pinned_input_set_digest: "sha256:inputs".to_owned(),
            readable_root_set_digest: "sha256:readable".to_owned(),
            writable_root_set_digest: "sha256:writable".to_owned(),
            filesystem_enforcement: status,
            process_tree_enforcement: status,
            network_enforcement: status,
            resource_limit_enforcement: status,
            observed_at_ms: 1_000,
            expires_at_ms,
        }
    }

    #[test]
    fn existing_native_transports_always_retain_dispatch_gates() {
        let open_code = dispatch_blockers("OPENCODE_SERVER", None, 5_000, true);
        assert!(open_code.contains(&PlanningDispatchBlocker::TaskIsolationUnavailable));
        assert!(open_code.contains(&PlanningDispatchBlocker::ProcessContainmentUnqualified));
        assert!(!open_code.contains(&PlanningDispatchBlocker::NativeCapabilitiesUnmediated));
        assert!(!open_code.contains(&PlanningDispatchBlocker::ProtocolUnqualified));
        assert!(!open_code.contains(&PlanningDispatchBlocker::SessionSettlementUnavailable));
        assert!(!open_code.contains(&PlanningDispatchBlocker::PlanningContextResourceUnavailable));
        assert!(!open_code.contains(&PlanningDispatchBlocker::ProviderUnsupported));

        let codex = dispatch_blockers("CODEX_APP_SERVER", None, 5_000, true);
        assert!(codex.contains(&PlanningDispatchBlocker::TaskIsolationUnavailable));
        assert!(codex.contains(&PlanningDispatchBlocker::NativeCapabilitiesUnmediated));
        assert!(codex.contains(&PlanningDispatchBlocker::ProtocolUnqualified));
        assert!(codex.contains(&PlanningDispatchBlocker::SessionSettlementUnavailable));
        assert!(!codex.contains(&PlanningDispatchBlocker::ProviderUnsupported));

        assert!(
            dispatch_blockers("UNKNOWN", None, 5_000, true)
                .contains(&PlanningDispatchBlocker::ProviderUnsupported)
        );
    }

    #[test]
    fn dispatch_available_when_opencode_attestation_and_mediation_hold() {
        assert!(!dispatch_blockers("OPENCODE_SERVER", None, 5_000, true).is_empty());
        assert!(!dispatch_blockers("CODEX_APP_SERVER", None, 5_000, true).is_empty());
        let current = attestation(true, 1_000_000);
        let with_attestation = dispatch_blockers("OPENCODE_SERVER", Some(&current), 5_000, true);
        #[cfg(windows)]
        assert_eq!(
            with_attestation,
            vec![PlanningDispatchBlocker::WindowsEnvironmentProviderUnavailable]
        );
        #[cfg(not(windows))]
        assert!(with_attestation.is_empty(), "{with_attestation:?}");
        assert!(dispatch_blockers("CODEX_APP_SERVER", Some(&current), 5_000, true)
            .contains(&PlanningDispatchBlocker::NativeCapabilitiesUnmediated));
    }

    #[test]
    fn process_containment_stays_blocked_without_enforced_process_tree() {
        let incomplete = attestation(false, 1_000_000);
        let blockers = dispatch_blockers("OPENCODE_SERVER", Some(&incomplete), 5_000, true);
        assert!(blockers.contains(&PlanningDispatchBlocker::TaskIsolationUnavailable));
        assert!(blockers.contains(&PlanningDispatchBlocker::ProcessContainmentUnqualified));
    }

    #[test]
    fn planning_context_blocker_clears_only_after_packet_materialization() {
        assert!(
            dispatch_blockers("OPENCODE_SERVER", None, 5_000, false)
                .contains(&PlanningDispatchBlocker::PlanningContextResourceUnavailable)
        );
        assert!(
            !dispatch_blockers("OPENCODE_SERVER", None, 5_000, true)
                .contains(&PlanningDispatchBlocker::PlanningContextResourceUnavailable)
        );
    }

    #[test]
    fn native_capabilities_mediated_for_opencode_deny_by_default_policy() {
        assert!(native_capabilities_mediated("OPENCODE_SERVER"));
        assert!(!native_capabilities_mediated("CODEX_APP_SERVER"));
        assert_eq!(
            PLANNING_ALLOWED_TOOLS,
            &["task.read", "plan.propose", "user.clarify"]
        );
        assert_eq!(
            decide_planning_native_permission("read"),
            PlanningPermissionDecision::AllowOnce
        );
        assert_eq!(
            decide_planning_native_permission("clarify"),
            PlanningPermissionDecision::AllowOnce
        );
        for action in ["edit", "bash", "write", "mcp", "shell", "apply_patch", ""] {
            assert_eq!(
                decide_planning_native_permission(action),
                PlanningPermissionDecision::Reject,
                "{action}"
            );
        }
    }

    #[test]
    fn planning_isolation_proof_requires_enforced_unexpired_attestation() {
        let current = attestation(true, 1_000_000);
        let proof = planning_isolation_admission_proof(&current, 5_000).expect("ENFORCED proof");
        assert_eq!(proof.filesystem_enforcement, "ENFORCED");
        assert!(planning_isolation_admission_proof(&attestation(false, 1_000_000), 5_000).is_none());
        assert!(planning_isolation_admission_proof(&current, 2_000_000).is_none());
    }

    #[test]
    fn stage_plan_proposal_from_native_output_writes_valid_steps() {
        let directory = tempfile::tempdir().expect("temp");
        let store =
            RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
                .expect("open");
        let output = br#"{"steps":[{"logical_key":"draft","title":"Draft","objective":"Write draft","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read source","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"proof","description":"Check output","mandatory":true,"required_evidence":"VERIFIED"}]}]}"#;
        let proposal = stage_plan_proposal_from_native_output(
            &store,
            "workspace",
            "task",
            "runtime",
            "incarnation",
            "planner",
            1,
            5_000,
            output,
        )
        .expect("stage");
        assert_eq!(proposal.steps.len(), 1);
        assert_eq!(proposal.steps[0].title, "Draft");
        let loaded = store
            .load_current("workspace", "task", 5_000)
            .expect("load")
            .expect("present");
        assert_eq!(loaded.agent_session_id, "planner");
        assert_eq!(loaded.steps[0].required_capabilities[0]["semantic_requirement"], "Read source");
        assert_eq!(loaded.steps[0].acceptance_criteria[0]["criterion_id"], "proof");
    }

    #[test]
    fn recover_task_planning_report_defaults_empty() {
        assert_eq!(
            TaskPlanningRecoveryReport::default(),
            TaskPlanningRecoveryReport {
                starting_sessions_released: 0,
                failures: 0,
            }
        );
    }

    struct PlanningTestKeys;

    impl storage_sqlite::WorkspaceBlobKeyProvider for PlanningTestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: storage_core::BlobPurpose,
        ) -> Result<storage_sqlite::WorkspaceBlobKey, StoreError> {
            Ok(storage_sqlite::WorkspaceBlobKey {
                version: 1,
                bytes: zeroize::Zeroizing::new([7_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: storage_core::BlobPurpose,
            version: u32,
        ) -> Result<storage_sqlite::WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown test key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn planning_test_python() -> Option<std::path::PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            for name in ["python.exe", "python3", "python"] {
                let candidate = dir.join(name);
                if candidate
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("windowsapps")
                {
                    continue;
                }
                if std::process::Command::new(&candidate)
                    .arg("--version")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
                {
                    return Some(candidate);
                }
            }
        }
        None
    }

    #[test]
    fn execute_acp_planning_turn_stages_completed_output_into_sqlite() {
        use storage_core::PendingPlanProposalStore;
        let Some(python) = planning_test_python() else {
            eprintln!("skipping ACP planning executor test: no python on PATH");
            return;
        };
        let directory = tempfile::tempdir().expect("temp");
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            std::sync::Arc::new(storage_sqlite::FileBlobStore::new(
                directory.path().join("blobs"),
                PlanningTestKeys,
            )),
            storage_sqlite::SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        domain_workspace::WorkspaceService::new(store.clone())
            .create(domain_workspace::CreateWorkspace {
                workspace_id: "workspace-plan-exec".to_owned(),
                name: "Planning executor".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-plan-exec-ws".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-12-13T00:00:00Z".to_owned(),
                    correlation_id: "correlation-plan-exec".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-12-13T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection
            .execute_batch("PRAGMA foreign_keys=OFF")
            .expect("seed task row");
        connection
            .execute(
                "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES('task-plan-exec','workspace-plan-exec',1,'READY','binding-plan-exec','NORMAL','{}','2026-12-13T00:00:00Z','2026-12-13T00:00:00Z',1)",
                [],
            )
            .expect("seed task row");
        drop(connection);

        let script_path = directory.path().join("mock_acp_peer.py");
        std::fs::write(
            &script_path,
            r#"
import sys, json
PLAN = '{"steps":[{"logical_key":"draft","title":"Draft","objective":"Write draft","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read source","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"proof","description":"Check output","mandatory":true,"required_evidence":"VERIFIED"}]}]}'
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        out = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {}}}
    elif method == "session/new":
        out = {"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "ses-plan-1"}}
    elif method == "session/prompt":
        sid = params.get("sessionId")
        upd = {"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": PLAN}}}}
        sys.stdout.write(json.dumps(upd) + "\n")
        out = {"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}}
    else:
        continue
    sys.stdout.write(json.dumps(out) + "\n")
    sys.stdout.flush()
"#,
        )
        .expect("write mock peer");

        let config = crate::agents::acp_subprocess::AcpSubprocessConfig::bounded(
            python,
            directory.path().to_path_buf(),
        )
        .with_args(vec!["-u".to_owned(), script_path.to_string_lossy().into_owned()]);
        let mut host =
            crate::agents::acp_subprocess::AcpSubprocessHost::spawn(config).expect("spawn peer");
        host.initialize().expect("initialize ACP v1");

        let proposal_store =
            storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
        let record = execute_acp_planning_turn(
            &mut host,
            &proposal_store,
            directory.path().to_path_buf(),
            "workspace-plan-exec",
            "task-plan-exec",
            "runtime-local",
            "incarnation-local",
            "planner-session",
            1,
            5_000,
            "Propose an initial plan as JSON.",
        )
        .expect("planning turn stages into SQLite");
        assert_eq!(record.steps.len(), 1);
        assert_eq!(record.steps[0].logical_key, "draft");
        assert!(record.proposal_digest.starts_with("sha256:"));
        let loaded = proposal_store
            .get_pending_plan_proposal("workspace-plan-exec", "task-plan-exec", 6_000)
            .expect("load staged")
            .expect("present");
        assert_eq!(loaded, record);
        assert!(host.stop());
    }

    #[test]
    fn stage_plan_proposal_rejects_malformed_output_without_write() {
        let directory = tempfile::tempdir().expect("temp");
        let store =
            RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
                .expect("open");
        let error = stage_plan_proposal_from_native_output(
            &store,
            "workspace",
            "task",
            "runtime",
            "incarnation",
            "planner",
            1,
            5_000,
            b"not-json",
        )
        .expect_err("malformed");
        assert!(matches!(error, StoreError::Invalid(_)));
        assert!(store
            .load_current("workspace", "task", 5_000)
            .expect("load")
            .is_none());
    }
}
