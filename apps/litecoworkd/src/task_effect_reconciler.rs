//! Effect reconciliation decisions for Feature 005-T09 (file-write path).
//!
//! Digest observations must come from a fresh confined reader owned by the
//! reconciler, never from the writer process or a provider "ok" claim. This
//! module decides durable Effect transitions and issues store transitions; it
//! does not open filesystem handles. OBSERVED requires independently produced
//! OBSERVED/VERIFIED Evidence (Runtime `append_evidence` admits only REPORTED).

use domain_effects::{
    EvidenceRecord, EffectRecord, EffectState, VerificationFailureCode, VerificationRunStatus,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use storage_core::{
    CommittedVerificationRun, EffectEvidenceEventContext, EffectEvidenceStore,
    EffectTransitionMetadata, SettleVerificationRunCommit, StoreError, TransitionEffectCommit,
    VerificationRunActor, VerificationRunEventContext, VerificationRunStore,
};

/// Positive digest observation from an independent confined read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileWriteDigestObservation {
    /// Target content matches the exact approved candidate digest.
    MatchApproved,
    /// Target content still matches the pre-write base digest (write did not apply).
    MatchBase,
    /// Target content matches neither approved nor base digest.
    Other,
    /// Confined reader could not establish a digest.
    Unavailable,
}

/// Durable reconcile outcome for one observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileWriteReconcileDecision {
    /// Transition toward OBSERVED (approved content present).
    ObserveApproved,
    /// Record NOT_APPLIED and leave the Effect in RECONCILING.
    NotAppliedKeepReconciling,
    /// Mark AMBIGUOUS until a later reconcile or owner settlement.
    Ambiguous,
}

/// Map one independent digest observation to a reconcile decision.
///
/// Worker exit codes and provider success claims are intentionally absent: they
/// never produce OBSERVED or VERIFIED on their own (AC-007).
pub(crate) fn decide_file_write_reconcile(
    observation: FileWriteDigestObservation,
) -> FileWriteReconcileDecision {
    match observation {
        FileWriteDigestObservation::MatchApproved => FileWriteReconcileDecision::ObserveApproved,
        FileWriteDigestObservation::MatchBase => {
            FileWriteReconcileDecision::NotAppliedKeepReconciling
        }
        FileWriteDigestObservation::Other | FileWriteDigestObservation::Unavailable => {
            FileWriteReconcileDecision::Ambiguous
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReconcileApplyError {
    InvalidTransition,
    UnsupportedState,
}

impl std::fmt::Display for ReconcileApplyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTransition => write!(formatter, "Effect reconcile transition refused"),
            Self::UnsupportedState => {
                write!(formatter, "Effect state cannot be reconciled from this observation")
            }
        }
    }
}

