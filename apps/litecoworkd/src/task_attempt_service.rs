//! Task Attempt admission / mediated file-write orchestration spine (005-T08).
//!
//! Ordering (outside then inside SQLite) is fixed by Feature 005 revision 1.1:
//! attest Environment → admit Attempt/lease/session → capture candidate after
//! quiescence → create ResourceRevision → Trust grant → Approval →
//! `admit_capability_dispatch` → only then `replace_approved_file`.
//! This module currently exposes durable Task-owned Environment create→READY prep,
//! prep→held→attestation orchestration, session-bound Attempt admission gating,
//! quiescence-gated candidate Resource commit, Trust grant issue, Activation /
//! Invocation create, Effect propose, production-shaped dispatch commit building,
//! atomic dispatch→filesystem replacement, and refuse-closed filesystem gating
//! before a committed dispatch receipt.
//!
//! Needs You `resolve_approval` remains persist-only. Runtime resumes mediated
//! file write via `poll_approved_file_write_handoff` (PENDING → wait; APPROVED →
//! propose→admit→replace). Production entry
//! `request_poll_and_park_approved_file_write_from_live_stores` loads SQLite
//! pins, binds Trust, requests Approval, polls once, and parks PENDING inputs on
//! `RuntimeLocalFileWriteHandoffPark` for the Operator expiry tick
//! (`resume_parked_file_write_handoffs` reopens confined + polls). Candidate
//! producer `build_mediated_file_write_candidate_digests` +
//! `activate_create_then_*_from_candidate` builds closed target digests then
//! activate→create→begin/park. No Operator file-write POST.


use crate::environment_isolation::{
    HeldScopeObservation, IsolationAdmissionError, IsolationAdmissionRequest, IsolationAttestation,
    IsolationIdentity, IsolationStoreError, PreparationJournalEntry, PreparationJournalIntent,
    PreparedRootDigests, QuiescenceAdmissionError, QuiescenceObservation,
    RuntimeLocalIsolationStore, RuntimeLocalPreparationJournal, evaluate_isolation_admission,
    evaluate_quiescence,
};
#[cfg(target_os = "linux")]
use crate::linux_environment_provider::{
    HeldScopeIdentitySource, HeldScopeJournalError, persist_attestation_after_held_recheck,
    record_held_scope_identity,
};
use crate::environment_task_prep::{
    TaskEnvironmentPrepError, TaskEnvironmentPrepRequest, TaskEnvironmentPrepResult,
    provision_task_shared_environment_ready,
};
use crate::task_file_proposal::{
    CandidateCapture, CommittedCandidateResource, FileProposalError, FileProposalRequest,
    build_file_replacement_target, commit_attempt_candidate_resource,
};
use domain_effects::EffectRecord;
use domain_task::StepAttemptCoordinator;
use local_environment_staging::{
    BoundedBlob, ContentDigest, FileWriteError, ReplaceOutcome, WorkspaceConfinedPath,
    replace_approved_file,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use storage_core::{
    ActivateAttemptExecutionSession, AdmitCapabilityDispatchCommit,
    AdmitEffectFreeInvocationDispatchCommit, AdmitStepAttempt, AgentSessionRecord,
    AgentSessionStore, ApprovalRecord, ApprovalStore, AttemptRecord, AttemptState,
    CORE_FILE_REPLACE_CAPABILITY_DIGEST, CORE_FILE_REPLACE_CAPABILITY_ID,
    CORE_FILE_REPLACE_CAPABILITY_SOURCE, CapabilityDispatchEvents, CapabilityDispatchStore,
    CapabilityGrantRecord, CapabilityGrantScope, CapabilityGrantStatus, CapabilityGrantStore,
    CapabilityInvocationEventContext, CommittedAttemptExecutionActivation,
    CommittedCapabilityActivation, CommittedCapabilityDispatch, CommittedCapabilityGrant,
    CommittedCapabilityInvocation, CommittedEffect, CommittedStepAttempt,
    CreateAttemptCapabilityInvocationCommit, EffectEvidenceEventContext, EffectEvidenceStore,
    EffectFenceBinding, EnsureCoreBuiltinAttemptActivationCommit, EventDraft, ExecutionLeaseRecord,
    ExecutionLeaseState, FileWriteScopeRequest, IssueAttemptFileWriteGrantCommit, PinnedResourceRef,
    ProposeEffectCommit, ResourceStore, StepAttemptStore, StoreError, TrustDispatchDecision,
};
use storage_sqlite::{SqliteEnvironmentStore, SqliteWorkspaceStore};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileWriteApprovalError {
    Missing,
    NotApproved,
    Expired,
    BindingMismatch,
}

impl FileWriteApprovalError {
    pub(crate) const fn reason_code(self) -> &'static str {
        match self {
            Self::Missing => "FILE_WRITE_APPROVAL_MISSING",
            Self::NotApproved => "FILE_WRITE_APPROVAL_NOT_APPROVED",
            Self::Expired => "FILE_WRITE_APPROVAL_EXPIRED",
            Self::BindingMismatch => "FILE_WRITE_APPROVAL_BINDING_MISMATCH",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TaskAttemptError {
    Proposal(FileProposalError),
    DispatchNotCommitted,
    EffectIdMismatch,
    Isolation(IsolationAdmissionError),
    Quiescence(QuiescenceAdmissionError),
    FileWriteApproval(FileWriteApprovalError),
    EnvironmentPrep(String),
    PreparationJournal(String),
    HeldScope(String),
    FileWrite(String),
    Storage(String),
}

impl std::fmt::Display for TaskAttemptError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Proposal(error) => write!(formatter, "{error}"),
            Self::DispatchNotCommitted => {
                write!(
                    formatter,
                    "filesystem replacement refused before CapabilityDispatch commit"
                )
            }
            Self::EffectIdMismatch => {
                write!(
                    formatter,
                    "filesystem replacement effect_id does not match committed dispatch"
                )
            }
            Self::Isolation(error) => {
                write!(
                    formatter,
                    "Attempt admission refused: {}",
                    error.reason_code()
                )
            }
            Self::Quiescence(error) => {
                write!(
                    formatter,
                    "candidate capture refused: {}",
                    error.reason_code()
                )
            }
            Self::FileWriteApproval(error) => {
                write!(
                    formatter,
                    "file-write Approval refused: {}",
                    error.reason_code()
                )
            }
            Self::EnvironmentPrep(detail) => {
                write!(formatter, "Environment prep failed: {detail}")
            }
            Self::PreparationJournal(detail) => {
                write!(formatter, "preparation journal failed: {detail}")
            }
            Self::HeldScope(detail) => write!(formatter, "held-scope attestation failed: {detail}"),
            Self::FileWrite(detail) => write!(formatter, "file replacement failed: {detail}"),
            Self::Storage(detail) => write!(formatter, "storage error: {detail}"),
        }
    }
}

