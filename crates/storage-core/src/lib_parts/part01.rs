/// Durable Task aggregate projection. Task creation begins in READY/planning and does
/// not imply a planning session, Step, Attempt, lease, or Environment exists.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRecord {
    pub task_id: String,
    pub workspace_id: String,
    pub conversation_id: Option<String>,
    pub current_spec_revision: u64,
    pub current_plan_revision: Option<u64>,
    pub status: String,
    pub resume_status: Option<String>,
    pub routine_id: Option<String>,
    pub routine_revision: Option<u64>,
    pub automation_id: Option<String>,
    pub automation_occurrence_id: Option<String>,
    /// Present only for an ordinary Task admitted by the exact-revision
    /// Automation test-run path. It is never an AutomationOccurrence.
    #[serde(default)]
    pub automation_test_run_id: Option<String>,
    pub origin_coworker_id: Option<String>,
    pub origin_coworker_revision: Option<u64>,
    pub lead_agent_binding_id: String,
    pub blocking_conditions: Vec<Value>,
    pub priority: String,
    pub created_by: Value,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub version: u64,
}

/// Immutable Task intent revision. JSON-valued fields retain the canonical wire contract
/// without making the storage port depend on a particular domain crate's value types.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpecRevisionRecord {
    pub task_id: String,
    pub workspace_id: String,
    pub revision: u64,
    pub parent_revisions: Vec<u64>,
    pub objective: String,
    pub task_category: Option<String>,
    pub constraints: Vec<String>,
    pub non_goals: Vec<String>,
    pub input_refs: Vec<Value>,
    pub workspace_instruction_revision: Option<u64>,
    pub required_outputs: Vec<Value>,
    pub acceptance_criteria: Vec<Value>,
    pub approvals_required: Vec<Value>,
    pub budget: Option<Value>,
    pub delegation_budget_policy: Option<Value>,
    pub lead_failover_policy: Value,
    pub deadline: Option<String>,
    pub source_message_refs: Vec<String>,
    pub placement_preference: Value,
    pub preferred_lead_agent_binding_id: Option<String>,
    pub authored_by: Value,
    pub created_at: String,
    /// Null is retained only for TaskSpec history written before schema v28. New
    /// Task creation and explicit revisions receive a server-resolved immutable pin.
    #[serde(default)]
    pub delegation_policy_snapshot: Option<ResolvedDelegationPolicySnapshot>,
}

/// Canonical resolved Task delegation policy, matching the OpenAPI schema. This is
/// provenance for a TaskSpec revision, not authority granted to a worker.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedDelegationPolicySnapshot {
    pub source: String,
    pub workspace_settings_revision: u64,
    pub coworker_id: Option<String>,
    pub coworker_revision: Option<u64>,
    pub strategy: String,
    pub native_child_model_policy: String,
    pub worker_profiles: Vec<ResolvedDelegationPolicyWorkerProfile>,
    pub resolved_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedDelegationPolicyWorkerProfile {
    pub profile_id: String,
    pub revision: u64,
    pub worker_model_selection_policy: String,
}

