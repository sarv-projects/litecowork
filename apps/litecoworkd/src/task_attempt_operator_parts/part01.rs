/// Attempt Runtime call site: load live SQLite pins → request Approval → poll once →
/// park PENDING for the expiry-tick resume. No Operator file-write POST.
pub(super) fn begin_mediated_file_write_approval(
    state: &ApiState,
    load: &crate::task_attempt_service::AttemptFileWriteLivePinLoad,
    effect_target: &serde_json::Value,
    effect_id: &str,
    envelope: crate::trust::ApprovalRequestEnvelope,
    scope_digest: &str,
    propose: storage_core::ProposeEffectCommit,
    admit: storage_core::AdmitCapabilityDispatchCommit,
    target: &local_environment_staging::WorkspaceConfinedPath,
    base: &local_environment_staging::ContentDigest,
    new_content: &local_environment_staging::BoundedBlob,
) -> Result<
    (
        storage_core::ApprovalRecord,
        Option<(
            storage_core::ApprovalRecord,
            storage_core::CommittedEffect,
            storage_core::CommittedCapabilityDispatch,
            local_environment_staging::ReplaceOutcome,
        )>,
    ),
    crate::task_attempt_service::TaskAttemptError,
> {
    use crate::task_attempt_service::request_poll_and_park_approved_file_write_from_live_stores;
    use storage_sqlite::{
        SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
        SqliteStepAttemptStore,
    };

    let park = state.file_write_handoff_park.as_ref().ok_or_else(|| {
        crate::task_attempt_service::TaskAttemptError::Storage(
            "File-write handoff park is unavailable on this Runtime".to_owned(),
        )
    })?;
    let sessions = &state.store;
    let attempts = SqliteStepAttemptStore::new(state.store.clone());
    let grants = SqliteApprovalStore::new(state.store.clone());
    let approval_store = SqliteApprovalStore::new(state.store.clone());
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    request_poll_and_park_approved_file_write_from_live_stores(
        park.as_ref(),
        sessions,
        &attempts,
        &grants,
        &approval_store,
        &effect_store,
        &dispatch_store,
        &crate::trust::PolicyEngine::core_v1(),
        load,
        effect_target,
        effect_id,
        envelope,
        &load.workspace_owner_principal_id,
        scope_digest,
        time::OffsetDateTime::now_utc(),
        propose,
        admit,
        target,
        base,
        new_content,
    )
}

/// Producer: build candidate + Trust/dispatch digests from a committed proposal,
/// activate→ensure→create Invocation, then `begin_mediated_file_write_approval`.
/// No Operator file-write POST; refuses before activate when park is absent.
pub(super) fn activate_create_then_begin_mediated_file_write_from_candidate(
    state: &ApiState,
    activation: storage_core::ActivateAttemptExecutionSession,
    ensure: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
    create: storage_core::CreateAttemptCapabilityInvocationCommit,
    load: crate::task_attempt_service::AttemptFileWriteLivePinLoad,
    request: &crate::task_file_proposal::FileProposalRequest,
    task_id: &str,
    trust_policy: &crate::task_attempt_service::FileWriteTrustPolicyBinding,
    propose_ids: &crate::task_attempt_service::FileWriteProposeEffectIds,
    dispatch_ids: &crate::task_attempt_service::FileWriteDispatchCommitIds,
    envelope: crate::trust::ApprovalRequestEnvelope,
    target: &local_environment_staging::WorkspaceConfinedPath,
    base: &local_environment_staging::ContentDigest,
) -> Result<
    (
        storage_core::CommittedAttemptExecutionActivation,
        storage_core::CommittedCapabilityActivation,
        storage_core::CommittedCapabilityInvocation,
        storage_core::ApprovalRecord,
        Option<(
            storage_core::ApprovalRecord,
            storage_core::CommittedEffect,
            storage_core::CommittedCapabilityDispatch,
            local_environment_staging::ReplaceOutcome,
        )>,
    ),
    crate::task_attempt_service::TaskAttemptError,