/// Apply a reconcile decision to an in-memory EffectRecord.
///
/// STARTED → ACKNOWLEDGED → OBSERVED for approved content (provider ack is not
/// invented; the Runtime owns the ACKNOWLEDGED step when it begins independent
/// observation). STARTED → AMBIGUOUS → RECONCILING for NOT_APPLIED. STARTED →
/// AMBIGUOUS for uncertain observations. Does not claim VERIFIED (needs a
/// separate FileWriteVerifier).
pub(crate) fn apply_file_write_reconcile(
    effect: &EffectRecord,
    decision: FileWriteReconcileDecision,
    at: &str,
    observed_digest: Option<&str>,
) -> Result<EffectRecord, ReconcileApplyError> {
    let observed_state = observed_digest.map(|digest| {
        json!({
            "kind": "FILE_DIGEST",
            "digest": digest,
            "decision": match decision {
                FileWriteReconcileDecision::ObserveApproved => "APPROVED_MATCH",
                FileWriteReconcileDecision::NotAppliedKeepReconciling => "NOT_APPLIED",
                FileWriteReconcileDecision::Ambiguous => "AMBIGUOUS",
            }
        })
    });
    match decision {
        FileWriteReconcileDecision::ObserveApproved => match effect.state {
            EffectState::Started => {
                let acknowledged = effect
                    .transition(EffectState::Acknowledged, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                let mut observed = acknowledged
                    .transition(EffectState::Observed, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                if let Some(state) = observed_state {
                    observed.observed_state = Some(state);
                }
                Ok(observed)
            }
            EffectState::Acknowledged | EffectState::Reconciling => {
                let mut observed = effect
                    .transition(EffectState::Observed, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                if let Some(state) = observed_state {
                    observed.observed_state = Some(state);
                }
                Ok(observed)
            }
            EffectState::Observed => Ok(effect.clone()),
            _ => Err(ReconcileApplyError::UnsupportedState),
        },
        FileWriteReconcileDecision::NotAppliedKeepReconciling => match effect.state {
            EffectState::Started => {
                let ambiguous = effect
                    .transition(EffectState::Ambiguous, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                let mut reconciling = ambiguous
                    .transition(EffectState::Reconciling, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                if let Some(state) = observed_state {
                    reconciling.observed_state = Some(state);
                }
                Ok(reconciling)
            }
            EffectState::Ambiguous => {
                let mut reconciling = effect
                    .transition(EffectState::Reconciling, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                if let Some(state) = observed_state {
                    reconciling.observed_state = Some(state);
                }
                Ok(reconciling)
            }
            EffectState::Reconciling => {
                let mut current = effect.clone();
                if let Some(state) = observed_state {
                    current.observed_state = Some(state);
                    current.updated_at = at.to_owned();
                }
                Ok(current)
            }
            _ => Err(ReconcileApplyError::UnsupportedState),
        },
        FileWriteReconcileDecision::Ambiguous => match effect.state {
            EffectState::Started | EffectState::Acknowledged | EffectState::Reconciling => {
                let mut ambiguous = effect
                    .transition(EffectState::Ambiguous, at.to_owned())
                    .map_err(|_| ReconcileApplyError::InvalidTransition)?;
                if let Some(state) = observed_state {
                    ambiguous.observed_state = Some(state);
                }
                Ok(ambiguous)
            }
            EffectState::Ambiguous => Ok(effect.clone()),
            _ => Err(ReconcileApplyError::UnsupportedState),
        },
    }
}

/// Compare a confined-read digest against approved and base digests.
pub(crate) fn observe_file_write_digests(
    observed: Option<&str>,
    approved_digest: &str,
    base_digest: &str,
) -> FileWriteDigestObservation {
    let Some(observed) = observed else {
        return FileWriteDigestObservation::Unavailable;
    };
    if observed == approved_digest {
        FileWriteDigestObservation::MatchApproved
    } else if observed == base_digest {
        FileWriteDigestObservation::MatchBase
    } else {
        FileWriteDigestObservation::Other
    }
}

/// Observe a Workspace-confined target through a fresh handle and classify it.
///
/// Uses `local_environment_staging::observe_file_digest` so the reconciler never
/// digests through the writer handle. I/O or path failures become `Unavailable`.
pub(crate) fn observe_confined_file_write(
    target: &local_environment_staging::WorkspaceConfinedPath,
    approved_digest: &str,
    base_digest: &str,
) -> (FileWriteDigestObservation, Option<String>) {
    match local_environment_staging::observe_file_digest(target) {
        Ok(digest) => {
            let wire = digest.to_wire();
            let observation = observe_file_write_digests(Some(&wire), approved_digest, base_digest);
            (observation, Some(wire))
        }
        Err(_) => (FileWriteDigestObservation::Unavailable, None),
    }
}

/// Independent post-write verification evidence (digest + time only; no bytes/locator).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VerificationEvidence {
    pub content_digest: String,
    pub observed_at: String,
}

/// Internal verifier faults from SPEC §7.2 `FileWriteVerifier`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VerifyError {
    /// Escaped/invalid path or digest mismatch → VerificationRun FAILED INTEGRITY_FAILURE.
    PathEscape,
    /// Target unreadably absent/unavailable → INCONCLUSIVE INPUT_UNAVAILABLE.
    InputUnavailable,
    /// Bound elapsed before a digest could be established → INCONCLUSIVE TIMEOUT.
    TimedOut,
}

/// Independent post-write verifier. Must open a fresh confined handle, never the
/// writer's handle or process, and never treat provider exit as success.
pub(crate) trait FileWriteVerifier: Send + Sync {
    fn verify(
        &self,
        target: &local_environment_staging::WorkspaceConfinedPath,
        approved_digest: &str,
        observed_at: &str,
    ) -> Result<VerificationEvidence, VerifyError>;
}

/// Default verifier: fresh `observe_file_digest` against the exact approved digest.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ConfinedFileWriteVerifier;

impl FileWriteVerifier for ConfinedFileWriteVerifier {
    fn verify(
        &self,
        target: &local_environment_staging::WorkspaceConfinedPath,
        approved_digest: &str,
        observed_at: &str,
    ) -> Result<VerificationEvidence, VerifyError> {
        match local_environment_staging::observe_file_digest(target) {
            Ok(digest) => {
                let content_digest = digest.to_wire();
                if content_digest != approved_digest {
                    // Mismatch is integrity failure; settle maps PathEscape → INTEGRITY_FAILURE.
                    return Err(VerifyError::PathEscape);
                }
                Ok(VerificationEvidence {
                    content_digest,
                    observed_at: observed_at.to_owned(),
                })
            }
            Err(local_environment_staging::FileWriteError::PathEscape) => {
                Err(VerifyError::PathEscape)
            }
            Err(local_environment_staging::FileWriteError::IoUnavailable)
            | Err(local_environment_staging::FileWriteError::UnsupportedMetadata)
            | Err(local_environment_staging::FileWriteError::OverBound)
            | Err(local_environment_staging::FileWriteError::AmbiguousResult)
            | Err(local_environment_staging::FileWriteError::IntegrityFailure) => {
                Err(VerifyError::InputUnavailable)
            }
        }
    }
}

/// Map verifier outcome to a VerificationRun terminal status + optional failure code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileWriteVerificationOutcome {
    Passed,
    FailedIntegrity,
    InconclusiveInputUnavailable,
    InconclusiveTimeout,
}

pub(crate) fn decide_file_write_verification(
    result: Result<&VerificationEvidence, VerifyError>,
) -> FileWriteVerificationOutcome {
    match result {
        Ok(_) => FileWriteVerificationOutcome::Passed,
        Err(VerifyError::PathEscape) => FileWriteVerificationOutcome::FailedIntegrity,
        Err(VerifyError::InputUnavailable) => {
            FileWriteVerificationOutcome::InconclusiveInputUnavailable
        }
        Err(VerifyError::TimedOut) => FileWriteVerificationOutcome::InconclusiveTimeout,
    }
}

/// Map a file-write verifier outcome to VerificationRun terminal fields.
///
/// Store callers still must bind VERIFIED Evidence in the same transaction as
/// `Passed`. This helper never invents success from provider exit codes.
pub(crate) fn verification_run_terminal_from_file_write(
    outcome: FileWriteVerificationOutcome,
) -> (VerificationRunStatus, Option<VerificationFailureCode>) {
    match outcome {
        FileWriteVerificationOutcome::Passed => (VerificationRunStatus::Passed, None),
        FileWriteVerificationOutcome::FailedIntegrity => (
            VerificationRunStatus::Failed,
            Some(VerificationFailureCode::IntegrityFailure),
        ),
        FileWriteVerificationOutcome::InconclusiveInputUnavailable => (
            VerificationRunStatus::Inconclusive,
            Some(VerificationFailureCode::InputUnavailable),
        ),
        FileWriteVerificationOutcome::InconclusiveTimeout => (
            VerificationRunStatus::Inconclusive,
            Some(VerificationFailureCode::Timeout),
        ),
    }
}

/// Whether an Effect still needs digest reconcile before owner settlement.
pub(crate) fn effect_awaits_digest_reconcile(state: EffectState) -> bool {
    matches!(
        state,
        EffectState::Started
            | EffectState::Acknowledged
            | EffectState::Ambiguous
            | EffectState::Reconciling
    )
}

/// Apply an independent verifier outcome to an in-memory Effect.
///
/// Only `Passed` may move OBSERVED → VERIFIED, and only with an exact verification
/// Evidence id. Failed/inconclusive outcomes leave the Effect unchanged (never invent
/// VERIFIED from provider exit or a soft failure).
pub(crate) fn apply_file_write_verification(
    effect: &EffectRecord,
    outcome: FileWriteVerificationOutcome,
    verification_ref: &str,
    at: &str,
) -> Result<EffectRecord, ReconcileApplyError> {
    match outcome {
        FileWriteVerificationOutcome::Passed => {
            if effect.state == EffectState::Verified {
                return Ok(effect.clone());
            }
            if effect.state != EffectState::Observed {
                return Err(ReconcileApplyError::UnsupportedState);
            }
            if verification_ref.trim().is_empty() || verification_ref.len() > 256 {
                return Err(ReconcileApplyError::InvalidTransition);
            }
            // Domain transition refuses VERIFIED without verification_ref set first.
            let mut verified = effect.clone();
            verified.verification_ref = Some(verification_ref.to_owned());
            verified.state = EffectState::Verified;
            verified.updated_at = at.to_owned();
            verified.version = effect
                .version
                .checked_add(1)
                .ok_or(ReconcileApplyError::InvalidTransition)?;
            verified
                .validate()
                .map_err(|_| ReconcileApplyError::InvalidTransition)?;
            Ok(verified)
        }
        FileWriteVerificationOutcome::FailedIntegrity
        | FileWriteVerificationOutcome::InconclusiveInputUnavailable
        | FileWriteVerificationOutcome::InconclusiveTimeout => {
            if matches!(
                effect.state,
                EffectState::Observed | EffectState::Acknowledged | EffectState::Started
            ) {
                Ok(effect.clone())
            } else {
                Err(ReconcileApplyError::UnsupportedState)
            }
        }
    }
}

/// Runtime identity and request fencing for one reconcile pass.
#[derive(Clone, Debug)]
pub(crate) struct FileWriteReconcileStoreContext<'a> {
    pub workspace_id: &'a str,
    pub runtime_id: &'a str,
    pub runtime_incarnation_id: &'a str,
    pub request_id_prefix: &'a str,
    pub effect_id: &'a str,
    pub at: &'a str,
    pub correlation_id: &'a str,
    /// Optional immutable OBSERVED/VERIFIED Evidence id already recorded by an
    /// independently authenticated observer. Required to leave ACKNOWLEDGED for
    /// an approved match; Runtime cannot invent that Evidence.
    pub observation_evidence_id: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileWriteStoreReconcileError {
    NotFound,
    Store(String),
    Apply(ReconcileApplyError),
    ObservedEvidenceRequired,
}

impl std::fmt::Display for FileWriteStoreReconcileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(formatter, "Effect is unavailable for reconcile"),
            Self::Store(message) => write!(formatter, "Effect store refused reconcile: {message}"),
            Self::Apply(error) => write!(formatter, "{error}"),
            Self::ObservedEvidenceRequired => write!(
                formatter,
                "approved digest match requires independently produced observation Evidence before OBSERVED"
            ),
        }
    }
}