impl From<FileWriteError> for TaskAttemptError {
    fn from(error: FileWriteError) -> Self {
        Self::FileWrite(error.to_string())
    }
}

impl From<FileProposalError> for TaskAttemptError {
    fn from(error: FileProposalError) -> Self {
        Self::Proposal(error)
    }
}

fn map_store_error(error: StoreError) -> TaskAttemptError {
    TaskAttemptError::Storage(error.to_string())
}

fn map_environment_prep_error(error: TaskEnvironmentPrepError) -> TaskAttemptError {
    match error {
        TaskEnvironmentPrepError::Invalid(detail)
        | TaskEnvironmentPrepError::Lifecycle(detail) => {
            TaskAttemptError::EnvironmentPrep(detail)
        }
        TaskEnvironmentPrepError::Store(error) => TaskAttemptError::Storage(error.to_string()),
    }
}

/// Durable Task-owned Environment create → READY before held-scope attestation.
///
/// This is the Task Runtime entry for Environment metadata prep. It does not start
/// Bubblewrap, write IsolationAttestation, or admit an Attempt.
pub(crate) fn ensure_task_shared_environment_ready(
    store: &SqliteWorkspaceStore,
    request: TaskEnvironmentPrepRequest,
) -> Result<TaskEnvironmentPrepResult, TaskAttemptError> {
    let environments = SqliteEnvironmentStore::new(store.clone());
    provision_task_shared_environment_ready(&environments, request).map_err(map_environment_prep_error)
}

