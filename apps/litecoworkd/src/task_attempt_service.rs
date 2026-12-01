//! Task Attempt admission / mediated file-write orchestration spine (005-T08).
//!
//! Ordering (outside then inside SQLite) is fixed by Feature 005 revision 1.1:
//! attest Environment → admit Attempt/lease/session → capture candidate after
//! quiescence → create ResourceRevision → Trust grant → Approval →
//! `admit_capability_dispatch` → only then `replace_approved_file`.
//! This module currently exposes durable Task-owned Environment create→READY prep,
//! prep→held→attestation orchestration, session-bound Attempt admission gating,
//! the closed proposal builder, Trust grant issue, and refuse-closed filesystem
//! gating before a committed dispatch receipt.


use crate::environment_isolation::{
    HeldScopeObservation, IsolationAdmissionError, IsolationAdmissionRequest, IsolationAttestation,
    IsolationIdentity, IsolationStoreError, PreparationJournalEntry, PreparationJournalIntent,
    PreparedRootDigests, RuntimeLocalIsolationStore, RuntimeLocalPreparationJournal,
    evaluate_isolation_admission,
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
    FileProposalError, FileProposalRequest, build_file_replacement_target,
};
use domain_task::StepAttemptCoordinator;
use local_environment_staging::{
    BoundedBlob, ContentDigest, FileWriteError, ReplaceOutcome, WorkspaceConfinedPath,
    replace_approved_file,
};
use serde_json::Value;
use storage_core::{
    AdmitCapabilityDispatchCommit, AdmitEffectFreeInvocationDispatchCommit, AdmitStepAttempt,
    CapabilityDispatchStore, CapabilityGrantStore, CommittedCapabilityDispatch,
    CommittedCapabilityGrant, CommittedCapabilityInvocation, CommittedStepAttempt, EventDraft,
    FileWriteScopeRequest, IssueAttemptFileWriteGrantCommit, PinnedResourceRef, StepAttemptStore,
    StoreError,
};
use storage_sqlite::{SqliteEnvironmentStore, SqliteWorkspaceStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TaskAttemptError {
    Proposal(FileProposalError),
    DispatchNotCommitted,
    EffectIdMismatch,
    Isolation(IsolationAdmissionError),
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

#[cfg(test)]
mod task_attempt_service_tests {
    use super::*;
    use crate::task_file_proposal::{CandidateCapture, FileProposalRequest};
    use sha2::{Digest, Sha256};
    use std::sync::Mutex;
    use storage_core::{
        AggregateStateRef, BlobRef, CapabilityGrantRecord, CapabilityGrantRevocationCommit,
        CapabilityGrantScope, CapabilityGrantStatus, CommittedCapabilityGrantRevocation,
        DomainEvent, IssueCapabilityGrantCommit,
    };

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