fn empty_transition_metadata() -> EffectTransitionMetadata {
    EffectTransitionMetadata {
        result_ref: None,
        observed_state: None,
        observation_evidence_ref: None,
        verification_ref: None,
        retry_authorization: None,
        failure_code: None,
        failure_retryable: None,
        failure_digest: None,
        ambiguity_reason_digest: None,
    }
}

fn ambiguity_reason_digest(label: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())))
}

fn event_context(
    ctx: &FileWriteReconcileStoreContext<'_>,
    event_suffix: &str,
) -> EffectEvidenceEventContext {
    EffectEvidenceEventContext {
        event_id: format!("{}-{event_suffix}", ctx.request_id_prefix),
        origin_runtime_id: ctx.runtime_id.to_owned(),
        origin_runtime_incarnation_id: ctx.runtime_incarnation_id.to_owned(),
        hlc_timestamp: ctx.at.to_owned(),
        correlation_id: ctx.correlation_id.to_owned(),
        causation_id: None,
        recorded_at: ctx.at.to_owned(),
    }
}

fn map_store_error(error: StoreError) -> FileWriteStoreReconcileError {
    match error {
        StoreError::NotFound => FileWriteStoreReconcileError::NotFound,
        other => FileWriteStoreReconcileError::Store(other.to_string()),
    }
}