> {
    use crate::task_attempt_service::{
        activate_then_create_file_write_invocation,
        attempt_file_write_live_pin_load_with_invocation,
        build_mediated_file_write_candidate_digests,
    };
    use storage_sqlite::SqliteCapabilityDispatchStore;

    if state.file_write_handoff_park.is_none() {
        return Err(crate::task_attempt_service::TaskAttemptError::Storage(
            "File-write handoff park is unavailable on this Runtime".to_owned(),
        ));
    }
    let digests = build_mediated_file_write_candidate_digests(
        request,
        task_id,
        trust_policy,
        propose_ids,
        dispatch_ids,
    )?;
    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    let (session, capability_activation, invocation) = activate_then_create_file_write_invocation(
        &state.store,
        &dispatch_store,
        activation,
        ensure,
        create,
    )?;
    let load = attempt_file_write_live_pin_load_with_invocation(
        load,
        &capability_activation,
        &invocation,
    )?;
    let (pending, progress) = begin_mediated_file_write_approval(
        state,
        &load,
        &digests.effect_target,
        &digests.effect_id,
        envelope,
        &digests.scope_digest,
        digests.propose,
        digests.admit,
        target,
        base,
        &digests.content,
    )?;
    Ok((
        session,
        capability_activation,
        invocation,
        pending,
        progress,
    ))
}

/// Runtime tick: for each parked PENDING file-write handoff, reopen the confined
/// target and poll Approval → propose→admit→replace when APPROVED.
/// Fail-closed on reopen/store errors; leaves the park row for a later tick.
pub(super) fn resume_parked_file_write_handoffs(state: &ApiState) {
    use crate::task_attempt_service::resume_parked_file_write_handoff;
    use storage_sqlite::{
        SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
    };

    let Some(park) = state.file_write_handoff_park.clone() else {
        return;
    };
    let Ok(approval_ids) = park.pending_approval_ids() else {
        return;
    };
    if approval_ids.is_empty() {
        return;
    }
    let approval_store = SqliteApprovalStore::new(state.store.clone());
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    let now = time::OffsetDateTime::now_utc();
    for approval_id in approval_ids {
        let Ok(Some(parked)) = park.get(&approval_id) else {
            continue;
        };
        let Some((confined, _)) = try_open_confined_file_replacement_target(
            &state.store,
            &parked.owner_principal_id,
            &parked.workspace_id,
            &state.runtime_id,
            &state.local_incarnation_id,
            state.runtime_identity.as_ref(),
            &parked.propose.effect,
        ) else {
            continue;
        };
        if let Ok(Some((_, committed_effect, _, _))) = resume_parked_file_write_handoff(
            park.as_ref(),
            &approval_store,
            &effect_store,
            &dispatch_store,
            &approval_id,
            now,
            &confined,
        ) {
            // The mediated write landed: complete the Attempt, enter VERIFYING,
            // then create and settle one VerificationRun per accepted criterion.
            // Best-effort like the tick itself; every step is idempotent by
            // approval-derived request ids and retries on the next tick.
            let _ = begin_and_settle_step_verification(
                state,
                &parked,
                &committed_effect.effect,
                &confined,
            );
        }
    }
}