/// Inputs for beginning a preparation journal after a READY Environment exists.
#[derive(Clone, Debug)]
pub(crate) struct HeldScopePreparationRequest {
    pub environment: TaskEnvironmentPrepRequest,
    pub attempt_id: String,
    pub step_id: String,
    pub provider_scope_id: String,
    pub admission_idempotency_key: String,
    pub request_digest: String,
    pub normalized_policy_digest: String,
    pub pinned_input_set_digest: String,
    pub readable_root_set_digest: String,
    pub writable_root_set_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeldScopePreparationResult {
    pub environment: TaskEnvironmentPrepResult,
    pub journal_entry: PreparationJournalEntry,
}

fn map_preparation_journal_error(error: IsolationStoreError) -> TaskAttemptError {
    TaskAttemptError::PreparationJournal(error.to_string())
}

/// Create/reuse a READY Task Environment, then write the preparation journal intent
/// for the later held-scope / attestation path. Does not start Bubblewrap or admit.
pub(crate) fn begin_held_scope_preparation(
    store: &SqliteWorkspaceStore,
    journal: &RuntimeLocalPreparationJournal,
    request: HeldScopePreparationRequest,
) -> Result<HeldScopePreparationResult, TaskAttemptError> {
    let environment = ensure_task_shared_environment_ready(store, request.environment)?;
    let environment_id = environment
        .environment
        .identity()
        .environment_id
        .as_str()
        .to_owned();
    let intent = PreparationJournalIntent {
        attempt_id: request.attempt_id,
        environment_id,
        workspace_id: environment
            .environment
            .identity()
            .owner_workspace_id
            .as_str()
            .to_owned(),
        task_id: environment
            .environment
            .identity()
            .owner
            .task_id
            .as_ref()
            .map(|id| id.as_str().to_owned())
            .ok_or_else(|| {
                TaskAttemptError::EnvironmentPrep(
                    "READY Environment for held-scope prep must be Task-owned".to_owned(),
                )
            })?,
        step_id: request.step_id,
        runtime_id: environment
            .environment
            .identity()
            .runtime_id
            .as_str()
            .to_owned(),
        runtime_incarnation_id: environment
            .environment
            .identity()
            .created_by_incarnation_id
            .as_ref()
            .map(|id| id.as_str().to_owned())
            .ok_or_else(|| {
                TaskAttemptError::EnvironmentPrep(
                    "READY Environment for held-scope prep requires a creating incarnation"
                        .to_owned(),
                )
            })?,
        provider_scope_id: request.provider_scope_id,
        admission_idempotency_key: request.admission_idempotency_key,
        request_digest: request.request_digest,
        normalized_policy_digest: request.normalized_policy_digest,
        pinned_input_set_digest: request.pinned_input_set_digest,
        readable_root_set_digest: request.readable_root_set_digest,
        writable_root_set_digest: request.writable_root_set_digest,
    };
    let journal_entry = journal
        .begin(intent)
        .map_err(map_preparation_journal_error)?;
    Ok(HeldScopePreparationResult {
        environment,
        journal_entry,
    })
}

/// Caller-supplied held-scope observation plus timing for the attestation persist step.
///
/// Production supplies bits observed from the live held Environment; tests may inject a
/// complete observation. Unobserved dimensions stay Unknown and admission fails closed.
#[derive(Clone, Debug)]
pub(crate) struct AttemptIsolationAttestationRequest {
    pub preparation: HeldScopePreparationRequest,
    pub observation: HeldScopeObservation,
    pub observed_at_ms: i64,
    pub ttl_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AttemptIsolationAttestationResult {
    pub preparation: HeldScopePreparationResult,
    pub attestation: IsolationAttestation,
}

#[cfg(target_os = "linux")]
fn map_held_scope_error(error: HeldScopeJournalError) -> TaskAttemptError {
    TaskAttemptError::HeldScope(format!("{error:?}"))
}

/// Production prep→journal→held-identity→attestation path before Operator Attempt admit.
///
/// Creates/reuses READY TASK_SHARED Environment metadata, begins the preparation journal,
/// records the live held-scope process identity, then persists a Runtime-local
/// IsolationAttestation. Does not admit an Attempt or start a provider session.
#[cfg(target_os = "linux")]
pub(crate) fn prepare_attempt_isolation_attestation<S: HeldScopeIdentitySource>(
    store: &SqliteWorkspaceStore,
    journal: &RuntimeLocalPreparationJournal,
    isolation_store: &RuntimeLocalIsolationStore,
    scope: &S,
    request: AttemptIsolationAttestationRequest,
) -> Result<AttemptIsolationAttestationResult, TaskAttemptError> {
    let preparation = begin_held_scope_preparation(store, journal, request.preparation)?;
    let intent = &preparation.journal_entry.intent;
    let attempt_id = intent.attempt_id.clone();
    record_held_scope_identity(journal, &attempt_id, scope).map_err(map_held_scope_error)?;
    let identity = IsolationIdentity {
        environment_id: intent.environment_id.clone(),
        workspace_id: intent.workspace_id.clone(),
        task_id: intent.task_id.clone(),
        runtime_id: intent.runtime_id.clone(),
        runtime_incarnation_id: intent.runtime_incarnation_id.clone(),
        normalized_policy_digest: intent.normalized_policy_digest.clone(),
    };
    let prepared = PreparedRootDigests {
        pinned_input_set_digest: intent.pinned_input_set_digest.clone(),
        readable_root_set_digest: intent.readable_root_set_digest.clone(),
        writable_root_set_digest: intent.writable_root_set_digest.clone(),
    };
    let workspace_id = intent.workspace_id.clone();
    let task_id = intent.task_id.clone();
    let attestation = persist_attestation_after_held_recheck(
        journal,
        isolation_store,
        &attempt_id,
        scope,
        &identity,
        &prepared,
        request.observation,
        request.observed_at_ms,
        request.ttl_ms,
    )
    .map_err(map_held_scope_error)?;
    let found = isolation_store
        .find_current_for_task(&workspace_id, &task_id, request.observed_at_ms)
        .map_err(|error| TaskAttemptError::HeldScope(error.to_string()))?;
    if found.as_ref() != Some(&attestation) {
        return Err(TaskAttemptError::HeldScope(
            "persisted IsolationAttestation is not visible to Attempt admission lookup".to_owned(),
        ));
    }
    Ok(AttemptIsolationAttestationResult {
        preparation,
        attestation,
    })
}

/// Pure proposal step: build the closed FILE_REPLACEMENT target for Trust/dispatch.
pub(crate) fn propose_file_replacement_target(
    request: &FileProposalRequest,
) -> Result<Value, TaskAttemptError> {
    Ok(build_file_replacement_target(request)?)
}

/// Build the untrusted Trust `FileWriteScopeRequest` from a committed candidate proposal.
pub(crate) fn build_file_write_scope_request(
    request: &FileProposalRequest,
    step_id: &str,
) -> Result<FileWriteScopeRequest, TaskAttemptError> {
    let _ = propose_file_replacement_target(request)?;
    if step_id.trim().is_empty() || step_id.len() > 256 || step_id.chars().any(char::is_control) {
        return Err(TaskAttemptError::Proposal(FileProposalError::InvalidStepId));
    }
    Ok(FileWriteScopeRequest {
        attempt_id: request.admitted_attempt_id.clone(),
        step_id: step_id.to_owned(),
        workspace_root_id: request.workspace_root_id.clone(),
        target_relative_path: request.target_relative_path.clone(),
        base_revision_digest: request.base_revision_digest.clone(),
        requested_max_bytes: request.capture.bytes.len() as u64,
        candidate_resource: PinnedResourceRef {
            workspace_id: request.workspace_id.clone(),
            resource_id: request.content_resource_id.clone(),
            revision_id: request.content_revision_id.clone(),
        },
    })
}

/// Identities generated by the Runtime for one Trust file-write grant issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileWriteGrantIssueIds {
    pub request_id: String,
    pub capability_grant_id: String,
    pub event_id: String,
    pub runtime_id: String,
    pub expires_at: String,
    pub recorded_at: String,
}

/// Issue the Core Attempt file-write grant through the Trust store. Storage rechecks
/// Attempt/Plan/candidate authority; this caller never invents grant scope itself.
pub(crate) fn issue_file_write_grant<S: CapabilityGrantStore>(
    store: &S,
    request: &FileProposalRequest,
    step_id: &str,
    ids: &FileWriteGrantIssueIds,
) -> Result<CommittedCapabilityGrant, TaskAttemptError> {
    let scope = build_file_write_scope_request(request, step_id)?;
    let command = IssueAttemptFileWriteGrantCommit {
        workspace_id: request.workspace_id.clone(),
        request_id: ids.request_id.clone(),
        request: scope,
        capability_grant_id: ids.capability_grant_id.clone(),
        expires_at: ids.expires_at.clone(),
        event: EventDraft {
            event_id: ids.event_id.clone(),
            workspace_id: request.workspace_id.clone(),
            entity_type: "capability_grant".to_owned(),
            entity_id: ids.capability_grant_id.clone(),
            origin_runtime_id: ids.runtime_id.clone(),
            entity_revision: 1,
            hlc_timestamp: format!("{}#0@{}", ids.recorded_at, ids.runtime_id),
            correlation_id: ids.event_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: "capability.grant.created.v1".to_owned(),
            payload: Value::Null,
            recorded_at: ids.recorded_at.clone(),
        },
    };
    store
        .issue_attempt_file_write_grant(command)
        .map_err(map_store_error)
}

/// Ensure an ACTIVE Core `workspace.file.replace` Activation for an Attempt.
/// Must run before Invocation create when no Activation exists yet.
pub(crate) fn ensure_core_file_replace_activation<S: CapabilityDispatchStore>(
    store: &S,
    commit: EnsureCoreBuiltinAttemptActivationCommit,
) -> Result<CommittedCapabilityActivation, TaskAttemptError> {
    store
        .ensure_core_builtin_attempt_activation(commit)
        .map_err(map_store_error)
}

/// CREATE an Attempt-scoped CREATED Invocation for a later Effect-bound file write.
/// Authority is resolved by storage; this caller never invents session/activation ids.
pub(crate) fn create_attempt_file_write_invocation<S: CapabilityDispatchStore>(
    store: &S,
    commit: CreateAttemptCapabilityInvocationCommit,
) -> Result<CommittedCapabilityInvocation, TaskAttemptError> {
    store
        .create_attempt_capability_invocation(commit)
        .map_err(map_store_error)
}

/// Activate an ATTEMPT_EXECUTION AgentSession STARTING→ACTIVE with Attempt PREPARING→RUNNING.
/// Storage rechecks lease/Step/Task/host pins; this caller never invents aggregate versions.
pub(crate) fn activate_attempt_execution_session<S: AgentSessionStore>(
    store: &S,
    activation: ActivateAttemptExecutionSession,
) -> Result<CommittedAttemptExecutionActivation, TaskAttemptError> {
    store
        .activate_attempt_execution_session(activation)
        .map_err(map_store_error)
}

/// Activate the Attempt session, ensure Core file.replace Activation, then CREATE Invocation.
/// Stops before ensure/create when session activation fails; never invents authority ids.
pub(crate) fn activate_then_create_file_write_invocation<A, D>(
    session_store: &A,
    dispatch_store: &D,
    activation: ActivateAttemptExecutionSession,
    ensure: EnsureCoreBuiltinAttemptActivationCommit,
    create: CreateAttemptCapabilityInvocationCommit,
) -> Result<
    (
        CommittedAttemptExecutionActivation,
        CommittedCapabilityActivation,
        CommittedCapabilityInvocation,
    ),
    TaskAttemptError,
>
where
    A: AgentSessionStore,
    D: CapabilityDispatchStore,
{
    let session = activate_attempt_execution_session(session_store, activation)?;
    let capability_activation = ensure_core_file_replace_activation(dispatch_store, ensure)?;
    let invocation = create_attempt_file_write_invocation(dispatch_store, create)?;
    Ok((session, capability_activation, invocation))
}

/// Activate→ensure→create, fill pin load with live activation/invocation ids, then
/// request Approval + poll once + park PENDING. No Operator file-write POST.
pub(crate) fn activate_create_then_request_poll_and_park_file_write<
    Ses,
    Att,
    Gr,
    A,
    E,
    D,
    Sess,
>(
    park: &RuntimeLocalFileWriteHandoffPark,
    session_store: &Sess,
    sessions: &Ses,
    attempts: &Att,
    grants: &Gr,
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    policy: &crate::trust::PolicyEngine,
    activation: ActivateAttemptExecutionSession,
    ensure: EnsureCoreBuiltinAttemptActivationCommit,
    create: CreateAttemptCapabilityInvocationCommit,
    mut load: AttemptFileWriteLivePinLoad,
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
        CommittedAttemptExecutionActivation,
        CommittedCapabilityActivation,
        CommittedCapabilityInvocation,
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
    Sess: AgentSessionStore,
    Ses: AgentSessionStore,
    Att: StepAttemptStore,
    Gr: CapabilityGrantStore,
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let (session, capability_activation, invocation) = activate_then_create_file_write_invocation(
        session_store,
        dispatch_store,
        activation,
        ensure,
        create,
    )?;
    load = attempt_file_write_live_pin_load_with_invocation(
        load,
        &capability_activation,
        &invocation,
    )?;
    let (pending, progress) = request_poll_and_park_approved_file_write_from_live_stores(
        park,
        sessions,
        attempts,
        grants,
        approval_store,
        effect_store,
        dispatch_store,
        policy,
        &load,
        effect_target,
        effect_id,
        envelope,
        owner_principal_id,
        scope_digest,
        now,
        propose,
        admit,
        target,
        base,
        new_content,
    )?;
    Ok((
        session,
        capability_activation,
        invocation,
        pending,
        progress,
    ))
}

/// Closed FILE_REPLACEMENT candidate target + Trust/dispatch digests for mediated write.
/// Built from a committed candidate proposal; never invents Resource/Attempt identity.
#[derive(Debug)]
pub(crate) struct MediatedFileWriteCandidateDigests {
    pub effect_target: Value,
    pub effect_id: String,
    pub scope_digest: String,
    pub content: BoundedBlob,
    pub propose: ProposeEffectCommit,
    pub admit: AdmitCapabilityDispatchCommit,
}

/// Build candidate target + propose/admit digests from a committed FileProposalRequest.
/// Runtime supplies propose/dispatch ids and Trust policy; this never invents them.
/// Empty/oversized candidates and invalid relative paths refuse closed.
pub(crate) fn build_mediated_file_write_candidate_digests(
    request: &FileProposalRequest,
    task_id: &str,
    policy: &FileWriteTrustPolicyBinding,
    propose_ids: &FileWriteProposeEffectIds,
    dispatch_ids: &FileWriteDispatchCommitIds,
) -> Result<MediatedFileWriteCandidateDigests, TaskAttemptError> {
    if task_id.trim().is_empty() || task_id.len() > 256 || task_id.chars().any(char::is_control) {
        return Err(TaskAttemptError::Storage(
            "mediated file-write digests require a valid task_id".to_owned(),
        ));
    }
    if dispatch_ids.effect_id.trim().is_empty()
        || dispatch_ids.invocation_id.trim().is_empty()
        || policy.request_digest.trim().is_empty()
    {
        return Err(TaskAttemptError::Storage(
            "mediated file-write digests require effect, invocation, and request digests"
                .to_owned(),
        ));
    }
    let effect_target = propose_file_replacement_target(request)?;
    let content = BoundedBlob::new(request.capture.bytes.clone()).map_err(|error| {
        TaskAttemptError::FileWrite(format!("candidate content refused: {error}"))
    })?;
    let effect = EffectRecord {
        effect_id: dispatch_ids.effect_id.clone(),
        task_id: task_id.to_owned(),
        attempt_id: request.admitted_attempt_id.clone(),
        capability_ref: Some(core_file_replace_capability_ref()),
        operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        target: effect_target.clone(),
        // Invocation rows created via CreateAttemptCapabilityInvocationCommit
        // carry no idempotency key; propose dedup is by effect_id PK.
        idempotency_key: None,
        state: domain_effects::EffectState::Proposed,
        request_digest: policy.request_digest.clone(),
        capability_invocation_id: dispatch_ids.invocation_id.clone(),
        execution_method: domain_effects::ExecutionMethod::DeterministicLocal,
        dispatch_ordinal: 0,
        result_ref: None,
        observed_state: None,
        verification_ref: None,
        created_at: propose_ids.recorded_at.clone(),
        updated_at: propose_ids.recorded_at.clone(),
        version: 1,
    };
    let propose =
        build_file_write_propose_effect_commit(&request.workspace_id, effect, propose_ids)?;
    let admit = build_file_write_dispatch_commit(
        &request.workspace_id,
        task_id,
        &request.admitted_attempt_id,
        &effect_target,
        policy,
        dispatch_ids,
    )?;
    let scope_digest = file_write_attempt_scope_digest(
        &request.workspace_id,
        task_id,
        &request.admitted_attempt_id,
    )?;
    Ok(MediatedFileWriteCandidateDigests {
        effect_target,
        effect_id: dispatch_ids.effect_id.clone(),
        scope_digest,
        content,
        propose,
        admit,
    })
}

/// Build candidate digests, then activate→ensure→create → request/poll/park.
/// Stops before park when activate fails; never invents Operator file-write POST.
pub(crate) fn activate_create_then_request_poll_and_park_from_candidate<
    Ses,
    Att,
    Gr,
    A,
    E,
    D,
    Sess,
>(
    park: &RuntimeLocalFileWriteHandoffPark,
    session_store: &Sess,
    sessions: &Ses,
    attempts: &Att,
    grants: &Gr,
    approval_store: &A,
    effect_store: &E,
    dispatch_store: &D,
    policy_engine: &crate::trust::PolicyEngine,
    activation: ActivateAttemptExecutionSession,
    ensure: EnsureCoreBuiltinAttemptActivationCommit,
    create: CreateAttemptCapabilityInvocationCommit,
    load: AttemptFileWriteLivePinLoad,
    request: &FileProposalRequest,
    task_id: &str,
    trust_policy: &FileWriteTrustPolicyBinding,
    propose_ids: &FileWriteProposeEffectIds,
    dispatch_ids: &FileWriteDispatchCommitIds,
    envelope: crate::trust::ApprovalRequestEnvelope,
    owner_principal_id: &str,
    now: OffsetDateTime,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
) -> Result<
    (
        CommittedAttemptExecutionActivation,
        CommittedCapabilityActivation,
        CommittedCapabilityInvocation,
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
    Sess: AgentSessionStore,
    Ses: AgentSessionStore,
    Att: StepAttemptStore,
    Gr: CapabilityGrantStore,
    A: ApprovalStore,
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let digests = build_mediated_file_write_candidate_digests(
        request,
        task_id,
        trust_policy,
        propose_ids,
        dispatch_ids,
    )?;
    activate_create_then_request_poll_and_park_file_write(
        park,
        session_store,
        sessions,
        attempts,
        grants,
        approval_store,
        effect_store,
        dispatch_store,
        policy_engine,
        activation,
        ensure,
        create,
        load,
        &digests.effect_target,
        &digests.effect_id,
        envelope,
        owner_principal_id,
        &digests.scope_digest,
        now,
        digests.propose,
        digests.admit,
        target,
        base,
        &digests.content,
    )
}

/// Propose a PROPOSED FILE_REPLACEMENT Effect bound to a CREATED Attempt Invocation.
/// External filesystem mutation remains gated behind CapabilityDispatch admission.
pub(crate) fn propose_file_write_effect<S: EffectEvidenceStore>(
    store: &S,
    commit: ProposeEffectCommit,
) -> Result<CommittedEffect, TaskAttemptError> {
    store.propose_effect(commit).map_err(map_store_error)
}

/// Closed Core identity for `workspace.file.replace` (matches storage fixtures).
pub(crate) fn core_file_replace_capability_ref() -> Value {
    json!({
        "capability_id": CORE_FILE_REPLACE_CAPABILITY_ID,
        "identity_kind": "CORE_BUILTIN",
        "source": CORE_FILE_REPLACE_CAPABILITY_SOURCE,
        "component": CORE_FILE_REPLACE_CAPABILITY_ID,
        "digest": CORE_FILE_REPLACE_CAPABILITY_DIGEST,
    })
}

fn file_write_jcs_digest(value: &Value) -> Result<String, TaskAttemptError> {
    let bytes = serde_json_canonicalizer::to_vec(value).map_err(|error| {
        TaskAttemptError::Storage(format!("file-write digest is not canonical JSON: {error}"))
    })?;
    Ok(format!("sha256:{}", hex::encode(Sha256::digest(&bytes))))
}

/// Scope digest storage recomputes for ATTEMPT_EXECUTION Invocations at admit time.
pub(crate) fn file_write_attempt_scope_digest(
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
) -> Result<String, TaskAttemptError> {
    file_write_jcs_digest(&json!({
        "workspace_id": workspace_id,
        "scope": {
            "kind": "ATTEMPT_EXECUTION",
            "task_id": task_id,
            "attempt_id": attempt_id,
        },
    }))
}

/// Trust action digest storage recomputes before starting a FILE_REPLACEMENT Effect.
pub(crate) fn file_write_trust_action_digest(
    capability_ref: &Value,
    target: &Value,
    effect_id: &str,
) -> Result<String, TaskAttemptError> {
    let target_digest = file_write_jcs_digest(target)?;
    file_write_jcs_digest(&json!({
        "capability_ref": capability_ref,
        "operation": CORE_FILE_REPLACE_CAPABILITY_ID,
        "target_digest": target_digest,
        "execution_method": "DETERMINISTIC_LOCAL",
        "effect_id": effect_id,
    }))
}

/// Runtime-allocated identities for one CapabilityDispatch admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileWriteDispatchCommitIds {
    pub request_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub invocation_id: String,
    pub expected_invocation_version: u64,
    pub effect_id: String,
    pub expected_effect_version: u64,
    pub approval_id: String,
    pub approval_use_id: String,
    pub capability_grant_id: String,
    pub activation_id: String,
    pub correlation_id: String,
    pub recorded_at: String,
    pub invocation_event_id: String,
    pub effect_event_id: String,
    pub approval_use_event_id: String,
}

