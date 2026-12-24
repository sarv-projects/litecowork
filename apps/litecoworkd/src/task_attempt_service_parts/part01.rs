/// Fail closed unless an Approval is APPROVED and bound to this exact file-write action.
/// Does not consume ApprovalUse; storage consumes it only inside admit_capability_dispatch.
pub(crate) fn require_approved_file_write_approval(
    approval: &ApprovalRecord,
    task_id: &str,
    attempt_id: &str,
    target: &Value,
    scope_digest: &str,
    now: OffsetDateTime,
) -> Result<(), TaskAttemptError> {
    if approval.status != "APPROVED" {
        return Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::NotApproved,
        ));
    }
    if approval.task_id != task_id
        || approval.requested_by_attempt.as_deref() != Some(attempt_id)
        || approval.kind != CORE_FILE_REPLACE_CAPABILITY_ID
    {
        return Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::BindingMismatch,
        ));
    }
    if approval
        .expires_at
        .as_deref()
        .is_some_and(|expires| approval_expiry_is_past(expires, now))
    {
        return Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::Expired,
        ));
    }
    let capability_ref = core_file_replace_capability_ref();
    let effect_id = approval
        .target_ref
        .get("effect_id")
        .and_then(Value::as_str)
        .ok_or(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::BindingMismatch,
        ))?;
    let expected_target =
        file_write_approval_target_ref(&capability_ref, target, effect_id)?;
    let expected_action = file_write_approval_action_digest(
        task_id,
        attempt_id,
        &expected_target,
        scope_digest,
    )?;
    if approval.target_ref != expected_target
        || approval.scope_digest != scope_digest
        || approval.action_digest != expected_action
    {
        return Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::BindingMismatch,
        ));
    }
    Ok(())
}

/// Load one Approval by id and refuse unless it authorizes this FILE_REPLACEMENT.
pub(crate) fn load_approved_file_write_approval<S: ApprovalStore>(
    store: &S,
    owner_principal_id: &str,
    workspace_id: &str,
    approval_id: &str,
    task_id: &str,
    attempt_id: &str,
    target: &Value,
    scope_digest: &str,
    now: OffsetDateTime,
) -> Result<ApprovalRecord, TaskAttemptError> {
    let approval = store
        .get_approval(owner_principal_id, workspace_id, approval_id)
        .map_err(map_store_error)?
        .ok_or(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::Missing,
        ))?;
    require_approved_file_write_approval(
        &approval,
        task_id,
        attempt_id,
        target,
        scope_digest,
        now,
    )?;
    Ok(approval)
}

/// Load a bound APPROVED Approval, then propose+admit+replace.
/// Filesystem mutation never runs when Approval lookup/binding fails.
pub(crate) fn approved_then_propose_execute_file_write<A, E, D>(
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    owner_principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
    effect_target: &Value,
    scope_digest: &str,
    now: OffsetDateTime,
    propose: ProposeEffectCommit,
    admit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<
    (
        ApprovalRecord,
        CommittedEffect,
        CommittedCapabilityDispatch,
        ReplaceOutcome,
    ),
    TaskAttemptError,
>
where
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let approval = load_approved_file_write_approval(
        approval_store,
        owner_principal_id,
        workspace_id,
        &admit.approval_id,
        task_id,
        attempt_id,
        effect_target,
        scope_digest,
        now,
    )?;
    if approval.approval_id != admit.approval_id {
        return Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::BindingMismatch,
        ));
    }
    let (proposed, committed, outcome) = propose_then_execute_approved_file_write(
        effect_store,
        dispatch_store,
        propose,
        admit,
        target,
        base,
        new_content,
    )?;
    Ok((approval, proposed, committed, outcome))
}

/// Runtime-owned Needs You → file-write handoff (no Operator write POST).
///
/// Polls the Approval row keyed by `admit.approval_id`:
/// - `PENDING` → `Ok(None)` so Runtime can wait without mutating the filesystem
/// - `APPROVED` (exact binding) → propose→admit→replace via
///   `approved_then_propose_execute_file_write`
/// - any other status / binding failure → fail closed without propose/dispatch/FS
///
/// Approval Operator `resolve_approval` must stay persist-only; it never calls this.
pub(crate) fn poll_approved_file_write_handoff<A, E, D>(
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    owner_principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
    effect_target: &Value,
    scope_digest: &str,
    now: OffsetDateTime,
    propose: ProposeEffectCommit,
    admit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<
    Option<(
        ApprovalRecord,
        CommittedEffect,
        CommittedCapabilityDispatch,
        ReplaceOutcome,
    )>,
    TaskAttemptError,
>
where
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let approval = approval_store
        .get_approval(owner_principal_id, workspace_id, &admit.approval_id)
        .map_err(map_store_error)?
        .ok_or(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::Missing,
        ))?;
    if approval.status == "PENDING" {
        return Ok(None);
    }
    let completed = approved_then_propose_execute_file_write(
        approval_store,
        effect_store,
        dispatch_store,
        owner_principal_id,
        workspace_id,
        task_id,
        attempt_id,
        effect_target,
        scope_digest,
        now,
        propose,
        admit,
        target,
        base,
        new_content,
    )?;
    Ok(Some(completed))
}