/// Post-replace verification entry: complete the Attempt and move Step/Task
/// to VERIFYING, then start and settle one VerificationRun per accepted
/// criterion against the confined target that was just replaced.
fn begin_and_settle_step_verification(
    state: &ApiState,
    parked: &crate::task_attempt_service::ParkedFileWriteHandoff,
    effect: &domain_effects::EffectRecord,
    confined: &local_environment_staging::WorkspaceConfinedPath,
) -> Result<(), String> {
    use crate::task_effect_reconciler::{
        FileWriteReconcileStoreContext, FileWriteVerificationOutcome,
        FileWriteVerificationRunContext, parse_file_replacement_target,
        settle_file_write_verification_run_in_store, verify_confined_file_write,
    };
    use sha2::{Digest, Sha256};
    use storage_core::{
        EffectEvidenceStore as _, StepAttemptStore as _, TaskStore as _,
        VerificationRunStore as _,
    };
    use storage_sqlite::{SqliteEffectEvidenceStore, SqliteStepAttemptStore};

    let workspace_id = parked.workspace_id.clone();
    let task_id = parked.task_id.clone();
    let attempt_id = parked.attempt_id.clone();
    let attempts_store = SqliteStepAttemptStore::new(state.store.clone());
    let attempt = attempts_store
        .get_step_attempt(&workspace_id, &task_id, &attempt_id)
        .map_err(|error| format!("attempt reload failed: {error:?}"))?
        .ok_or_else(|| "attempt missing for verification entry".to_owned())?;
    let task_view = state
        .store
        .get_task(&workspace_id, &task_id)
        .map_err(|error| format!("task reload failed: {error:?}"))?
        .ok_or_else(|| "task missing for verification entry".to_owned())?;
    let plan_revision = task_view.task.current_plan_revision.ok_or_else(|| {
        "task has no accepted plan revision for verification entry".to_owned()
    })?;
    let steps = state
        .store
        .list_steps(&workspace_id, &task_id, Some(plan_revision))
        .map_err(|error| format!("step reload failed: {error:?}"))?;
    let step = steps
        .iter()
        .find(|candidate| candidate.step_id == attempt.step_id)
        .ok_or_else(|| "step missing for verification entry".to_owned())?;
    let step_id = step.step_id.clone();
    let task_transitioned = steps.iter().all(|candidate| {
        candidate.step_id == step_id
            || matches!(candidate.status.as_str(), "VERIFYING" | "COMPLETED")
    });
    let occurred_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| "verification entry timestamp failed".to_owned())?;
    let correlation_id = format!("begin-verify-{}", parked.approval_id);
    let event = |suffix: &str, entity_type: &str, entity_id: &str, revision: u64| {
        EventDraft {
            event_id: format!("ev-begin-verify-{}-{suffix}", parked.approval_id),
            workspace_id: workspace_id.clone(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_owned(),
            origin_runtime_id: state.runtime_id.clone(),
            entity_revision: revision,
            hlc_timestamp: occurred_at.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: match entity_type {
                "Attempt" => "attempt.status.changed.v1".to_owned(),
                "Step" => "step.status.changed.v1".to_owned(),
                _ => "task.status.changed.v1".to_owned(),
            },
            payload: serde_json::json!({}),
            recorded_at: occurred_at.clone(),
        }
    };
    let mut attempt_event = event("attempt", "Attempt", &attempt_id, attempt.version + 1);
    attempt_event.payload = serde_json::json!({
        "attempt_id": attempt_id,
        "from": "RUNNING",
        "to": "COMPLETED",
        "reason_code": "EXECUTION_COMPLETED",
        "aggregate_version": attempt.version + 1,
    });
    let mut step_event = event("step", "Step", &step_id, step.version + 1);
    step_event.payload = serde_json::json!({
        "step_id": step_id,
        "task_id": task_id,
        "from": "RUNNING",
        "to": "VERIFYING",
        "reason_code": "ATTEMPT_COMPLETED",
        "aggregate_version": step.version + 1,
    });
    let task_event = if task_transitioned {
        let mut task_event = event(
            "task",
            "Task",
            &task_id,
            task_view.task.version + 1,
        );
        task_event.payload = serde_json::json!({
            "task_id": task_id,
            "from": "RUNNING",
            "to": "VERIFYING",
            "reason_code": "ALL_STEPS_VERIFYING",
            "aggregate_version": task_view.task.version + 1,
        });
        Some(task_event)
    } else {
        None
    };
    attempts_store
        .begin_step_verification(storage_core::BeginStepVerificationCommit {
            workspace_id: workspace_id.clone(),
            principal_id: parked.owner_principal_id.clone(),
            request_id: format!("begin-verify-{}", parked.approval_id),
            request_payload: serde_json::json!({ "effect_id": effect.effect_id }),
            task_id: task_id.clone(),
            step_id: step_id.clone(),
            attempt_id: attempt_id.clone(),
            expected_task_version: task_view.task.version,
            expected_step_version: step.version,
            expected_attempt_version: attempt.version,
            occurred_at: occurred_at.clone(),
            attempt_event,
            step_event,
            task_event,
        })
        .map_err(|error| format!("begin verification failed: {error:?}"))?;

    let spec = state
        .store
        .list_task_spec_revisions(&workspace_id, &task_id)
        .map_err(|error| format!("spec reload failed: {error:?}"))?
        .into_iter()
        .find(|spec| spec.revision == task_view.task.current_spec_revision)
        .ok_or_else(|| "pinned TaskSpec revision missing".to_owned())?;
    let parsed = parse_file_replacement_target(&effect.target)
        .ok_or_else(|| "effect target is not a file replacement".to_owned())?;
    let content_ref = effect
        .target
        .get("content")
        .ok_or_else(|| "effect target content ref missing".to_owned())?;
    let subject_ref = domain_effects::VerificationResourceRef {
        workspace_id: content_ref
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "effect content workspace missing".to_owned())?
            .to_owned(),
        resource_id: content_ref
            .get("resource_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "effect content resource missing".to_owned())?
            .to_owned(),
        revision_id: content_ref
            .get("revision_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "effect content revision missing".to_owned())?
            .to_owned(),
    };
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    for criterion in &step.acceptance_criteria {
        let criterion_id = criterion
            .get("criterion_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "step criterion id missing".to_owned())?
            .to_owned();
        let spec_criterion = spec
            .acceptance_criteria
            .iter()
            .find(|candidate| {
                candidate.get("criterion_id").and_then(serde_json::Value::as_str)
                    == Some(criterion_id.as_str())
            })
            .ok_or_else(|| "step criterion missing from pinned TaskSpec".to_owned())?;
        let criterion_digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(
                serde_json_canonicalizer::to_vec(spec_criterion)
                    .map_err(|_| "criterion canonicalization failed".to_owned())?
            ))
        );
        let run_id = format!("run-{}-{criterion_id}", parked.approval_id);
        let started = state
            .store
            .start_verification_run(storage_core::StartVerificationRunCommit {
                workspace_id: workspace_id.clone(),
                actor: storage_core::VerificationRunActor {
                    owner_principal_id: parked.owner_principal_id.clone(),
                    verifier_service_id: "ConfinedFileWriteVerifier".to_owned(),
                },
                request_id: format!("{run_id}-start"),
                run: domain_effects::VerificationRunRecord {
                    verification_run_id: run_id.clone(),
                    task_id: task_id.clone(),
                    criterion_id: criterion_id.clone(),
                    task_spec_revision: spec.revision,
                    criterion_digest,
                    verifier_kind: "ConfinedFileWriteVerifier".to_owned(),
                    verifier_version: "1".to_owned(),
                    subject_refs: vec![subject_ref.clone()],
                    inputs: Vec::new(),
                    status: domain_effects::VerificationRunStatus::Pending,
                    evidence_refs: Vec::new(),
                    started_at: None,
                    completed_at: None,
                    version: 1,
                    failure_code: None,
                },
                event: storage_core::VerificationRunEventContext {
                    event_id: format!("ev-{run_id}-start"),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: occurred_at.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: occurred_at.clone(),
                },
            })
            .map_err(|error| format!("verification run start failed: {error:?}"))?;
        let (outcome, evidence) =
            verify_confined_file_write(confined, &parsed.content_digest, &occurred_at);
        let verified_evidence = match (outcome, evidence) {
            (FileWriteVerificationOutcome::Passed, Some(evidence)) => {
                vec![crate::task_effect_reconciler::file_write_verified_evidence(
                    &format!("{run_id}:evidence"),
                    &task_id,
                    &effect.effect_id,
                    &run_id,
                    &evidence.content_digest,
                    &occurred_at,
                    "ConfinedFileWriteVerifier",
                )]
            }
            _ => Vec::new(),
        };
        let run_ctx = FileWriteVerificationRunContext {
            workspace_id: workspace_id.clone(),
            actor: storage_core::VerificationRunActor {
                owner_principal_id: parked.owner_principal_id.clone(),
                verifier_service_id: "ConfinedFileWriteVerifier".to_owned(),
            },
            request_id: format!("{run_id}-settle"),
            verification_run_id: run_id.clone(),
            expected_version: started.run.version,
            event: storage_core::VerificationRunEventContext {
                event_id: format!("ev-{run_id}-settle"),
                origin_runtime_id: state.runtime_id.clone(),
                origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                hlc_timestamp: occurred_at.clone(),
                correlation_id: correlation_id.clone(),
                causation_id: None,
                recorded_at: occurred_at.clone(),
            },
        };
        let effect_ctx = FileWriteReconcileStoreContext {
            workspace_id: &workspace_id,
            runtime_id: &state.runtime_id,
            runtime_incarnation_id: &state.local_incarnation_id,
            request_id_prefix: &format!("begin-verify-{}", parked.approval_id),
            effect_id: &effect.effect_id,
            at: &occurred_at,
            correlation_id: &correlation_id,
            observation_evidence_id: None,
        };
        settle_file_write_verification_run_in_store(
            &state.store,
            &effect_store,
            &run_ctx,
            &effect_ctx,
            outcome,
            verified_evidence,
        )
        .map_err(|error| format!("verification settle failed: {error:?}"))?;
    }

    // Completion finalization: the tx itself re-checks every mandatory
    // criterion Passed, no nonterminal Attempts/Effects, and no pending
    // Approvals before completing VERIFYING steps and the Task.
    let task_after = state
        .store
        .get_task(&workspace_id, &task_id)
        .map_err(|error| format!("task reload for completion failed: {error:?}"))?
        .ok_or_else(|| "task missing for completion".to_owned())?;
    let mut steps_after = state
        .store
        .list_steps(&workspace_id, &task_id, Some(plan_revision))
        .map_err(|error| format!("step reload for completion failed: {error:?}"))?;
    steps_after.sort_by(|left, right| left.step_id.cmp(&right.step_id));
    let step_events: Vec<EventDraft> = steps_after
        .iter()
        .filter(|step| step.status == "VERIFYING")
        .map(|step| {
            let mut event =
                event("complete-step", "Step", &step.step_id, step.version + 1);
            event.payload = serde_json::json!({
                "step_id": step.step_id,
                "task_id": task_id,
                "from": "VERIFYING",
                "to": "COMPLETED",
                "reason_code": "CRITERIA_VERIFIED",
                "aggregate_version": step.version + 1,
            });
            event
        })
        .collect();
    let mut task_completion_event = event(
        "complete-task",
        "Task",
        &task_id,
        task_after.task.version + 1,
    );
    task_completion_event.payload = serde_json::json!({
        "task_id": task_id,
        "from": "VERIFYING",
        "to": "COMPLETED",
        "reason_code": "ALL_CRITERIA_VERIFIED",
        "aggregate_version": task_after.task.version + 1,
    });
    attempts_store
        .complete_verifying_task(storage_core::CompleteVerifyingTaskCommit {
            workspace_id: workspace_id.clone(),
            principal_id: parked.owner_principal_id.clone(),
            request_id: format!("complete-verify-{}", parked.approval_id),
            request_payload: serde_json::json!({ "effect_id": effect.effect_id }),
            task_id: task_id.clone(),
            expected_task_version: task_after.task.version,
            occurred_at: occurred_at.clone(),
            step_events,
            task_event: task_completion_event,
        })
        .map_err(|error| format!("complete verifying task failed: {error:?}"))?;
    Ok(())
}