fn transition_once<S: EffectEvidenceStore>(
    store: &S,
    ctx: &FileWriteReconcileStoreContext<'_>,
    current: &EffectRecord,
    next_state: EffectState,
    metadata: EffectTransitionMetadata,
    step: &str,
) -> Result<EffectRecord, FileWriteStoreReconcileError> {
    let committed = store
        .transition_effect(TransitionEffectCommit {
            workspace_id: ctx.workspace_id.to_owned(),
            runtime_id: ctx.runtime_id.to_owned(),
            runtime_incarnation_id: ctx.runtime_incarnation_id.to_owned(),
            request_id: format!("{}-{step}", ctx.request_id_prefix),
            effect_id: ctx.effect_id.to_owned(),
            expected_version: current.version,
            next_state,
            fence: None,
            metadata,
            event: event_context(ctx, step),
        })
        .map_err(map_store_error)?;
    Ok(committed.effect)
}

/// Persist reconcile decisions through `EffectEvidenceStore`.
///
/// MatchApproved: STARTED/RECONCILING → ACKNOWLEDGED (Runtime begins independent
/// observation). Transitions to OBSERVED only when `observation_evidence_id`
/// names pre-existing OBSERVED/VERIFIED Evidence. MatchBase: STARTED → AMBIGUOUS
/// → RECONCILING with NOT_APPLIED observed_state. Other/Unavailable: → AMBIGUOUS.
/// Does not claim VERIFIED and never treats provider exit as success.
pub(crate) fn reconcile_file_write_effect_in_store<S: EffectEvidenceStore>(
    store: &S,
    ctx: &FileWriteReconcileStoreContext<'_>,
    observation: FileWriteDigestObservation,
    observed_digest: Option<&str>,
) -> Result<EffectRecord, FileWriteStoreReconcileError> {
    let current = store
        .get_effect(ctx.workspace_id, ctx.effect_id)
        .map_err(map_store_error)?
        .ok_or(FileWriteStoreReconcileError::NotFound)?;
    let decision = decide_file_write_reconcile(observation);
    // Keep in-memory apply as the legality oracle before opening store writes.
    let _projected = apply_file_write_reconcile(&current, decision, ctx.at, observed_digest)
        .map_err(FileWriteStoreReconcileError::Apply)?;

    match decision {
        FileWriteReconcileDecision::ObserveApproved => {
            if matches!(current.state, EffectState::Observed) {
                return Ok(current);
            }
            let mut effect = current;
            if matches!(effect.state, EffectState::Started) {
                effect = transition_once(
                    store,
                    ctx,
                    &effect,
                    EffectState::Acknowledged,
                    empty_transition_metadata(),
                    "ack",
                )?;
            }
            // Runtime can only begin observation (ACKNOWLEDGED). OBSERVED requires
            // independently produced OBSERVED/VERIFIED Evidence already on the store.
            let Some(evidence_id) = ctx.observation_evidence_id else {
                if matches!(effect.state, EffectState::Acknowledged | EffectState::Reconciling) {
                    return Ok(effect);
                }
                return Err(FileWriteStoreReconcileError::ObservedEvidenceRequired);
            };
            if matches!(effect.state, EffectState::Acknowledged | EffectState::Reconciling) {
                let mut metadata = empty_transition_metadata();
                metadata.observation_evidence_ref = Some(evidence_id.to_owned());
                metadata.observed_state = Some(json!({
                    "kind": "FILE_DIGEST",
                    "digest": observed_digest,
                    "decision": "APPROVED_MATCH"
                }));
                effect = transition_once(
                    store,
                    ctx,
                    &effect,
                    EffectState::Observed,
                    metadata,
                    "observe",
                )?;
            }
            Ok(effect)
        }
        FileWriteReconcileDecision::NotAppliedKeepReconciling => {
            let mut effect = current;
            if matches!(effect.state, EffectState::Started) {
                let mut metadata = empty_transition_metadata();
                metadata.ambiguity_reason_digest =
                    Some(ambiguity_reason_digest("file_write:NOT_APPLIED"));
                effect = transition_once(
                    store,
                    ctx,
                    &effect,
                    EffectState::Ambiguous,
                    metadata,
                    "ambiguous-not-applied",
                )?;
            }
            if matches!(effect.state, EffectState::Ambiguous) {
                let mut metadata = empty_transition_metadata();
                metadata.observed_state = Some(json!({
                    "kind": "FILE_DIGEST",
                    "digest": observed_digest,
                    "decision": "NOT_APPLIED"
                }));
                effect = transition_once(
                    store,
                    ctx,
                    &effect,
                    EffectState::Reconciling,
                    metadata,
                    "reconciling-not-applied",
                )?;
            }
            Ok(effect)
        }
        FileWriteReconcileDecision::Ambiguous => {
            if matches!(current.state, EffectState::Ambiguous) {
                return Ok(current);
            }
            let mut metadata = empty_transition_metadata();
            metadata.ambiguity_reason_digest =
                Some(ambiguity_reason_digest("file_write:AMBIGUOUS_DIGEST"));
            let _ = observed_digest;
            transition_once(
                store,
                ctx,
                &current,
                EffectState::Ambiguous,
                metadata,
                "ambiguous",
            )
        }
    }
}