/// Request a Core file-replace Approval, then poll the Runtime handoff once.
///
/// Returns:
/// - `(PENDING Approval, None)` while Needs You has not APPROVED (no FS mutation)
/// - `(APPROVED Approval, Some(propose→admit→replace))` when binding is ready
///
/// Caller supplies a live `StoredEvaluationContext` (already bound via
/// `trust::bind_core_file_replace_authorization`). No Operator file-write POST.
pub(crate) fn request_then_poll_approved_file_write_handoff<A, E, D>(
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    policy: &crate::trust::PolicyEngine,
    auth_request: &crate::trust::AuthorizationRequest,
    evaluation: &crate::trust::StoredEvaluationContext,
    envelope: crate::trust::ApprovalRequestEnvelope,
    owner_principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
    effect_target: &Value,
    scope_digest: &str,
    now: OffsetDateTime,
    propose: ProposeEffectCommit,
    mut admit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<
    (
        ApprovalRecord,
        Option<(
            ApprovalRecord,
            CommittedEffect,
            CommittedCapabilityDispatch,
            ReplaceOutcome,
        )>,
    ),
    TaskAttemptError,
>
where
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let committed = crate::trust::request_approval(
        approval_store,
        policy,
        auth_request,
        evaluation,
        envelope,
    )
    .map_err(map_store_error)?;
    admit.approval_id = committed.approval.approval_id.clone();
    let progress = poll_approved_file_write_handoff(
        approval_store,
        effect_store,
        dispatch_store,
        owner_principal_id,
        workspace_id,
        task_id,
        attempt_id,
        effect_target,
        scope_digest,
        now,
        propose,
        admit,
        target,
        base,
        new_content,
    )?;
    Ok((committed.approval, progress))
}

/// Fill Trust evaluation pins from already-loaded Attempt Runtime records.
/// Never invents session/grant/activation/lease identity; refuse closed on mismatch.
pub(crate) fn attempt_file_write_evaluation_pins_from_live_records(
    workspace_owner_principal_id: &str,
    agent_principal_id: &str,
    session: &AgentSessionRecord,
    attempt: &AttemptRecord,
    lease: &ExecutionLeaseRecord,
    grant: &CapabilityGrantRecord,
    invocation_id: &str,
    activation_id: &str,
    workspace_policy_digest: &str,
    capability_manifest_digest: &str,
    activation_manifest_digest: &str,
    input_digest: &str,
    task_spec_revision_digest: &str,
) -> Result<crate::trust::AttemptFileWriteEvaluationPins, TaskAttemptError> {
    if workspace_owner_principal_id.is_empty() || agent_principal_id.is_empty() {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires workspace owner and agent principals".to_owned(),
        ));
    }
    if session.status != "ACTIVE" {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires an ACTIVE AgentSession".to_owned(),
        ));
    }
    if session.scope_kind != "ATTEMPT_EXECUTION" {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires ATTEMPT_EXECUTION session scope".to_owned(),
        ));
    }
    if session.attempt_id.as_deref() != Some(attempt.attempt_id.as_str())
        || session.task_id.as_deref() != Some(attempt.task_id.as_str())
    {
        return Err(TaskAttemptError::Storage(
            "AgentSession is not bound to the Attempt under evaluation".to_owned(),
        ));
    }
    if attempt.status != AttemptState::Running {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires a RUNNING Attempt".to_owned(),
        ));
    }
    if attempt.agent_session_id.as_deref() != Some(session.agent_session_id.as_str()) {
        return Err(TaskAttemptError::Storage(
            "Attempt is not bound to the ACTIVE AgentSession".to_owned(),
        ));
    }
    if lease.state != ExecutionLeaseState::Active
        || lease.attempt_id != attempt.attempt_id
        || lease.task_id != attempt.task_id
        || attempt.execution_lease_id.as_deref() != Some(lease.lease_id.as_str())
    {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires the Attempt's ACTIVE ExecutionLease".to_owned(),
        ));
    }
    if session.runtime_id != attempt.runtime_id
        || session.runtime_incarnation_id != attempt.runtime_incarnation_id
        || lease.runtime_id != attempt.runtime_id
        || lease.runtime_incarnation_id != attempt.runtime_incarnation_id
    {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation Runtime/incarnation pins do not match".to_owned(),
        ));
    }
    if grant.status != CapabilityGrantStatus::Active {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires an ACTIVE CapabilityGrant".to_owned(),
        ));
    }
    match &grant.scope {
        CapabilityGrantScope::AttemptExecution {
            task_id,
            attempt_id,
        } if task_id == &attempt.task_id && attempt_id == &attempt.attempt_id => {}
        _ => {
            return Err(TaskAttemptError::Storage(
                "CapabilityGrant scope is not this Attempt".to_owned(),
            ));
        }
    }
    if !grant
        .allowed_operations
        .iter()
        .any(|operation| operation == CORE_FILE_REPLACE_CAPABILITY_ID)
    {
        return Err(TaskAttemptError::Storage(
            "CapabilityGrant does not allow workspace.file.replace".to_owned(),
        ));
    }
    if !attempt
        .capability_grant_ids
        .iter()
        .any(|id| id == &grant.capability_grant_id)
    {
        return Err(TaskAttemptError::Storage(
            "Attempt does not list the CapabilityGrant under evaluation".to_owned(),
        ));
    }
    if invocation_id.is_empty() || activation_id.is_empty() {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write evaluation requires invocation and activation ids".to_owned(),
        ));
    }
    let task_spec_revision = session.task_spec_revision.ok_or_else(|| {
        TaskAttemptError::Storage(
            "Attempt file-write evaluation requires session task_spec_revision".to_owned(),
        )
    })?;
    let resource_scope_digest = file_write_jcs_digest(&grant.resource_scope)?;
    Ok(crate::trust::AttemptFileWriteEvaluationPins {
        workspace_id: session.workspace_id.clone(),
        workspace_owner_principal_id: workspace_owner_principal_id.to_owned(),
        agent_principal_id: agent_principal_id.to_owned(),
        agent_session_id: session.agent_session_id.clone(),
        runtime_id: session.runtime_id.clone(),
        runtime_incarnation_id: session.runtime_incarnation_id.clone(),
        task_id: attempt.task_id.clone(),
        attempt_id: attempt.attempt_id.clone(),
        invocation_id: invocation_id.to_owned(),
        capability_grant_id: grant.capability_grant_id.clone(),
        activation_id: activation_id.to_owned(),
        workspace_policy_digest: workspace_policy_digest.to_owned(),
        resource_scope_digest,
        capability_manifest_digest: capability_manifest_digest.to_owned(),
        activation_manifest_digest: activation_manifest_digest.to_owned(),
        input_digest: input_digest.to_owned(),
        task_spec_revision,
        task_spec_revision_digest: task_spec_revision_digest.to_owned(),
        lease_epoch: lease.epoch,
        workspace_active: true,
        workspace_policy_allows_operation: true,
        session_active: true,
        grant_active: true,
        activation_active: true,
    })
}

