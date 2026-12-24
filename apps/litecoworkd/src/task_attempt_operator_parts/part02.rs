/// Validate that owner Accept refers to the exact current proposal, then fail closed
/// until trusted planning/isolation admission and atomic acceptance are integrated.
pub(super) async fn submit_task_plan(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<SubmitTaskPlanBody>, axum::extract::rejection::JsonRejection>,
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
    let expected_task_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Submit plan body is invalid",
            );
        }
    };
    if body.task_spec_revision == 0
        || !valid_proposal_digest(&body.proposal_digest)
        || body.steps.is_empty()
        || body.steps.len() > 100
        || body
            .reason_for_revision
            .as_ref()
            .is_some_and(|reason| reason.chars().count() > 8192)
    {
        return operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Submit plan fields are invalid",
        );
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);

    // P0-06: the authoritative staged proposal is the SQLite v41 row (the
    // former Runtime-local JSON file is no longer read here). Exact replay
    // is resolved inside the acceptance transaction before consume checks.
    let proposal_store = storage_sqlite::SqlitePendingPlanProposalStore::new(state.store.clone());
    let (proposal, require_isolation) = match tokio::task::spawn_blocking({
        let store = proposal_store.clone();
        let workspace_id = workspace_id.clone();
        let task_id = task_id.clone();
        move || {
            use storage_core::PendingPlanProposalStore;
            (
                store.get_pending_plan_proposal(&workspace_id, &task_id, now_ms),
                store.get_staged_plan_proposal_record(&workspace_id, &task_id),
            )
        }
    })
    .await
    {
        Ok((Ok(Some(proposal)), _)) => (proposal, true),
        // Replay fallback: no current STAGED row, but a staged record exists
        // (consumed or expired). Let the acceptance transaction decide: an
        // exact replay returns its receipt before consume checks; anything
        // else conflicts there. Isolation pre-check is skipped only on this
        // path because a replay commits no new state.
        Ok((Ok(None), Ok(Some(record)))) => (record, false),
        Ok((Ok(None), Ok(None))) => {
            return operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Pending plan proposal is missing or expired; refresh it before Accept",
            );
        }
        _ => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Pending plan proposal could not be verified",
            );
        }
    };
    if !submitted_plan_matches_record(&proposal, &body) {
        return operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "The reviewed plan has changed; refresh and review the current proposal before Accept",
        );
    }

    // Isolation admission stays a hard gate (P0-01): a current ENFORCED
    // attestation for this Task on this Runtime incarnation must exist.
    // The acceptance transaction additionally revalidates the producer
    // session, Task/spec versions and ownership at commit time. Skipped
    // only on the consumed/expired-record fallback above (replay can
    // commit nothing new; non-replays conflict inside the transaction).
    let isolation_ready = !require_isolation
        || match state.isolation_store.as_ref() {
            Some(isolation_store) => {
                let lookup_workspace = workspace_id.clone();
                let lookup_task = task_id.clone();
                match tokio::task::spawn_blocking({
                    let isolation_store = Arc::clone(isolation_store);
                    move || {
                        isolation_store.find_current_for_task(
                            &lookup_workspace,
                            &lookup_task,
                            now_ms,
                        )
                    }
                })
                .await
                {
                    Ok(Ok(Some(attestation))) => {
                        attestation.runtime_id == state.runtime_id
                            && attestation.workspace_id == workspace_id
                            && attestation.task_id == task_id
                            && crate::agents::planning_isolation_admission_proof(
                                &attestation,
                                now_ms,
                            )
                            .is_some()
                    }
                    _ => false,
                }
            }
            None => false,
        };
    if !isolation_ready {
        return operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Plan submission requires a current ENFORCED IsolationAttestation for this Task",
        );
    }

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
    let correlation_id = idempotent_id("corr", &state.principal_id, &request_id, "submit-plan");
    let step_ids: Vec<String> = proposal
        .steps
        .iter()
        .map(|step| idempotent_id("step", &state.principal_id, &request_id, &step.logical_key))
        .collect();
    let plan_revision = storage_core::PlanRevisionRecord {
        task_id: task_id.clone(),
        revision: 1,
        task_spec_revision: body.task_spec_revision,
        produced_by_agent_session_id: proposal.agent_session_id.clone(),
        produced_by_attempt_id: None,
        steps: proposal.steps.clone(),
        reason_for_revision: body.reason_for_revision.clone(),
        created_at: recorded_at.clone(),
    };
    let materialized_steps: Vec<storage_core::StepRecord> = proposal
        .steps
        .iter()
        .zip(&step_ids)
        .map(|(step, step_id)| storage_core::StepRecord {
            step_id: step_id.clone(),
            task_id: task_id.clone(),
            plan_revision: 1,
            logical_key: Some(step.logical_key.clone()),
            title: step.title.clone(),
            objective: step.objective.clone(),
            dependencies: step.depends_on_logical_keys.clone(),
            required_capabilities: step.required_capabilities.clone(),
            acceptance_criteria: step.acceptance_criteria.clone(),
            status: "READY".to_owned(),
            current_attempt_id: None,
            created_at: recorded_at.clone(),
            updated_at: recorded_at.clone(),
            version: 1,
        })
        .collect();
    let draft = |suffix: &str| EventDraft {
        event_id: idempotent_id("event", &state.principal_id, &request_id, suffix),
        workspace_id: workspace_id.clone(),
        entity_type: String::new(),
        entity_id: String::new(),
        origin_runtime_id: state.runtime_id.clone(),
        entity_revision: 0,
        hlc_timestamp: recorded_at.clone(),
        correlation_id: correlation_id.clone(),
        causation_id: None,
        schema_version: 1,
        event_type: String::new(),
        payload: serde_json::json!({}),
        recorded_at: recorded_at.clone(),
    };
    let mut plan_event = draft("plan");
    plan_event.entity_type = "Task".to_owned();
    plan_event.entity_id = task_id.clone();
    plan_event.entity_revision = expected_task_version.saturating_add(1);
    plan_event.event_type = "task.plan.revised.v1".to_owned();
    plan_event.payload = serde_json::json!({
        "task_id": task_id,
        "revision": 1,
        "task_spec_revision": body.task_spec_revision,
        "produced_by_agent_session_id": proposal.agent_session_id,
        "step_ids": step_ids,
        "aggregate_version": expected_task_version.saturating_add(1),
    });
    let step_events: Vec<EventDraft> = materialized_steps
        .iter()
        .zip(&proposal.steps)
        .map(|(step, planned)| {
            let mut event = draft(&format!("step-{}", planned.logical_key));
            event.entity_type = "Step".to_owned();
            event.entity_id = step.step_id.clone();
            event.entity_revision = 1;
            event.event_type = "step.created.v1".to_owned();
            event.payload = serde_json::json!({
                "step_id": step.step_id,
                "task_id": step.task_id,
                "plan_revision": 1,
                "logical_key": planned.logical_key,
                "dependencies": planned.depends_on_logical_keys,
            });
            event
        })
        .collect();
    let request_payload = serde_json::json!({
        "proposal_digest": body.proposal_digest,
        "task_spec_revision": body.task_spec_revision,
        "steps": serde_json::to_value(&proposal.steps).unwrap_or(serde_json::Value::Null),
        "reason_for_revision": body.reason_for_revision,
    });
    let commit = storage_core::PlanAcceptanceCommit {
        principal_id: state.principal_id.clone(),
        request_id: request_id.clone(),
        request_payload,
        workspace_id: workspace_id.clone(),
        task_id: task_id.clone(),
        expected_task_version,
        expected_task_spec_revision: body.task_spec_revision,
        plan_revision,
        materialized_steps,
        plan_event,
        step_events,
    };
    let consume = storage_core::ConsumePendingPlanProposal {
        proposal_digest: proposal.proposal_digest.clone(),
        task_spec_revision: proposal.task_spec_revision,
        agent_session_id: proposal.agent_session_id.clone(),
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        now_ms,
        request_id: request_id.clone(),
    };
    let producer_session_id = proposal.agent_session_id.clone();
    let settle_workspace = workspace_id.clone();
    let settle_task = task_id.clone();
    let settle_runtime = state.runtime_id.clone();
    let settle_incarnation = state.local_incarnation_id.clone();
    let settle_correlation = correlation_id.clone();
    let settle_recorded_at = recorded_at.clone();
    let settle_request = request_id.clone();
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || {
        use storage_core::TaskStore;
        let accepted = store.accept_initial_plan_with_proposal(commit, consume)?;
        // Best-effort producer settle: acceptance already committed, so a
        // settle failure leaves the session for startup recovery instead of
        // failing the owner's Accept.
        if let Ok(Some(session)) = store.get_agent_session(&settle_workspace, &producer_session_id) {
            let occurred = settle_recorded_at.clone();
            let _ = store.settle_task_planning_session(storage_core::SettleTaskPlanningSession {
                workspace_id: settle_workspace.clone(),
                agent_session_id: producer_session_id.clone(),
                expected_version: session.version,
                occurred_at: occurred.clone(),
                outcome: "CLOSED".to_owned(),
                event: EventDraft {
                    event_id: format!("event-{settle_request}-producer-closed"),
                    workspace_id: settle_workspace.clone(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: producer_session_id.clone(),
                    origin_runtime_id: settle_runtime.clone(),
                    entity_revision: session.version.saturating_add(1),
                    hlc_timestamp: occurred.clone(),
                    correlation_id: settle_correlation.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.closed.v1".to_owned(),
                    payload: serde_json::json!({
                        "agent_session_id": producer_session_id,
                        "scope": {"kind":"TASK_PLANNING", "task_id":settle_task},
                        "agent_binding_id": session.agent_binding_id,
                        "endpoint_id": session.endpoint_id,
                        "runtime_id": settle_runtime,
                        "runtime_incarnation_id": settle_incarnation,
                        "task_spec_revision": session.task_spec_revision,
                        "session_state": "CLOSED",
                        "reported_at": occurred,
                    }),
                    recorded_at: occurred,
                },
            });
        }
        Ok(accepted)
    })
    .await
    {
        Ok(Ok(accepted)) => (
            StatusCode::CREATED,
            axum::Json(serde_json::to_value(&accepted).unwrap_or(serde_json::Value::Null)),
        )
            .into_response(),
        Ok(Err(storage_core::StoreError::Conflict { .. }))
        | Ok(Err(storage_core::StoreError::Invalid(_))) => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Plan could not be accepted against the current proposal; refresh and review before retrying",
        ),
        Ok(Err(storage_core::StoreError::NotFound)) => {
            operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
        }
        Ok(Err(_)) => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Plan acceptance could not be committed",
        ),
        Err(_) => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Plan acceptance worker failed",
        ),
    }
}