/// Persist independent verifier outcomes through `EffectEvidenceStore`.
///
/// `Passed` moves OBSERVED → VERIFIED with `verification_ref` naming the exact
/// VERIFIED Evidence id. Failed/inconclusive outcomes leave the Effect unchanged
/// (no fabricated VERIFIED). Prefer `settle_file_write_verification_run_in_store`
/// when a RUNNING VerificationRun must settle in the same Runtime step.
pub(crate) fn verify_file_write_effect_in_store<S: EffectEvidenceStore>(
    store: &S,
    ctx: &FileWriteReconcileStoreContext<'_>,
    outcome: FileWriteVerificationOutcome,
    verification_ref: &str,
) -> Result<EffectRecord, FileWriteStoreReconcileError> {
    let current = store
        .get_effect(ctx.workspace_id, ctx.effect_id)
        .map_err(map_store_error)?
        .ok_or(FileWriteStoreReconcileError::NotFound)?;
    let _projected =
        apply_file_write_verification(&current, outcome, verification_ref, ctx.at)
            .map_err(FileWriteStoreReconcileError::Apply)?;
    match outcome {
        FileWriteVerificationOutcome::Passed => {
            if matches!(current.state, EffectState::Verified) {
                return Ok(current);
            }
            let mut metadata = empty_transition_metadata();
            metadata.verification_ref = Some(verification_ref.to_owned());
            transition_once(
                store,
                ctx,
                &current,
                EffectState::Verified,
                metadata,
                "verify",
            )
        }
        FileWriteVerificationOutcome::FailedIntegrity
        | FileWriteVerificationOutcome::InconclusiveInputUnavailable
        | FileWriteVerificationOutcome::InconclusiveTimeout => Ok(current),
    }
}

