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

#[path = "../task_attempt_service_tests/mod.rs"]
#[cfg(test)]
mod task_attempt_service_tests;