async fn list_task_attempts(
    State(state): State<TaskAttemptApiState>,
    Path(task_id): Path<String>,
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
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    let attempts = match tokio::task::spawn_blocking(move || {
        use storage_core::StepAttemptStore;
        storage_sqlite::SqliteStepAttemptStore::new(state.store).list_step_attempts(
            &workspace_id,
            &task_id,
            50,
        )
    })
    .await
    {
        Ok(Ok(attempts)) => attempts,
        // Absent Task: honest empty page (no fabricated Attempt rows).
        Ok(Err(storage_core::StoreError::NotFound)) => Vec::new(),
        Ok(Err(_)) => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt list could not be read",
            );
        }
        Err(_) => {
            return operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Attempt list worker failed",
            );
        }
    };
    Json(attempts).into_response()
}

async fn admit_task_attempt(
    State(state): State<TaskAttemptApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<AdmitTaskAttemptBody>, axum::extract::rejection::JsonRejection>,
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
    let expected_task_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Admit Attempt body is invalid",
            );
        }
    };
    if body.plan_revision == 0 || body.step_id.is_empty() || body.step_id.len() > 200 {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Admit Attempt request fields are invalid",
        );
    }
    let Some(isolation_store) = state.isolation_store.as_ref() else {
        return operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires a current IsolationAttestation from a held Environment",
        );
    };
    match tokio::task::spawn_blocking({
        let store = state.store.clone();
        let isolation_store = Arc::clone(isolation_store);
        let preparation_journal = state.preparation_journal.clone();
        let principal_id = state.principal_id.clone();
        let runtime_id = state.runtime_id.clone();
        let local_incarnation_id = state.local_incarnation_id.clone();
        let workspace_id = workspace_id.clone();
        let task_id = task_id.clone();
        let step_id = body.step_id.clone();
        let plan_revision = body.plan_revision;
        move || {
            admit_task_attempt_blocking(
                store,
                isolation_store,
                preparation_journal,
                principal_id,
                runtime_id,
                local_incarnation_id,
                workspace_id,
                task_id,
                step_id,
                plan_revision,
                request_id,
                expected_task_version,
            )
        }
    })
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(response)) => response,
        Err(_) => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Attempt admission worker failed",
        ),
    }
}