/// Fill invocation/activation ids from `activate_then_create_file_write_invocation` outputs.
/// Refuses Task/Attempt mismatches; never invents ids.
pub(crate) fn attempt_file_write_live_pin_load_with_invocation(
    mut load: AttemptFileWriteLivePinLoad,
    activation: &CommittedCapabilityActivation,
    invocation: &CommittedCapabilityInvocation,
) -> Result<AttemptFileWriteLivePinLoad, TaskAttemptError> {
    if activation.activation_id.trim().is_empty()
        || invocation.invocation.invocation_id.trim().is_empty()
    {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write pin load requires activation and invocation ids".to_owned(),
        ));
    }
    if activation.task_id != load.task_id
        || activation.attempt_id != load.attempt_id
        || activation.workspace_id != load.workspace_id
    {
        return Err(TaskAttemptError::Storage(
            "Activation is not bound to the Attempt under pin load".to_owned(),
        ));
    }
    if invocation.invocation.task_id.as_deref() != Some(load.task_id.as_str())
        || invocation.invocation.attempt_id.as_deref() != Some(load.attempt_id.as_str())
    {
        return Err(TaskAttemptError::Storage(
            "Invocation is not bound to the Attempt under pin load".to_owned(),
        ));
    }
    load.activation_id = activation.activation_id.clone();
    load.invocation_id = invocation.invocation.invocation_id.clone();
    if load.capability_grant_id.is_empty() {
        load.capability_grant_id = invocation.invocation.capability_grant_id.clone();
    } else if load.capability_grant_id != invocation.invocation.capability_grant_id {
        return Err(TaskAttemptError::Storage(
            "Invocation CapabilityGrant does not match pin load".to_owned(),
        ));
    }
    Ok(load)
}

/// Identities + digests needed to load live SQLite rows into evaluation pins.
/// Never invents session/attempt/lease/grant identity; caller supplies only already-known ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AttemptFileWriteLivePinLoad {
    pub workspace_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub agent_session_id: String,
    pub capability_grant_id: String,
    pub invocation_id: String,
    pub activation_id: String,
    pub workspace_owner_principal_id: String,
    pub agent_principal_id: String,
    pub workspace_policy_digest: String,
    pub capability_manifest_digest: String,
    pub activation_manifest_digest: String,
    pub input_digest: String,
    pub task_spec_revision_digest: String,
}