/// Runtime identity for settling one RUNNING VerificationRun from a file-write outcome.
#[derive(Clone, Debug)]
pub(crate) struct FileWriteVerificationRunContext {
    pub workspace_id: String,
    pub actor: VerificationRunActor,
    pub request_id: String,
    pub verification_run_id: String,
    pub expected_version: u64,
    pub event: VerificationRunEventContext,
}

/// Build the settle commit for an independent file-write verifier outcome.
///
/// `Passed` requires non-empty VERIFIED Evidence whose ids become `evidence_refs`.
/// Failed/inconclusive outcomes refuse Evidence payloads so the store cannot invent
/// a passing Evidence row. Operator `recoverStep` settles RUNNING runs as
/// INCONCLUSIVE/INPUT_UNAVAILABLE when no confined root is available.
pub(crate) fn settle_commit_for_file_write_outcome(
    ctx: &FileWriteVerificationRunContext,
    outcome: FileWriteVerificationOutcome,
    verified_evidence: Vec<EvidenceRecord>,
) -> Result<SettleVerificationRunCommit, StoreError> {
    let (next_status, failure_code) = verification_run_terminal_from_file_write(outcome);
    match next_status {
        VerificationRunStatus::Passed => {
            if verified_evidence.is_empty() {
                return Err(StoreError::Invalid(
                    "Passed VerificationRun settlement requires VERIFIED Evidence".into(),
                ));
            }
            let evidence_refs = verified_evidence
                .iter()
                .map(|evidence| evidence.evidence_id.clone())
                .collect();
            Ok(SettleVerificationRunCommit {
                workspace_id: ctx.workspace_id.clone(),
                actor: ctx.actor.clone(),
                request_id: ctx.request_id.clone(),
                verification_run_id: ctx.verification_run_id.clone(),
                expected_version: ctx.expected_version,
                next_status,
                evidence_refs,
                verified_evidence,
                failure_code: None,
                event: ctx.event.clone(),
            })
        }
        VerificationRunStatus::Failed | VerificationRunStatus::Inconclusive => {
            if !verified_evidence.is_empty() {
                return Err(StoreError::Invalid(
                    "Failed or inconclusive VerificationRun settlement refuses Evidence".into(),
                ));
            }
            Ok(SettleVerificationRunCommit {
                workspace_id: ctx.workspace_id.clone(),
                actor: ctx.actor.clone(),
                request_id: ctx.request_id.clone(),
                verification_run_id: ctx.verification_run_id.clone(),
                expected_version: ctx.expected_version,
                next_status,
                evidence_refs: vec![],
                verified_evidence: vec![],
                failure_code,
                event: ctx.event.clone(),
            })
        }
        VerificationRunStatus::Pending | VerificationRunStatus::Running => {
            Err(StoreError::Invalid(
                "VerificationRun settlement must be terminal".into(),
            ))
        }
    }
}