fn admit_task_attempt_blocking(
    store: SqliteWorkspaceStore,
    isolation_store: Arc<crate::environment_isolation::RuntimeLocalIsolationStore>,
    preparation_journal: Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    workspace_id: String,
    task_id: String,
    step_id: String,
    plan_revision: u64,
    request_id: String,
    expected_task_version: u64,
) -> Result<Response, Response> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let attestation = isolation_store
        .find_current_for_task(&workspace_id, &task_id, now_ms)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "IsolationAttestation store could not be read for Attempt admission",
            )
        })?;
    let Some(attestation) = attestation else {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires a prepared ATTEMPT_PRIVATE Environment with a current IsolationAttestation",
        ));
    };
    if attestation.runtime_id != runtime_id {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "IsolationAttestation Runtime does not match this Operator",
        ));
    }
    if attestation.workspace_id != workspace_id || attestation.task_id != task_id {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "IsolationAttestation is not owned by the admitted Task",
        ));
    }
    let environment_store = storage_sqlite::SqliteEnvironmentStore::new(store.clone());
    let environment = environment_store
        .get_environment(&workspace_id, &attestation.environment_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Environment for IsolationAttestation could not be read",
            )
        })?;

    // Prefer the prepared ATTEMPT_PRIVATE Attempt/Environment identity from held-scope
    // preparation so journal, attestation and admit share one Attempt id. Solo prepare may
    // fail to persist Environment (deferred Attempt FK); recover Attempt id from the
    // preparation journal and let admit insert Environment in the same transaction.
    let (attempt_id, prepared_private, environment_durable) = match environment {
        Some(environment) => {
            if environment.status() != domain_environment::environment::EnvironmentStatus::Ready {
                return Err(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt admission requires a READY Environment with a current IsolationAttestation",
                ));
            }
            let owner_task = environment
                .identity()
                .owner
                .task_id
                .as_ref()
                .map(|value| value.as_str());
            if owner_task != Some(task_id.as_str()) {
                return Err(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "IsolationAttestation Environment is not owned by the admitted Task",
                ));
            }
            if environment.identity().runtime_id.as_str() != runtime_id {
                return Err(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "IsolationAttestation Environment Runtime does not match this Operator",
                ));
            }
            let prepared_private = environment.config().sharing_scope
                == domain_environment::environment::EnvironmentSharingScope::AttemptPrivate
                && environment
                    .identity()
                    .owner
                    .attempt_id
                    .as_ref()
                    .is_some_and(|id| !id.as_str().is_empty());
            let attempt_id = if prepared_private {
                environment
                    .identity()
                    .owner
                    .attempt_id
                    .as_ref()
                    .expect("checked AttemptPrivate owner_attempt_id")
                    .as_str()
                    .to_owned()
            } else {
                idempotent_id("attempt", &principal_id, &request_id, "admit-attempt")
            };
            (attempt_id, prepared_private, true)
        }
        None => {
            let journal = preparation_journal.as_ref().ok_or_else(|| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt admission requires the held-scope preparation journal when the Environment row is not yet durable",
                )
            })?;
            let pending = journal.list_pending().map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt admission could not read the held-scope preparation journal",
                )
            })?;
            let intent = pending
                .into_iter()
                .map(|entry| entry.intent)
                .find(|intent| {
                    intent.environment_id == attestation.environment_id
                        && intent.workspace_id == workspace_id
                        && intent.task_id == task_id
                        && intent.runtime_id == runtime_id
                        && intent.runtime_incarnation_id == local_incarnation_id
                })
                .ok_or_else(|| {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "IsolationAttestation Environment is not durable and no matching preparation journal intent exists",
                    )
                })?;
            (intent.attempt_id, true, false)
        }
    };
    let lease_id = idempotent_id("lease", &principal_id, &request_id, "admit-lease");
    let fencing_token_digest =
        sha256_digest(format!("{attempt_id}\0{lease_id}\0{request_id}\0admit-fence").as_bytes());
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
    let correlation_id = idempotent_id("corr", &principal_id, &request_id, "admit-correlation");
    let event = |suffix: &str| storage_core::ExecutionEventContext {
        event_id: idempotent_id("event", &principal_id, &request_id, suffix),
        origin_runtime_id: runtime_id.clone(),
        hlc_timestamp: recorded_at.clone(),
        correlation_id: correlation_id.clone(),
        causation_id: None,
        recorded_at: recorded_at.clone(),
    };
    let placeholder_digest = format!("sha256:{}", "0".repeat(64));
    // When held-scope prepare attested but could not persist Environment (deferred Attempt
    // FK), admission_snapshot must treat this as PENDING_CREATE. That path is selected when
    // both agent_session_id and endpoint_id are present; real ids replace these after the
    // lead endpoint is resolved.
    let (probe_session_id, probe_endpoint_id) = if environment_durable {
        (None, None)
    } else {
        (
            Some(idempotent_id(
                "session",
                &principal_id,
                &request_id,
                "admit-attempt-session",
            )),
            Some("pending-endpoint".to_owned()),
        )
    };
    let probe = storage_core::AdmitStepAttempt {
        workspace_id: workspace_id.clone(),
        owner_principal_id: principal_id.clone(),
        request_id: request_id.clone(),
        task_id: task_id.clone(),
        step_id: step_id.clone(),
        expected_task_version: 1,
        expected_step_version: 1,
        expected_plan_revision: plan_revision,
        expected_task_spec_revision: 1,
        expected_previous_epoch: 0,
        attempt_id: attempt_id.clone(),
        lease_id: lease_id.clone(),
        parent_attempt_id: None,
        delegation_profile_id: None,
        delegation_profile_revision: None,
        capability_grant_ids: vec![],
        failover_class: "SAFE_PORTABLE".to_owned(),
        agent_binding_id: "pending-lead".to_owned(),
        runtime_id: runtime_id.clone(),
        runtime_incarnation_id: local_incarnation_id.clone(),
        environment_id: attestation.environment_id.clone(),
        agent_session_id: probe_session_id,
        endpoint_id: probe_endpoint_id,
        dependency_plan_digest: placeholder_digest.clone(),
        fencing_token_digest: placeholder_digest,
        issuer_key_version: 1,
        lease_duration_ms: 60_000,
        budget_admission_decision_ref: "budget-unsupported".to_owned(),
        expected_budget_reservation_ids: vec![],
        events: storage_core::AttemptAdmissionEvents {
            attempt: event("attempt"),
            lease: event("lease"),
            step: event("step"),
            task_status: None,
            budget: vec![],
        },
    };
    let attempt_store = storage_sqlite::SqliteStepAttemptStore::new(store.clone());
    let probe_snapshot = attempt_store
        .step_attempt_admission_snapshot(&probe)
        .map_err(map_attempt_store_error)?;
    if probe_snapshot.task.version != expected_task_version {
        return Err(operator_error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Task version does not match If-Match",
        ));
    }
    if probe_snapshot.plan.revision != plan_revision || probe_snapshot.step.step_id != step_id {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Admitted Step or PlanRevision does not match the request",
        ));
    }
    // STARTING ATTEMPT_EXECUTION needs an ATTEMPT_PRIVATE Environment. Reuse the
    // prepared row when IsolationAttestation already bound one; otherwise mint a
    // fresh private Environment in the admit transaction.
    let endpoint_id = resolve_lead_endpoint_id(
        &store,
        &principal_id,
        &workspace_id,
        &probe_snapshot.task.lead_agent_binding_id,
        &recorded_at,
    )?;
    let mut command = probe;
    command.agent_binding_id = probe_snapshot.task.lead_agent_binding_id.clone();
    command.attempt_id = attempt_id.clone();
    command.environment_id = if prepared_private {
        attestation.environment_id.clone()
    } else {
        idempotent_id(
            "environment",
            &principal_id,
            &request_id,
            "admit-attempt-private-environment",
        )
    };
    command.agent_session_id = Some(idempotent_id(
        "session",
        &principal_id,
        &request_id,
        "admit-attempt-session",
    ));
    command.endpoint_id = Some(endpoint_id);
    let snapshot = attempt_store
        .step_attempt_admission_snapshot(&command)
        .map_err(map_attempt_store_error)?;
    command.expected_task_version = snapshot.task.version;
    command.expected_step_version = snapshot.step.version;
    command.expected_plan_revision = snapshot.plan.revision;
    command.expected_task_spec_revision = snapshot.plan.task_spec_revision;
    command.expected_previous_epoch = snapshot.latest_step_epoch;
    command.dependency_plan_digest = snapshot.dependency_plan_digest.clone();
    command.fencing_token_digest = fencing_token_digest;
    if snapshot.task.status == "READY" {
        command.events.task_status = Some(event("task-status"));
    }
    let isolation_request = crate::environment_isolation::IsolationAdmissionRequest {
        environment_id: attestation.environment_id.clone(),
        workspace_id: workspace_id.clone(),
        task_id: task_id.clone(),
        runtime_id: runtime_id.clone(),
        runtime_incarnation_id: local_incarnation_id.clone(),
        normalized_policy_digest: attestation.normalized_policy_digest.clone(),
        pinned_input_set_digest: attestation.pinned_input_set_digest.clone(),
        readable_root_set_digest: attestation.readable_root_set_digest.clone(),
        writable_root_set_digest: attestation.writable_root_set_digest.clone(),
        now_ms,
    };
    let committed = crate::task_attempt_service::admit_step_attempt_from_isolation_store(
        attempt_store,
        isolation_store.as_ref(),
        &isolation_request,
        command,
    )
    .map_err(map_attempt_service_error)?;
    // Admit inserts STARTING/PREPARING only. Activate in the same request once a
    // READY/BUSY host can be ensured for the session endpoint so later Invocation
    // create can clear live_agent_session_invocation_authority. Fail closed (503/409)
    // without claiming ACTIVE when host ensure or activation CAS fails.
    let activated_attempt = activate_admitted_attempt_execution_session(
        &store,
        &principal_id,
        &workspace_id,
        &request_id,
        &runtime_id,
        &correlation_id,
        &committed,
    )?;
    let status = if committed.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    let body = json!({
        "attempt": activated_attempt,
        "receipt": {
            "command_id": request_id,
            "entity_ref": format!("attempt:{}", activated_attempt.attempt_id),
            "accepted_at": activated_attempt.created_at,
            "correlation_id": correlation_id,
        }
    });
    Ok((status, Json(body)).into_response())
}