/// Load ACTIVE session + RUNNING Attempt + ACTIVE lease + ACTIVE grant from store ports,
/// then fill [`AttemptFileWriteEvaluationPins`]. Missing or mismatched rows refuse closed.
pub(crate) fn load_attempt_file_write_evaluation_pins<A, S, G>(
    sessions: &A,
    attempts: &S,
    grants: &G,
    load: &AttemptFileWriteLivePinLoad,
) -> Result<crate::trust::AttemptFileWriteEvaluationPins, TaskAttemptError>
where
    A: AgentSessionStore,
    S: StepAttemptStore,
    G: CapabilityGrantStore,
{
    let session = sessions
        .get_agent_session(&load.workspace_id, &load.agent_session_id)
        .map_err(map_store_error)?
        .ok_or_else(|| {
            TaskAttemptError::Storage(
                "Attempt file-write evaluation AgentSession is missing".to_owned(),
            )
        })?;
    let attempt = attempts
        .get_step_attempt(&load.workspace_id, &load.task_id, &load.attempt_id)
        .map_err(map_store_error)?
        .ok_or_else(|| {
            TaskAttemptError::Storage("Attempt file-write evaluation Attempt is missing".to_owned())
        })?;
    let lease_id = attempt.execution_lease_id.as_deref().ok_or_else(|| {
        TaskAttemptError::Storage(
            "Attempt file-write evaluation Attempt has no ExecutionLease".to_owned(),
        )
    })?;
    let lease = attempts
        .get_execution_lease(&load.workspace_id, &load.task_id, lease_id)
        .map_err(map_store_error)?
        .ok_or_else(|| {
            TaskAttemptError::Storage(
                "Attempt file-write evaluation ExecutionLease is missing".to_owned(),
            )
        })?;
    let grant = grants
        .get_capability_grant(&load.workspace_id, &load.capability_grant_id)
        .map_err(map_store_error)?
        .ok_or_else(|| {
            TaskAttemptError::Storage(
                "Attempt file-write evaluation CapabilityGrant is missing".to_owned(),
            )
        })?;
    attempt_file_write_evaluation_pins_from_live_records(
        &load.workspace_owner_principal_id,
        &load.agent_principal_id,
        &session,
        &attempt,
        &lease,
        &grant,
        &load.invocation_id,
        &load.activation_id,
        &load.workspace_policy_digest,
        &load.capability_manifest_digest,
        &load.activation_manifest_digest,
        &load.input_digest,
        &load.task_spec_revision_digest,
    )
}

/// Load live SQLite pins, materialize Trust evaluation, and bind Core file-replace
/// authorization for `request_then_poll_approved_file_write_handoff`.
/// Never invents identities; missing/mismatched rows refuse closed before Approval request.
pub(crate) fn bind_attempt_file_write_authorization_from_stores<A, S, G>(
    sessions: &A,
    attempts: &S,
    grants: &G,
    load: &AttemptFileWriteLivePinLoad,
    effect_target: &Value,
    effect_id: &str,
) -> Result<
    (
        crate::trust::StoredEvaluationContext,
        crate::trust::AuthorizationRequest,
    ),
    TaskAttemptError,
>
where
    A: AgentSessionStore,
    S: StepAttemptStore,
    G: CapabilityGrantStore,
{
    if effect_id.trim().is_empty() {
        return Err(TaskAttemptError::Storage(
            "Attempt file-write authorization requires an effect id".to_owned(),
        ));
    }
    let pins = load_attempt_file_write_evaluation_pins(sessions, attempts, grants, load)?;
    let mut evaluation =
        crate::trust::stored_evaluation_context_for_attempt_file_write(&pins).map_err(map_store_error)?;
    let request =
        crate::trust::bind_core_file_replace_authorization(&mut evaluation, effect_target, effect_id);
    Ok((evaluation, request))
}

/// Production Runtime waiter entry: load live SQLite pins → bind Trust → request Approval →
/// poll handoff once against a confined candidate. No Operator file-write POST.
pub(crate) fn request_then_poll_approved_file_write_from_live_stores<Ses, Att, Gr, A, E, D>(
    sessions: &Ses,
    attempts: &Att,
    grants: &Gr,
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    policy: &crate::trust::PolicyEngine,
    load: &AttemptFileWriteLivePinLoad,
    effect_target: &Value,
    effect_id: &str,
    envelope: crate::trust::ApprovalRequestEnvelope,
    owner_principal_id: &str,
    scope_digest: &str,
    now: OffsetDateTime,
    propose: ProposeEffectCommit,
    admit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<
    (
        ApprovalRecord,
        Option<(
            ApprovalRecord,
            CommittedEffect,
            CommittedCapabilityDispatch,
            ReplaceOutcome,
        )>,
    ),
    TaskAttemptError,
>
where
    Ses: AgentSessionStore,
    Att: StepAttemptStore,
    Gr: CapabilityGrantStore,
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let (evaluation, auth_request) = bind_attempt_file_write_authorization_from_stores(
        sessions,
        attempts,
        grants,
        load,
        effect_target,
        effect_id,
    )?;
    request_then_poll_approved_file_write_handoff(
        approval_store,
        effect_store,
        dispatch_store,
        policy,
        &auth_request,
        &evaluation,
        envelope,
        owner_principal_id,
        &load.workspace_id,
        &load.task_id,
        &load.attempt_id,
        effect_target,
        scope_digest,
        now,
        propose,
        admit,
        target,
        base,
        new_content,
    )
}