/// Trust policy fields that must bind the exact Invocation/Effect under admission.
/// `request_digest` must equal the persisted Invocation request digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileWriteTrustPolicyBinding {
    pub decision: String,
    pub reason_code: String,
    pub policy_id: String,
    pub policy_revision: u32,
    pub policy_content_digest: String,
    pub request_digest: String,
}

/// Build a production-shaped `AdmitCapabilityDispatchCommit` for FILE_REPLACEMENT.
/// Digests are derived from the closed target; IDs are supplied by the Runtime.
pub(crate) fn build_file_write_dispatch_commit(
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
    target: &Value,
    policy: &FileWriteTrustPolicyBinding,
    ids: &FileWriteDispatchCommitIds,
) -> Result<AdmitCapabilityDispatchCommit, TaskAttemptError> {
    if target.get("kind").and_then(Value::as_str) != Some("FILE_REPLACEMENT") {
        return Err(TaskAttemptError::Storage(
            "dispatch commit requires a FILE_REPLACEMENT target".to_owned(),
        ));
    }
    let capability_ref = core_file_replace_capability_ref();
    let action_digest =
        file_write_trust_action_digest(&capability_ref, target, &ids.effect_id)?;
    let scope_digest = file_write_attempt_scope_digest(workspace_id, task_id, attempt_id)?;
    let hlc_base = format!("{}#0@{}", ids.recorded_at, ids.runtime_id);
    Ok(AdmitCapabilityDispatchCommit {
        workspace_id: workspace_id.to_owned(),
        runtime_id: ids.runtime_id.clone(),
        runtime_incarnation_id: ids.runtime_incarnation_id.clone(),
        request_id: ids.request_id.clone(),
        invocation_id: ids.invocation_id.clone(),
        expected_invocation_version: ids.expected_invocation_version,
        effect_id: ids.effect_id.clone(),
        expected_effect_version: ids.expected_effect_version,
        approval_id: ids.approval_id.clone(),
        approval_use_id: ids.approval_use_id.clone(),
        trust_decision: TrustDispatchDecision {
            decision: policy.decision.clone(),
            reason_code: policy.reason_code.clone(),
            policy_id: policy.policy_id.clone(),
            policy_revision: policy.policy_revision,
            policy_content_digest: policy.policy_content_digest.clone(),
            request_digest: policy.request_digest.clone(),
            action_digest,
            scope_digest,
            invocation_id: ids.invocation_id.clone(),
            capability_grant_id: ids.capability_grant_id.clone(),
            activation_id: ids.activation_id.clone(),
            effect_id: ids.effect_id.clone(),
        },
        events: CapabilityDispatchEvents {
            invocation: CapabilityInvocationEventContext {
                event_id: ids.invocation_event_id.clone(),
                origin_runtime_id: ids.runtime_id.clone(),
                origin_runtime_incarnation_id: ids.runtime_incarnation_id.clone(),
                hlc_timestamp: hlc_base.clone(),
                correlation_id: ids.correlation_id.clone(),
                causation_id: None,
                recorded_at: ids.recorded_at.clone(),
            },
            effect: EffectEvidenceEventContext {
                event_id: ids.effect_event_id.clone(),
                origin_runtime_id: ids.runtime_id.clone(),
                origin_runtime_incarnation_id: ids.runtime_incarnation_id.clone(),
                hlc_timestamp: format!("{}#1@{}", ids.recorded_at, ids.runtime_id),
                correlation_id: ids.correlation_id.clone(),
                causation_id: None,
                recorded_at: ids.recorded_at.clone(),
            },
            approval_use: EffectEvidenceEventContext {
                event_id: ids.approval_use_event_id.clone(),
                origin_runtime_id: ids.runtime_id.clone(),
                origin_runtime_incarnation_id: ids.runtime_incarnation_id.clone(),
                hlc_timestamp: format!("{}#2@{}", ids.recorded_at, ids.runtime_id),
                correlation_id: ids.correlation_id.clone(),
                causation_id: None,
                recorded_at: ids.recorded_at.clone(),
            },
        },
    })
}