/// Settle a RUNNING VerificationRun from a file-write verifier outcome.
///
/// On `Passed`, also moves the matching OBSERVED Effect to VERIFIED with the first
/// Evidence id. Failed/inconclusive settlements leave the Effect unchanged.
/// Operator `recoverStep` is the production caller for the unavailable-input path.
pub(crate) fn settle_file_write_verification_run_in_store<
    V: VerificationRunStore,
    S: EffectEvidenceStore,
>(
    verification_store: &V,
    effect_store: &S,
    run_ctx: &FileWriteVerificationRunContext,
    effect_ctx: &FileWriteReconcileStoreContext<'_>,
    outcome: FileWriteVerificationOutcome,
    verified_evidence: Vec<EvidenceRecord>,
) -> Result<(CommittedVerificationRun, EffectRecord), FileWriteStoreReconcileError> {
    let observed_digest = verified_evidence
        .first()
        .and_then(|evidence| evidence.payload_digest.clone());
    let commit = settle_commit_for_file_write_outcome(run_ctx, outcome, verified_evidence)
        .map_err(map_store_error)?;
    let settled = verification_store
        .settle_verification_run(commit)
        .map_err(map_store_error)?;
    let verification_ref = settled
        .run
        .evidence_refs
        .first()
        .map(String::as_str)
        .unwrap_or("");
    if outcome == FileWriteVerificationOutcome::Passed {
        // The settle just recorded VERIFIED Evidence on this run; reconcile
        // with that exact evidence id so the Effect can leave ACKNOWLEDGED
        // for OBSERVED before verification applies VERIFIED.
        let observe_ctx = FileWriteReconcileStoreContext {
            observation_evidence_id: Some(verification_ref),
            ..*effect_ctx
        };
        reconcile_file_write_effect_in_store(
            effect_store,
            &observe_ctx,
            FileWriteDigestObservation::MatchApproved,
            observed_digest.as_deref(),
        )?;
    }
    let effect = verify_file_write_effect_in_store(effect_store, effect_ctx, outcome, verification_ref)?;
    Ok((settled, effect))
}