/// The Task aggregate snapshot referenced by its event includes the current immutable
/// intent revision, allowing a receiver to reconstruct creation without guessing fields.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskAggregateSnapshot {
    pub task: TaskRecord,
    pub current_spec_revision: TaskSpecRevisionRecord,
    #[serde(default)]
    pub current_plan_revision: Option<PlanRevisionRecord>,
    #[serde(default)]
    pub current_steps: Vec<StepRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskView {
    pub task: TaskRecord,
    pub current_spec_revision: TaskSpecRevisionRecord,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSummaryRecord {
    pub task_id: String,
    pub status: String,
    pub objective: String,
    pub created_at: String,
    pub updated_at: String,
}

/// A create command whose deduplication receipt, Task, first spec revision and event are
/// committed by one SQLite transaction. The expected Coworker version is an optimistic
/// concurrency check, not a caller-selected revision.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCreateCommit {
    pub request: WorkspaceCreateRequest,
    /// Optional source-command identity when normalized Task materialization contains
    /// server-resolved defaults. It binds retries to the user's exact Routine request.
    #[serde(default)]
    pub idempotency_payload: Option<serde_json::Value>,
    pub expected_coworker_version: Option<u64>,
    /// Present only for a manual Routine run. SQLite revalidates this exact active
    /// revision and its materialized bounded inputs in the same Task commit.
    #[serde(default)]
    pub routine_admission: Option<RoutineTaskAdmission>,
    /// Present only for a Task atomically admitted from a claimed Automation
    /// occurrence. Storage owns the occurrence insert/claim/materialization writes.
    #[serde(default)]
    pub automation_admission: Option<AutomationTaskAdmission>,
    /// Present only for an exact-revision Automation test run. It creates no
    /// occurrence and advances no trigger cursor.
    #[serde(default)]
    pub automation_test_admission: Option<AutomationTestAdmission>,
    pub task: TaskRecord,
    pub initial_spec_revision: TaskSpecRevisionRecord,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoutineTaskAdmission {
    pub routine_id: String,
    pub routine_revision: u64,
    pub inputs: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationTaskAdmission {
    pub automation_id: String,
    pub automation_revision: u64,
    pub expected_automation_version: u64,
    pub routine_id: String,
    pub routine_revision: u64,
    pub trigger_id: String,
    pub trigger_host_runtime_id: String,
    pub trigger_host_runtime_incarnation_id: String,
    /// Fences this one-shot admission against revocation/re-enrollment of the local
    /// Workspace binding. Recurring cursor host_epoch remains a separate fence.
    pub trigger_host_binding_version: u64,
    pub occurrence_id: String,
    pub occurrence_key: String,
    pub claim_expires_at: String,
    /// The trigger kind that produced this occurrence. `MANUAL` is the owner
    /// one-shot path; `SCHEDULE` is the recurring host path. A scheduled
    /// admission must also carry the resolved slot instant.
    pub trigger_kind: String,
    /// The resolved schedule slot, in Unix epoch milliseconds. It is `None` for
    /// every trigger kind other than `SCHEDULE`.
    pub scheduled_epoch_ms: Option<i64>,
    /// The interval a coalesced misfire run covered. It is `None` when the
    /// occurrence covers exactly one slot.
    pub covered_misfire_range: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationTestAdmission {
    pub test_run_id: String,
    /// The domain `TestRunIdentity` fingerprint. It is private and is never a
    /// public occurrence key.
    pub command_key: String,
    pub automation_id: String,
    pub automation_revision: u64,
    pub expected_automation_version: u64,
    pub routine_id: String,
    pub routine_revision: u64,
    pub inputs: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationOccurrenceRecord {
    pub workspace_id: String,
    pub occurrence_id: String,
    pub automation_id: String,
    pub automation_revision: u64,
    pub routine_id: String,
    pub routine_revision: u64,
    pub trigger_id: String,
    pub trigger_host_runtime_id: String,
    pub occurrence_key: String,
    pub status: String,
    pub version: u64,
    pub claim_epoch: u64,
    pub claim_expires_at: Option<String>,
    pub task_id: Option<String>,
    pub scheduled_for: Option<String>,
    pub trigger_input_ref: Option<serde_json::Value>,
    pub trigger_payload_digest: Option<String>,
    pub covered_misfire_range: Option<serde_json::Value>,
    pub blockers: Vec<serde_json::Value>,
    pub created_at: String,
    pub updated_at: String,
}

pub trait AutomationOccurrenceReadStore: Send + Sync {
    fn get_automation_occurrence(
        &self,
        principal_id: &str,
        workspace_id: &str,
        automation_id: &str,
        occurrence_id: &str,
    ) -> Result<Option<AutomationOccurrenceRecord>, StoreError>;
}

/// One owner acceptance that must create an ordinary READY Task and resolve the
/// source Suggestion in the same storage transaction. The Suggestion event is
/// independently versioned; the Task event and request receipt remain the normal
/// Task creation contract.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestedTaskCreateCommit {
    pub task: TaskCreateCommit,
    pub suggestion_id: String,
    pub expected_suggestion_version: u64,
    pub accepted_at: String,
    pub suggestion_event: EventDraft,
}

/// Bounded response proof for the atomic Suggestion -> READY Task transition.
/// The duplicated Task ID is intentional: callers must verify that the accepted
/// Suggestion's result link names the same READY Task in the same Workspace.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SuggestionAcceptanceDisposition {
    Created,
    Replayed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionAcceptanceLink {
    pub suggestion_id: String,
    pub status: domain_responsibility::SuggestionStatus,
    pub result_task_id: String,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SuggestedTaskAcceptanceStatus {
    Ready,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestedTaskAcceptanceTaskLink {
    pub task_id: String,
    pub workspace_id: String,
    pub status: SuggestedTaskAcceptanceStatus,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionTaskAcceptanceReceipt {
    pub workspace_id: String,
    pub disposition: SuggestionAcceptanceDisposition,
    pub suggestion: SuggestionAcceptanceLink,
    pub task: SuggestedTaskAcceptanceTaskLink,
}

pub trait SuggestionTaskAcceptanceStore: Send + Sync {
    fn create_task_from_suggestion(
        &self,
        commit: SuggestedTaskCreateCommit,
    ) -> Result<SuggestionTaskAcceptanceReceipt, StoreError>;

    /// Read the durable result of a prior acceptance retry in one SQLite read
    /// transaction. `expected_task_id` is derived from the authenticated principal,
    /// request id, and Suggestion identity; this prevents a different idempotency key
    /// from using the accepted Suggestion as a lookup oracle.
    fn get_suggestion_task_acceptance_receipt(
        &self,
        principal_id: &str,
        workspace_id: &str,
        suggestion_id: &str,
        expected_suggestion_version: u64,
        request_id: &str,
        expected_task_id: &str,
    ) -> Result<Option<SuggestionTaskAcceptanceReceipt>, StoreError>;
}

/// An atomic owner-authored TaskSpec revision. The Task aggregate version is pinned
/// separately from the immutable spec parent so concurrent edits cannot both advance
/// the current head.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpecRevisionCommit {
    pub request: WorkspaceCreateRequest,
    pub expected_task_version: u64,
    pub task: TaskRecord,
    pub task_spec_revision: TaskSpecRevisionRecord,
    pub event: EventDraft,
}

/// Receipt-backed owner command to change a Task's assigned lead without rewriting its
/// immutable TaskSpec preference or any admitted Attempt/session/lease state. The
/// storage transaction supplies `from_agent_binding_id` from the current Task after
/// replay lookup and fills that field into the canonical event payload.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskLeadHandoffCommit {
    pub workspace_id: String,
    pub task_id: String,
    pub request_scope_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub expected_task_version: u64,
    pub expected_task_spec_revision: u64,
    pub target_agent_binding_id: String,
    pub cause: String,
    pub actor: Value,
    pub trigger_observation: Option<Value>,
    /// Event payload template excludes `from_agent_binding_id`; storage fills it from
    /// the transactionally read Task after receipt replay has been checked.
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedTaskLeadHandoff {
    pub task: TaskRecord,
    pub previous_lead_agent_binding_id: String,
    pub target_agent_binding_id: String,
    pub task_spec_revision: u64,
    pub aggregate_version: u64,
    pub replayed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedTaskSpecRevision {
    pub revision: TaskSpecRevisionRecord,
    pub task_version: u64,
    pub event: DomainEvent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedTask {
    pub view: TaskView,
    pub event: DomainEvent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedStepRecord {
    pub logical_key: String,
    pub title: String,
    pub objective: String,
    pub depends_on_logical_keys: Vec<String>,
    pub required_capabilities: Vec<Value>,
    pub acceptance_criteria: Vec<Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRevisionRecord {
    pub task_id: String,
    pub revision: u64,
    pub task_spec_revision: u64,
    pub produced_by_agent_session_id: String,
    pub produced_by_attempt_id: Option<String>,
    pub steps: Vec<PlannedStepRecord>,
    pub reason_for_revision: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecord {
    pub step_id: String,
    pub task_id: String,
    pub plan_revision: u64,
    pub logical_key: Option<String>,
    pub title: String,
    pub objective: String,
    pub dependencies: Vec<String>,
    pub required_capabilities: Vec<Value>,
    pub acceptance_criteria: Vec<Value>,
    pub status: String,
    pub current_attempt_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanAcceptance {
    pub plan_revision: PlanRevisionRecord,
    pub materialized_steps: Vec<StepRecord>,
    pub task_version: u64,
}

/// One atomic initial-plan admission. `request_payload` is the normalized submission,
/// including authenticated producer identity and typed plan input; generated Step IDs are
/// intentionally excluded from its idempotency digest.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanAcceptanceCommit {
    pub principal_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub workspace_id: String,
    pub task_id: String,
    pub expected_task_version: u64,
    pub expected_task_spec_revision: u64,
    pub plan_revision: PlanRevisionRecord,
    pub materialized_steps: Vec<StepRecord>,
    pub plan_event: EventDraft,
    pub step_events: Vec<EventDraft>,
}

pub trait TaskStore: Send + Sync {
    fn create_task(&self, commit: TaskCreateCommit) -> Result<CommittedTask, StoreError>;

    /// Resolve the original Task-creation receipt before mutable admission checks. The
    /// caller must still authenticate the principal and verify the Workspace scope.
    /// A matching payload returns the exact committed response; reusing the RequestId
    /// with another payload returns Conflict.
    fn get_task_create_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedTask>, StoreError>;

    fn get_task_spec_revision_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedTaskSpecRevision>, StoreError>;

    fn revise_task_spec(
        &self,
        commit: TaskSpecRevisionCommit,
    ) -> Result<CommittedTaskSpecRevision, StoreError>;

    /// Atomically changes the Task's assigned lead and writes its canonical event and
    /// exact idempotency receipt. Implementations must replay the receipt before reading
    /// mutable Task/policy/eligibility state and must fail closed outside the supported
    /// safe handoff boundary.
    fn commit_task_lead_handoff(
        &self,
        commit: TaskLeadHandoffCommit,
    ) -> Result<CommittedTaskLeadHandoff, StoreError>;

    fn accept_initial_plan(
        &self,
        commit: PlanAcceptanceCommit,
    ) -> Result<PlanAcceptance, StoreError>;

    /// P0-06 acceptance: same atomic commit as `accept_initial_plan`, plus
    /// compare-and-consume of the staged SQLite proposal (digest, spec
    /// revision, producer session, Runtime incarnation, expiry, exact Steps)
    /// inside the acceptance transaction. Receipt replay resolves before
    /// any consume check, so an exact replay after consumption succeeds.
    fn accept_initial_plan_with_proposal(
        &self,
        commit: PlanAcceptanceCommit,
        consume: ConsumePendingPlanProposal,
    ) -> Result<PlanAcceptance, StoreError>;

    fn list_plan_revisions(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Vec<PlanRevisionRecord>, StoreError>;

    fn list_steps(
        &self,
        workspace_id: &str,
        task_id: &str,
        plan_revision: Option<u64>,
    ) -> Result<Vec<StepRecord>, StoreError>;

    fn get_task(&self, workspace_id: &str, task_id: &str) -> Result<Option<TaskView>, StoreError>;

    fn list_task_spec_revisions(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Vec<TaskSpecRevisionRecord>, StoreError>;

    /// Lists a stable descending page ordered by `(created_at, task_id)`.
    fn list_tasks_page(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        conversation_id: Option<&str>,
        after_created_at: Option<&str>,
        after_task_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TaskSummaryRecord>, StoreError>;
}

/// Durable provenance for one native or hosted agent interaction. Native resume
/// handles are intentionally excluded; they live in Runtime-local bindings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSessionRecord {
    pub agent_session_id: String,
    pub workspace_id: String,
    pub scope_kind: String,
    pub conversation_id: Option<String>,
    pub conversation_turn_id: Option<String>,
    pub task_id: Option<String>,
    pub task_spec_revision: Option<u64>,
    pub attempt_id: Option<String>,
    pub agent_binding_id: String,
    pub endpoint_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub configuration_digest: Option<String>,
    pub harness_descriptor_digest: Option<String>,
    pub status: String,
    pub started_at: String,
    pub last_event_at: Option<String>,
    pub closed_at: Option<String>,
    pub version: u64,
}

/// Runtime-local process/provider host state. It is operational inventory, not a
/// replicated domain aggregate; native process identity stays in the local store.
#[derive(Clone, Eq, PartialEq)]
pub struct AgentHostInstanceRecord {
    pub host_instance_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub agent_profile_id: String,
    pub endpoint_id: String,
    pub hosting_mode: String,
    pub state: String,
    pub process_identity_ref: Option<String>,
    pub ownership: String,
    pub started_at: String,
    pub last_used_at: String,
    pub idle_since: Option<String>,
}

/// Compare-and-set state transition for one Runtime-owned host. This interface
/// carries no provider handles and never creates domain Events.
pub trait AgentHostStore: Send + Sync {
    fn create_agent_host_instance(&self, host: AgentHostInstanceRecord) -> Result<(), StoreError>;

    #[allow(clippy::too_many_arguments)]
    fn transition_agent_host_instance(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        host_instance_id: &str,
        expected_state: &str,
        next_state: &str,
        occurred_at: &str,
        process_identity_ref: Option<&str>,
    ) -> Result<AgentHostInstanceRecord, StoreError>;

    fn get_agent_host_instance(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        host_instance_id: &str,
    ) -> Result<Option<AgentHostInstanceRecord>, StoreError>;

    fn list_agent_host_instances(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
    ) -> Result<Vec<AgentHostInstanceRecord>, StoreError>;

    /// Bounded, keyset-paged Runtime-local history used before Operator admission to
    /// reconcile hosts from earlier Runtime incarnations. Native identity remains local.
    fn list_prior_agent_host_instances(
        &self,
        runtime_id: &str,
        current_runtime_incarnation_id: &str,
        after_started_at: Option<&str>,
        after_host_instance_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AgentHostInstanceRecord>, StoreError>;
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlanningSessionStart {
    pub principal_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub expected_task_version: u64,
    pub session: AgentSessionRecord,
    pub event: EventDraft,
    /// Runtime-held IsolationAttestation proof. Absent or incomplete proof keeps
    /// planning session start fail-closed (`TASK_PLANNING_ISOLATION_UNAVAILABLE`).
    /// Never persisted into domain events, aggregates, or Operator projections.
    pub isolation_admission: Option<PlanningIsolationAdmissionProof>,
}

/// Structural proof that Runtime evaluated a current ENFORCED IsolationAttestation
/// before planning session mutation. Storage verifies identity and enforcement
/// strings only; Runtime-local attestation files stay outside SQLite.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningIsolationAdmissionProof {
    pub environment_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub filesystem_enforcement: String,
    pub process_tree_enforcement: String,
    pub network_enforcement: String,
    pub resource_limit_enforcement: String,
    pub observed_at_ms: i64,
    pub expires_at_ms: i64,
    /// Runtime clock when the proof was built (`now` for expiry/future checks).
    pub evaluated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationAgentSessionStart {
    pub request: WorkspaceCreateRequest,
    pub session: AgentSessionRecord,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MarkStartingConversationAgentSessionLost {
    pub workspace_id: String,
    pub agent_session_id: String,
    pub expected_version: u64,
    pub occurred_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedAgentSession {
    pub session: AgentSessionRecord,
    pub event: DomainEvent,
}

/// Settles an ACTIVE TASK_PLANNING session after the planning turn finishes
/// (CLOSED on staged success, LOST on failure). CAS on session version;
/// outcome is exactly "CLOSED" or "LOST" and the event type must match.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettleTaskPlanningSession {
    pub workspace_id: String,
    pub agent_session_id: String,
    pub expected_version: u64,
    pub occurred_at: String,
    pub outcome: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MarkStartingAgentSessionLost {
    pub workspace_id: String,
    pub agent_session_id: String,
    pub expected_version: u64,
    pub occurred_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivateTaskPlanningSession {
    pub workspace_id: String,
    pub agent_session_id: String,
    pub expected_session_version: u64,
    pub expected_task_version: u64,
    pub occurred_at: String,
    pub host_instance_id: String,
    /// Runtime-local native handle. Never serialized into an event or response.
    pub native_session_ref: Option<String>,
    pub session_event: EventDraft,
    /// Required exactly when this activation changes Task READY -> RUNNING.
    pub task_status_event: Option<EventDraft>,
    /// Runtime-held IsolationAttestation proof. Absent or incomplete proof keeps
    /// activation fail-closed (`TASK_PLANNING_ISOLATION_UNAVAILABLE`).
    pub isolation_admission: Option<PlanningIsolationAdmissionProof>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivateConversationAgentSession {
    pub principal_id: String,
    pub workspace_id: String,
    pub agent_session_id: String,
    pub expected_session_version: u64,
    pub expected_turn_version: u64,
    pub occurred_at: String,
    pub host_instance_id: String,
    /// Runtime-local native handle. Omitted from Serde and redacted from Debug.
    #[serde(skip)]
    pub native_session_ref: Option<String>,
    pub session_event: EventDraft,
    pub turn_event: EventDraft,
}

impl std::fmt::Debug for ActivateConversationAgentSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ActivateConversationAgentSession")
            .field("principal_id", &self.principal_id)
            .field("workspace_id", &self.workspace_id)
            .field("agent_session_id", &self.agent_session_id)
            .field("expected_session_version", &self.expected_session_version)
            .field("expected_turn_version", &self.expected_turn_version)
            .field("occurred_at", &self.occurred_at)
            .field("host_instance_id", &self.host_instance_id)
            .field(
                "native_session_ref_present",
                &self.native_session_ref.is_some(),
            )
            .field("session_event", &self.session_event)
            .field("turn_event", &self.turn_event)
            .finish()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedConversationActivation {
    pub session: AgentSessionRecord,
    pub session_event: DomainEvent,
    pub turn: conversation::ConversationTurn,
    pub turn_event: DomainEvent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedPlanningActivation {
    pub session: AgentSessionRecord,
    pub session_event: DomainEvent,
    pub task: TaskView,
    pub task_status_event: Option<DomainEvent>,
}

/// Commits ATTEMPT_EXECUTION AgentSession STARTING→ACTIVE with Attempt PREPARING→RUNNING.
/// No IsolationAttestation proof is required at this boundary (admit already gated isolation).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivateAttemptExecutionSession {
    pub workspace_id: String,
    pub agent_session_id: String,
    pub expected_session_version: u64,
    pub expected_attempt_version: u64,
    pub occurred_at: String,
    pub host_instance_id: String,
    /// Runtime-local native handle. Never serialized into an event or response.
    pub native_session_ref: Option<String>,
    pub session_event: EventDraft,
    /// Required: Attempt PREPARING → RUNNING when the adapter confirms readiness.
    pub attempt_status_event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedAttemptExecutionActivation {
    pub session: AgentSessionRecord,
    pub session_event: DomainEvent,
    pub attempt_id: String,
    pub attempt_status: String,
    pub attempt_version: u64,
    pub attempt_status_event: DomainEvent,
}

/// Storage boundary for durable agent-session identity and lifecycle. Starting a
/// Conversation session reserves its exact turn; starting a planning session claims the
/// unique Task planner slot. Neither operation means the native harness is ready.
/// Conversation readiness activation and its turn transition commit atomically here.
/// SQLite keeps Task-planning admission closed until Runtime-owned isolation evidence
/// can be revalidated at this boundary.
pub trait AgentSessionStore: Send + Sync {
    /// Atomically reserves the host pinned by a Conversation turn as STARTING.
    /// This does not activate the session or enable Conversation Send.
    fn start_conversation_agent_session(
        &self,
        start: ConversationAgentSessionStart,
    ) -> Result<CommittedAgentSession, StoreError>;

    /// Settles only a stranded Conversation STARTING reservation as LOST.
    /// ConversationTurn status and response history remain unchanged.
    fn mark_starting_conversation_agent_session_lost(
        &self,
        transition: MarkStartingConversationAgentSessionLost,
    ) -> Result<CommittedAgentSession, StoreError>;

    /// Returns only durable Conversation STARTING reservations for daemon recovery.
    fn list_starting_conversation_agent_sessions(
        &self,
        workspace_id: &str,
        after_agent_session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AgentSessionRecord>, StoreError>;

    /// Atomically commits native readiness, the local host binding, and the
    /// ConversationTurn OPEN -> RUNNING transition for the exact pinned session.
    fn activate_conversation_agent_session(
        &self,
        activation: ActivateConversationAgentSession,
    ) -> Result<CommittedConversationActivation, StoreError>;

    /// Claims a planner slot only after a Runtime-held IsolationAttestation proof
    /// passes structural admission. Missing or incomplete proof returns
    /// `TASK_PLANNING_ISOLATION_UNAVAILABLE` before persistence.
    fn start_task_planning_session(
        &self,
        start: TaskPlanningSessionStart,
    ) -> Result<CommittedAgentSession, StoreError>;

    fn get_agent_session(
        &self,
        workspace_id: &str,
        agent_session_id: &str,
    ) -> Result<Option<AgentSessionRecord>, StoreError>;

    /// Settles only a stranded STARTING planner as LOST. It never changes Task status.
    fn mark_starting_task_planning_session_lost(
        &self,
        transition: MarkStartingAgentSessionLost,
    ) -> Result<CommittedAgentSession, StoreError>;

    /// Commits adapter readiness, the Runtime-local host binding, and (for the first
    /// planner) Task READY -> RUNNING as one transaction. Missing or incomplete
    /// Runtime-held IsolationAttestation proof rejects before lookup or mutation.
    fn activate_task_planning_session(
        &self,
        activation: ActivateTaskPlanningSession,
    ) -> Result<CommittedPlanningActivation, StoreError>;

    /// Settles an ACTIVE TASK_PLANNING session (CLOSED/LOST) and releases its
    /// host binding in the same transaction. STARTING sessions use
    /// `mark_starting_task_planning_session_lost` instead.
    fn settle_task_planning_session(
        &self,
        transition: SettleTaskPlanningSession,
    ) -> Result<CommittedAgentSession, StoreError>;

    /// Commits ATTEMPT_EXECUTION adapter readiness, local host binding, and Attempt
    /// PREPARING → RUNNING as one Immediate transaction. Rechecks live lease, Step,
    /// Task plan-revision pin, and host readiness before mutation.
    fn activate_attempt_execution_session(
        &self,
        activation: ActivateAttemptExecutionSession,
    ) -> Result<CommittedAttemptExecutionActivation, StoreError>;

    /// Returns only durable STARTING planning sessions, used after daemon recovery to
    /// reconcile sessions whose native startup may have been interrupted.
    fn list_starting_task_planning_sessions(
        &self,
        workspace_id: &str,
        limit: usize,
    ) -> Result<Vec<AgentSessionRecord>, StoreError>;
}

/// A Workspace creation request whose deduplication receipt is committed in the same
/// transaction as the aggregate projection and event. `request_payload` is canonicalized
/// by the storage adapter before its digest is recorded.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCreateRequest {
    pub principal_id: String,
    pub request_id: String,
    pub request_payload: Value,
}

/// Canonical local Resource projection. Paths and provider handles are deliberately
/// excluded; callers use a ResourceLocation binding to resolve local content.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRecord {
    pub resource_id: String,
    pub workspace_id: String,
    pub kind: String,
    pub provider_identity: Value,
    pub identity_digest: Option<String>,
    pub display_name: String,
    pub current_revision_id: Option<String>,
    pub sensitivity: String,
    pub provenance: Value,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

/// Owner-scoped Resource detail needed by ContextDocument and revision surfaces. The
/// ContextDocument metadata is safe classification/owner/status data, never content or a
/// private location binding.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct ResourceDetailRecord {
    #[serde(flatten)]
    pub resource: ResourceRecord,
    pub context_document: Option<Value>,
}

/// The only ContextDocument status writes currently implemented by the local Resource
/// service. Purge states remain owned by the deferred purge reconciler contract.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContextDocumentOwnerStatus {
    Active,
    Revoked,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextDocumentStatusEventContext {
    pub event_id: String,
    pub origin_runtime_id: String,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    pub causation_id: Option<String>,
    pub recorded_at: String,
}

/// Owner command sent through the domain boundary. The storage implementation checks
/// owner, Workspace state, Resource version and current ContextDocument status in one
/// transaction; it also commits the event, snapshot and idempotency receipt atomically.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextDocumentStatusCommand {
    pub workspace_id: String,
    pub resource_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub target_status: ContextDocumentOwnerStatus,
    pub request_payload: Value,
    pub event: ContextDocumentStatusEventContext,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedContextDocumentStatus {
    pub resource: ResourceDetailRecord,
    pub event: DomainEvent,
}

pub trait ContextDocumentStatusStore: Send + Sync {
    fn set_context_document_status(
        &self,
        command: ContextDocumentStatusCommand,
    ) -> Result<CommittedContextDocumentStatus, StoreError>;
}

/// Core-owned ContextDocument deletion lifecycle. Owner requests can enter
/// `DELETION_PENDING`; only the purge reconciler may acknowledge exact targets and move
/// the Resource to `DELETED` after every sealed replica target is verified absent.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContextDocumentPurgeStatus {
    Active,
    Revoked,
    DeletionPending,
    Deleted,
}

impl ContextDocumentPurgeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Revoked => "REVOKED",
            Self::DeletionPending => "DELETION_PENDING",
            Self::Deleted => "DELETED",
        }
    }
}

/// Core-owned replica type admitted into an immutable ContextDocument purge manifest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContextDocumentPurgeReplicaKind {
    Blob,
    DerivedIndex,
    UploadChunk,
}

impl ContextDocumentPurgeReplicaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blob => "BLOB",
            Self::DerivedIndex => "DERIVED_INDEX",
            Self::UploadChunk => "UPLOAD_CHUNK",
        }
    }
}

/// Exact durable ledger identity for an accepted or in-flight Resource upload chunk.
/// This contains no provider locator and remains useful after the encrypted object is
/// reclaimed, so the upload range/request history can be retained as an audit ledger.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextDocumentPurgeUploadChunkRef {
    pub upload_id: String,
    pub chunk_index: u64,
}

/// Stable, non-secret identity for exactly one managed purge target. Provider locators
/// and credentials must never cross this storage/domain contract.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextDocumentPurgeTarget {
    pub replica_ref: String,
    pub replica_kind: ContextDocumentPurgeReplicaKind,
    pub runtime_id: Option<String>,
    pub runtime_incarnation_id: Option<String>,
    pub target_revision_ids: Vec<String>,
    /// Present only for UPLOAD_CHUNK targets; omitted from older BLOB and
    /// DERIVED_INDEX manifests so their canonical bytes and digests remain stable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_upload_chunk_refs: Vec<ContextDocumentPurgeUploadChunkRef>,
}

/// Owner-visible deletion progress. Provider source labels are safe classifications;
/// this projection intentionally excludes object identities and locators.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextDocumentDeletionStatus {
    pub resource_id: String,
    pub status: ContextDocumentPurgeStatus,
    pub manifest_digest: Option<String>,
    pub required_replica_count: u32,
    pub acknowledged_replica_count: u32,
    pub updated_at: String,
}

/// One durable target whose physical deletion has not yet been acknowledged.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingContextDocumentPurgeTarget {
    pub workspace_id: String,
    pub resource_id: String,
    pub manifest_digest: String,
    pub target: ContextDocumentPurgeTarget,
}

/// A sealed plan with no targets. Storage still must verify its complete local and
/// provider-owned inventory before committing `DELETED`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingEmptyContextDocumentPurge {
    pub workspace_id: String,
    pub resource_id: String,
    pub manifest_digest: String,
}

/// Owner-authorized, versioned request to seal a purge manifest and publish the
/// `DELETION_PENDING` tombstone atomically.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextDocumentPurgeStartCommand {
    pub workspace_id: String,
    pub resource_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub request_payload: Value,
    pub event: ContextDocumentStatusEventContext,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedContextDocumentPurge {
    pub status: ContextDocumentDeletionStatus,
    pub event: DomainEvent,
}

/// Acknowledges the removal of one exact manifest target. The storage adapter must
/// re-read the durable target and prove its corresponding v17/v18/v19 registry row is absent
/// before it records an acknowledgement; a shared object remains pending.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcknowledgeContextDocumentPurgeTargetCommand {
    pub workspace_id: String,
    pub resource_id: String,
    pub manifest_digest: String,
    pub target: ContextDocumentPurgeTarget,
    pub acknowledged_at: String,
    /// Separate status-event context, committed only if this acknowledgement completes
    /// the sealed manifest and transitions the Resource to `DELETED`.
    pub completion_event: ContextDocumentStatusEventContext,
    /// Receipt event context for this exact replica acknowledgement.
    pub event: ContextDocumentStatusEventContext,
}

/// Durable port for the ContextDocument deletion saga. Implementations serialize begin
/// with Resource status/version and replica inventory, require an empty plan to have no
/// remaining Resource locations, ResourceIndex rows, or registered Resource objects,
/// retain the tombstone across failures, and never accept a receipt for a target outside
/// the sealed manifest.
pub trait ContextDocumentPurgeStore: Send + Sync {
    fn begin_context_document_purge(
        &self,
        command: ContextDocumentPurgeStartCommand,
    ) -> Result<CommittedContextDocumentPurge, StoreError>;

    /// Reads deletion status only after proving that `principal_id` owns the Workspace.
    fn get_context_document_deletion_status(
        &self,
        workspace_id: &str,
        resource_id: &str,
        principal_id: &str,
    ) -> Result<Option<ContextDocumentDeletionStatus>, StoreError>;

    fn list_pending_context_document_purge_targets(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingContextDocumentPurgeTarget>, StoreError>;

    fn list_pending_empty_context_document_purge_plans(
        &self,
        limit: usize,
    ) -> Result<Vec<PendingEmptyContextDocumentPurge>, StoreError>;

    /// Returns true only when this exact target was acknowledged in durable storage.
    /// False means it remains pending or its plan is no longer applicable.
    fn acknowledge_context_document_purge_target_if_object_physically_removed(
        &self,
        command: AcknowledgeContextDocumentPurgeTargetCommand,
    ) -> Result<bool, StoreError>;

    /// Complete only an exact zero-target plan after verifying no local or external
    /// owned replica inventory exists. Returns true if `DELETED` was committed.
    fn complete_empty_context_document_purge_plan_if_verified_empty(
        &self,
        workspace_id: &str,
        resource_id: &str,
        manifest_digest: &str,
        event: ContextDocumentStatusEventContext,
    ) -> Result<bool, StoreError>;
}

/// One immutable revision and its derived head marker, returned in ancestry order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRevisionViewRecord {
    pub revision: ResourceRevisionRecord,
    pub is_head: bool,
}

/// Public projection for a provider-backed Resource location. The private locator is
/// deliberately a different, non-serializable type so it cannot leak through ordinary
/// event/state serialization by accident.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLocationRecord {
    pub location_id: String,
    pub resource_id: String,
    pub runtime_id: String,
    pub locator_ref_id: String,
    pub provider_ref: String,
    pub availability: String,
    pub writable: bool,
    pub observed_revision_id: Option<String>,
    pub observed_digest: Option<String>,
    pub observed_at: String,
}

/// Safe Operator projection for one observed ResourceLocation. Provider identity and
/// locator references are intentionally omitted; freshness reflects only the last
/// committed observation compared with the Resource's current revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLocationViewRecord {
    pub location_id: String,
    pub resource_id: String,
    pub runtime_id: Option<String>,
    pub environment_id: Option<String>,
    pub connection_id: Option<String>,
    pub availability: String,
    pub writable: bool,
    pub observed_revision_id: Option<String>,
    pub observed_digest: Option<String>,
    pub observed_at: String,
    pub last_checked_at: Option<String>,
    pub freshness: String,
}

/// Runtime-local provider handle. This type intentionally has no Serde implementation;
/// callers must not place its private locator in public API responses, event payloads, or
/// aggregate state.
#[derive(Clone, Eq, PartialEq)]
pub struct LocalResourceLocationBindingRecord {
    pub location_id: String,
    pub locator_ref_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub private_locator: String,
    pub observed_at: String,
}

/// Runtime-local raw operating-system identity for a Resource location. This value is
/// stored only in `file_identity_bindings`; it must never be serialized into aggregate
/// state, events, API responses, logs, or backups.
pub struct LocalFileIdentityBindingRecord {
    pub location_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub raw_filesystem_instance_id: String,
    pub raw_volume_id: Option<String>,
    pub raw_file_id: String,
    pub raw_generation: Option<String>,
    pub platform_kind: String,
    pub observed_at: String,
}