/// Runtime-allocated identities for one FILE_REPLACEMENT Effect propose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileWriteProposeEffectIds {
    pub request_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub fence: EffectFenceBinding,
    pub event_id: String,
    pub correlation_id: String,
    pub recorded_at: String,
    pub hlc_timestamp: String,
}

/// Build a `ProposeEffectCommit` for an already-validated FILE_REPLACEMENT EffectRecord.
pub(crate) fn build_file_write_propose_effect_commit(
    workspace_id: &str,
    effect: EffectRecord,
    ids: &FileWriteProposeEffectIds,
) -> Result<ProposeEffectCommit, TaskAttemptError> {
    if effect
        .target
        .get("kind")
        .and_then(Value::as_str)
        != Some("FILE_REPLACEMENT")
    {
        return Err(TaskAttemptError::Storage(
            "propose commit requires a FILE_REPLACEMENT Effect target".to_owned(),
        ));
    }
    effect.validate().map_err(|error| {
        TaskAttemptError::Storage(format!("FILE_REPLACEMENT EffectRecord invalid: {error}"))
    })?;
    Ok(ProposeEffectCommit {
        workspace_id: workspace_id.to_owned(),
        runtime_id: ids.runtime_id.clone(),
        runtime_incarnation_id: ids.runtime_incarnation_id.clone(),
        request_id: ids.request_id.clone(),
        fence: ids.fence.clone(),
        effect,
        event: EffectEvidenceEventContext {
            event_id: ids.event_id.clone(),
            origin_runtime_id: ids.runtime_id.clone(),
            origin_runtime_incarnation_id: ids.runtime_incarnation_id.clone(),
            hlc_timestamp: ids.hlc_timestamp.clone(),
            correlation_id: ids.correlation_id.clone(),
            causation_id: None,
            recorded_at: ids.recorded_at.clone(),
        },
    })
}