/// After successful Attempt admit, ensure a READY/BUSY host for the session endpoint
/// and CAS STARTING→ACTIVE + PREPARING→RUNNING. Replay-safe when already ACTIVE.
/// On failure leaves STARTING/PREPARING durable and returns 503/409 (fail-closed).
fn activate_admitted_attempt_execution_session(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    request_id: &str,
    runtime_id: &str,
    correlation_id: &str,
    committed: &storage_core::CommittedStepAttempt,
) -> Result<storage_core::AttemptRecord, Response> {
    let Some(session_id) = committed.attempt.agent_session_id.as_ref() else {
        return Ok(committed.attempt.clone());
    };
    let session = store
        .get_agent_session(workspace_id, session_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Admitted Attempt session could not be read for activation",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Admitted Attempt session is missing for activation",
            )
        })?;
    if session.status == "ACTIVE" {
        // Idempotent admit replay after a prior successful activation.
        let mut attempt = committed.attempt.clone();
        attempt.status = AttemptState::Running;
        if attempt.version < 2 {
            attempt.version = 2;
        }
        return Ok(attempt);
    }
    if session.status != "STARTING" || session.scope_kind != "ATTEMPT_EXECUTION" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Admitted Attempt session is not STARTING ATTEMPT_EXECUTION for activation",
        ));
    }
    if committed.attempt.status != AttemptState::Preparing {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Admitted Attempt is not PREPARING for session activation",
        ));
    }

    let occurred_at = {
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
    let host_instance_id = ensure_ready_attempt_execution_host(
        store,
        principal_id,
        workspace_id,
        &session,
        &occurred_at,
    )?;

    let task_id = session.task_id.clone().ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session Task is missing for activation",
        )
    })?;
    let attempt_id = session.attempt_id.clone().ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session Attempt is missing for activation",
        )
    })?;
    let task_spec_revision = session.task_spec_revision.ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session TaskSpec revision is missing for activation",
        )
    })?;
    let expected_session_version = session.version;
    let expected_attempt_version = committed.attempt.version;
    let next_session_version = expected_session_version.checked_add(1).ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session version exhausted before activation",
        )
    })?;
    let next_attempt_version = expected_attempt_version.checked_add(1).ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt version exhausted before activation",
        )
    })?;

    let activation = ActivateAttemptExecutionSession {
        workspace_id: workspace_id.to_owned(),
        agent_session_id: session_id.clone(),
        expected_session_version,
        expected_attempt_version,
        occurred_at: occurred_at.clone(),
        host_instance_id,
        native_session_ref: Some(idempotent_id(
            "native",
            principal_id,
            request_id,
            "admit-attempt-native",
        )),
        session_event: EventDraft {
            event_id: idempotent_id("event", principal_id, request_id, "admit-session-started"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "AgentSession".to_owned(),
            entity_id: session_id.clone(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: next_session_version,
            hlc_timestamp: occurred_at.clone(),
            correlation_id: correlation_id.to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "agent.session.started.v1".to_owned(),
            payload: json!({
                "agent_session_id": session_id,
                "scope": {
                    "kind": "ATTEMPT_EXECUTION",
                    "task_id": task_id,
                    "attempt_id": attempt_id,
                },
                "environment_id": committed.attempt.environment_id,
                "agent_binding_id": session.agent_binding_id,
                "endpoint_id": session.endpoint_id,
                "runtime_id": session.runtime_id,
                "runtime_incarnation_id": session.runtime_incarnation_id,
                "task_spec_revision": task_spec_revision,
                "session_state": "ACTIVE",
                "reported_at": occurred_at,
            }),
            recorded_at: occurred_at.clone(),
        },
        attempt_status_event: EventDraft {
            event_id: idempotent_id("event", principal_id, request_id, "admit-attempt-running"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "Attempt".to_owned(),
            entity_id: attempt_id.clone(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: next_attempt_version,
            hlc_timestamp: occurred_at.clone(),
            correlation_id: correlation_id.to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "attempt.status.changed.v1".to_owned(),
            payload: json!({
                "attempt_id": attempt_id,
                "from": "PREPARING",
                "to": "RUNNING",
                "reason_code": "SESSION_READY",
                "aggregate_version": next_attempt_version,
            }),
            recorded_at: occurred_at,
        },
    };

    let activated =
        crate::task_attempt_service::activate_attempt_execution_session(store, activation)
            .map_err(map_attempt_activation_error)?;
    let mut attempt = committed.attempt.clone();
    attempt.status = AttemptState::Running;
    attempt.version = activated.attempt_version;
    Ok(attempt)
}

/// Resolve or create a READY/BUSY AgentHostInstance for the admitted session endpoint
/// on the current Runtime incarnation (LOCAL_PER_SESSION). Also ensures a local
/// endpoint binding so activation host-readiness checks can pass.
fn ensure_ready_attempt_execution_host(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    session: &storage_core::AgentSessionRecord,
    occurred_at: &str,
) -> Result<String, Response> {
    use storage_core::AgentCatalogStore;

    let binding = store
        .get_agent_binding(principal_id, workspace_id, &session.agent_binding_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not read the lead AgentBinding",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation requires the lead AgentBinding",
            )
        })?;

    if store
        .get_local_endpoint_binding(
            &session.runtime_id,
            &session.runtime_incarnation_id,
            &session.endpoint_id,
            occurred_at,
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not read the local endpoint binding",
            )
        })?
        .is_none()
    {
        store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: session.endpoint_id.clone(),
                runtime_id: session.runtime_id.clone(),
                runtime_incarnation_id: session.runtime_incarnation_id.clone(),
                endpoint_ref: format!("local://{}", session.endpoint_id),
                observed_at: occurred_at.to_owned(),
                expires_at: None,
            })
            .map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt session activation could not ensure a local endpoint binding",
                )
            })?;
    }

    let hosts = store
        .list_agent_host_instances(&session.runtime_id, &session.runtime_incarnation_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not list AgentHostInstances",
            )
        })?;
    if let Some(host) = hosts.iter().find(|host| {
        host.endpoint_id == session.endpoint_id
            && matches!(host.state.as_str(), "READY" | "BUSY")
            && host.agent_profile_id == binding.agent_profile_id
    }) {
        return Ok(host.host_instance_id.clone());
    }

    let host_instance_id = format!("host-{}", session.agent_session_id);
    if let Some(existing) = store
        .get_agent_host_instance(
            &session.runtime_id,
            &session.runtime_incarnation_id,
            &host_instance_id,
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not read the session AgentHostInstance",
            )
        })?
    {
        if existing.endpoint_id == session.endpoint_id && existing.state == "STARTING" {
            store
                .transition_agent_host_instance(
                    &session.runtime_id,
                    &session.runtime_incarnation_id,
                    &host_instance_id,
                    "STARTING",
                    "READY",
                    occurred_at,
                    Some("attempt-admit-host"),
                )
                .map_err(|_| {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Attempt session activation could not mark the AgentHost READY",
                    )
                })?;
            return Ok(host_instance_id);
        }
        if existing.endpoint_id == session.endpoint_id
            && matches!(existing.state.as_str(), "READY" | "BUSY")
        {
            return Ok(host_instance_id);
        }
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session activation found an unusable AgentHostInstance for the session",
        ));
    }

    store
        .create_agent_host_instance(AgentHostInstanceRecord {
            host_instance_id: host_instance_id.clone(),
            runtime_id: session.runtime_id.clone(),
            runtime_incarnation_id: session.runtime_incarnation_id.clone(),
            agent_profile_id: binding.agent_profile_id.clone(),
            endpoint_id: session.endpoint_id.clone(),
            hosting_mode: "LOCAL_PER_SESSION".to_owned(),
            state: "STARTING".to_owned(),
            process_identity_ref: None,
            ownership: "LITECOWORK".to_owned(),
            started_at: occurred_at.to_owned(),
            last_used_at: occurred_at.to_owned(),
            idle_since: None,
        })
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not create an AgentHostInstance",
            )
        })?;
    store
        .transition_agent_host_instance(
            &session.runtime_id,
            &session.runtime_incarnation_id,
            &host_instance_id,
            "STARTING",
            "READY",
            occurred_at,
            Some("attempt-admit-host"),
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not mark the AgentHost READY",
            )
        })?;
    Ok(host_instance_id)
}

fn map_attempt_activation_error(error: crate::task_attempt_service::TaskAttemptError) -> Response {
    match error {
        crate::task_attempt_service::TaskAttemptError::Storage(detail)
            if detail.contains("Conflict") || detail.contains("conflict") =>
        {
            operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt session activation conflicted with durable state",
            )
        }
        _ => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session activation could not complete; session remains STARTING",
        ),
    }
}

