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

/// Load the Runtime-local attestation for the Environment, then admit only if it
/// matches the request. Missing or unreadable store rows fail closed before storage.
pub(crate) fn admit_step_attempt_from_isolation_store<S: StepAttemptStore>(
    store: S,
    isolation_store: &RuntimeLocalIsolationStore,
    isolation_request: &IsolationAdmissionRequest,
    command: AdmitStepAttempt,
) -> Result<CommittedStepAttempt, TaskAttemptError> {
    let attestation = isolation_store
        .load(&isolation_request.environment_id)
        .map_err(|error| TaskAttemptError::Storage(error.to_string()))?;
    admit_step_attempt_with_isolation(store, attestation.as_ref(), isolation_request, command)
}

/// Apply the B-18 confined replacement only after a STARTED CapabilityDispatch receipt.
/// The Runtime must construct `target` with the exact committed `effect_id`.
pub(crate) fn apply_approved_file_replacement(
    committed: &CommittedCapabilityDispatch,
    target: &WorkspaceConfinedPath,
    target_effect_id: &str,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<ReplaceOutcome, TaskAttemptError> {
    require_committed_dispatch_before_filesystem(Some(committed))?;
    if committed.effect_id != target_effect_id {
        return Err(TaskAttemptError::EffectIdMismatch);
    }
    Ok(replace_approved_file(target, base, new_content)?)
}

/// Fail closed unless a positive QUIESCENT observation matches the writer identity.
/// Candidate Resource creation must not run before this gate clears.
pub(crate) fn require_quiescence_before_candidate(
    observation: Option<&QuiescenceObservation>,
    environment_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    execution_identity_digest: &str,
    process_scope_digest: &str,
    now_ms: i64,
) -> Result<(), TaskAttemptError> {
    evaluate_quiescence(
        observation,
        environment_id,
        runtime_id,
        runtime_incarnation_id,
        execution_identity_digest,
        process_scope_digest,
        now_ms,
    )
    .map_err(TaskAttemptError::Quiescence)
}

/// Commit Attempt-scoped candidate bytes only after quiescence clears.
/// Creates the managed ResourceRevision; never issues a grant, Effect, or filesystem write.
pub(crate) fn commit_candidate_after_quiescence<S: ResourceStore>(
    store: &S,
    observation: Option<&QuiescenceObservation>,
    environment_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    execution_identity_digest: &str,
    process_scope_digest: &str,
    now_ms: i64,
    workspace_id: &str,
    principal_id: &str,
    attempt_id: &str,
    resource_id: &str,
    revision_id: &str,
    request_id: &str,
    display_name: &str,
    capture: &CandidateCapture,
    observed_at: &str,
) -> Result<CommittedCandidateResource, TaskAttemptError> {
    require_quiescence_before_candidate(
        observation,
        environment_id,
        runtime_id,
        runtime_incarnation_id,
        execution_identity_digest,
        process_scope_digest,
        now_ms,
    )?;
    commit_attempt_candidate_resource(
        store,
        workspace_id,
        principal_id,
        runtime_id,
        attempt_id,
        resource_id,
        revision_id,
        request_id,
        display_name,
        capture,
        observed_at,
    )
    .map_err(TaskAttemptError::Proposal)
}

/// Atomic Runtime spine: admit CapabilityDispatch, then confined filesystem replace.
///
/// Filesystem mutation never runs when dispatch admission fails or returns a non-STARTED
/// receipt. Invocation/Effect/ApprovalUse create and Trust decision building remain the
/// caller's responsibility; this function is the post-admission Broker/Runtime handoff.
pub(crate) fn execute_approved_file_write_dispatch<S: CapabilityDispatchStore>(
    store: &S,
    commit: AdmitCapabilityDispatchCommit,
    target: &WorkspaceConfinedPath,
    base: &ContentDigest,
    new_content: &BoundedBlob,
) -> Result<(CommittedCapabilityDispatch, ReplaceOutcome), TaskAttemptError> {
    let committed = admit_file_write_dispatch(store, commit)?;
    let outcome = apply_approved_file_replacement(
        &committed,
        target,
        &committed.effect_id,
        base,
        new_content,
    )?;
    Ok((committed, outcome))
}

#[cfg(test)]
mod task_attempt_service_tests {
    use super::*;
    use crate::task_file_proposal::{CandidateCapture, FileProposalRequest};
    use sha2::{Digest, Sha256};
    use std::sync::Mutex;
    use storage_core::{
        AgentSessionRecord, AggregateStateRef, BlobRef, CapabilityGrantRecord,
        CapabilityGrantRevocationCommit, CapabilityGrantScope, CapabilityGrantStatus,
        CommittedAgentSession, CommittedCapabilityGrantRevocation, CommittedConversationActivation,
        CommittedPlanningActivation, ConversationAgentSessionStart, DomainEvent,
        IssueCapabilityGrantCommit, MarkStartingAgentSessionLost,
        MarkStartingConversationAgentSessionLost, TaskPlanningSessionStart,
    };

    struct RecordingAttemptActivationStore {
        last: Mutex<Option<ActivateAttemptExecutionSession>>,
    }

    impl AgentSessionStore for RecordingAttemptActivationStore {
        fn start_conversation_agent_session(
            &self,
            _start: ConversationAgentSessionStart,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn mark_starting_conversation_agent_session_lost(
            &self,
            _transition: MarkStartingConversationAgentSessionLost,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn list_starting_conversation_agent_sessions(
            &self,
            _workspace_id: &str,
            _after_agent_session_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn activate_conversation_agent_session(
            &self,
            _activation: storage_core::ActivateConversationAgentSession,
        ) -> Result<CommittedConversationActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn start_task_planning_session(
            &self,
            _start: TaskPlanningSessionStart,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn get_agent_session(
            &self,
            _workspace_id: &str,
            _agent_session_id: &str,
        ) -> Result<Option<AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn mark_starting_task_planning_session_lost(
            &self,
            _transition: MarkStartingAgentSessionLost,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn settle_task_planning_session(
            &self,
            _transition: storage_core::SettleTaskPlanningSession,
        ) -> Result<storage_core::CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn activate_task_planning_session(
            &self,
            _activation: storage_core::ActivateTaskPlanningSession,
        ) -> Result<CommittedPlanningActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn activate_attempt_execution_session(
            &self,
            activation: ActivateAttemptExecutionSession,
        ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
            *self.last.lock().expect("lock") = Some(activation.clone());
            Ok(CommittedAttemptExecutionActivation {
                session: AgentSessionRecord {
                    agent_session_id: activation.agent_session_id.clone(),
                    workspace_id: activation.workspace_id.clone(),
                    scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                    conversation_id: None,
                    conversation_turn_id: None,
                    task_id: Some("task-1".to_owned()),
                    task_spec_revision: Some(1),
                    attempt_id: Some("attempt-1".to_owned()),
                    agent_binding_id: "binding-1".to_owned(),
                    endpoint_id: "endpoint-1".to_owned(),
                    runtime_id: "runtime".to_owned(),
                    runtime_incarnation_id: "incarnation".to_owned(),
                    configuration_digest: None,
                    harness_descriptor_digest: None,
                    status: "ACTIVE".to_owned(),
                    started_at: activation.occurred_at.clone(),
                    last_event_at: Some(activation.occurred_at.clone()),
                    closed_at: None,
                    version: activation.expected_session_version + 1,
                },
                session_event: DomainEvent {
                    event_id: activation.session_event.event_id.clone(),
                    workspace_id: activation.workspace_id.clone(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: activation.agent_session_id.clone(),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_sequence: 1,
                    entity_revision: activation.expected_session_version + 1,
                    hlc_timestamp: activation.occurred_at.clone(),
                    correlation_id: activation.session_event.correlation_id.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.started.v1".to_owned(),
                    payload: activation.session_event.payload.clone(),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("session-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: activation.expected_session_version + 1,
                        record_schema_version: 1,
                    },
                    recorded_at: activation.occurred_at.clone(),
                    payload_digest: sample_digest("session-payload"),
                },
                attempt_id: "attempt-1".to_owned(),
                attempt_status: "RUNNING".to_owned(),
                attempt_version: activation.expected_attempt_version + 1,
                attempt_status_event: DomainEvent {
                    event_id: activation.attempt_status_event.event_id.clone(),
                    workspace_id: activation.workspace_id.clone(),
                    entity_type: "Attempt".to_owned(),
                    entity_id: "attempt-1".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_sequence: 2,
                    entity_revision: activation.expected_attempt_version + 1,
                    hlc_timestamp: activation.occurred_at.clone(),
                    correlation_id: activation.attempt_status_event.correlation_id.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "attempt.status.changed.v1".to_owned(),
                    payload: activation.attempt_status_event.payload.clone(),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("attempt-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: activation.expected_attempt_version + 1,
                        record_schema_version: 1,
                    },
                    recorded_at: activation.occurred_at.clone(),
                    payload_digest: sample_digest("attempt-payload"),
                },
            })
        }

        fn list_starting_task_planning_sessions(
            &self,
            _workspace_id: &str,
            _limit: usize,
        ) -> Result<Vec<AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    #[test]
    fn activate_attempt_execution_session_wrapper_calls_store() {
        let store = RecordingAttemptActivationStore {
            last: Mutex::new(None),
        };
        let activation = ActivateAttemptExecutionSession {
            workspace_id: "ws".to_owned(),
            agent_session_id: "session-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            host_instance_id: "host-1".to_owned(),
            native_session_ref: Some("native-1".to_owned()),
            session_event: EventDraft {
                event_id: "ev-session".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            },
            attempt_status_event: EventDraft {
                event_id: "ev-attempt".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            },
        };
        let committed =
            activate_attempt_execution_session(&store, activation.clone()).expect("wrapper");
        assert_eq!(committed.session.status, "ACTIVE");
        assert_eq!(committed.attempt_status, "RUNNING");
        let recorded = store.last.lock().expect("lock").clone().expect("recorded");
        assert_eq!(recorded.agent_session_id, "session-1");
        assert_eq!(recorded.host_instance_id, "host-1");
        assert_eq!(recorded.expected_session_version, 1);
        assert_eq!(recorded.expected_attempt_version, 1);
    }

    fn sample_attempt_activation() -> ActivateAttemptExecutionSession {
        ActivateAttemptExecutionSession {
            workspace_id: "ws".to_owned(),
            agent_session_id: "session-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            host_instance_id: "host-1".to_owned(),
            native_session_ref: Some("native-1".to_owned()),
            session_event: EventDraft {
                event_id: "ev-session".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            },
            attempt_status_event: EventDraft {
                event_id: "ev-attempt".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            },
        }
    }

    fn sample_ensure_commit() -> EnsureCoreBuiltinAttemptActivationCommit {
        EnsureCoreBuiltinAttemptActivationCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "inc".to_owned(),
            request_id: "req-ensure".to_owned(),
            activation_id: "activation-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            capability_ref: core_file_replace_capability_ref(),
            recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        }
    }

    fn sample_create_invocation_commit() -> CreateAttemptCapabilityInvocationCommit {
        CreateAttemptCapabilityInvocationCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "inc".to_owned(),
            request_id: "req-create".to_owned(),
            invocation_id: "inv-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            capability_ref: core_file_replace_capability_ref(),
            operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
            request_digest: sample_digest("request"),
            execution_method: "DETERMINISTIC_LOCAL".to_owned(),
            event: CapabilityInvocationEventContext {
                event_id: "ev-inv".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_runtime_incarnation_id: "inc".to_owned(),
                hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
            },
        }
    }

    #[test]
    fn activate_then_create_file_write_invocation_runs_in_order() {
        use storage_core::{
            CapabilityInvocationRecord, InvocationStatus,
        };

        struct OrderedDispatchStore {
            ensure: Mutex<Option<EnsureCoreBuiltinAttemptActivationCommit>>,
            create: Mutex<Option<CreateAttemptCapabilityInvocationCommit>>,
        }
        impl CapabilityDispatchStore for OrderedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.create.lock().expect("lock") = Some(commit.clone());
                Ok(CommittedCapabilityInvocation {
                    invocation: CapabilityInvocationRecord {
                        invocation_id: commit.invocation_id.clone(),
                        workspace_id: commit.workspace_id.clone(),
                        scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                        conversation_id: None,
                        task_id: Some(commit.task_id.clone()),
                        attempt_id: Some(commit.attempt_id.clone()),
                        agent_session_id: "session-1".to_owned(),
                        capability_grant_id: commit.capability_grant_id.clone(),
                        activation_id: "activation-1".to_owned(),
                        capability_ref: commit.capability_ref.clone(),
                        operation: commit.operation.clone(),
                        request_digest: commit.request_digest.clone(),
                        execution_method: commit.execution_method.clone(),
                        action_batch_id: None,
                        action_batch_ordinal: None,
                        action_batch_operation_count: None,
                        action_batch_digest: None,
                        idempotency_key: None,
                        status: InvocationStatus::Created,
                        provider_task_status: None,
                        provider_task_created_at: None,
                        provider_task_expires_at: None,
                        provider_task_ttl_ms: None,
                        provider_poll_after_ms: None,
                        provider_updated_at: None,
                        partial_result_refs: json!([]),
                        result_refs: json!([]),
                        effect_id: None,
                        failure: None,
                        created_at: commit.event.recorded_at.clone(),
                        updated_at: commit.event.recorded_at.clone(),
                        completed_at: None,
                        version: 1,
                    },
                    event: DomainEvent {
                        event_id: commit.event.event_id.clone(),
                        workspace_id: commit.workspace_id.clone(),
                        entity_type: "capability_invocation".to_owned(),
                        entity_id: commit.invocation_id.clone(),
                        origin_runtime_id: commit.runtime_id.clone(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: commit.event.hlc_timestamp.clone(),
                        correlation_id: commit.event.correlation_id.clone(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "capability.invocation.created.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("inv-state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: commit.event.recorded_at.clone(),
                        payload_digest: sample_digest("inv-payload"),
                    },
                    replayed: false,
                })
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                *self.ensure.lock().expect("lock") = Some(commit.clone());
                Ok(CommittedCapabilityActivation {
                    activation_id: commit.activation_id,
                    workspace_id: commit.workspace_id,
                    scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                    task_id: commit.task_id,
                    attempt_id: commit.attempt_id,
                    status: "ACTIVE".to_owned(),
                    mode: storage_core::CORE_FILE_REPLACE_ACTIVATION_MODE.to_owned(),
                    replayed: false,
                })
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let session_store = RecordingAttemptActivationStore {
            last: Mutex::new(None),
        };
        let dispatch_store = OrderedDispatchStore {
            ensure: Mutex::new(None),
            create: Mutex::new(None),
        };
        let (session, activation, invocation) = activate_then_create_file_write_invocation(
            &session_store,
            &dispatch_store,
            sample_attempt_activation(),
            sample_ensure_commit(),
            sample_create_invocation_commit(),
        )
        .expect("orchestrate");
        assert_eq!(session.session.status, "ACTIVE");
        assert_eq!(activation.activation_id, "activation-1");
        assert_eq!(invocation.invocation.invocation_id, "inv-1");
        assert!(session_store.last.lock().expect("lock").is_some());
        assert!(dispatch_store.ensure.lock().expect("lock").is_some());
        assert!(dispatch_store.create.lock().expect("lock").is_some());
    }

    #[test]
    fn activate_then_create_file_write_invocation_stops_before_ensure_when_activate_fails() {
        struct FailingActivationStore;
        impl AgentSessionStore for FailingActivationStore {
            fn start_conversation_agent_session(
                &self,
                _start: storage_core::ConversationAgentSessionStart,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn mark_starting_conversation_agent_session_lost(
                &self,
                _transition: storage_core::MarkStartingConversationAgentSessionLost,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_conversation_agent_sessions(
                &self,
                _workspace_id: &str,
                _after_agent_session_id: Option<&str>,
                _limit: usize,
            ) -> Result<Vec<storage_core::AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_conversation_agent_session(
                &self,
                _activation: storage_core::ActivateConversationAgentSession,
            ) -> Result<storage_core::CommittedConversationActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn start_task_planning_session(
                &self,
                _start: storage_core::TaskPlanningSessionStart,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_agent_session(
                &self,
                _workspace_id: &str,
                _agent_session_id: &str,
            ) -> Result<Option<storage_core::AgentSessionRecord>, StoreError> {
                Ok(None)
            }
            fn mark_starting_task_planning_session_lost(
                &self,
                _transition: storage_core::MarkStartingAgentSessionLost,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn settle_task_planning_session(
                &self,
                _transition: storage_core::SettleTaskPlanningSession,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_task_planning_session(
                &self,
                _activation: storage_core::ActivateTaskPlanningSession,
            ) -> Result<storage_core::CommittedPlanningActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_attempt_execution_session(
                &self,
                _activation: ActivateAttemptExecutionSession,
            ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
                Err(StoreError::Invalid(
                    "activation refused for failure injection".to_owned(),
                ))
            }
            fn list_starting_task_planning_sessions(
                &self,
                _workspace_id: &str,
                _limit: usize,
            ) -> Result<Vec<storage_core::AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
        }

        let dispatch = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let result = activate_then_create_file_write_invocation(
            &FailingActivationStore,
            &dispatch,
            sample_attempt_activation(),
            sample_ensure_commit(),
            sample_create_invocation_commit(),
        );
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
        assert!(!*dispatch.called.lock().expect("lock"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn activate_create_then_request_poll_and_park_stops_before_park_when_activate_fails() {
        use crate::trust::{ApprovalRequestEnvelope, PolicyEngine};
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};

        struct FailingActivationStore;
        impl AgentSessionStore for FailingActivationStore {
            fn start_conversation_agent_session(
                &self,
                _start: ConversationAgentSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn mark_starting_conversation_agent_session_lost(
                &self,
                _transition: MarkStartingConversationAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_conversation_agent_sessions(
                &self,
                _workspace_id: &str,
                _after_agent_session_id: Option<&str>,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_conversation_agent_session(
                &self,
                _activation: storage_core::ActivateConversationAgentSession,
            ) -> Result<CommittedConversationActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn start_task_planning_session(
                &self,
                _start: TaskPlanningSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_agent_session(
                &self,
                _workspace_id: &str,
                _agent_session_id: &str,
            ) -> Result<Option<AgentSessionRecord>, StoreError> {
                Ok(None)
            }
            fn mark_starting_task_planning_session_lost(
                &self,
                _transition: MarkStartingAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn settle_task_planning_session(
                &self,
                _transition: storage_core::SettleTaskPlanningSession,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_task_planning_session(
                &self,
                _activation: storage_core::ActivateTaskPlanningSession,
            ) -> Result<CommittedPlanningActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_attempt_execution_session(
                &self,
                _activation: ActivateAttemptExecutionSession,
            ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
                Err(StoreError::Invalid("activate refused".to_owned()))
            }
            fn list_starting_task_planning_sessions(
                &self,
                _workspace_id: &str,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
        }

        struct EmptySessionStore;
        impl AgentSessionStore for EmptySessionStore {
            fn start_conversation_agent_session(
                &self,
                _start: ConversationAgentSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn mark_starting_conversation_agent_session_lost(
                &self,
                _transition: MarkStartingConversationAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_conversation_agent_sessions(
                &self,
                _workspace_id: &str,
                _after_agent_session_id: Option<&str>,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_conversation_agent_session(
                &self,
                _activation: storage_core::ActivateConversationAgentSession,
            ) -> Result<CommittedConversationActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn start_task_planning_session(
                &self,
                _start: TaskPlanningSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_agent_session(
                &self,
                _workspace_id: &str,
                _agent_session_id: &str,
            ) -> Result<Option<AgentSessionRecord>, StoreError> {
                Ok(None)
            }
            fn mark_starting_task_planning_session_lost(
                &self,
                _transition: MarkStartingAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn settle_task_planning_session(
                &self,
                _transition: storage_core::SettleTaskPlanningSession,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_task_planning_session(
                &self,
                _activation: storage_core::ActivateTaskPlanningSession,
            ) -> Result<CommittedPlanningActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_attempt_execution_session(
                &self,
                _activation: ActivateAttemptExecutionSession,
            ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_task_planning_sessions(
                &self,
                _workspace_id: &str,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct EmptyAttemptStore;
        impl StepAttemptStore for EmptyAttemptStore {}

        struct EmptyGrantStore;
        impl CapabilityGrantStore for EmptyGrantStore {
            fn issue_capability_grant(
                &self,
                _command: IssueCapabilityGrantCommit,
            ) -> Result<CommittedCapabilityGrant, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn issue_attempt_file_write_grant(
                &self,
                _command: IssueAttemptFileWriteGrantCommit,
            ) -> Result<CommittedCapabilityGrant, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn revoke_capability_grant(
                &self,
                _command: CapabilityGrantRevocationCommit,
            ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct EmptyApprovalStore;
        impl ApprovalStore for EmptyApprovalStore {
            fn request_approval(
                &self,
                _command: storage_core::RequestApprovalCommit,
            ) -> Result<storage_core::CommittedApproval, StoreError> {
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                _approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                Ok(None)
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: storage_core::ApprovalPageRequest,
            ) -> Result<storage_core::ApprovalPage, StoreError> {
                Ok(storage_core::ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: storage_core::ResolveApprovalCommit,
            ) -> Result<storage_core::CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedEffectStore {
            called: Mutex<bool>,
        }
        impl EffectEvidenceStore for UntouchedEffectStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn transition_effect(
                &self,
                _command: storage_core::TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: storage_core::AppendEvidenceCommit,
            ) -> Result<storage_core::CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<domain_effects::EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let park = RuntimeLocalFileWriteHandoffPark::new();
        let dispatch = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let effect_store = UntouchedEffectStore {
            called: Mutex::new(false),
        };
        let proposal = sample_request();
        let result = activate_create_then_request_poll_and_park_file_write(
            &park,
            &FailingActivationStore,
            &EmptySessionStore,
            &EmptyAttemptStore,
            &EmptyGrantStore,
            &EmptyApprovalStore,
            &effect_store,
            &dispatch,
            &PolicyEngine::core_v1(),
            sample_attempt_activation(),
            sample_ensure_commit(),
            sample_create_invocation_commit(),
            sample_live_pin_load(),
            &propose_file_replacement_target(&proposal).expect("target"),
            "effect-1",
            ApprovalRequestEnvelope {
                approval_id: "approval-1".to_owned(),
                request_id: "approval-request-1".to_owned(),
                event_id: "approval-event-1".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: Some("corr-1".to_owned()),
                requested_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            "owner-1",
            &file_write_attempt_scope_digest("workspace-1", "task-1", "attempt-1").expect("scope"),
            OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now"),
            sample_propose_commit(&proposal),
            sample_dispatch_commit(&proposal),
            &confined,
            &ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into()),
            &BoundedBlob::new(b"candidate".to_vec()).expect("blob"),
        );
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
        assert!(!*dispatch.called.lock().expect("lock"));
        assert!(!*effect_store.called.lock().expect("lock"));
        assert!(park.pending_approval_ids().expect("ids").is_empty());
    }

    fn sample_digest(label: &str) -> String {
        let digest = Sha256::digest(label.as_bytes());
        format!(
            "sha256:{}",
            digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        )
    }

    fn sample_request() -> FileProposalRequest {
        FileProposalRequest {
            admitted_attempt_id: "attempt-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            workspace_root_id: "root-1".to_owned(),
            target_relative_path: "docs/readme.md".to_owned(),
            base_revision_digest: sample_digest("base"),
            plan_action_digest: sample_digest("plan"),
            content_resource_id: "resource-1".to_owned(),
            content_revision_id: "revision-1".to_owned(),
            capture: CandidateCapture {
                attempt_id: "attempt-1".to_owned(),
                bytes: b"safe content".to_vec(),
            },
        }
    }

    struct RecordingGrantStore {
        last: Mutex<Option<IssueAttemptFileWriteGrantCommit>>,
    }

    impl CapabilityGrantStore for RecordingGrantStore {
        fn issue_capability_grant(
            &self,
            _command: IssueCapabilityGrantCommit,
        ) -> Result<CommittedCapabilityGrant, StoreError> {
            Err(StoreError::Invalid("generic grant unused".to_owned()))
        }

        fn issue_attempt_file_write_grant(
            &self,
            command: IssueAttemptFileWriteGrantCommit,
        ) -> Result<CommittedCapabilityGrant, StoreError> {
            *self.last.lock().expect("lock") = Some(command.clone());
            Ok(CommittedCapabilityGrant {
                grant: CapabilityGrantRecord {
                    capability_grant_id: command.capability_grant_id.clone(),
                    scope: CapabilityGrantScope::AttemptExecution {
                        task_id: "task-1".to_owned(),
                        attempt_id: command.request.attempt_id.clone(),
                    },
                    capability_ref: serde_json::json!({
                        "capability_id": "workspace.file.replace"
                    }),
                    allowed_operations: vec!["workspace.file.replace".to_owned()],
                    resource_scope: serde_json::json!({}),
                    secret_refs: vec![],
                    granted_by: serde_json::json!({"kind":"SYSTEM"}),
                    expires_at: Some(command.expires_at.clone()),
                    status: CapabilityGrantStatus::Active,
                    created_at: command.event.recorded_at.clone(),
                    version: 1,
                },
                event: DomainEvent {
                    event_id: command.event.event_id.clone(),
                    workspace_id: command.workspace_id.clone(),
                    entity_type: command.event.entity_type.clone(),
                    entity_id: command.event.entity_id.clone(),
                    origin_runtime_id: command.event.origin_runtime_id.clone(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: command.event.hlc_timestamp.clone(),
                    correlation_id: command.event.correlation_id.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: command.event.event_type.clone(),
                    payload: serde_json::json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: command.event.recorded_at.clone(),
                    payload_digest: sample_digest("payload"),
                },
                replayed: false,
            })
        }

        fn revoke_capability_grant(
            &self,
            _command: CapabilityGrantRevocationCommit,
        ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
            Err(StoreError::Invalid("revoke unused".to_owned()))
        }
    }

    struct RecordingDispatchStore {
        last: Mutex<Option<AdmitCapabilityDispatchCommit>>,
    }

    impl CapabilityDispatchStore for RecordingDispatchStore {
        fn admit_capability_dispatch(
            &self,
            commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            *self.last.lock().expect("lock") = Some(commit);
            Ok(CommittedCapabilityDispatch {
                invocation_id: "inv-1".to_owned(),
                invocation_version: 2,
                effect_id: "effect-1".to_owned(),
                effect_version: 2,
                effect_state: "STARTED".to_owned(),
                dispatch_ordinal: 1,
                approval_use_id: "approval-use-1".to_owned(),
                approval_id: "approval-1".to_owned(),
                events: Vec::new(),
                replayed: false,
            })
        }

        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid(
                "effect-free create unused in file-write Attempt fixtures".to_owned(),
            ))
        }

        fn create_attempt_capability_invocation(
            &self,
            _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid(
                "attempt create unused in recording dispatch fixtures".to_owned(),
            ))
        }

        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            Err(StoreError::Invalid(
                "activation ensure unused in recording dispatch fixtures".to_owned(),
            ))
        }

        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid(
                "effect-free dispatch unused in file-write Attempt fixtures".to_owned(),
            ))
        }
    }

    #[test]
    fn task_attempt_service_proposes_closed_target_and_refuses_uncommitted_filesystem() {
        let request = sample_request();
        let target = propose_file_replacement_target(&request).expect("propose");
        assert_eq!(
            target.get("kind").and_then(Value::as_str),
            Some("FILE_REPLACEMENT")
        );
        assert_eq!(
            require_committed_dispatch_before_filesystem(None),
            Err(TaskAttemptError::DispatchNotCommitted)
        );
        let scope = build_file_write_scope_request(&request, "step-1").expect("scope");
        assert_eq!(scope.attempt_id, "attempt-1");
        assert_eq!(scope.step_id, "step-1");
        assert_eq!(scope.candidate_resource.resource_id, "resource-1");
        assert_eq!(scope.requested_max_bytes, b"safe content".len() as u64);
    }

    #[test]
    fn task_attempt_service_issues_file_write_grant_and_admits_dispatch_before_filesystem() {
        let request = sample_request();
        let grant_store = RecordingGrantStore {
            last: Mutex::new(None),
        };
        let committed_grant = issue_file_write_grant(
            &grant_store,
            &request,
            "step-1",
            &FileWriteGrantIssueIds {
                request_id: "request-grant-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                event_id: "event-grant-1".to_owned(),
                runtime_id: "runtime-1".to_owned(),
                expires_at: "2099-01-01T00:05:00Z".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
        )
        .expect("grant");
        assert_eq!(committed_grant.grant.capability_grant_id, "grant-1");
        let recorded = grant_store.last.lock().expect("lock").clone().expect("command");
        assert_eq!(recorded.request.attempt_id, "attempt-1");
        assert_eq!(recorded.request.step_id, "step-1");
        assert_eq!(
            recorded.request.candidate_resource.revision_id,
            "revision-1"
        );

        let dispatch_store = RecordingDispatchStore {
            last: Mutex::new(None),
        };
        // Minimal commit shell: the recording store accepts any AdmitCapabilityDispatchCommit.
        // Production wiring still builds the full Trust decision + events from owner stores.
        let receipt = admit_file_write_dispatch(
            &dispatch_store,
            AdmitCapabilityDispatchCommit {
                workspace_id: request.workspace_id.clone(),
                runtime_id: "runtime-1".to_owned(),
                runtime_incarnation_id: "inc-1".to_owned(),
                request_id: "request-dispatch-1".to_owned(),
                invocation_id: "inv-1".to_owned(),
                expected_invocation_version: 1,
                effect_id: "effect-1".to_owned(),
                expected_effect_version: 1,
                approval_id: "approval-1".to_owned(),
                approval_use_id: "approval-use-1".to_owned(),
                trust_decision: storage_core::TrustDispatchDecision {
                    decision: "ALLOW".to_owned(),
                    reason_code: "CORE_FILE_WRITE".to_owned(),
                    policy_id: "deterministic-local".to_owned(),
                    policy_revision: 1,
                    policy_content_digest: sample_digest("policy"),
                    request_digest: sample_digest("request"),
                    action_digest: request.plan_action_digest.clone(),
                    scope_digest: sample_digest("scope"),
                    invocation_id: "inv-1".to_owned(),
                    capability_grant_id: "grant-1".to_owned(),
                    activation_id: "activation-1".to_owned(),
                    effect_id: "effect-1".to_owned(),
                },
                events: storage_core::CapabilityDispatchEvents {
                    invocation: storage_core::CapabilityInvocationEventContext {
                        event_id: "event-inv-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_runtime_incarnation_id: "inc-1".to_owned(),
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    },
                    effect: storage_core::EffectEvidenceEventContext {
                        event_id: "event-effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_runtime_incarnation_id: "inc-1".to_owned(),
                        hlc_timestamp: "2026-11-29T00:00:00Z#1@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    },
                    approval_use: storage_core::EffectEvidenceEventContext {
                        event_id: "event-approval-use-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_runtime_incarnation_id: "inc-1".to_owned(),
                        hlc_timestamp: "2026-11-29T00:00:00Z#2@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    },
                },
            },
        )
        .expect("dispatch");
        assert_eq!(receipt.effect_state, "STARTED");
        require_committed_dispatch_before_filesystem(Some(&receipt)).expect("filesystem gate");
        assert!(dispatch_store.last.lock().expect("lock").is_some());
    }

    fn sample_admit_command(workspace_id: &str) -> AdmitStepAttempt {
        let digest = format!("sha256:{}", "a".repeat(64));
        AdmitStepAttempt {
            workspace_id: workspace_id.to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "request".to_owned(),
            task_id: "task".to_owned(),
            step_id: "step".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt".to_owned(),
            lease_id: "lease".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "agent".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment".to_owned(),
            agent_session_id: None,
            endpoint_id: None,
            dependency_plan_digest: digest.clone(),
            fencing_token_digest: digest,
            issuer_key_version: 1,
            lease_duration_ms: 1000,
            budget_admission_decision_ref: "budget-decision".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: storage_core::ExecutionEventContext {
                    event_id: "attempt-event".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
                lease: storage_core::ExecutionEventContext {
                    event_id: "lease-event".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
                step: storage_core::ExecutionEventContext {
                    event_id: "step-event".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
                task_status: None,
                budget: vec![],
            },
        }
    }

    #[test]
    fn task_attempt_service_admit_step_attempt_fails_closed_on_invalid_command() {
        struct RejectStore;
        impl StepAttemptStore for RejectStore {}
        let result = admit_step_attempt(RejectStore, sample_admit_command(""));
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
    }

    #[test]
    fn task_attempt_service_admit_requires_isolation_attestation_before_store() {
        struct PanicStore;
        impl StepAttemptStore for PanicStore {
            fn admit_step_attempt(
                &self,
                _command: AdmitStepAttempt,
            ) -> Result<CommittedStepAttempt, StoreError> {
                panic!("store must not be reached without isolation attestation");
            }
        }
        let request = IsolationAdmissionRequest {
            environment_id: "environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            normalized_policy_digest: format!("sha256:{}", "b".repeat(64)),
            pinned_input_set_digest: format!("sha256:{}", "c".repeat(64)),
            readable_root_set_digest: format!("sha256:{}", "d".repeat(64)),
            writable_root_set_digest: format!("sha256:{}", "e".repeat(64)),
            now_ms: 1_700_000_000_000,
        };
        let result = admit_step_attempt_with_isolation(
            PanicStore,
            None,
            &request,
            sample_admit_command("workspace"),
        );
        assert!(matches!(
            result,
            Err(TaskAttemptError::Isolation(
                IsolationAdmissionError::AttestationMissing
            ))
        ));
    }

    #[test]
    fn task_attempt_service_admit_from_isolation_store_fails_closed_when_missing() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        struct ReachStore(Arc<AtomicBool>);
        impl StepAttemptStore for ReachStore {
            fn admit_step_attempt(
                &self,
                _command: AdmitStepAttempt,
            ) -> Result<CommittedStepAttempt, StoreError> {
                self.0.store(true, Ordering::SeqCst);
                Err(StoreError::Invalid("store must not run".to_owned()))
            }
        }
        let temp = tempfile::tempdir().expect("temp");
        let isolation_store =
            RuntimeLocalIsolationStore::open(temp.path(), "runtime", "incarnation")
                .expect("open isolation store");
        let request = IsolationAdmissionRequest {
            environment_id: "environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            normalized_policy_digest: format!("sha256:{}", "b".repeat(64)),
            pinned_input_set_digest: format!("sha256:{}", "c".repeat(64)),
            readable_root_set_digest: format!("sha256:{}", "d".repeat(64)),
            writable_root_set_digest: format!("sha256:{}", "e".repeat(64)),
            now_ms: 1_700_000_000_000,
        };
        let reached = Arc::new(AtomicBool::new(false));
        let result = admit_step_attempt_from_isolation_store(
            ReachStore(Arc::clone(&reached)),
            &isolation_store,
            &request,
            sample_admit_command("workspace"),
        );
        assert!(matches!(
            result,
            Err(TaskAttemptError::Isolation(
                IsolationAdmissionError::AttestationMissing
            ))
        ));
        assert!(!reached.load(Ordering::SeqCst));
    }

    #[test]
    fn task_attempt_service_admit_from_isolation_store_loads_enforced_attestation() {
        use crate::environment_isolation::{
            IsolationIdentity, PreparedRootDigests, ProviderIsolationFacts, build_attestation,
        };
        use domain_environment::environment::EnforcementStatus;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct ReachStore(Arc<AtomicBool>);
        impl StepAttemptStore for ReachStore {
            fn admit_step_attempt(
                &self,
                _command: AdmitStepAttempt,
            ) -> Result<CommittedStepAttempt, StoreError> {
                self.0.store(true, Ordering::SeqCst);
                Err(StoreError::Invalid("isolation gate passed".to_owned()))
            }
        }

        let temp = tempfile::tempdir().expect("temp");
        let isolation_store =
            RuntimeLocalIsolationStore::open(temp.path(), "runtime", "incarnation")
                .expect("open isolation store");
        let policy = format!("sha256:{}", "b".repeat(64));
        let pinned = format!("sha256:{}", "c".repeat(64));
        let readable = format!("sha256:{}", "d".repeat(64));
        let writable = format!("sha256:{}", "e".repeat(64));
        let attestation = build_attestation(
            &IsolationIdentity {
                environment_id: "environment".to_owned(),
                workspace_id: "workspace".to_owned(),
                task_id: "task".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                normalized_policy_digest: policy.clone(),
            },
            &PreparedRootDigests {
                pinned_input_set_digest: pinned.clone(),
                readable_root_set_digest: readable.clone(),
                writable_root_set_digest: writable.clone(),
            },
            ProviderIsolationFacts {
                provider_kind: "local-bubblewrap".to_owned(),
                provider_version: "1".to_owned(),
                operating_system: "linux".to_owned(),
                operating_system_build: "6.8.0".to_owned(),
                filesystem_enforcement: EnforcementStatus::Enforced,
                process_tree_enforcement: EnforcementStatus::Enforced,
                network_enforcement: EnforcementStatus::Enforced,
                resource_limit_enforcement: EnforcementStatus::Enforced,
            },
            1_700_000_000_000,
            60_000,
        )
        .expect("attestation");
        isolation_store.store(&attestation).expect("persist");
        let request = IsolationAdmissionRequest {
            environment_id: "environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            normalized_policy_digest: policy,
            pinned_input_set_digest: pinned,
            readable_root_set_digest: readable,
            writable_root_set_digest: writable,
            now_ms: 1_700_000_030_000,
        };
        let reached = Arc::new(AtomicBool::new(false));
        let result = admit_step_attempt_from_isolation_store(
            ReachStore(Arc::clone(&reached)),
            &isolation_store,
            &request,
            sample_admit_command("workspace"),
        );
        assert!(
            matches!(result, Err(TaskAttemptError::Storage(detail)) if detail.contains("isolation gate passed"))
        );
        assert!(reached.load(Ordering::SeqCst));
    }

    #[test]
    fn task_attempt_service_session_bound_admit_allows_private_environment_id() {
        use crate::environment_isolation::{
            IsolationIdentity, PreparedRootDigests, ProviderIsolationFacts, build_attestation,
        };
        use domain_environment::environment::EnforcementStatus;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct ReachStore(Arc<AtomicBool>);
        impl StepAttemptStore for ReachStore {
            fn admit_step_attempt(
                &self,
                _command: AdmitStepAttempt,
            ) -> Result<CommittedStepAttempt, StoreError> {
                self.0.store(true, Ordering::SeqCst);
                Err(StoreError::Invalid("session-bound gate passed".to_owned()))
            }
        }

        let policy = format!("sha256:{}", "b".repeat(64));
        let pinned = format!("sha256:{}", "c".repeat(64));
        let readable = format!("sha256:{}", "d".repeat(64));
        let writable = format!("sha256:{}", "e".repeat(64));
        let attestation = build_attestation(
            &IsolationIdentity {
                environment_id: "task-shared-environment".to_owned(),
                workspace_id: "workspace".to_owned(),
                task_id: "task".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                normalized_policy_digest: policy.clone(),
            },
            &PreparedRootDigests {
                pinned_input_set_digest: pinned.clone(),
                readable_root_set_digest: readable.clone(),
                writable_root_set_digest: writable.clone(),
            },
            ProviderIsolationFacts {
                provider_kind: "local-bubblewrap".to_owned(),
                provider_version: "1".to_owned(),
                operating_system: "linux".to_owned(),
                operating_system_build: "6.8.0".to_owned(),
                filesystem_enforcement: EnforcementStatus::Enforced,
                process_tree_enforcement: EnforcementStatus::Enforced,
                network_enforcement: EnforcementStatus::Enforced,
                resource_limit_enforcement: EnforcementStatus::Enforced,
            },
            1_700_000_000_000,
            60_000,
        )
        .expect("attestation");
        let request = IsolationAdmissionRequest {
            environment_id: "task-shared-environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            normalized_policy_digest: policy,
            pinned_input_set_digest: pinned,
            readable_root_set_digest: readable,
            writable_root_set_digest: writable,
            now_ms: 1_700_000_030_000,
        };
        let mut command = sample_admit_command("workspace");
        command.environment_id = "attempt-private-environment".to_owned();
        command.agent_session_id = Some("session-1".to_owned());
        command.endpoint_id = Some("endpoint-1".to_owned());
        let reached = Arc::new(AtomicBool::new(false));
        let result = admit_step_attempt_with_isolation(
            ReachStore(Arc::clone(&reached)),
            Some(&attestation),
            &request,
            command,
        );
        assert!(
            matches!(result, Err(TaskAttemptError::Storage(detail)) if detail.contains("session-bound gate passed"))
        );
        assert!(reached.load(Ordering::SeqCst));

        let mut legacy = sample_admit_command("workspace");
        legacy.environment_id = "attempt-private-environment".to_owned();
        let legacy_result =
            admit_step_attempt_with_isolation(ReachStore(Arc::new(AtomicBool::new(false))), Some(&attestation), &request, legacy);
        assert!(matches!(
            legacy_result,
            Err(TaskAttemptError::Isolation(
                IsolationAdmissionError::EnvironmentMismatch
            ))
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn task_attempt_service_applies_replace_only_after_started_dispatch() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};
        use std::fs;

        let workspace = tempfile::tempdir().expect("workspace");
        fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let open_confined = |effect_id: &str| {
            let handle = open(
                workspace.path(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .expect("open root");
            let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
                .expect("verified root");
            WorkspaceConfinedPath::new(root, "answer.txt", effect_id).expect("confined")
        };
        let confined = open_confined("effect-1");
        let receipt = CommittedCapabilityDispatch {
            invocation_id: "inv-1".to_owned(),
            invocation_version: 2,
            effect_id: "effect-1".to_owned(),
            effect_version: 2,
            effect_state: "STARTED".to_owned(),
            dispatch_ordinal: 1,
            approval_use_id: "approval-use-1".to_owned(),
            approval_id: "approval-1".to_owned(),
            events: Vec::new(),
            replayed: false,
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
        assert_eq!(
            apply_approved_file_replacement(
                &receipt,
                &confined,
                "effect-OTHER",
                &base,
                &content,
            ),
            Err(TaskAttemptError::EffectIdMismatch)
        );
        let outcome =
            apply_approved_file_replacement(&receipt, &confined, "effect-1", &base, &content)
                .expect("replace");
        assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
        assert_eq!(
            fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"approved replacement"
        );
        let confined_again = open_confined("effect-1");
        assert_eq!(
            apply_approved_file_replacement(
                &CommittedCapabilityDispatch {
                    effect_state: "SUCCEEDED".to_owned(),
                    ..receipt
                },
                &confined_again,
                "effect-1",
                &base,
                &content,
            ),
            Err(TaskAttemptError::DispatchNotCommitted)
        );
    }

    fn sample_dispatch_ids() -> FileWriteDispatchCommitIds {
        FileWriteDispatchCommitIds {
            request_id: "request-dispatch-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            invocation_id: "inv-1".to_owned(),
            expected_invocation_version: 1,
            effect_id: "effect-1".to_owned(),
            expected_effect_version: 1,
            approval_id: "approval-1".to_owned(),
            approval_use_id: "approval-use-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            invocation_event_id: "event-inv-1".to_owned(),
            effect_event_id: "event-effect-1".to_owned(),
            approval_use_event_id: "event-approval-use-1".to_owned(),
        }
    }

    fn sample_trust_policy() -> FileWriteTrustPolicyBinding {
        FileWriteTrustPolicyBinding {
            decision: "REQUIRE_APPROVAL".to_owned(),
            reason_code: "ApprovalRequired".to_owned(),
            policy_id: "litecowork.standard".to_owned(),
            policy_revision: 1,
            policy_content_digest: sample_digest("policy"),
            request_digest: sample_digest("request"),
        }
    }

    fn sample_dispatch_commit(request: &FileProposalRequest) -> AdmitCapabilityDispatchCommit {
        let target = propose_file_replacement_target(request).expect("target");
        build_file_write_dispatch_commit(
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &sample_trust_policy(),
            &sample_dispatch_ids(),
        )
        .expect("dispatch commit")
    }

    fn sample_file_write_effect(request: &FileProposalRequest) -> EffectRecord {
        use domain_effects::{EffectState, ExecutionMethod};
        let target = propose_file_replacement_target(request).expect("target");
        EffectRecord {
            effect_id: "effect-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: request.admitted_attempt_id.clone(),
            capability_ref: Some(core_file_replace_capability_ref()),
            operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
            target,
            idempotency_key: Some("file-write-1".to_owned()),
            state: EffectState::Proposed,
            request_digest: sample_digest("request"),
            capability_invocation_id: "inv-1".to_owned(),
            execution_method: ExecutionMethod::DeterministicLocal,
            dispatch_ordinal: 0,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: "2026-11-29T00:00:00Z".to_owned(),
            updated_at: "2026-11-29T00:00:00Z".to_owned(),
            version: 1,
        }
    }

    fn sample_propose_commit(request: &FileProposalRequest) -> ProposeEffectCommit {
        build_file_write_propose_effect_commit(
            &request.workspace_id,
            sample_file_write_effect(request),
            &FileWriteProposeEffectIds {
                request_id: "request-propose-1".to_owned(),
                runtime_id: "runtime-1".to_owned(),
                runtime_incarnation_id: "inc-1".to_owned(),
                fence: EffectFenceBinding {
                    lease_id: "lease-1".to_owned(),
                    epoch: 1,
                    fencing_token_digest: sample_digest("fence"),
                },
                event_id: "event-propose-1".to_owned(),
                correlation_id: "corr-1".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
            },
        )
        .expect("propose commit")
    }

    fn sample_propose_ids() -> FileWriteProposeEffectIds {
        FileWriteProposeEffectIds {
            request_id: "request-propose-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            fence: EffectFenceBinding {
                lease_id: "lease-1".to_owned(),
                epoch: 1,
                fencing_token_digest: sample_digest("fence"),
            },
            event_id: "event-propose-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
        }
    }

    #[test]
    fn build_mediated_file_write_candidate_digests_binds_closed_target_and_scope() {
        let request = sample_request();
        let digests = build_mediated_file_write_candidate_digests(
            &request,
            "task-1",
            &sample_trust_policy(),
            &sample_propose_ids(),
            &sample_dispatch_ids(),
        )
        .expect("digests");
        assert_eq!(
            digests.effect_target.get("kind").and_then(Value::as_str),
            Some("FILE_REPLACEMENT")
        );
        assert_eq!(
            digests.effect_target.get("content_digest").and_then(Value::as_str),
            Some(
                crate::task_file_proposal::digest_candidate_bytes(b"safe content")
                    .expect("content digest")
                    .as_str()
            )
        );
        assert_eq!(digests.effect_id, "effect-1");
        assert_eq!(
            digests.scope_digest,
            file_write_attempt_scope_digest(
                &request.workspace_id,
                "task-1",
                &request.admitted_attempt_id
            )
            .expect("scope")
        );
        assert_eq!(digests.propose.effect.effect_id, "effect-1");
        assert_eq!(digests.admit.effect_id, "effect-1");
        assert_eq!(digests.admit.invocation_id, "inv-1");
        assert_eq!(digests.content.as_bytes(), b"safe content");
    }

    #[test]
    fn build_mediated_file_write_candidate_digests_refuses_empty_candidate() {
        let mut request = sample_request();
        request.capture.bytes.clear();
        let result = build_mediated_file_write_candidate_digests(
            &request,
            "task-1",
            &sample_trust_policy(),
            &sample_propose_ids(),
            &sample_dispatch_ids(),
        );
        assert!(
            matches!(result, Err(TaskAttemptError::Proposal(_))),
            "empty candidate must refuse before propose/admit; got {result:?}"
        );
    }

    #[test]
    fn require_quiescence_before_candidate_refuses_missing_observation() {
        assert_eq!(
            require_quiescence_before_candidate(
                None,
                "environment-1",
                "runtime-1",
                "inc-1",
                "sha256:exec",
                "sha256:scope",
                1_700_000_000_000,
            ),
            Err(TaskAttemptError::Quiescence(
                QuiescenceAdmissionError::ObservationMissing
            ))
        );
    }

    #[test]
    fn require_quiescence_before_candidate_accepts_quiescent_observation() {
        let observation = QuiescenceObservation {
            environment_id: "environment-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            execution_identity_digest: "sha256:exec".to_owned(),
            process_scope_digest: "sha256:scope".to_owned(),
            result: crate::environment_isolation::QuiescenceResult::Quiescent,
            observed_at_ms: 1_700_000_000_000,
        };
        require_quiescence_before_candidate(
            Some(&observation),
            "environment-1",
            "runtime-1",
            "inc-1",
            "sha256:exec",
            "sha256:scope",
            1_700_000_000_100,
        )
        .expect("quiescent");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn execute_approved_file_write_dispatch_refuses_filesystem_when_dispatch_fails() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};

        struct FailingDispatchStore;
        impl CapabilityDispatchStore for FailingDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                Err(StoreError::Invalid(
                    "dispatch admission refused for failure injection".to_owned(),
                ))
            }

            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }

            fn create_attempt_capability_invocation(
                &self,
                _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }

            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }

            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let result = execute_approved_file_write_dispatch(
            &FailingDispatchStore,
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        );
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn execute_approved_file_write_dispatch_replaces_only_after_started_receipt() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let store = RecordingDispatchStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
        let (receipt, outcome) = execute_approved_file_write_dispatch(
            &store,
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        )
        .expect("dispatch+replace");
        assert_eq!(receipt.effect_state, "STARTED");
        assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
        assert!(store.last.lock().expect("lock").is_some());
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"approved replacement"
        );
    }

    #[test]
    fn build_file_write_dispatch_commit_binds_trust_digests_to_closed_target() {
        let request = sample_request();
        let target = propose_file_replacement_target(&request).expect("target");
        let commit = build_file_write_dispatch_commit(
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &sample_trust_policy(),
            &sample_dispatch_ids(),
        )
        .expect("commit");
        let capability_ref = core_file_replace_capability_ref();
        let expected_action =
            file_write_trust_action_digest(&capability_ref, &target, "effect-1").expect("action");
        let expected_scope = file_write_attempt_scope_digest(
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
        )
        .expect("scope");
        assert_eq!(commit.trust_decision.decision, "REQUIRE_APPROVAL");
        assert_eq!(commit.trust_decision.action_digest, expected_action);
        assert_eq!(commit.trust_decision.scope_digest, expected_scope);
        assert_eq!(commit.trust_decision.effect_id, "effect-1");
        assert_eq!(commit.approval_id, "approval-1");
        assert_eq!(
            commit.trust_decision.capability_grant_id,
            "grant-1"
        );
        assert!(
            build_file_write_dispatch_commit(
                &request.workspace_id,
                "task-1",
                &request.admitted_attempt_id,
                &json!({"kind": "OTHER"}),
                &sample_trust_policy(),
                &sample_dispatch_ids(),
            )
            .is_err()
        );
    }

    #[test]
    fn build_file_write_propose_effect_commit_requires_file_replacement_target() {
        let request = sample_request();
        let propose = sample_propose_commit(&request);
        assert_eq!(propose.effect.effect_id, "effect-1");
        assert_eq!(
            propose.effect.target.get("kind").and_then(Value::as_str),
            Some("FILE_REPLACEMENT")
        );
        let mut bad = sample_file_write_effect(&request);
        bad.target = json!({"kind": "OTHER"});
        assert!(
            build_file_write_propose_effect_commit(
                &request.workspace_id,
                bad,
                &FileWriteProposeEffectIds {
                    request_id: "request-propose-1".to_owned(),
                    runtime_id: "runtime-1".to_owned(),
                    runtime_incarnation_id: "inc-1".to_owned(),
                    fence: EffectFenceBinding {
                        lease_id: "lease-1".to_owned(),
                        epoch: 1,
                        fencing_token_digest: sample_digest("fence"),
                    },
                    event_id: "event-propose-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                },
            )
            .is_err()
        );
    }

    fn sample_approved_file_write_approval(
        request: &FileProposalRequest,
    ) -> (ApprovalRecord, Value, String) {
        let target = propose_file_replacement_target(request).expect("target");
        let capability_ref = core_file_replace_capability_ref();
        let scope_digest = file_write_attempt_scope_digest(
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
        )
        .expect("scope");
        let target_ref =
            file_write_approval_target_ref(&capability_ref, &target, "effect-1").expect("target_ref");
        let action_digest = file_write_approval_action_digest(
            "task-1",
            &request.admitted_attempt_id,
            &target_ref,
            &scope_digest,
        )
        .expect("action");
        let approval = ApprovalRecord {
            approval_id: "approval-1".to_owned(),
            task_id: "task-1".to_owned(),
            requested_by_attempt: Some(request.admitted_attempt_id.clone()),
            kind: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
            action_summary: "Approve operation workspace.file.replace".to_owned(),
            target_ref,
            scope_digest: scope_digest.clone(),
            action_digest,
            risk: "SENSITIVE".to_owned(),
            required_assurance: "APPROVE_SENSITIVE".to_owned(),
            status: "APPROVED".to_owned(),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
            expires_at: Some("2099-01-01T00:00:00Z".to_owned()),
            resolved_by: None,
            resolved_at: Some("2026-11-29T00:01:00Z".to_owned()),
            version: 2,
        };
        (approval, target, scope_digest)
    }

    #[test]
    fn require_approved_file_write_approval_accepts_exact_binding() {
        let request = sample_request();
        let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        require_approved_file_write_approval(
            &approval,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
        )
        .expect("approved");
    }

    #[test]
    fn require_approved_file_write_approval_refuses_pending_expired_and_mismatched() {
        let request = sample_request();
        let (mut approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");

        approval.status = "PENDING".to_owned();
        assert_eq!(
            require_approved_file_write_approval(
                &approval,
                "task-1",
                &request.admitted_attempt_id,
                &target,
                &scope_digest,
                now,
            ),
            Err(TaskAttemptError::FileWriteApproval(
                FileWriteApprovalError::NotApproved
            ))
        );

        approval.status = "APPROVED".to_owned();
        approval.expires_at = Some("2026-11-29T00:01:00Z".to_owned());
        assert_eq!(
            require_approved_file_write_approval(
                &approval,
                "task-1",
                &request.admitted_attempt_id,
                &target,
                &scope_digest,
                now,
            ),
            Err(TaskAttemptError::FileWriteApproval(
                FileWriteApprovalError::Expired
            ))
        );

        approval.expires_at = Some("2099-01-01T00:00:00Z".to_owned());
        approval.action_digest = sample_digest("wrong-action");
        assert_eq!(
            require_approved_file_write_approval(
                &approval,
                "task-1",
                &request.admitted_attempt_id,
                &target,
                &scope_digest,
                now,
            ),
            Err(TaskAttemptError::FileWriteApproval(
                FileWriteApprovalError::BindingMismatch
            ))
        );
    }

    #[test]
    fn load_approved_file_write_approval_refuses_missing_row() {
        use storage_core::{
            ApprovalPage, ApprovalPageRequest, CommittedApproval, RequestApprovalCommit,
            ResolveApprovalCommit,
        };

        struct EmptyApprovalStore;
        impl ApprovalStore for EmptyApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                _approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                Ok(None)
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let request = sample_request();
        let (_approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        assert_eq!(
            load_approved_file_write_approval(
                &EmptyApprovalStore,
                "owner-1",
                &request.workspace_id,
                "approval-missing",
                "task-1",
                &request.admitted_attempt_id,
                &target,
                &scope_digest,
                now,
            ),
            Err(TaskAttemptError::FileWriteApproval(
                FileWriteApprovalError::Missing
            ))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn approved_then_propose_execute_refuses_filesystem_when_approval_missing() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct EmptyApprovalStore;
        impl ApprovalStore for EmptyApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                _approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                Ok(None)
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedEffectStore {
            called: Mutex<bool>,
        }
        impl EffectEvidenceStore for UntouchedEffectStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let (_approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let effect_store = UntouchedEffectStore {
            called: Mutex::new(false),
        };
        let dispatch_store = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let result = approved_then_propose_execute_file_write(
            &EmptyApprovalStore,
            &effect_store,
            &dispatch_store,
            "owner-1",
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        );
        assert_eq!(
            result.err(),
            Some(TaskAttemptError::FileWriteApproval(
                FileWriteApprovalError::Missing
            ))
        );
        assert!(!*effect_store.called.lock().expect("lock"));
        assert!(!*dispatch_store.called.lock().expect("lock"));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn approved_then_propose_execute_replaces_only_after_approved_binding() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct FixedApprovalStore(ApprovalRecord);
        impl ApprovalStore for FixedApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                if approval_id == self.0.approval_id {
                    Ok(Some(self.0.clone()))
                } else {
                    Ok(None)
                }
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct RecordingProposeStore {
            last: Mutex<Option<ProposeEffectCommit>>,
        }
        impl EffectEvidenceStore for RecordingProposeStore {
            fn propose_effect(
                &self,
                command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                let effect = command.effect.clone();
                *self.last.lock().expect("lock") = Some(command);
                Ok(CommittedEffect {
                    effect,
                    event: DomainEvent {
                        event_id: "event-propose-1".to_owned(),
                        workspace_id: "workspace-1".to_owned(),
                        entity_type: "effect".to_owned(),
                        entity_id: "effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "effect.proposed.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                        payload_digest: sample_digest("payload"),
                    },
                    replayed: false,
                })
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let effect_store = RecordingProposeStore {
            last: Mutex::new(None),
        };
        let dispatch_store = RecordingDispatchStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
        let (loaded, proposed, receipt, outcome) = approved_then_propose_execute_file_write(
            &FixedApprovalStore(approval.clone()),
            &effect_store,
            &dispatch_store,
            "owner-1",
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        )
        .expect("approved+propose+dispatch+replace");
        assert_eq!(loaded.approval_id, approval.approval_id);
        assert_eq!(proposed.effect.effect_id, "effect-1");
        assert_eq!(receipt.effect_state, "STARTED");
        assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
        assert!(effect_store.last.lock().expect("lock").is_some());
        assert!(dispatch_store.last.lock().expect("lock").is_some());
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"approved replacement"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_resume_refuses_while_approval_pending() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct PendingApprovalStore(ApprovalRecord);
        impl ApprovalStore for PendingApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                if approval_id == self.0.approval_id {
                    Ok(Some(self.0.clone()))
                } else {
                    Ok(None)
                }
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedEffectStore {
            called: Mutex<bool>,
        }
        impl EffectEvidenceStore for UntouchedEffectStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let (mut approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        approval.status = "PENDING".to_owned();
        approval.resolved_by = None;
        approval.resolved_at = None;
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let effect_store = UntouchedEffectStore {
            called: Mutex::new(false),
        };
        let dispatch_store = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let progress = poll_approved_file_write_handoff(
            &PendingApprovalStore(approval),
            &effect_store,
            &dispatch_store,
            "owner-1",
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        )
        .expect("pending wait");
        assert!(progress.is_none());
        assert!(!*effect_store.called.lock().expect("lock"));
        assert!(!*dispatch_store.called.lock().expect("lock"));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_resume_after_approved_runs_propose_admit_replace() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct FixedApprovalStore(ApprovalRecord);
        impl ApprovalStore for FixedApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                if approval_id == self.0.approval_id {
                    Ok(Some(self.0.clone()))
                } else {
                    Ok(None)
                }
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct RecordingProposeStore {
            last: Mutex<Option<ProposeEffectCommit>>,
        }
        impl EffectEvidenceStore for RecordingProposeStore {
            fn propose_effect(
                &self,
                command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                let effect = command.effect.clone();
                *self.last.lock().expect("lock") = Some(command);
                Ok(CommittedEffect {
                    effect,
                    event: DomainEvent {
                        event_id: "event-handoff-propose-1".to_owned(),
                        workspace_id: "workspace-1".to_owned(),
                        entity_type: "effect".to_owned(),
                        entity_id: "effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "effect.proposed.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                        payload_digest: sample_digest("payload"),
                    },
                    replayed: false,
                })
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let effect_store = RecordingProposeStore {
            last: Mutex::new(None),
        };
        let dispatch_store = RecordingDispatchStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"handoff replacement".to_vec()).expect("blob");
        let progress = poll_approved_file_write_handoff(
            &FixedApprovalStore(approval.clone()),
            &effect_store,
            &dispatch_store,
            "owner-1",
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        )
        .expect("resume")
        .expect("completed");
        assert_eq!(progress.0.approval_id, approval.approval_id);
        assert_eq!(progress.2.effect_state, "STARTED");
        assert_eq!(progress.3.bytes_written, b"handoff replacement".len() as u32);
        assert!(effect_store.last.lock().expect("lock").is_some());
        assert!(dispatch_store.last.lock().expect("lock").is_some());
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"handoff replacement"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_resume_refuses_mismatched_or_expired_approval() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct FixedApprovalStore(ApprovalRecord);
        impl ApprovalStore for FixedApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                if approval_id == self.0.approval_id {
                    Ok(Some(self.0.clone()))
                } else {
                    Ok(None)
                }
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedEffectStore {
            called: Mutex<bool>,
        }
        impl EffectEvidenceStore for UntouchedEffectStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let (mut approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        approval.action_digest = "sha256:deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
            .to_owned();
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let effect_store = UntouchedEffectStore {
            called: Mutex::new(false),
        };
        let dispatch_store = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let result = poll_approved_file_write_handoff(
            &FixedApprovalStore(approval),
            &effect_store,
            &dispatch_store,
            "owner-1",
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        );
        assert_eq!(
            result.err(),
            Some(TaskAttemptError::FileWriteApproval(
                FileWriteApprovalError::BindingMismatch
            ))
        );
        assert!(!*effect_store.called.lock().expect("lock"));
        assert!(!*dispatch_store.called.lock().expect("lock"));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_resume_leaves_bytes_unchanged_when_dispatch_refused() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct FixedApprovalStore(ApprovalRecord);
        impl ApprovalStore for FixedApprovalStore {
            fn request_approval(
                &self,
                _command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                if approval_id == self.0.approval_id {
                    Ok(Some(self.0.clone()))
                } else {
                    Ok(None)
                }
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct RecordingProposeStore {
            last: Mutex<Option<ProposeEffectCommit>>,
        }
        impl EffectEvidenceStore for RecordingProposeStore {
            fn propose_effect(
                &self,
                command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                let effect = command.effect.clone();
                *self.last.lock().expect("lock") = Some(command);
                Ok(CommittedEffect {
                    effect,
                    event: DomainEvent {
                        event_id: "event-handoff-propose-refuse".to_owned(),
                        workspace_id: "workspace-1".to_owned(),
                        entity_type: "effect".to_owned(),
                        entity_id: "effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "effect.proposed.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                        payload_digest: sample_digest("payload"),
                    },
                    replayed: false,
                })
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct FailingDispatchStore;
        impl CapabilityDispatchStore for FailingDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                Err(StoreError::Invalid(
                    "dispatch admission refused for failure injection".to_owned(),
                ))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let effect_store = RecordingProposeStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let result = poll_approved_file_write_handoff(
            &FixedApprovalStore(approval),
            &effect_store,
            &FailingDispatchStore,
            "owner-1",
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        );
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
        assert!(effect_store.last.lock().expect("lock").is_some());
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    fn sample_live_file_write_session() -> AgentSessionRecord {
        AgentSessionRecord {
            agent_session_id: "session-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            scope_kind: "ATTEMPT_EXECUTION".to_owned(),
            conversation_id: None,
            conversation_turn_id: None,
            task_id: Some("task-1".to_owned()),
            task_spec_revision: Some(1),
            attempt_id: Some("attempt-1".to_owned()),
            agent_binding_id: "binding-1".to_owned(),
            endpoint_id: "endpoint-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            configuration_digest: None,
            harness_descriptor_digest: None,
            status: "ACTIVE".to_owned(),
            started_at: "2026-11-29T00:00:00Z".to_owned(),
            last_event_at: None,
            closed_at: None,
            version: 2,
        }
    }

    fn sample_live_file_write_attempt() -> AttemptRecord {
        AttemptRecord {
            attempt_id: "attempt-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            parent_attempt_id: None,
            agent_binding_id: "binding-1".to_owned(),
            delegation_profile_id: None,
            delegation_profile_revision: None,
            agent_session_id: Some("session-1".to_owned()),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            environment_id: "environment-1".to_owned(),
            capability_grant_ids: vec!["grant-1".to_owned()],
            execution_lease_id: Some("lease-1".to_owned()),
            failover_class: "NONE".to_owned(),
            checkpoint_ref: None,
            status: AttemptState::Running,
            failure: None,
            started_at: Some("2026-11-29T00:00:00Z".to_owned()),
            settled_at: None,
            created_at: "2026-11-29T00:00:00Z".to_owned(),
            version: 2,
        }
    }

    fn sample_live_file_write_lease() -> ExecutionLeaseRecord {
        ExecutionLeaseRecord {
            lease_id: "lease-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            epoch: 3,
            issuer_key_version: 1,
            fencing_token_digest: sample_digest("fence"),
            state: ExecutionLeaseState::Active,
            checkpoint_ref: None,
            acquired_at: "2026-11-29T00:00:00Z".to_owned(),
            renew_by: "2026-11-29T01:00:00Z".to_owned(),
            expires_at: "2026-11-29T02:00:00Z".to_owned(),
            version: 1,
        }
    }

    fn sample_live_file_write_grant() -> CapabilityGrantRecord {
        CapabilityGrantRecord {
            capability_grant_id: "grant-1".to_owned(),
            scope: CapabilityGrantScope::AttemptExecution {
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
            },
            capability_ref: core_file_replace_capability_ref(),
            allowed_operations: vec![CORE_FILE_REPLACE_CAPABILITY_ID.to_owned()],
            resource_scope: json!({
                "workspace_root_id": "root-1",
                "relative_path": "answer.txt",
            }),
            secret_refs: Vec::new(),
            granted_by: json!({"principal_id": "owner-1", "kind": "USER"}),
            expires_at: Some("2099-01-01T00:00:00Z".to_owned()),
            status: CapabilityGrantStatus::Active,
            created_at: "2026-11-29T00:00:00Z".to_owned(),
            version: 1,
        }
    }

    #[test]
    fn attempt_file_write_evaluation_pins_from_live_records_accepts_matched_pins() {
        let pins = attempt_file_write_evaluation_pins_from_live_records(
            "owner-1",
            "agent-1",
            &sample_live_file_write_session(),
            &sample_live_file_write_attempt(),
            &sample_live_file_write_lease(),
            &sample_live_file_write_grant(),
            "invocation-1",
            "activation-1",
            &sample_digest("workspace policy"),
            &sample_digest("capability manifest"),
            &sample_digest("activation manifest"),
            &sample_digest("input"),
            &sample_digest("task spec revision"),
        )
        .expect("matched pins");
        assert_eq!(pins.attempt_id, "attempt-1");
        assert_eq!(pins.lease_epoch, 3);
        assert_eq!(pins.session_active, true);
        assert_eq!(pins.grant_active, true);
        assert_eq!(pins.activation_active, true);
        crate::trust::stored_evaluation_context_for_attempt_file_write(&pins)
            .expect("context from live pins");
    }

    #[test]
    fn attempt_file_write_evaluation_pins_from_live_records_refuses_inactive_or_mismatched() {
        let mut session = sample_live_file_write_session();
        session.status = "STARTING".to_owned();
        assert!(attempt_file_write_evaluation_pins_from_live_records(
            "owner-1",
            "agent-1",
            &session,
            &sample_live_file_write_attempt(),
            &sample_live_file_write_lease(),
            &sample_live_file_write_grant(),
            "invocation-1",
            "activation-1",
            &sample_digest("workspace policy"),
            &sample_digest("capability manifest"),
            &sample_digest("activation manifest"),
            &sample_digest("input"),
            &sample_digest("task spec revision"),
        )
        .is_err());

        let mut lease = sample_live_file_write_lease();
        lease.state = ExecutionLeaseState::Expired;
        assert!(attempt_file_write_evaluation_pins_from_live_records(
            "owner-1",
            "agent-1",
            &sample_live_file_write_session(),
            &sample_live_file_write_attempt(),
            &lease,
            &sample_live_file_write_grant(),
            "invocation-1",
            "activation-1",
            &sample_digest("workspace policy"),
            &sample_digest("capability manifest"),
            &sample_digest("activation manifest"),
            &sample_digest("input"),
            &sample_digest("task spec revision"),
        )
        .is_err());

        let mut grant = sample_live_file_write_grant();
        grant.allowed_operations.clear();
        assert!(attempt_file_write_evaluation_pins_from_live_records(
            "owner-1",
            "agent-1",
            &sample_live_file_write_session(),
            &sample_live_file_write_attempt(),
            &sample_live_file_write_lease(),
            &grant,
            "invocation-1",
            "activation-1",
            &sample_digest("workspace policy"),
            &sample_digest("capability manifest"),
            &sample_digest("activation manifest"),
            &sample_digest("input"),
            &sample_digest("task spec revision"),
        )
        .is_err());
    }

    fn sample_live_pin_load() -> AttemptFileWriteLivePinLoad {
        AttemptFileWriteLivePinLoad {
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            invocation_id: "invocation-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            workspace_owner_principal_id: "owner-1".to_owned(),
            agent_principal_id: "agent-1".to_owned(),
            workspace_policy_digest: sample_digest("workspace policy"),
            capability_manifest_digest: sample_digest("capability manifest"),
            activation_manifest_digest: sample_digest("activation manifest"),
            input_digest: sample_digest("input"),
            task_spec_revision_digest: sample_digest("task spec revision"),
        }
    }

    #[test]
    fn load_attempt_file_write_evaluation_pins_from_store_ports() {
        use std::collections::HashMap;

        struct MemorySessionStore {
            rows: HashMap<(String, String), AgentSessionRecord>,
        }
        impl AgentSessionStore for MemorySessionStore {
            fn start_conversation_agent_session(
                &self,
                _start: ConversationAgentSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn mark_starting_conversation_agent_session_lost(
                &self,
                _transition: MarkStartingConversationAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_conversation_agent_sessions(
                &self,
                _workspace_id: &str,
                _after_agent_session_id: Option<&str>,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_conversation_agent_session(
                &self,
                _activation: storage_core::ActivateConversationAgentSession,
            ) -> Result<CommittedConversationActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn start_task_planning_session(
                &self,
                _start: TaskPlanningSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_agent_session(
                &self,
                workspace_id: &str,
                agent_session_id: &str,
            ) -> Result<Option<AgentSessionRecord>, StoreError> {
                Ok(self
                    .rows
                    .get(&(workspace_id.to_owned(), agent_session_id.to_owned()))
                    .cloned())
            }
            fn mark_starting_task_planning_session_lost(
                &self,
                _transition: MarkStartingAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn settle_task_planning_session(
                &self,
                _transition: storage_core::SettleTaskPlanningSession,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_task_planning_session(
                &self,
                _activation: storage_core::ActivateTaskPlanningSession,
            ) -> Result<CommittedPlanningActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_attempt_execution_session(
                &self,
                _activation: ActivateAttemptExecutionSession,
            ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_task_planning_sessions(
                &self,
                _workspace_id: &str,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct MemoryAttemptStore {
            attempts: HashMap<(String, String, String), AttemptRecord>,
            leases: HashMap<(String, String, String), ExecutionLeaseRecord>,
        }
        impl StepAttemptStore for MemoryAttemptStore {
            fn get_step_attempt(
                &self,
                workspace_id: &str,
                task_id: &str,
                attempt_id: &str,
            ) -> Result<Option<AttemptRecord>, StoreError> {
                Ok(self
                    .attempts
                    .get(&(
                        workspace_id.to_owned(),
                        task_id.to_owned(),
                        attempt_id.to_owned(),
                    ))
                    .cloned())
            }
            fn get_execution_lease(
                &self,
                workspace_id: &str,
                task_id: &str,
                lease_id: &str,
            ) -> Result<Option<ExecutionLeaseRecord>, StoreError> {
                Ok(self
                    .leases
                    .get(&(
                        workspace_id.to_owned(),
                        task_id.to_owned(),
                        lease_id.to_owned(),
                    ))
                    .cloned())
            }
        }

        struct MemoryGrantStore {
            rows: HashMap<(String, String), CapabilityGrantRecord>,
        }
        impl CapabilityGrantStore for MemoryGrantStore {
            fn issue_capability_grant(
                &self,
                _command: IssueCapabilityGrantCommit,
            ) -> Result<CommittedCapabilityGrant, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn issue_attempt_file_write_grant(
                &self,
                _command: IssueAttemptFileWriteGrantCommit,
            ) -> Result<CommittedCapabilityGrant, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn revoke_capability_grant(
                &self,
                _command: CapabilityGrantRevocationCommit,
            ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_capability_grant(
                &self,
                workspace_id: &str,
                capability_grant_id: &str,
            ) -> Result<Option<CapabilityGrantRecord>, StoreError> {
                Ok(self
                    .rows
                    .get(&(workspace_id.to_owned(), capability_grant_id.to_owned()))
                    .cloned())
            }
        }

        let session = sample_live_file_write_session();
        let attempt = sample_live_file_write_attempt();
        let lease = sample_live_file_write_lease();
        let grant = sample_live_file_write_grant();
        let sessions = MemorySessionStore {
            rows: HashMap::from([(
                (session.workspace_id.clone(), session.agent_session_id.clone()),
                session,
            )]),
        };
        let attempts = MemoryAttemptStore {
            attempts: HashMap::from([(
                (
                    "workspace-1".to_owned(),
                    attempt.task_id.clone(),
                    attempt.attempt_id.clone(),
                ),
                attempt,
            )]),
            leases: HashMap::from([(
                (
                    "workspace-1".to_owned(),
                    lease.task_id.clone(),
                    lease.lease_id.clone(),
                ),
                lease,
            )]),
        };
        let grants = MemoryGrantStore {
            rows: HashMap::from([(
                ("workspace-1".to_owned(), grant.capability_grant_id.clone()),
                grant,
            )]),
        };

        let pins = load_attempt_file_write_evaluation_pins(
            &sessions,
            &attempts,
            &grants,
            &sample_live_pin_load(),
        )
        .expect("store ports fill pins");
        assert_eq!(pins.attempt_id, "attempt-1");
        assert_eq!(pins.capability_grant_id, "grant-1");
        assert_eq!(pins.lease_epoch, 3);
        crate::trust::stored_evaluation_context_for_attempt_file_write(&pins)
            .expect("context from loaded pins");

        let mut missing = sample_live_pin_load();
        missing.agent_session_id = "session-missing".to_owned();
        assert!(
            load_attempt_file_write_evaluation_pins(&sessions, &attempts, &grants, &missing)
                .is_err()
        );

        let effect_target = json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "relative_path": "answer.txt",
            "base_revision_digest": sample_digest("base"),
            "content_resource_id": "resource-1",
            "content_revision_id": "revision-1",
        });
        let (evaluation, request) = bind_attempt_file_write_authorization_from_stores(
            &sessions,
            &attempts,
            &grants,
            &sample_live_pin_load(),
            &effect_target,
            "effect-1",
        )
        .expect("store ports bind authorization");
        assert_eq!(request.operation.0.as_str(), CORE_FILE_REPLACE_CAPABILITY_ID);
        assert_eq!(
            evaluation.scope,
            crate::trust::AuthorizationScope::AttemptExecution {
                task_id: "task-1".into(),
                attempt_id: "attempt-1".into(),
            }
        );
        assert_eq!(evaluation.capability_grant_id.0.as_str(), "grant-1");
        assert_eq!(
            evaluation.effect_id.as_ref().map(|id| id.0.as_str()),
            Some("effect-1")
        );
        assert!(
            bind_attempt_file_write_authorization_from_stores(
                &sessions,
                &attempts,
                &grants,
                &missing,
                &effect_target,
                "effect-1",
            )
            .is_err()
        );
    }

    #[test]
    fn attempt_file_write_live_pin_load_with_invocation_binds_ids() {
        use storage_core::{CapabilityInvocationRecord, InvocationStatus};

        let load = attempt_file_write_live_pin_load_with_invocation(
            AttemptFileWriteLivePinLoad {
                activation_id: String::new(),
                invocation_id: String::new(),
                ..sample_live_pin_load()
            },
            &CommittedCapabilityActivation {
                activation_id: "activation-live".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                status: "ACTIVE".to_owned(),
                mode: "CORE_DETERMINISTIC_LOCAL".to_owned(),
                replayed: false,
            },
            &CommittedCapabilityInvocation {
                invocation: CapabilityInvocationRecord {
                    invocation_id: "invocation-live".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                    conversation_id: None,
                    task_id: Some("task-1".to_owned()),
                    attempt_id: Some("attempt-1".to_owned()),
                    agent_session_id: "session-1".to_owned(),
                    capability_grant_id: "grant-1".to_owned(),
                    activation_id: "activation-live".to_owned(),
                    capability_ref: core_file_replace_capability_ref(),
                    operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                    request_digest: sample_digest("request"),
                    execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                    action_batch_id: None,
                    action_batch_ordinal: None,
                    action_batch_operation_count: None,
                    action_batch_digest: None,
                    idempotency_key: None,
                    status: InvocationStatus::Created,
                    provider_task_status: None,
                    provider_task_created_at: None,
                    provider_task_expires_at: None,
                    provider_task_ttl_ms: None,
                    provider_poll_after_ms: None,
                    provider_updated_at: None,
                    partial_result_refs: json!({}),
                    result_refs: json!({}),
                    effect_id: None,
                    failure: None,
                    created_at: "2026-11-29T00:00:00Z".to_owned(),
                    updated_at: "2026-11-29T00:00:00Z".to_owned(),
                    completed_at: None,
                    version: 1,
                },
                event: DomainEvent {
                    event_id: "ev-inv".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    entity_type: "CapabilityInvocation".to_owned(),
                    entity_id: "invocation-live".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "corr".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "capability.invocation.created.v1".to_owned(),
                    payload: json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("inv-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    payload_digest: sample_digest("inv-payload"),
                },
                replayed: false,
            },
        )
        .expect("bind");
        assert_eq!(load.activation_id, "activation-live");
        assert_eq!(load.invocation_id, "invocation-live");
        assert_eq!(load.capability_grant_id, "grant-1");

        let mismatched = attempt_file_write_live_pin_load_with_invocation(
            sample_live_pin_load(),
            &CommittedCapabilityActivation {
                activation_id: "activation-live".to_owned(),
                workspace_id: "workspace-other".to_owned(),
                scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                status: "ACTIVE".to_owned(),
                mode: "CORE_DETERMINISTIC_LOCAL".to_owned(),
                replayed: false,
            },
            &CommittedCapabilityInvocation {
                invocation: CapabilityInvocationRecord {
                    invocation_id: "invocation-live".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                    conversation_id: None,
                    task_id: Some("task-1".to_owned()),
                    attempt_id: Some("attempt-1".to_owned()),
                    agent_session_id: "session-1".to_owned(),
                    capability_grant_id: "grant-1".to_owned(),
                    activation_id: "activation-live".to_owned(),
                    capability_ref: core_file_replace_capability_ref(),
                    operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                    request_digest: sample_digest("request"),
                    execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                    action_batch_id: None,
                    action_batch_ordinal: None,
                    action_batch_operation_count: None,
                    action_batch_digest: None,
                    idempotency_key: None,
                    status: InvocationStatus::Created,
                    provider_task_status: None,
                    provider_task_created_at: None,
                    provider_task_expires_at: None,
                    provider_task_ttl_ms: None,
                    provider_poll_after_ms: None,
                    provider_updated_at: None,
                    partial_result_refs: json!({}),
                    result_refs: json!({}),
                    effect_id: None,
                    failure: None,
                    created_at: "2026-11-29T00:00:00Z".to_owned(),
                    updated_at: "2026-11-29T00:00:00Z".to_owned(),
                    completed_at: None,
                    version: 1,
                },
                event: DomainEvent {
                    event_id: "ev-inv".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    entity_type: "CapabilityInvocation".to_owned(),
                    entity_id: "invocation-live".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "corr".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "capability.invocation.created.v1".to_owned(),
                    payload: json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("inv-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    payload_digest: sample_digest("inv-payload"),
                },
                replayed: false,
            },
        );
        assert!(mismatched.is_err());
    }

    #[test]
    fn park_pending_file_write_handoff_stores_only_while_pending() {
        let park = RuntimeLocalFileWriteHandoffPark::new();
        let proposal = sample_request();
        let propose = sample_propose_commit(&proposal);
        let admit = sample_dispatch_commit(&proposal);
        let (mut pending, target, scope_digest) = sample_approved_file_write_approval(&proposal);
        pending.status = "PENDING".to_owned();
        pending.resolved_at = None;
        pending.version = 1;
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"candidate".to_vec()).expect("blob");

        park_pending_file_write_handoff(
            &park,
            "owner-1",
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
            &target,
            &scope_digest,
            &propose,
            &admit,
            &base,
            &content,
            &pending,
            &None,
        )
        .expect("park pending");
        let parked = park
            .get(&pending.approval_id)
            .expect("get")
            .expect("parked row");
        assert_eq!(parked.approval_id, "approval-1");
        assert_eq!(parked.admit.approval_id, "approval-1");
        assert_eq!(parked.new_content_bytes, b"candidate");

        pending.status = "APPROVED".to_owned();
        assert!(
            park_pending_file_write_handoff(
                &park,
                "owner-1",
                &proposal.workspace_id,
                "task-1",
                &proposal.admitted_attempt_id,
                &target,
                &scope_digest,
                &propose,
                &admit,
                &base,
                &content,
                &pending,
                &None,
            )
            .is_err()
        );
    }

    #[test]
    fn handoff_park_persists_across_restart_and_clears_on_take() {
        let dir = tempfile::tempdir().expect("tempdir");
        let proposal = sample_request();
        let propose = sample_propose_commit(&proposal);
        let admit = sample_dispatch_commit(&proposal);
        let (mut pending, target, scope_digest) = sample_approved_file_write_approval(&proposal);
        pending.status = "PENDING".to_owned();
        pending.resolved_at = None;
        pending.version = 1;
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"persisted candidate bytes".to_vec()).expect("blob");

        {
            let park_before =
                RuntimeLocalFileWriteHandoffPark::open_in_dir(dir.path().to_path_buf())
                    .expect("open park before restart");
            park_pending_file_write_handoff(
                &park_before,
                "owner-1",
                &proposal.workspace_id,
                "task-1",
                &proposal.admitted_attempt_id,
                &target,
                &scope_digest,
                &propose,
                &admit,
                &base,
                &content,
                &pending,
                &None,
            )
            .expect("park pending on disk");
        }

        // Simulate process restart by opening a fresh instance on the same directory.
        let park_after = RuntimeLocalFileWriteHandoffPark::open_in_dir(dir.path().to_path_buf())
            .expect("open park after restart");
        let ids = park_after.pending_approval_ids().expect("pending ids");
        assert_eq!(ids, vec![pending.approval_id.clone()]);

        let restored = park_after
            .get(&pending.approval_id)
            .expect("get after restart")
            .expect("restored handoff");
        assert_eq!(restored.owner_principal_id, "owner-1");
        assert_eq!(restored.workspace_id, proposal.workspace_id);
        assert_eq!(restored.task_id, "task-1");
        assert_eq!(restored.attempt_id, proposal.admitted_attempt_id);
        assert_eq!(restored.approval_id, pending.approval_id);
        assert_eq!(restored.effect_target, target);
        assert_eq!(restored.scope_digest, scope_digest);
        assert_eq!(restored.propose.request_id, propose.request_id);
        assert_eq!(restored.admit.approval_id, pending.approval_id);
        assert_eq!(restored.base, base);
        assert_eq!(restored.new_content_bytes, b"persisted candidate bytes");

        // Taking the handoff removes it both in memory and on disk.
        let taken = park_after
            .take(&pending.approval_id)
            .expect("take after restart")
            .expect("taken handoff");
        assert_eq!(taken.approval_id, pending.approval_id);
        assert!(
            park_after
                .get(&pending.approval_id)
                .expect("get after take")
                .is_none()
        );
        drop(park_after);

        let park_final = RuntimeLocalFileWriteHandoffPark::open_in_dir(dir.path().to_path_buf())
            .expect("reopen park after take");
        assert!(park_final.pending_approval_ids().expect("ids").is_empty());
        assert!(
            park_final
                .get(&pending.approval_id)
                .expect("get after final reopen")
                .is_none()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn request_then_poll_returns_none_while_approval_pending() {
        use crate::trust::{
            ApprovalRequestEnvelope, AuthorizationScope, PolicyEngine, PrincipalId, PrincipalKind,
            StoredEvaluationContext, bind_core_file_replace_authorization,
        };
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use std::collections::HashMap;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct MemoryApprovalStore {
            rows: Mutex<HashMap<String, ApprovalRecord>>,
        }
        impl ApprovalStore for MemoryApprovalStore {
            fn request_approval(
                &self,
                command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                let approval = command.approval.clone();
                self.rows
                    .lock()
                    .expect("lock")
                    .insert(approval.approval_id.clone(), approval.clone());
                Ok(CommittedApproval {
                    approval,
                    event: DomainEvent {
                        event_id: command.event.event_id,
                        workspace_id: command.event.workspace_id,
                        entity_type: command.event.entity_type,
                        entity_id: command.event.entity_id,
                        origin_runtime_id: command.event.origin_runtime_id,
                        origin_sequence: 1,
                        entity_revision: command.event.entity_revision,
                        hlc_timestamp: command.event.hlc_timestamp,
                        correlation_id: command.event.correlation_id,
                        causation_id: command.event.causation_id,
                        schema_version: command.event.schema_version,
                        event_type: command.event.event_type,
                        payload: command.event.payload,
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("approval-state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: command.event.recorded_at,
                        payload_digest: sample_digest("approval-payload"),
                    },
                    replayed: false,
                })
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                Ok(self.rows.lock().expect("lock").get(approval_id).cloned())
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedEffectStore {
            called: Mutex<bool>,
        }
        impl EffectEvidenceStore for UntouchedEffectStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");

        let mut proposal = sample_request();
        proposal.target_relative_path = "answer.txt".to_owned();
        let target = propose_file_replacement_target(&proposal).expect("target");
        let mut evaluation = StoredEvaluationContext::test_valid();
        evaluation.scope = AuthorizationScope::AttemptExecution {
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
        };
        evaluation.grant_scope = evaluation.scope.clone();
        evaluation.task_spec_revision = Some(1);
        evaluation.task_spec_revision_digest = Some(format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"task spec revision"))
        ));
        evaluation.lease_epoch = Some(1);
        evaluation.principal.kind = PrincipalKind::Agent;
        evaluation.principal.principal_id = PrincipalId::from("agent-1");
        evaluation.workspace_owner.kind = PrincipalKind::User;
        let auth_request = bind_core_file_replace_authorization(&mut evaluation, &target, "effect-1");
        let scope_digest = file_write_attempt_scope_digest(
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
        )
        .expect("scope");
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let approval_store = MemoryApprovalStore {
            rows: Mutex::new(HashMap::new()),
        };
        let effect_store = UntouchedEffectStore {
            called: Mutex::new(false),
        };
        let dispatch_store = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let (pending, progress) = request_then_poll_approved_file_write_handoff(
            &approval_store,
            &effect_store,
            &dispatch_store,
            &PolicyEngine::core_v1(),
            &auth_request,
            &evaluation,
            ApprovalRequestEnvelope {
                approval_id: "approval-1".to_owned(),
                request_id: "approval-request-1".to_owned(),
                event_id: "approval-event-1".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: Some("corr-1".to_owned()),
                requested_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            "principal-1",
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&proposal),
            sample_dispatch_commit(&proposal),
            &confined,
            &base,
            &content,
        )
        .expect("request+poll");
        assert_eq!(pending.status, "PENDING");
        assert!(progress.is_none());
        assert!(!*effect_store.called.lock().expect("lock"));
        assert!(!*dispatch_store.called.lock().expect("lock"));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn request_then_poll_from_live_stores_leaves_pending_without_filesystem() {
        use crate::trust::{ApprovalRequestEnvelope, PolicyEngine};
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use std::collections::HashMap;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct MemorySessionStore {
            rows: HashMap<(String, String), AgentSessionRecord>,
        }
        impl AgentSessionStore for MemorySessionStore {
            fn start_conversation_agent_session(
                &self,
                _start: ConversationAgentSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn mark_starting_conversation_agent_session_lost(
                &self,
                _transition: MarkStartingConversationAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_conversation_agent_sessions(
                &self,
                _workspace_id: &str,
                _after_agent_session_id: Option<&str>,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_conversation_agent_session(
                &self,
                _activation: storage_core::ActivateConversationAgentSession,
            ) -> Result<CommittedConversationActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn start_task_planning_session(
                &self,
                _start: TaskPlanningSessionStart,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_agent_session(
                &self,
                workspace_id: &str,
                agent_session_id: &str,
            ) -> Result<Option<AgentSessionRecord>, StoreError> {
                Ok(self
                    .rows
                    .get(&(workspace_id.to_owned(), agent_session_id.to_owned()))
                    .cloned())
            }
            fn mark_starting_task_planning_session_lost(
                &self,
                _transition: MarkStartingAgentSessionLost,
            ) -> Result<CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn settle_task_planning_session(
                &self,
                _transition: storage_core::SettleTaskPlanningSession,
            ) -> Result<storage_core::CommittedAgentSession, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_task_planning_session(
                &self,
                _activation: storage_core::ActivateTaskPlanningSession,
            ) -> Result<CommittedPlanningActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn activate_attempt_execution_session(
                &self,
                _activation: ActivateAttemptExecutionSession,
            ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn list_starting_task_planning_sessions(
                &self,
                _workspace_id: &str,
                _limit: usize,
            ) -> Result<Vec<AgentSessionRecord>, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct MemoryAttemptStore {
            attempts: HashMap<(String, String, String), AttemptRecord>,
            leases: HashMap<(String, String, String), ExecutionLeaseRecord>,
        }
        impl StepAttemptStore for MemoryAttemptStore {
            fn get_step_attempt(
                &self,
                workspace_id: &str,
                task_id: &str,
                attempt_id: &str,
            ) -> Result<Option<AttemptRecord>, StoreError> {
                Ok(self
                    .attempts
                    .get(&(
                        workspace_id.to_owned(),
                        task_id.to_owned(),
                        attempt_id.to_owned(),
                    ))
                    .cloned())
            }
            fn get_execution_lease(
                &self,
                workspace_id: &str,
                task_id: &str,
                lease_id: &str,
            ) -> Result<Option<ExecutionLeaseRecord>, StoreError> {
                Ok(self
                    .leases
                    .get(&(
                        workspace_id.to_owned(),
                        task_id.to_owned(),
                        lease_id.to_owned(),
                    ))
                    .cloned())
            }
        }

        struct MemoryGrantStore {
            rows: HashMap<(String, String), CapabilityGrantRecord>,
        }
        impl CapabilityGrantStore for MemoryGrantStore {
            fn issue_capability_grant(
                &self,
                _command: IssueCapabilityGrantCommit,
            ) -> Result<CommittedCapabilityGrant, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn issue_attempt_file_write_grant(
                &self,
                _command: IssueAttemptFileWriteGrantCommit,
            ) -> Result<CommittedCapabilityGrant, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn revoke_capability_grant(
                &self,
                _command: CapabilityGrantRevocationCommit,
            ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_capability_grant(
                &self,
                workspace_id: &str,
                capability_grant_id: &str,
            ) -> Result<Option<CapabilityGrantRecord>, StoreError> {
                Ok(self
                    .rows
                    .get(&(workspace_id.to_owned(), capability_grant_id.to_owned()))
                    .cloned())
            }
        }

        struct MemoryApprovalStore {
            rows: Mutex<HashMap<String, ApprovalRecord>>,
        }
        impl ApprovalStore for MemoryApprovalStore {
            fn request_approval(
                &self,
                command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                let approval = command.approval.clone();
                self.rows
                    .lock()
                    .expect("lock")
                    .insert(approval.approval_id.clone(), approval.clone());
                Ok(CommittedApproval {
                    approval,
                    event: DomainEvent {
                        event_id: command.event.event_id,
                        workspace_id: command.event.workspace_id,
                        entity_type: command.event.entity_type,
                        entity_id: command.event.entity_id,
                        origin_runtime_id: command.event.origin_runtime_id,
                        origin_sequence: 1,
                        entity_revision: command.event.entity_revision,
                        hlc_timestamp: command.event.hlc_timestamp,
                        correlation_id: command.event.correlation_id,
                        causation_id: command.event.causation_id,
                        schema_version: command.event.schema_version,
                        event_type: command.event.event_type,
                        payload: command.event.payload,
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("approval-state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: command.event.recorded_at,
                        payload_digest: sample_digest("approval-payload"),
                    },
                    replayed: false,
                })
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                Ok(self.rows.lock().expect("lock").get(approval_id).cloned())
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct UntouchedEffectStore {
            called: Mutex<bool>,
        }
        impl EffectEvidenceStore for UntouchedEffectStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not run".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let session = sample_live_file_write_session();
        let attempt = sample_live_file_write_attempt();
        let lease = sample_live_file_write_lease();
        let grant = sample_live_file_write_grant();
        let sessions = MemorySessionStore {
            rows: HashMap::from([(
                (session.workspace_id.clone(), session.agent_session_id.clone()),
                session,
            )]),
        };
        let attempts = MemoryAttemptStore {
            attempts: HashMap::from([(
                (
                    "workspace-1".to_owned(),
                    attempt.task_id.clone(),
                    attempt.attempt_id.clone(),
                ),
                attempt,
            )]),
            leases: HashMap::from([(
                (
                    "workspace-1".to_owned(),
                    lease.task_id.clone(),
                    lease.lease_id.clone(),
                ),
                lease,
            )]),
        };
        let grants = MemoryGrantStore {
            rows: HashMap::from([(
                ("workspace-1".to_owned(), grant.capability_grant_id.clone()),
                grant,
            )]),
        };

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");

        let mut proposal = sample_request();
        proposal.workspace_id = "workspace-1".to_owned();
        proposal.target_relative_path = "answer.txt".to_owned();
        let target = propose_file_replacement_target(&proposal).expect("target");
        let scope_digest = file_write_attempt_scope_digest(
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
        )
        .expect("scope");
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let approval_store = MemoryApprovalStore {
            rows: Mutex::new(HashMap::new()),
        };
        let effect_store = UntouchedEffectStore {
            called: Mutex::new(false),
        };
        let dispatch_store = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let (pending, progress) = request_then_poll_approved_file_write_from_live_stores(
            &sessions,
            &attempts,
            &grants,
            &approval_store,
            &effect_store,
            &dispatch_store,
            &PolicyEngine::core_v1(),
            &sample_live_pin_load(),
            &target,
            "effect-1",
            ApprovalRequestEnvelope {
                approval_id: "approval-1".to_owned(),
                request_id: "approval-request-1".to_owned(),
                event_id: "approval-event-1".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: Some("corr-1".to_owned()),
                requested_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            "owner-1",
            &scope_digest,
            now,
            sample_propose_commit(&proposal),
            sample_dispatch_commit(&proposal),
            &confined,
            &base,
            &content,
        )
        .expect("live stores request+poll");
        assert_eq!(pending.status, "PENDING");
        assert!(progress.is_none());
        assert!(!*effect_store.called.lock().expect("lock"));
        assert!(!*dispatch_store.called.lock().expect("lock"));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );

        let park = RuntimeLocalFileWriteHandoffPark::new();
        park_pending_file_write_handoff(
            &park,
            "owner-1",
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
            &target,
            &scope_digest,
            &sample_propose_commit(&proposal),
            &sample_dispatch_commit(&proposal),
            &base,
            &content,
            &pending,
            &progress,
        )
        .expect("park pending live handoff");
        assert!(park.get(&pending.approval_id).expect("get").is_some());

        let park2 = RuntimeLocalFileWriteHandoffPark::new();
        let (pending2, progress2) = request_poll_and_park_approved_file_write_from_live_stores(
            &park2,
            &sessions,
            &attempts,
            &grants,
            &MemoryApprovalStore {
                rows: Mutex::new(HashMap::new()),
            },
            &effect_store,
            &dispatch_store,
            &PolicyEngine::core_v1(),
            &sample_live_pin_load(),
            &target,
            "effect-1",
            ApprovalRequestEnvelope {
                approval_id: "approval-2".to_owned(),
                request_id: "approval-request-2".to_owned(),
                event_id: "approval-event-2".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-2".to_owned(),
                causation_id: Some("corr-2".to_owned()),
                requested_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            "owner-1",
            &scope_digest,
            now,
            sample_propose_commit(&proposal),
            sample_dispatch_commit(&proposal),
            &confined,
            &base,
            &content,
        )
        .expect("request+poll+park");
        assert_eq!(pending2.status, "PENDING");
        assert!(progress2.is_none());
        assert_eq!(pending2.approval_id, "approval-2");
        assert!(park2.get("approval-2").expect("get").is_some());
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn request_then_poll_completes_after_store_approves() {
        use crate::trust::{
            ApprovalRequestEnvelope, AuthorizationScope, PolicyEngine, PrincipalId, PrincipalKind,
            StoredEvaluationContext, bind_core_file_replace_authorization,
        };
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use std::collections::HashMap;
        use storage_core::{
            AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
            CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
            TransitionEffectCommit,
        };

        struct MemoryApprovalStore {
            rows: Mutex<HashMap<String, ApprovalRecord>>,
        }
        impl MemoryApprovalStore {
            fn approve(&self, approval_id: &str) {
                let mut rows = self.rows.lock().expect("lock");
                let row = rows.get_mut(approval_id).expect("row");
                row.status = "APPROVED".to_owned();
                row.resolved_at = Some("2026-11-29T00:01:00Z".to_owned());
                row.version = 2;
            }
        }
        impl ApprovalStore for MemoryApprovalStore {
            fn request_approval(
                &self,
                command: RequestApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                let approval = command.approval.clone();
                self.rows
                    .lock()
                    .expect("lock")
                    .insert(approval.approval_id.clone(), approval.clone());
                Ok(CommittedApproval {
                    approval,
                    event: DomainEvent {
                        event_id: command.event.event_id,
                        workspace_id: command.event.workspace_id,
                        entity_type: command.event.entity_type,
                        entity_id: command.event.entity_id,
                        origin_runtime_id: command.event.origin_runtime_id,
                        origin_sequence: 1,
                        entity_revision: command.event.entity_revision,
                        hlc_timestamp: command.event.hlc_timestamp,
                        correlation_id: command.event.correlation_id,
                        causation_id: command.event.causation_id,
                        schema_version: command.event.schema_version,
                        event_type: command.event.event_type,
                        payload: command.event.payload,
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("approval-state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: command.event.recorded_at,
                        payload_digest: sample_digest("approval-payload"),
                    },
                    replayed: false,
                })
            }
            fn get_approval(
                &self,
                _owner_principal_id: &str,
                _workspace_id: &str,
                approval_id: &str,
            ) -> Result<Option<ApprovalRecord>, StoreError> {
                Ok(self.rows.lock().expect("lock").get(approval_id).cloned())
            }
            fn list_approvals_page(
                &self,
                _owner_principal_id: &str,
                _request: ApprovalPageRequest,
            ) -> Result<ApprovalPage, StoreError> {
                Ok(ApprovalPage {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            fn resolve_approval(
                &self,
                _command: ResolveApprovalCommit,
            ) -> Result<CommittedApproval, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        struct RecordingProposeStore {
            last: Mutex<Option<ProposeEffectCommit>>,
        }
        impl EffectEvidenceStore for RecordingProposeStore {
            fn propose_effect(
                &self,
                command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                let effect = command.effect.clone();
                *self.last.lock().expect("lock") = Some(command);
                Ok(CommittedEffect {
                    effect,
                    event: DomainEvent {
                        event_id: "event-waiter-propose".to_owned(),
                        workspace_id: "workspace-1".to_owned(),
                        entity_type: "effect".to_owned(),
                        entity_id: "effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "effect.proposed.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                        payload_digest: sample_digest("payload"),
                    },
                    replayed: false,
                })
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");

        let mut proposal = sample_request();
        proposal.target_relative_path = "answer.txt".to_owned();
        let target = propose_file_replacement_target(&proposal).expect("target");
        let mut evaluation = StoredEvaluationContext::test_valid();
        evaluation.scope = AuthorizationScope::AttemptExecution {
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
        };
        evaluation.grant_scope = evaluation.scope.clone();
        evaluation.task_spec_revision = Some(1);
        evaluation.task_spec_revision_digest = Some(format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"task spec revision"))
        ));
        evaluation.lease_epoch = Some(1);
        evaluation.principal.kind = PrincipalKind::Agent;
        evaluation.principal.principal_id = PrincipalId::from("agent-1");
        evaluation.workspace_owner.kind = PrincipalKind::User;
        let auth_request = bind_core_file_replace_authorization(&mut evaluation, &target, "effect-1");
        let scope_digest = file_write_attempt_scope_digest(
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
        )
        .expect("scope");
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        let approval_store = MemoryApprovalStore {
            rows: Mutex::new(HashMap::new()),
        };
        let effect_store = RecordingProposeStore {
            last: Mutex::new(None),
        };
        let dispatch_store = RecordingDispatchStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"waiter replacement".to_vec()).expect("blob");
        let envelope = ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: Some("corr-1".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        };
        let (pending, first) = request_then_poll_approved_file_write_handoff(
            &approval_store,
            &effect_store,
            &dispatch_store,
            &PolicyEngine::core_v1(),
            &auth_request,
            &evaluation,
            envelope,
            "principal-1",
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&proposal),
            sample_dispatch_commit(&proposal),
            &confined,
            &base,
            &content,
        )
        .expect("request+poll pending");
        assert_eq!(pending.status, "PENDING");
        assert!(first.is_none());

        approval_store.approve("approval-1");
        let completed = poll_approved_file_write_handoff(
            &approval_store,
            &effect_store,
            &dispatch_store,
            "principal-1",
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
            sample_propose_commit(&proposal),
            sample_dispatch_commit(&proposal),
            &confined,
            &base,
            &content,
        )
        .expect("poll after approve")
        .expect("completed");
        assert_eq!(completed.0.status, "APPROVED");
        assert_eq!(completed.2.effect_state, "STARTED");
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"waiter replacement"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn propose_then_execute_refuses_filesystem_when_propose_fails() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, CommittedEvidence, TransitionEffectCommit,
        };

        struct FailingProposeStore;
        impl EffectEvidenceStore for FailingProposeStore {
            fn propose_effect(
                &self,
                _command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid(
                    "propose refused for failure injection".to_owned(),
                ))
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct UntouchedDispatchStore {
            called: Mutex<bool>,
        }
        impl CapabilityDispatchStore for UntouchedDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                *self.called.lock().expect("lock") = true;
                Err(StoreError::Invalid("must not be called".to_owned()))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let dispatch = UntouchedDispatchStore {
            called: Mutex::new(false),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let result = propose_then_execute_approved_file_write(
            &FailingProposeStore,
            &dispatch,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        );
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
        assert!(!*dispatch.called.lock().expect("lock"));
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn propose_then_execute_refuses_filesystem_when_dispatch_fails() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, CommittedEvidence, TransitionEffectCommit,
        };

        struct RecordingProposeStore {
            last: Mutex<Option<ProposeEffectCommit>>,
        }
        impl EffectEvidenceStore for RecordingProposeStore {
            fn propose_effect(
                &self,
                command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                let effect = command.effect.clone();
                *self.last.lock().expect("lock") = Some(command);
                Ok(CommittedEffect {
                    effect,
                    event: DomainEvent {
                        event_id: "event-propose-1".to_owned(),
                        workspace_id: "workspace-1".to_owned(),
                        entity_type: "effect".to_owned(),
                        entity_id: "effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "effect.proposed.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                        payload_digest: sample_digest("payload"),
                    },
                    replayed: false,
                })
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        struct FailingDispatchStore;
        impl CapabilityDispatchStore for FailingDispatchStore {
            fn admit_capability_dispatch(
                &self,
                _commit: AdmitCapabilityDispatchCommit,
            ) -> Result<CommittedCapabilityDispatch, StoreError> {
                Err(StoreError::Invalid(
                    "dispatch admission refused for failure injection".to_owned(),
                ))
            }
            fn create_effect_free_capability_invocation(
                &self,
                _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn create_attempt_capability_invocation(
                &self,
                _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn ensure_core_builtin_attempt_activation(
                &self,
                _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
            ) -> Result<CommittedCapabilityActivation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn admit_effect_free_invocation_dispatch(
                &self,
                _commit: AdmitEffectFreeInvocationDispatchCommit,
            ) -> Result<CommittedCapabilityInvocation, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let effect_store = RecordingProposeStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
        let result = propose_then_execute_approved_file_write(
            &effect_store,
            &FailingDispatchStore,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        );
        assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
        assert!(effect_store.last.lock().expect("lock").is_some());
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"before"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn propose_then_execute_replaces_only_after_started_receipt() {
        use local_environment_staging::WorkspaceRootHandle;
        use rustix::fs::{Mode, OFlags, open};
        use domain_effects::EvidenceRecord;
        use storage_core::{
            AppendEvidenceCommit, CommittedEvidence, TransitionEffectCommit,
        };

        struct RecordingProposeStore {
            last: Mutex<Option<ProposeEffectCommit>>,
        }
        impl EffectEvidenceStore for RecordingProposeStore {
            fn propose_effect(
                &self,
                command: ProposeEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                let effect = command.effect.clone();
                *self.last.lock().expect("lock") = Some(command);
                Ok(CommittedEffect {
                    effect,
                    event: DomainEvent {
                        event_id: "event-propose-1".to_owned(),
                        workspace_id: "workspace-1".to_owned(),
                        entity_type: "effect".to_owned(),
                        entity_id: "effect-1".to_owned(),
                        origin_runtime_id: "runtime-1".to_owned(),
                        origin_sequence: 1,
                        entity_revision: 1,
                        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                        correlation_id: "corr-1".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "effect.proposed.v1".to_owned(),
                        payload: json!({}),
                        aggregate_state_ref: AggregateStateRef {
                            blob: BlobRef {
                                digest: sample_digest("state"),
                                size_bytes: 1,
                                media_type: "application/json".to_owned(),
                            },
                            entity_revision: 1,
                            record_schema_version: 1,
                        },
                        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                        payload_digest: sample_digest("payload"),
                    },
                    replayed: false,
                })
            }
            fn transition_effect(
                &self,
                _command: TransitionEffectCommit,
            ) -> Result<CommittedEffect, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn append_evidence(
                &self,
                _command: AppendEvidenceCommit,
            ) -> Result<CommittedEvidence, StoreError> {
                Err(StoreError::Invalid("unused".to_owned()))
            }
            fn get_effect(
                &self,
                _workspace_id: &str,
                _effect_id: &str,
            ) -> Result<Option<EffectRecord>, StoreError> {
                Ok(None)
            }
            fn list_effects(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EffectRecord>, StoreError> {
                Ok(Vec::new())
            }
            fn list_evidence(
                &self,
                _workspace_id: &str,
                _task_id: &str,
                _limit: usize,
            ) -> Result<Vec<EvidenceRecord>, StoreError> {
                Ok(Vec::new())
            }
        }

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let request = sample_request();
        let effect_store = RecordingProposeStore {
            last: Mutex::new(None),
        };
        let dispatch_store = RecordingDispatchStore {
            last: Mutex::new(None),
        };
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
        let (proposed, receipt, outcome) = propose_then_execute_approved_file_write(
            &effect_store,
            &dispatch_store,
            sample_propose_commit(&request),
            sample_dispatch_commit(&request),
            &confined,
            &base,
            &content,
        )
        .expect("propose+dispatch+replace");
        assert_eq!(proposed.effect.effect_id, "effect-1");
        assert_eq!(receipt.effect_state, "STARTED");
        assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
        assert!(effect_store.last.lock().expect("lock").is_some());
        let admitted = dispatch_store.last.lock().expect("lock").clone().expect("admit");
        assert_eq!(admitted.trust_decision.decision, "REQUIRE_APPROVAL");
        assert_eq!(
            std::fs::read(workspace.path().join("answer.txt")).expect("read"),
            b"approved replacement"
        );
    }

    #[test]
    fn ensure_task_shared_environment_ready_refuses_invalid_identity() {
        use std::{sync::Arc, time::Duration};
        use storage_core::BlobPurpose;
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
        };
        use zeroize::Zeroizing;

        struct Keys;
        impl WorkspaceBlobKeyProvider for Keys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: Zeroizing::new([3_u8; 32]),
                })
            }
            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                if version != 1 {
                    return Err(StoreError::Blob("unknown".into()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), Keys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: Duration::from_secs(1),
            },
        )
        .expect("store");
        let error = ensure_task_shared_environment_ready(
            &store,
            TaskEnvironmentPrepRequest {
                workspace_id: "".into(),
                task_id: "task-1".into(),
                runtime_id: "runtime-1".into(),
                runtime_incarnation_id: "inc-1".into(),
                principal_id: "owner".into(),
                environment_id: "environment-1".into(),
                request_id: "req-1".into(),
                recorded_at: "2026-10-09T12:00:00.000000000Z".into(),
                provider_observed_at: "2026-10-09T08:00:00.000000000Z".into(),
                provider_locator_ref: "locator".into(),
            },
        )
        .expect_err("empty workspace must refuse");
        assert!(matches!(error, TaskAttemptError::EnvironmentPrep(_)));
    }

    #[test]
    fn begin_held_scope_preparation_refuses_invalid_environment_before_journal() {
        use crate::environment_isolation::RuntimeLocalPreparationJournal;
        use std::{sync::Arc, time::Duration};
        use storage_core::BlobPurpose;
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
        };
        use zeroize::Zeroizing;

        struct Keys;
        impl WorkspaceBlobKeyProvider for Keys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: Zeroizing::new([5_u8; 32]),
                })
            }
            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                if version != 1 {
                    return Err(StoreError::Blob("unknown".into()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), Keys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: Duration::from_secs(1),
            },
        )
        .expect("store");
        let journal =
            RuntimeLocalPreparationJournal::open(directory.path(), "runtime-1").expect("journal");
        let error = begin_held_scope_preparation(
            &store,
            &journal,
            HeldScopePreparationRequest {
                environment: TaskEnvironmentPrepRequest {
                    workspace_id: "".into(),
                    task_id: "task-1".into(),
                    runtime_id: "runtime-1".into(),
                    runtime_incarnation_id: "inc-1".into(),
                    principal_id: "owner".into(),
                    environment_id: "environment-1".into(),
                    request_id: "req-1".into(),
                    recorded_at: "2026-10-09T12:00:00.000000000Z".into(),
                    provider_observed_at: "2026-10-09T08:00:00.000000000Z".into(),
                    provider_locator_ref: "locator".into(),
                },
                attempt_id: "attempt-1".into(),
                step_id: "step-1".into(),
                provider_scope_id: "0123456789abcdef0123456789abcdef".into(),
                admission_idempotency_key: "admit-1".into(),
                request_digest: format!("sha256:{}", "1".repeat(64)),
                normalized_policy_digest: format!("sha256:{}", "2".repeat(64)),
                pinned_input_set_digest: format!("sha256:{}", "3".repeat(64)),
                readable_root_set_digest: format!("sha256:{}", "4".repeat(64)),
                writable_root_set_digest: format!("sha256:{}", "5".repeat(64)),
            },
        )
        .expect_err("invalid Environment must refuse before journal");
        assert!(matches!(error, TaskAttemptError::EnvironmentPrep(_)));
        assert!(
            journal
                .load("attempt-1")
                .expect("load")
                .is_none(),
            "failed prep must not write a journal row"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prepare_attempt_isolation_attestation_is_visible_to_admit_lookup() {
        use crate::environment_isolation::{HeldScopeObservation, RuntimeLocalIsolationStore};
        use domain_workspace::{CreateWorkspace, WorkspaceService};
        use linux_process_scope::{ProcessScopeIdentity, ScopeError};
        use rusqlite::Connection;
        use std::sync::Mutex;
        use std::{sync::Arc, time::Duration};
        use storage_core::BlobPurpose;
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
        };
        use zeroize::Zeroizing;

        struct Keys;
        impl WorkspaceBlobKeyProvider for Keys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: Zeroizing::new([7_u8; 32]),
                })
            }
            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                if version != 1 {
                    return Err(StoreError::Blob("unknown".into()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        struct FakeHeldScope {
            unit_name: String,
            identity: Mutex<ProcessScopeIdentity>,
        }
        impl HeldScopeIdentitySource for FakeHeldScope {
            fn unit_name(&self) -> &str {
                &self.unit_name
            }
            fn capture_process_scope_identity(&self) -> Result<ProcessScopeIdentity, ScopeError> {
                Ok(self.identity.lock().expect("lock").clone())
            }
            fn recheck_process_scope_identity(
                &self,
                expected: &ProcessScopeIdentity,
            ) -> Result<(), ScopeError> {
                if &*self.identity.lock().expect("lock") == expected {
                    Ok(())
                } else {
                    Err(ScopeError::Unsupported("identity changed".into()))
                }
            }
        }

        const AT: &str = "2026-10-09T12:00:00.000000000Z";
        const PROVIDER_OBSERVED_AT: &str = "2026-10-09T08:00:00.000000000Z";
        let directory = tempfile::tempdir().expect("fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), Keys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("store");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-prep".into(),
                name: "Prep".into(),
                owner_principal_id: "owner-local".into(),
                event: domain_workspace::EventContext {
                    event_id: "event-prep".into(),
                    origin_runtime_id: "runtime-prep".into(),
                    hlc_timestamp: AT.into(),
                    correlation_id: "corr-prep".into(),
                    causation_id: None,
                    recorded_at: AT.into(),
                },
            })
            .expect("workspace");
        let connection = Connection::open(directory.path().join("state.sqlite3")).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk");
        connection
            .execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime-prep','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','inc-prep','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('inc-prep','runtime-prep','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-prep','runtime-prep','workspace-prep','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-prep','workspace-prep','profile-prep','runtime-prep','{{}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-prep','workspace-prep',1,1,'READY','binding-prep','[]','NORMAL','{{\"principal_id\":\"owner-local\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-prep','workspace-prep',1,'[]','Prep','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner-local\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');"
            ))
            .expect("seed");
        drop(connection);

        let journal =
            RuntimeLocalPreparationJournal::open(directory.path(), "runtime-prep").expect("journal");
        let isolation_store =
            RuntimeLocalIsolationStore::open(directory.path(), "runtime-prep", "inc-prep")
                .expect("isolation");
        let provider_scope_id = "0123456789abcdef0123456789abcdef";
        let scope = FakeHeldScope {
            unit_name: format!("litecowork-attempt-{provider_scope_id}.scope"),
            identity: Mutex::new(ProcessScopeIdentity {
                leader_pid: 4242,
                leader_start_time_ticks: 9001,
                process_scope_digest: format!("sha256:{}", "c".repeat(64)),
            }),
        };
        let digest = |label: &str| format!("sha256:{}", label.repeat(64));
        let prepared = prepare_attempt_isolation_attestation(
            &store,
            &journal,
            &isolation_store,
            &scope,
            AttemptIsolationAttestationRequest {
                preparation: HeldScopePreparationRequest {
                    environment: TaskEnvironmentPrepRequest {
                        workspace_id: "workspace-prep".into(),
                        task_id: "task-prep".into(),
                        runtime_id: "runtime-prep".into(),
                        runtime_incarnation_id: "inc-prep".into(),
                        principal_id: "owner-local".into(),
                        environment_id: "environment-prep-iso".into(),
                        request_id: "req-iso-1".into(),
                        recorded_at: AT.into(),
                        provider_observed_at: PROVIDER_OBSERVED_AT.into(),
                        provider_locator_ref: "runtime-local:prep-iso".into(),
                    },
                    attempt_id: "attempt-iso-1".into(),
                    step_id: "step-1".into(),
                    provider_scope_id: provider_scope_id.into(),
                    admission_idempotency_key: "admit-iso-1".into(),
                    request_digest: digest("1"),
                    normalized_policy_digest: digest("2"),
                    pinned_input_set_digest: digest("3"),
                    readable_root_set_digest: digest("4"),
                    writable_root_set_digest: digest("5"),
                },
                observation: HeldScopeObservation {
                    operating_system: "linux".into(),
                    operating_system_build: "6.8.0-test".into(),
                    filesystem_roots_enforced: true,
                    process_tree_identity_rechecked: false,
                    network_namespace_denied: true,
                    resource_limits_matched: true,
                },
                observed_at_ms: 1_000,
                ttl_ms: 60_000,
            },
        )
        .expect("prep→held→attestation");
        assert_eq!(
            prepared
                .preparation
                .environment
                .environment
                .identity()
                .environment_id
                .as_str(),
            "environment-prep-iso"
        );
        assert!(prepared.attestation.process_tree_enforcement.is_enforced());
        let looked_up = isolation_store
            .find_current_for_task("workspace-prep", "task-prep", 1_000)
            .expect("lookup")
            .expect("attestation present");
        assert_eq!(looked_up, prepared.attestation);
    }
}