/// Propose the Effect, then admit dispatch and replace. Filesystem mutation never
/// runs when propose or dispatch fails / returns a non-STARTED receipt.
pub(crate) fn propose_then_execute_approved_file_write<E, D>(
    effect_store: &E,
    dispatch_store: &D,
    propose: ProposeEffectCommit,
    admit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<(CommittedEffect, CommittedCapabilityDispatch, ReplaceOutcome), TaskAttemptError>
where
    E: EffectEvidenceStore,
    D: CapabilityDispatchStore,
{
    let proposed = propose_file_write_effect(effect_store, propose)?;
    let (committed, outcome) = execute_approved_file_write_dispatch(
        dispatch_store,
        admit,
        target,
        base,
        new_content,
    )?;
    Ok((proposed, committed, outcome))
}

/// Approval `target_ref` shape storage recomputes at CapabilityDispatch admit time.
pub(crate) fn file_write_approval_target_ref(
    capability_ref: &Value,
    target: &Value,
    effect_id: &str,
) -> Result<Value, TaskAttemptError> {
    let target_digest = file_write_jcs_digest(target)?;
    Ok(json!({
        "capability_ref": capability_ref,
        "target_digest": target_digest,
        "execution_method": "DETERMINISTIC_LOCAL",
        "effect_id": effect_id,
    }))
}

/// Approval action digest matching storage's CAPABILITY_DISPATCH_APPROVAL_ACTION_DIGEST check.
pub(crate) fn file_write_approval_action_digest(
    task_id: &str,
    attempt_id: &str,
    target_ref: &Value,
    scope_digest: &str,
) -> Result<String, TaskAttemptError> {
    file_write_jcs_digest(&json!({
        "task_id": task_id,
        "attempt_id": attempt_id,
        "action": CORE_FILE_REPLACE_CAPABILITY_ID,
        "target": target_ref,
        "scope_digest": scope_digest,
    }))
}

fn approval_expiry_is_past(expires_at: &str, now: OffsetDateTime) -> bool {
    match OffsetDateTime::parse(expires_at, &Rfc3339) {
        Ok(expires) => expires <= now,
        Err(_) => true,
    }
}

include!("task_attempt_service_parts/part01.rs");
include!("task_attempt_service_parts/part02.rs");