/// Closed FILE_REPLACEMENT fields needed for confined reconcile/verify.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ParsedFileReplacementTarget {
    pub workspace_root_id: String,
    pub target_relative_path: String,
    pub base_revision_digest: String,
    pub content_digest: String,
}

/// Parse a closed FILE_REPLACEMENT Effect target. Non-file Effects return `None`
/// so recover can leave them on the Unavailable path without inventing digests.
pub(crate) fn parse_file_replacement_target(
    target: &Value,
) -> Option<ParsedFileReplacementTarget> {
    let object = target.as_object()?;
    if object.get("kind").and_then(Value::as_str) != Some("FILE_REPLACEMENT") {
        return None;
    }
    let workspace_root_id = object
        .get("workspace_root_id")
        .and_then(Value::as_str)?
        .to_owned();
    let target_relative_path = object
        .get("target_relative_path")
        .and_then(Value::as_str)?
        .to_owned();
    let base_revision_digest = object
        .get("base_revision_digest")
        .and_then(Value::as_str)?
        .to_owned();
    let content_digest = object
        .get("content_digest")
        .and_then(Value::as_str)?
        .to_owned();
    if workspace_root_id.is_empty()
        || target_relative_path.is_empty()
        || base_revision_digest.is_empty()
        || content_digest.is_empty()
    {
        return None;
    }
    Some(ParsedFileReplacementTarget {
        workspace_root_id,
        target_relative_path,
        base_revision_digest,
        content_digest,
    })
}

/// Run the production `ConfinedFileWriteVerifier` and map to a settle outcome.
///
/// Never treats provider exit as success. Digest mismatch → FailedIntegrity;
/// unreadability → InconclusiveInputUnavailable.
pub(crate) fn verify_confined_file_write(
    target: &local_environment_staging::WorkspaceConfinedPath,
    approved_digest: &str,
    observed_at: &str,
) -> (
    FileWriteVerificationOutcome,
    Option<VerificationEvidence>,
) {
    let verifier = ConfinedFileWriteVerifier;
    match verifier.verify(target, approved_digest, observed_at) {
        Ok(evidence) => (
            decide_file_write_verification(Ok(&evidence)),
            Some(evidence),
        ),
        Err(error) => (decide_file_write_verification(Err(error)), None),
    }
}

/// Build VERIFIED Evidence for a Passed confined file-write VerificationRun.
///
/// Evidence is digest-only (no bytes/locator). The store binds `verification_run_id`
/// on settle; callers still set it for validate.
pub(crate) fn file_write_verified_evidence(
    evidence_id: &str,
    task_id: &str,
    effect_id: &str,
    verification_run_id: &str,
    content_digest: &str,
    created_at: &str,
    verifier_service_id: &str,
) -> EvidenceRecord {
    EvidenceRecord {
        evidence_id: evidence_id.to_owned(),
        task_id: task_id.to_owned(),
        subject_ref: format!("effect:{effect_id}"),
        level: domain_effects::EvidenceLevel::Verified,
        kind: "file-write-digest".to_owned(),
        producer: json!({ "service_id": verifier_service_id }),
        payload_ref: None,
        payload_digest: Some(content_digest.to_owned()),
        verification_run_id: Some(verification_run_id.to_owned()),
        created_at: created_at.to_owned(),
    }
}

include!("task_effect_reconciler_tests.rs");