/// In-process park for a PENDING Core file-replace handoff.
/// Holds propose/admit/candidate inputs only — never a live confined FD.
/// Resume reopens the confined path via Runtime root identity and polls Approval.
#[derive(Clone, Debug)]
pub(crate) struct ParkedFileWriteHandoff {
    pub owner_principal_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub approval_id: String,
    pub effect_target: Value,
    pub scope_digest: String,
    pub propose: ProposeEffectCommit,
    pub admit: AdmitCapabilityDispatchCommit,
    pub base: ContentDigest,
    pub new_content_bytes: Vec<u8>,
}

/// Runtime-local PENDING file-write continuation table.
/// Supports in-memory mode (`new()`) for tests and durable disk-backed JSON
/// persistence (`open_in_dir(dir)`) for restart survival.
#[derive(Default)]
pub(crate) struct RuntimeLocalFileWriteHandoffPark {
    rows: std::sync::Mutex<std::collections::HashMap<String, ParkedFileWriteHandoff>>,
    storage_dir: Option<std::path::PathBuf>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedProposeEffectCommit {
    workspace_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    request_id: String,
    fence: EffectFenceBinding,
    effect: EffectRecord,
    event: EffectEvidenceEventContext,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedCapabilityDispatchEvents {
    invocation: CapabilityInvocationEventContext,
    effect: EffectEvidenceEventContext,
    approval_use: EffectEvidenceEventContext,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedAdmitCapabilityDispatchCommit {
    workspace_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    request_id: String,
    invocation_id: String,
    expected_invocation_version: u64,
    effect_id: String,
    expected_effect_version: u64,
    approval_id: String,
    approval_use_id: String,
    trust_decision: TrustDispatchDecision,
    events: PersistedCapabilityDispatchEvents,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedParkedFileWriteHandoff {
    owner_principal_id: String,
    workspace_id: String,
    task_id: String,
    attempt_id: String,
    approval_id: String,
    effect_target: Value,
    scope_digest: String,
    propose: PersistedProposeEffectCommit,
    admit: PersistedAdmitCapabilityDispatchCommit,
    base_digest: String,
    new_content_bytes: Vec<u8>,
}

impl From<&ParkedFileWriteHandoff> for PersistedParkedFileWriteHandoff {
    fn from(value: &ParkedFileWriteHandoff) -> Self {
        Self {
            owner_principal_id: value.owner_principal_id.clone(),
            workspace_id: value.workspace_id.clone(),
            task_id: value.task_id.clone(),
            attempt_id: value.attempt_id.clone(),
            approval_id: value.approval_id.clone(),
            effect_target: value.effect_target.clone(),
            scope_digest: value.scope_digest.clone(),
            propose: PersistedProposeEffectCommit {
                workspace_id: value.propose.workspace_id.clone(),
                runtime_id: value.propose.runtime_id.clone(),
                runtime_incarnation_id: value.propose.runtime_incarnation_id.clone(),
                request_id: value.propose.request_id.clone(),
                fence: value.propose.fence.clone(),
                effect: value.propose.effect.clone(),
                event: value.propose.event.clone(),
            },
            admit: PersistedAdmitCapabilityDispatchCommit {
                workspace_id: value.admit.workspace_id.clone(),
                runtime_id: value.admit.runtime_id.clone(),
                runtime_incarnation_id: value.admit.runtime_incarnation_id.clone(),
                request_id: value.admit.request_id.clone(),
                invocation_id: value.admit.invocation_id.clone(),
                expected_invocation_version: value.admit.expected_invocation_version,
                effect_id: value.admit.effect_id.clone(),
                expected_effect_version: value.admit.expected_effect_version,
                approval_id: value.admit.approval_id.clone(),
                approval_use_id: value.admit.approval_use_id.clone(),
                trust_decision: value.admit.trust_decision.clone(),
                events: PersistedCapabilityDispatchEvents {
                    invocation: value.admit.events.invocation.clone(),
                    effect: value.admit.events.effect.clone(),
                    approval_use: value.admit.events.approval_use.clone(),
                },
            },
            base_digest: value.base.to_wire(),
            new_content_bytes: value.new_content_bytes.clone(),
        }
    }
}

impl TryFrom<PersistedParkedFileWriteHandoff> for ParkedFileWriteHandoff {
    type Error = TaskAttemptError;

    fn try_from(value: PersistedParkedFileWriteHandoff) -> Result<Self, Self::Error> {
        let base = ContentDigest::parse(&value.base_digest).map_err(|_| {
            TaskAttemptError::Storage(
                "Persisted file-write handoff has invalid base content digest".to_owned(),
            )
        })?;
        Ok(Self {
            owner_principal_id: value.owner_principal_id,
            workspace_id: value.workspace_id,
            task_id: value.task_id,
            attempt_id: value.attempt_id,
            approval_id: value.approval_id,
            effect_target: value.effect_target,
            scope_digest: value.scope_digest,
            propose: ProposeEffectCommit {
                workspace_id: value.propose.workspace_id,
                runtime_id: value.propose.runtime_id,
                runtime_incarnation_id: value.propose.runtime_incarnation_id,
                request_id: value.propose.request_id,
                fence: value.propose.fence,
                effect: value.propose.effect,
                event: value.propose.event,
            },
            admit: AdmitCapabilityDispatchCommit {
                workspace_id: value.admit.workspace_id,
                runtime_id: value.admit.runtime_id,
                runtime_incarnation_id: value.admit.runtime_incarnation_id,
                request_id: value.admit.request_id,
                invocation_id: value.admit.invocation_id,
                expected_invocation_version: value.admit.expected_invocation_version,
                effect_id: value.admit.effect_id,
                expected_effect_version: value.admit.expected_effect_version,
                approval_id: value.admit.approval_id,
                approval_use_id: value.admit.approval_use_id,
                trust_decision: value.admit.trust_decision,
                events: CapabilityDispatchEvents {
                    invocation: value.admit.events.invocation,
                    effect: value.admit.events.effect,
                    approval_use: value.admit.events.approval_use,
                },
            },
            base,
            new_content_bytes: value.new_content_bytes,
        })
    }
}

impl RuntimeLocalFileWriteHandoffPark {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Open a disk-backed handoff park rooted at `dir`, loading any previously
    /// persisted PENDING handoffs from `*.json` files in `dir`.
    pub(crate) fn open_in_dir(dir: std::path::PathBuf) -> Result<Self, TaskAttemptError> {
        std::fs::create_dir_all(&dir).map_err(|err| {
            TaskAttemptError::Storage(format!(
                "Failed to create file-write handoff park directory: {err}"
            ))
        })?;
        let mut loaded = std::collections::HashMap::new();
        let entries = std::fs::read_dir(&dir).map_err(|err| {
            TaskAttemptError::Storage(format!(
                "Failed to read file-write handoff park directory: {err}"
            ))
        })?;
        for entry in entries {
            let entry = entry.map_err(|err| {
                TaskAttemptError::Storage(format!(
                    "Failed to enumerate file-write handoff park entry: {err}"
                ))
            })?;
            let path = entry.path();
            if !path.is_file()
                || path.extension().and_then(|ext| ext.to_str()) != Some("json")
            {
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|err| {
                TaskAttemptError::Storage(format!(
                    "Failed to read persisted file-write handoff: {err}"
                ))
            })?;
            let persisted: PersistedParkedFileWriteHandoff = serde_json::from_slice(&bytes)
                .map_err(|err| {
                    TaskAttemptError::Storage(format!(
                        "Failed to deserialize persisted file-write handoff: {err}"
                    ))
                })?;
            let handoff = ParkedFileWriteHandoff::try_from(persisted)?;
            if handoff.approval_id.trim().is_empty() {
                return Err(TaskAttemptError::Storage(
                    "Persisted file-write handoff has empty approval id".to_owned(),
                ));
            }
            loaded.insert(handoff.approval_id.clone(), handoff);
        }
        Ok(Self {
            rows: std::sync::Mutex::new(loaded),
            storage_dir: Some(dir),
        })
    }

    fn handoff_file_stem(approval_id: &str) -> String {
        let digest = Sha256::digest(approval_id.as_bytes());
        let mut out = String::with_capacity(64);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }

    fn handoff_file_path(dir: &std::path::Path, approval_id: &str) -> std::path::PathBuf {
        dir.join(format!("{}.json", Self::handoff_file_stem(approval_id)))
    }

    fn persist_handoff_atomically(
        dir: &std::path::Path,
        handoff: &ParkedFileWriteHandoff,
    ) -> Result<(), TaskAttemptError> {
        use std::io::Write as _;

        let persisted = PersistedParkedFileWriteHandoff::from(handoff);
        let payload = serde_json::to_vec(&persisted).map_err(|err| {
            TaskAttemptError::Storage(format!(
                "Failed to serialize parked file-write handoff: {err}"
            ))
        })?;
        let stem = Self::handoff_file_stem(&handoff.approval_id);
        let final_path = dir.join(format!("{stem}.json"));
        let tmp_path = dir.join(format!(".{stem}.{}.tmp", std::process::id()));

        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(&payload)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(TaskAttemptError::Storage(format!(
                "Failed to write temporary parked file-write handoff: {err}"
            )));
        }

        if let Err(rename_err) = std::fs::rename(&tmp_path, &final_path) {
            // On Windows, `std::fs::rename` does not overwrite an existing target.
            if final_path.exists() {
                let _ = std::fs::remove_file(&final_path);
                if let Err(retry_err) = std::fs::rename(&tmp_path, &final_path) {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(TaskAttemptError::Storage(format!(
                        "Failed to replace persisted file-write handoff: {retry_err}"
                    )));
                }
            } else {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(TaskAttemptError::Storage(format!(
                    "Failed to finalize persisted file-write handoff: {rename_err}"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn park(&self, handoff: ParkedFileWriteHandoff) -> Result<(), TaskAttemptError> {
        if handoff.approval_id.trim().is_empty() {
            return Err(TaskAttemptError::Storage(
                "Parked file-write handoff requires an approval id".to_owned(),
            ));
        }
        let mut rows = self.rows.lock().map_err(|_| {
            TaskAttemptError::Storage("File-write handoff park lock poisoned".to_owned())
        })?;
        if let Some(dir) = &self.storage_dir {
            Self::persist_handoff_atomically(dir, &handoff)?;
        }
        rows.insert(handoff.approval_id.clone(), handoff);
        Ok(())
    }

    pub(crate) fn get(&self, approval_id: &str) -> Result<Option<ParkedFileWriteHandoff>, TaskAttemptError> {
        let rows = self.rows.lock().map_err(|_| {
            TaskAttemptError::Storage("File-write handoff park lock poisoned".to_owned())
        })?;
        Ok(rows.get(approval_id).cloned())
    }

    pub(crate) fn take(&self, approval_id: &str) -> Result<Option<ParkedFileWriteHandoff>, TaskAttemptError> {
        let mut rows = self.rows.lock().map_err(|_| {
            TaskAttemptError::Storage("File-write handoff park lock poisoned".to_owned())
        })?;
        let removed = rows.remove(approval_id);
        if let Some(dir) = &self.storage_dir {
            let path = Self::handoff_file_path(dir, approval_id);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(TaskAttemptError::Storage(format!(
                        "Failed to remove persisted file-write handoff: {err}"
                    )));
                }
            }
        }
        Ok(removed)
    }

    pub(crate) fn pending_approval_ids(&self) -> Result<Vec<String>, TaskAttemptError> {
        let rows = self.rows.lock().map_err(|_| {
            TaskAttemptError::Storage("File-write handoff park lock poisoned".to_owned())
        })?;
        Ok(rows.keys().cloned().collect())
    }
}

/// Request+poll from live stores; on PENDING, park for the Runtime expiry tick resume.
/// Returns the same shape as `request_then_poll_approved_file_write_from_live_stores`.
pub(crate) fn request_poll_and_park_approved_file_write_from_live_stores<Ses, Att, Gr, A, E, D>(
    park: &RuntimeLocalFileWriteHandoffPark,
    sessions: &Ses,
    attempts: &Att,
    grants: &Gr,
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    policy: &crate::trust::PolicyEngine,
    load: &AttemptFileWriteLivePinLoad,
    effect_target: &Value,
    effect_id: &str,
    envelope: crate::trust::ApprovalRequestEnvelope,
    owner_principal_id: &str,
    scope_digest: &str,
    now: OffsetDateTime,
    propose: ProposeEffectCommit,
    admit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<
    (
        ApprovalRecord,
        Option<(
            ApprovalRecord,
            CommittedEffect,
            CommittedCapabilityDispatch,
            ReplaceOutcome,
        )>,
    ),
    TaskAttemptError,
>
where
    Ses: AgentSessionStore,
    Att: StepAttemptStore,
    Gr: CapabilityGrantStore,
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let (pending, progress) = request_then_poll_approved_file_write_from_live_stores(
        sessions,
        attempts,
        grants,
        approval_store,
        effect_store,
        dispatch_store,
        policy,
        load,
        effect_target,
        effect_id,
        envelope,
        owner_principal_id,
        scope_digest,
        now,
        propose.clone(),
        admit.clone(),
        target,
        base,
        new_content,
    )?;
    park_pending_file_write_handoff(
        park,
        owner_principal_id,
        &load.workspace_id,
        &load.task_id,
        &load.attempt_id,
        effect_target,
        scope_digest,
        &propose,
        &admit,
        base,
        new_content,
        &pending,
        &progress,
    )?;
    Ok((pending, progress))
}

/// After a PENDING request+poll, park continuation inputs for later Runtime resume.
/// If poll already completed (APPROVED same tick), does not park.
pub(crate) fn park_pending_file_write_handoff(
    park: &RuntimeLocalFileWriteHandoffPark,
    owner_principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
    effect_target: &Value,
    scope_digest: &str,
    propose: &ProposeEffectCommit,
    admit: &AdmitCapabilityDispatchCommit,
    base: &ContentDigest,
    new_content: &BoundedBlob,
    pending: &ApprovalRecord,
    progress: &Option<(
        ApprovalRecord,
        CommittedEffect,
        CommittedCapabilityDispatch,
        ReplaceOutcome,
    )>,
) -> Result<(), TaskAttemptError> {
    if progress.is_some() {
        return Ok(());
    }
    if pending.status != "PENDING" {
        return Err(TaskAttemptError::Storage(
            "File-write handoff park requires a PENDING Approval".to_owned(),
        ));
    }
    let mut admit = admit.clone();
    admit.approval_id = pending.approval_id.clone();
    park.park(ParkedFileWriteHandoff {
        owner_principal_id: owner_principal_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        task_id: task_id.to_owned(),
        attempt_id: attempt_id.to_owned(),
        approval_id: pending.approval_id.clone(),
        effect_target: effect_target.clone(),
        scope_digest: scope_digest.to_owned(),
        propose: propose.clone(),
        admit,
        base: base.clone(),
        new_content_bytes: new_content.as_bytes().to_vec(),
    })
}

/// Resume a parked handoff after Needs You APPROVE: poll once with a reopened confined path.
/// Removes the park row only when propose→admit→replace completes.
pub(crate) fn resume_parked_file_write_handoff<A, E, D>(
    park: &RuntimeLocalFileWriteHandoffPark,
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    approval_id: &str,
    now: OffsetDateTime,
    target: &WorkspaceConfinedPath,
) -> Result<
    Option<(
        ApprovalRecord,
        CommittedEffect,
        CommittedCapabilityDispatch,
        ReplaceOutcome,
    )>,
    TaskAttemptError,
>
where
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let parked = park.get(approval_id)?.ok_or_else(|| {
        TaskAttemptError::Storage("Parked file-write handoff is missing".to_owned())
    })?;
    let new_content = BoundedBlob::new(parked.new_content_bytes.clone()).map_err(|error| {
        TaskAttemptError::FileWrite(format!("parked candidate bytes invalid: {error}"))
    })?;
    let progress = poll_approved_file_write_handoff(
        approval_store,
        effect_store,
        dispatch_store,
        &parked.owner_principal_id,
        &parked.workspace_id,
        &parked.task_id,
        &parked.attempt_id,
        &parked.effect_target,
        &parked.scope_digest,
        now,
        parked.propose.clone(),
        parked.admit.clone(),
        target,
        &parked.base,
        &new_content,
    )?;
    if progress.is_some() {
        let _ = park.take(approval_id)?;
    }
    Ok(progress)
}

/// Admit CapabilityInvocation/Effect/ApprovalUse through the combined dispatch store.
/// Returns the committed receipt; filesystem replacement remains gated separately.
pub(crate) fn admit_file_write_dispatch<S: CapabilityDispatchStore>(
    store: &S,
    commit: AdmitCapabilityDispatchCommit,
) -> Result<CommittedCapabilityDispatch, TaskAttemptError> {
    store
        .admit_capability_dispatch(commit)
        .map_err(map_store_error)
}

/// Fail-closed guard: never call `replace_approved_file` without a STARTED dispatch receipt.
pub(crate) fn require_committed_dispatch_before_filesystem(
    committed: Option<&CommittedCapabilityDispatch>,
) -> Result<(), TaskAttemptError> {
    match committed {
        Some(receipt) if receipt.effect_state == "STARTED" => Ok(()),
        _ => Err(TaskAttemptError::DispatchNotCommitted),
    }
}

/// Admit a Step Attempt through the domain coordinator (CAS + idempotency owned by storage).
/// Prefer [`admit_step_attempt_with_isolation`] so attestation is checked first.
pub(crate) fn admit_step_attempt<S: StepAttemptStore>(
    store: S,
    command: AdmitStepAttempt,
) -> Result<CommittedStepAttempt, TaskAttemptError> {
    StepAttemptCoordinator::new(store)
        .admit(command)
        .map_err(map_store_error)
}

/// Fail closed unless a current ENFORCED IsolationAttestation matches the admission request,
/// then admit the Step Attempt. Attestation is operational evidence only — never a grant.
pub(crate) fn admit_step_attempt_with_isolation<S: StepAttemptStore>(
    store: S,
    attestation: Option<&IsolationAttestation>,
    isolation_request: &IsolationAdmissionRequest,
    command: AdmitStepAttempt,
) -> Result<CommittedStepAttempt, TaskAttemptError> {
    evaluate_isolation_admission(attestation, isolation_request)
        .map_err(TaskAttemptError::Isolation)?;
    if isolation_request.workspace_id != command.workspace_id
        || isolation_request.task_id != command.task_id
        || isolation_request.runtime_id != command.runtime_id
        || isolation_request.runtime_incarnation_id != command.runtime_incarnation_id
    {
        return Err(TaskAttemptError::Isolation(
            IsolationAdmissionError::EnvironmentMismatch,
        ));
    }
    // IsolationAttestation remains bound to the TASK_SHARED Environment used for
    // held-scope observation. A STARTING ATTEMPT_EXECUTION session admits a fresh
    // ATTEMPT_PRIVATE Environment in the same SQLite transaction, so those ids differ.
    let session_bound = command.agent_session_id.is_some() && command.endpoint_id.is_some();
    if !session_bound && isolation_request.environment_id != command.environment_id {
        return Err(TaskAttemptError::Isolation(
            IsolationAdmissionError::EnvironmentMismatch,
        ));
    }
    admit_step_attempt(store, command)
}