async fn recover_task_step(
    State(state): State<TaskAttemptApiState>,
    Path((task_id, step_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return response;
    }
    let request_id = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expected_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !valid_task_id(&task_id) || !valid_task_id(&step_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task or Step identifier is invalid",
        );
    }
    // Fence on Task version before reconcile; step_id scopes Effect selection.
    match state.store.read_task_version(&workspace_id, &task_id) {
        Ok(Some(version)) if version == expected_version => {}
        Ok(Some(_)) => {
            return operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "Task version does not match If-Match",
            );
        }
        Ok(None) => {
            return operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable");
        }
        Err(_) => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Task is unavailable",
            );
        }
    }
    // Prefer confined WorkspaceRoot re-observe + FileWriteVerifier when the Runtime
    // can reopen an identity-checked root. Missing/stale roots stay Unavailable →
    // AMBIGUOUS / INCONCLUSIVE (never invent OBSERVED/VERIFIED).
    let runtime_id = state.runtime_id.clone();
    let incarnation_id = state.local_incarnation_id.clone();
    let owner_principal_id = state.principal_id.clone();
    let runtime_identity = state.runtime_identity.clone();
    let recover_task_id = task_id.clone();
    let recover_step_id = step_id.clone();
    let recovered = match tokio::task::spawn_blocking(move || {
        use crate::task_effect_reconciler::{
            FileWriteDigestObservation, FileWriteReconcileStoreContext,
            FileWriteVerificationOutcome, FileWriteVerificationRunContext,
            effect_awaits_digest_reconcile, file_write_verified_evidence,
            observe_confined_file_write, reconcile_file_write_effect_in_store,
            settle_commit_for_file_write_outcome, settle_file_write_verification_run_in_store,
            verify_confined_file_write,
        };
        use domain_effects::{EffectState, VerificationRunStatus};
        use storage_core::{
            EffectEvidenceStore, StepAttemptStore, VerificationRunActor,
            VerificationRunEventContext, VerificationRunStore,
        };
        let effect_store = storage_sqlite::SqliteEffectEvidenceStore::new(state.store.clone());
        let verification_store = state.store.clone();
        let step_attempt_ids: std::collections::HashSet<String> =
            match storage_sqlite::SqliteStepAttemptStore::new(state.store.clone())
                .list_step_attempts(&workspace_id, &recover_task_id, 50)
            {
                Ok(attempts) => attempts
                    .into_iter()
                    .filter(|attempt| attempt.step_id == recover_step_id)
                    .map(|attempt| attempt.attempt_id)
                    .collect(),
                Err(storage_core::StoreError::NotFound) => std::collections::HashSet::new(),
                Err(error) => {
                    return Err(format!("Attempt list could not be read: {error}"));
                }
            };
        let effects = match effect_store.list_effects(&workspace_id, &recover_task_id, 50) {
            Ok(effects) => effects,
            Err(storage_core::StoreError::NotFound) => Vec::new(),
            Err(error) => {
                return Err(format!("Effect list could not be read: {error}"));
            }
        };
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
        let mut recovered = Vec::new();
        let mut any_confined = false;
        for effect in effects {
            // Path `{step_id}` scopes recovery to Attempts for that Step only.
            if !step_attempt_ids.contains(&effect.attempt_id) {
                continue;
            }
            if !effect_awaits_digest_reconcile(effect.state) {
                continue;
            }
            let prior_state = effect.state.as_str().to_owned();
            let (observation, observed_digest) = match try_open_confined_file_replacement_target(
                &state.store,
                &owner_principal_id,
                &workspace_id,
                &runtime_id,
                &incarnation_id,
                runtime_identity.as_ref(),
                &effect,
            ) {
                Some((confined, parsed)) => {
                    any_confined = true;
                    let (observation, digest) = observe_confined_file_write(
                        &confined,
                        &parsed.content_digest,
                        &parsed.base_revision_digest,
                    );
                    (observation, digest)
                }
                None => (FileWriteDigestObservation::Unavailable, None),
            };
            let ctx = FileWriteReconcileStoreContext {
                workspace_id: &workspace_id,
                runtime_id: &runtime_id,
                runtime_incarnation_id: &incarnation_id,
                request_id_prefix: &request_id,
                effect_id: &effect.effect_id,
                at: &recorded_at,
                correlation_id: &request_id,
                observation_evidence_id: None,
            };
            match reconcile_file_write_effect_in_store(
                &effect_store,
                &ctx,
                observation,
                observed_digest.as_deref(),
            ) {
                Ok(updated) => {
                    recovered.push(json!({
                        "effect_id": updated.effect_id,
                        "prior_state": prior_state,
                        "state": updated.state.as_str(),
                        "observation": match observation {
                            FileWriteDigestObservation::MatchApproved => "MATCH_APPROVED",
                            FileWriteDigestObservation::MatchBase => "MATCH_BASE",
                            FileWriteDigestObservation::Other => "OTHER",
                            FileWriteDigestObservation::Unavailable => "UNAVAILABLE",
                        },
                    }));
                }
                Err(error) => {
                    return Err(format!(
                        "Effect {} reconcile refused: {error}",
                        effect.effect_id
                    ));
                }
            }
        }
        // Settle RUNNING VerificationRuns. With a confined root + OBSERVED Effect,
        // ConfinedFileWriteVerifier may Pass→VERIFIED; otherwise INCONCLUSIVE.
        let runs = match verification_store.list_verification_runs(
            &owner_principal_id,
            &workspace_id,
            &recover_task_id,
            None,
            None,
            50,
        ) {
            Ok(runs) => runs,
            Err(storage_core::StoreError::NotFound) => Vec::new(),
            Err(error) => {
                return Err(format!("VerificationRun list could not be read: {error}"));
            }
        };
        let mut settled_runs = Vec::new();
        for run in runs {
            if run.status != VerificationRunStatus::Running {
                continue;
            }
            let run_ctx = FileWriteVerificationRunContext {
                workspace_id: workspace_id.clone(),
                actor: VerificationRunActor {
                    owner_principal_id: owner_principal_id.clone(),
                    verifier_service_id: run.verifier_kind.clone(),
                },
                request_id: format!("{}:verification:{}", request_id, run.verification_run_id),
                verification_run_id: run.verification_run_id.clone(),
                expected_version: run.version,
                event: VerificationRunEventContext {
                    event_id: format!("{}:verification:{}", request_id, run.verification_run_id),
                    origin_runtime_id: runtime_id.clone(),
                    origin_runtime_incarnation_id: incarnation_id.clone(),
                    hlc_timestamp: recorded_at.clone(),
                    correlation_id: request_id.clone(),
                    causation_id: None,
                    recorded_at: recorded_at.clone(),
                },
            };
            let observed = effect_store
                .list_effects(&workspace_id, &recover_task_id, 50)
                .unwrap_or_default()
                .into_iter()
                .find(|effect| matches!(effect.state, EffectState::Observed));
            let Some(observed) = observed else {
                let commit = settle_commit_for_file_write_outcome(
                    &run_ctx,
                    FileWriteVerificationOutcome::InconclusiveInputUnavailable,
                    Vec::new(),
                )
                .map_err(|error| format!("VerificationRun settle commit refused: {error}"))?;
                let settled = verification_store
                    .settle_verification_run(commit)
                    .map_err(|error| format!("VerificationRun settle refused: {error}"))?;
                settled_runs.push(json!({
                    "verification_run_id": settled.run.verification_run_id,
                    "status": settled.run.status.as_str(),
                    "failure_code": "INPUT_UNAVAILABLE",
                }));
                continue;
            };
            let (outcome, verified_evidence) = match try_open_confined_file_replacement_target(
                &state.store,
                &owner_principal_id,
                &workspace_id,
                &runtime_id,
                &incarnation_id,
                runtime_identity.as_ref(),
                &observed,
            ) {
                Some((confined, parsed)) => {
                    any_confined = true;
                    let (outcome, evidence) =
                        verify_confined_file_write(&confined, &parsed.content_digest, &recorded_at);
                    let evidence_rows = match (outcome, evidence) {
                        (FileWriteVerificationOutcome::Passed, Some(evidence)) => {
                            vec![file_write_verified_evidence(
                                &format!("{}:evidence:{}", request_id, run.verification_run_id),
                                &recover_task_id,
                                &observed.effect_id,
                                &run.verification_run_id,
                                &evidence.content_digest,
                                &recorded_at,
                                &run.verifier_kind,
                            )]
                        }
                        _ => Vec::new(),
                    };
                    (outcome, evidence_rows)
                }
                None => (
                    FileWriteVerificationOutcome::InconclusiveInputUnavailable,
                    Vec::new(),
                ),
            };
            let effect_ctx = FileWriteReconcileStoreContext {
                workspace_id: &workspace_id,
                runtime_id: &runtime_id,
                runtime_incarnation_id: &incarnation_id,
                request_id_prefix: &request_id,
                effect_id: &observed.effect_id,
                at: &recorded_at,
                correlation_id: &request_id,
                observation_evidence_id: None,
            };
            match settle_file_write_verification_run_in_store(
                &verification_store,
                &effect_store,
                &run_ctx,
                &effect_ctx,
                outcome,
                verified_evidence,
            ) {
                Ok((settled, effect)) => {
                    let failure_code = match outcome {
                        FileWriteVerificationOutcome::Passed => None,
                        FileWriteVerificationOutcome::FailedIntegrity => Some("INTEGRITY_FAILURE"),
                        FileWriteVerificationOutcome::InconclusiveInputUnavailable => {
                            Some("INPUT_UNAVAILABLE")
                        }
                        FileWriteVerificationOutcome::InconclusiveTimeout => Some("TIMEOUT"),
                    };
                    settled_runs.push(json!({
                        "verification_run_id": settled.run.verification_run_id,
                        "status": settled.run.status.as_str(),
                        "failure_code": failure_code,
                        "effect_id": effect.effect_id,
                        "effect_state": effect.state.as_str(),
                    }));
                }
                Err(error) => {
                    return Err(format!(
                        "VerificationRun {} settle refused: {error}",
                        run.verification_run_id
                    ));
                }
            }
        }
        // Completion finalization: when every mandatory criterion passed and
        // nothing nonterminal remains, complete VERIFYING steps and the Task.
        // Best-effort: failures leave the Task VERIFYING for the next pass and
        // never mask the reconcile results above.
        {
            use storage_core::{StepAttemptStore as _, TaskStore as _};
            let attempts_store =
                storage_sqlite::SqliteStepAttemptStore::new(verification_store.clone());
            if let Ok(Some(task_now)) =
                verification_store.get_task(&workspace_id, &recover_task_id)
            {
                if task_now.task.status == "VERIFYING" {
                    if let Some(plan_revision) = task_now.task.current_plan_revision {
                        if let Ok(mut steps_now) = verification_store.list_steps(
                            &workspace_id,
                            &recover_task_id,
                            Some(plan_revision),
                        ) {
                            steps_now.sort_by(|left, right| left.step_id.cmp(&right.step_id));
                            let step_events: Vec<EventDraft> = steps_now
                                .iter()
                                .filter(|step| step.status == "VERIFYING")
                                .map(|step| EventDraft {
                                    event_id: format!(
                                        "ev-complete-verify-{request_id}-{}",
                                        step.step_id
                                    ),
                                    workspace_id: workspace_id.clone(),
                                    entity_type: "Step".to_owned(),
                                    entity_id: step.step_id.clone(),
                                    origin_runtime_id: runtime_id.clone(),
                                    entity_revision: step.version + 1,
                                    hlc_timestamp: recorded_at.clone(),
                                    correlation_id: request_id.clone(),
                                    causation_id: None,
                                    schema_version: 1,
                                    event_type: "step.status.changed.v1".to_owned(),
                                    payload: json!({
                                        "step_id": step.step_id,
                                        "task_id": recover_task_id,
                                        "from": "VERIFYING",
                                        "to": "COMPLETED",
                                        "reason_code": "CRITERIA_VERIFIED",
                                        "aggregate_version": step.version + 1,
                                    }),
                                    recorded_at: recorded_at.clone(),
                                })
                                .collect();
                            let task_event = EventDraft {
                                event_id: format!("ev-complete-verify-{request_id}-task"),
                                workspace_id: workspace_id.clone(),
                                entity_type: "Task".to_owned(),
                                entity_id: recover_task_id.clone(),
                                origin_runtime_id: runtime_id.clone(),
                                entity_revision: task_now.task.version + 1,
                                hlc_timestamp: recorded_at.clone(),
                                correlation_id: request_id.clone(),
                                causation_id: None,
                                schema_version: 1,
                                event_type: "task.status.changed.v1".to_owned(),
                                payload: json!({
                                    "task_id": recover_task_id,
                                    "from": "VERIFYING",
                                    "to": "COMPLETED",
                                    "reason_code": "ALL_CRITERIA_VERIFIED",
                                    "aggregate_version": task_now.task.version + 1,
                                }),
                                recorded_at: recorded_at.clone(),
                            };
                            let _ = attempts_store.complete_verifying_task(
                                storage_core::CompleteVerifyingTaskCommit {
                                    workspace_id: workspace_id.clone(),
                                    principal_id: owner_principal_id.clone(),
                                    request_id: format!("complete-verify-{request_id}"),
                                    request_payload: json!({ "recovery": true }),
                                    task_id: recover_task_id.clone(),
                                    expected_task_version: task_now.task.version,
                                    occurred_at: recorded_at.clone(),
                                    step_events,
                                    task_event,
                                },
                            );
                        }
                    }
                }
            }
        }
        Ok(json!({
            "effects": recovered,
            "verification_runs": settled_runs,
            "observation": if any_confined { "CONFINED" } else { "UNAVAILABLE" },
        }))
    })
    .await
    {
        Ok(Ok(recovered)) => recovered,
        Ok(Err(message)) => {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Step recovery could not reconcile unsettled Effects",
                Some(json!({ "reason": message })),
            );
        }
        Err(_) => {
            return operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Step recovery worker failed",
            );
        }
    };
    (
        StatusCode::OK,
        Json(json!({
            "task_id": task_id,
            "step_id": step_id,
            "recovered_effects": recovered.get("effects").cloned().unwrap_or_else(|| json!([])),
            "settled_verification_runs": recovered
                .get("verification_runs")
                .cloned()
                .unwrap_or_else(|| json!([])),
            "observation": recovered
                .get("observation")
                .cloned()
                .unwrap_or_else(|| json!("UNAVAILABLE")),
        })),
    )
        .into_response()
}

