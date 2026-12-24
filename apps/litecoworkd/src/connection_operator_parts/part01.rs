/// Golden write settle fence: CONNECTED + exact APPROVED Needs You digest, then
/// token-resolve proof. Never invents a provider comment. Effect admission and
/// brokered POST remain closed until Attempt-scoped dispatch is mounted.
async fn request_golden_write(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<GoldenWriteBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    let idempotency = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden write body is invalid",
            ));
        }
    };
    let store = SqliteConnectionStore::new(state.store.clone());
    let workspace_for_projection = workspace_id.clone();
    let connection_for_projection = connection_id.clone();
    let projection = match tokio::task::spawn_blocking(move || {
        store.get_connection_projection(&workspace_for_projection, &connection_for_projection)
    })
    .await
    {
        Ok(Ok(record)) => record,
        Ok(Err(storage_core::StoreError::NotFound)) => {
            return no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Connection is unavailable",
            ));
        }
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Connections are unavailable",
            ));
        }
    };
    // Idempotency-bound Invocation id so Approval digests stay stable across
    // Needs You resolve → golden-write settle without inventing provider state.
    let invocation_id = format!("inv_golden_write_{idempotency}");
    let request = crate::capability_broker::GoldenWriteRequest {
        connection_id: projection.connection_id.clone(),
        repository_owner: body.repository_owner,
        repository_name: body.repository_name,
        issue_number: body.issue_number,
        body: body.body,
        invocation_id,
    };
    let required_digest = match crate::capability_broker::golden_write_action_digest(&request) {
        Ok(digest) => digest,
        Err(crate::capability_broker::BrokerError::BodyOverBound)
        | Err(crate::capability_broker::BrokerError::InvalidRepository)
        | Err(crate::capability_broker::BrokerError::InvalidIssueNumber) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden write body or target is invalid",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write digest is unavailable",
            ));
        }
    };
    // Attempt-scoped approvals bind by dispatch target digest (A-80), while
    // conversation approvals bind by golden action digest. Resolve both
    // before policy evaluation so either fence can authorize the attempt path.
    let attempt_approval = {
        use sha2::{Digest, Sha256};
        let target_digest = crate::capability_broker::prepare_golden_write_body(&request)
            .ok()
            .and_then(|tagged| {
                let target = serde_json::json!({
                    "kind": "CONNECTOR_WRITE",
                    "connection_id": projection.connection_id,
                    "repository_owner": request.repository_owner,
                    "repository_name": request.repository_name,
                    "issue_number": request.issue_number,
                    "body_digest": format!("sha256:{}", hex::encode(Sha256::digest(tagged.as_bytes()))),
                });
                serde_json_canonicalizer::to_vec(&target)
                    .ok()
                    .map(|bytes| format!("sha256:{}", hex::encode(Sha256::digest(&bytes))))
            });
        match target_digest {
            Some(target_digest) => {
                let owner_for_attempt = state.principal_id.clone();
                let workspace_for_attempt = workspace_id.clone();
                let approval_store_for_attempt = state.store.clone();
                match tokio::task::spawn_blocking(move || {
                    storage_sqlite::SqliteApprovalStore::new(approval_store_for_attempt)
                        .find_approved_attempt_golden_write_context(
                            &owner_for_attempt,
                            &workspace_for_attempt,
                            "github.issues.comment.create",
                            &target_digest,
                        )
                })
                .await
                {
                    Ok(Ok(value)) => value,
                    Ok(Err(_)) | Err(_) => {
                        return no_store(operator_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "DEPENDENCY_UNAVAILABLE",
                            "Golden write Approval lookup is unavailable",
                        ));
                    }
                }
            }
            None => None,
        }
    };
    let owner_id = state.principal_id.clone();
    let workspace_for_approval = workspace_id.clone();
    let digest_for_approval = required_digest.clone();
    let approval_store = state.store.clone();
    let approved = match tokio::task::spawn_blocking(move || {
        storage_sqlite::SqliteApprovalStore::new(approval_store).find_approved_context_by_action_digest(
            &owner_id,
            &workspace_for_approval,
            &digest_for_approval,
        )
    })
    .await
    {
        Ok(Ok(value)) => value,
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write Approval lookup is unavailable",
            ));
        }
    };
    let trust_policy = crate::trust::PolicyEngine::core_v1();
    let policy_evaluation = crate::trust::evaluate_golden_write_policy(
        &trust_policy,
        &crate::trust::GoldenWritePolicyInput {
            workspace_id: workspace_id.clone(),
            owner_principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
            connection_id: projection.connection_id.clone(),
            connection_status: projection.status.clone(),
            invocation_id: request.invocation_id.clone(),
            action_digest: required_digest.clone(),
            approval_status: (approved.is_some() || attempt_approval.is_some())
                .then_some(crate::trust::ApprovalStatus::Approved),
            execution_method: crate::trust::ExecutionMethod::StructuredApi,
        },
    );
    match policy_evaluation.decision() {
        crate::trust::DecisionKind::Deny => {
            if matches!(
                policy_evaluation.reason_code(),
                crate::trust::ReasonCode::GrantNotActive
                    | crate::trust::ReasonCode::ActivationNotActive
            ) {
                return no_store(operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Connection is not CONNECTED for golden write",
                ));
            }
            return no_store(operator_error(
                StatusCode::FORBIDDEN,
                "POLICY_DENIED",
                "Trust policy denied golden write request",
            ));
        }
        crate::trust::DecisionKind::RequireApproval
            if approved.is_none() && attempt_approval.is_none() => {
            return no_store(operator_error(
                StatusCode::FORBIDDEN,
                "APPROVAL_REQUIRED",
                "Golden write requires exact Needs You Approval for the action digest",
            ));
        }
        crate::trust::DecisionKind::RequireApproval | crate::trust::DecisionKind::Allow => {}
    }
    match crate::capability_broker::authorize_golden_write(
        &projection.status,
        &request,
        (approved.is_some() || attempt_approval.is_some())
            .then_some(required_digest.as_str()),
        false,
    ) {
        Err(crate::capability_broker::BrokerError::ConnectionNotConnected) => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connection is not CONNECTED for golden write",
            ));
        }
        Err(crate::capability_broker::BrokerError::MissingApproval)
        | Err(crate::capability_broker::BrokerError::ApprovalDigestMismatch) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write requires exact Needs You Approval for the action digest",
            ));
        }
        Err(crate::capability_broker::BrokerError::BodyOverBound)
        | Err(crate::capability_broker::BrokerError::InvalidRepository)
        | Err(crate::capability_broker::BrokerError::InvalidIssueNumber) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Golden write body or target is invalid",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write is unavailable",
            ));
        }
        Ok(_) => {}
    }
    // Attempt-scoped approvals (A-80: Task writes require an admitted
    // Environment and effect-bound dispatch) fail closed here until the
    // attempt-scoped Effect admission path is mounted; never claim or POST
    // an attempt-bound approval through the conversation path.
    if let Some((approval_id_bound, task_id_bound, attempt_id)) = attempt_approval
        .clone()
        .or_else(|| {
            approved
                .clone()
                .and_then(|(id, task, att)| att.map(|attempt| (id, task, attempt)))
        })
    {
        return attempt_golden_write_admission(
            &state,
            &projection,
            &request,
            &required_digest,
            &approval_id_bound,
            &task_id_bound,
            &attempt_id,
            &idempotency,
        )
        .await;
    }
    // Approval fence passed. Prove token custody, then atomically claim the single-use
    // Approval under Idempotency-Key deduplication before executing the brokered POST.
    let service = Arc::clone(&state.connection_service);
    let workspace_for_resolve = projection.workspace_id.clone();
    let connection_for_resolve = projection.connection_id.clone();
    match tokio::task::spawn_blocking(move || {
        service.prove_access_token_resolvable(&workspace_for_resolve, &connection_for_resolve)
    })
    .await
    {
        Ok(Ok(())) => {
            let claim_store = state.store.clone();
            let claim_owner = state.principal_id.clone();
            let claim_workspace = workspace_id.clone();
            let claim_digest = required_digest.clone();
            let claim_idempotency = idempotency.clone();
            let claim_now = match time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
            {
                Ok(value) => value,
                Err(_) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Runtime clock is unavailable",
                    ));
                }
            };
            match tokio::task::spawn_blocking(move || {
                storage_sqlite::SqliteApprovalStore::new(claim_store).claim_approved_golden_write(
                    &claim_owner,
                    &claim_workspace,
                    &claim_digest,
                    &claim_idempotency,
                    &claim_now,
                )
            })
            .await
            {
                Ok(Ok(Some(_claimed_approval_id))) => {}
                Ok(Err(storage_core::StoreError::IdempotencyConflict)) => {
                    return no_store(operator_error(
                        StatusCode::CONFLICT,
                        "IDEMPOTENCY_CONFLICT",
                        "Idempotency-Key was already used for a different golden write request",
                    ));
                }
                Ok(Err(storage_core::StoreError::Invalid(ref msg)))
                    if msg == "APPROVAL_ALREADY_CONSUMED" =>
                {
                    return no_store(operator_error(
                        StatusCode::CONFLICT,
                        "APPROVAL_ALREADY_CONSUMED",
                        "Golden write Approval has already been consumed and cannot be replayed",
                    ));
                }
                Ok(Ok(None)) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write requires an unconsumed Needs You Approval for the action digest",
                    ));
                }
                Ok(Err(_)) | Err(_) => {
                    return no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write Approval consumption is unavailable",
                    ));
                }
            }

            let service = Arc::clone(&state.connection_service);
            match service
                .brokered_golden_issue_comment_post(
                    &projection.workspace_id,
                    &request,
                    &required_digest,
                )
                .await
            {
                Ok(result) => no_store(
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "connection_id": result.connection_id,
                            "repository": result.repository,
                            "issue_number": result.issue_number,
                            "operation_id": result.operation_id,
                            "invocation_id": result.invocation_id,
                            "action_digest": result.action_digest,
                            "http_status": result.http_status,
                            "body_bytes": result.body_bytes,
                        })),
                    )
                        .into_response(),
                ),
                Err(crate::connection_service::ConnectError::KeystoreUnavailable)
                | Err(crate::connection_service::ConnectError::Storage(_)) => {
                    no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write token resolve failed during brokered POST",
                    ))
                }
                Err(crate::connection_service::ConnectError::Broker(_)) => {
                    no_store(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Golden write brokered POST is unavailable",
                    ))
                }
                Err(_) => no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write brokered POST failed",
                )),
            }
        }
        Ok(Err(crate::connection_service::ConnectError::KeystoreUnavailable))
        | Ok(Err(crate::connection_service::ConnectError::Storage(_))) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Golden write token resolve failed before Effect admission",
        )),
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Golden write token resolve is unavailable",
        )),
    }
}

/// Attempt-scoped golden write admission (A-80: admitted Environment required).
///
/// Flow: RUNNING Attempt + READY Environment + active connector write grant
/// -> ensure activation -> create Invocation -> propose Effect -> admit
/// dispatch (consumes the exact Approval) -> brokered POST -> effect
/// Acknowledged on success, Ambiguous on transport failure. The approval is
/// consumed by dispatch admission, never by the conversation claim path.
#[allow(clippy::too_many_arguments)]
async fn attempt_golden_write_admission(
    state: &ConnectionsApiState,
    projection: &storage_sqlite::ConnectionProjection,
    request: &crate::capability_broker::GoldenWriteRequest,
    required_digest: &str,
    approval_id: &str,
    task_id: &str,
    attempt_id: &str,
    idempotency: &str,
) -> Response {
    use sha2::{Digest, Sha256};
    use storage_core::{
        EffectEvidenceStore as _, EnvironmentStore as _, StepAttemptStore as _, TaskStore as _,
    };
    use storage_sqlite::{
        SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore, SqliteEnvironmentStore,
        SqliteStepAttemptStore,
    };

    let workspace_id = projection.workspace_id.clone();
    let connection_id = projection.connection_id.clone();
    let now = match time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
    {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Runtime clock is unavailable",
            ));
        }
    };
    let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let canonical_digest = |value: &serde_json::Value| -> Option<String> {
        serde_json_canonicalizer::to_vec(value)
            .ok()
            .map(|bytes| digest_hex(&bytes))
    };

    // Attempt + Environment + lease pins.
    let attempts_store = SqliteStepAttemptStore::new(state.store.clone());
    let attempt = match attempts_store.get_step_attempt(&workspace_id, task_id, attempt_id) {
        Ok(Some(attempt)) => attempt,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Attempt is unavailable for golden write",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt lookup is unavailable for golden write",
            ));
        }
    };
    if attempt.status != storage_core::AttemptState::Running {
        return no_store(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt is not RUNNING for golden write",
        ));
    }
    let environment_store = SqliteEnvironmentStore::new(state.store.clone());
    let environment = match environment_store.get_environment(&workspace_id, &attempt.environment_id)
    {
        Ok(Some(environment)) => environment,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt Environment is not admitted for golden write",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt Environment lookup is unavailable for golden write",
            ));
        }
    };
    if !matches!(
        environment.status(),
        domain_environment::environment::EnvironmentStatus::Ready
            | domain_environment::environment::EnvironmentStatus::Busy
    ) {
        return no_store(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt Environment is not READY for golden write",
        ));
    }
    let lease_id = match attempt.execution_lease_id.as_deref() {
        Some(lease_id) => lease_id.to_owned(),
        None => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt has no ExecutionLease for golden write",
            ));
        }
    };
    let lease = match attempts_store.get_execution_lease(&workspace_id, task_id, &lease_id) {
        Ok(Some(lease)) => lease,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt ExecutionLease is unavailable for golden write",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt ExecutionLease lookup is unavailable for golden write",
            ));
        }
    };
    if lease.state != storage_core::ExecutionLeaseState::Active {
        return no_store(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt ExecutionLease is not ACTIVE for golden write",
        ));
    }
    let fence = storage_core::EffectFenceBinding {
        lease_id: lease.lease_id.clone(),
        epoch: lease.epoch,
        fencing_token_digest: lease.fencing_token_digest.clone(),
    };

    // Connector write grant (attempt-scoped).
    let connection_store = storage_sqlite::SqliteConnectionStore::new(state.store.clone());
    let grant = match connection_store.find_active_connector_write_grant(
        &workspace_id,
        &connection_id,
        task_id,
        attempt_id,
        &request.repository_owner,
        &request.repository_name,
        &now,
    ) {
        Ok(Some(grant)) => grant,
        Ok(None) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write requires an active connector write grant",
            ));
        }
        Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write grant lookup is unavailable",
            ));
        }
    };
    let capability_ref: serde_json::Value =
        match serde_json::from_str::<serde_json::Value>(&grant.capability_ref_json) {
            Ok(value) if value.is_object() => value,
            _ => {
                return no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write grant CapabilityRef is unavailable",
                ));
            }
        };

    // Token custody proof before any admission write (matches conversation order).
    let service = Arc::clone(&state.connection_service);
    let ws_prove = workspace_id.clone();
    let conn_prove = connection_id.clone();
    match tokio::task::spawn_blocking(move || {
        service.prove_access_token_resolvable(&ws_prove, &conn_prove)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(crate::connection_service::ConnectError::KeystoreUnavailable))
        | Ok(Err(crate::connection_service::ConnectError::Storage(_))) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write token resolve failed before Effect admission",
            ));
        }
        Ok(Err(_)) | Err(_) => {
            return no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write token resolve is unavailable",
            ));
        }
    }

    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    let effect_id = format!("eff_golden_write_{idempotency}");
    let activation_id = format!("act_golden_write_{idempotency}");
    let invocation_id = request.invocation_id.clone();
    let correlation_id = format!("corr-golden-write-{idempotency}");
    let invocation_event_id = format!("event-golden-write-create-{idempotency}");
    let effect_event_id = format!("event-golden-write-effect-{idempotency}");
    let approval_use_event_id = format!("event-golden-write-use-{idempotency}");
    let operation = "github.issues.comment.create";

    // Ensure activation -> create invocation -> propose effect -> admit.
    let admission = (|| -> Result<(String, u64), Response> {
        let ensured = dispatch_store
            .ensure_attempt_capability_activation(
                storage_core::EnsureAttemptCapabilityActivationCommit {
                    workspace_id: workspace_id.clone(),
                    runtime_id: state.runtime_id.clone(),
                    runtime_incarnation_id: state.local_incarnation_id.clone(),
                    request_id: format!("golden-write-ensure:{idempotency}"),
                    activation_id: activation_id.clone(),
                    task_id: task_id.to_owned(),
                    attempt_id: attempt_id.to_owned(),
                    capability_ref: capability_ref.clone(),
                    mode: "STRUCTURED_API".to_owned(),
                    recorded_at: now.clone(),
                },
            )
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Activation ensure is unavailable",
                ))
            })?;
        let request_digest = canonical_digest(&serde_json::json!({
            "operation": operation,
            "invocation_id": invocation_id,
            "attempt_id": attempt_id,
            "action_digest": required_digest,
        }))
        .ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write request digest is unavailable",
            ))
        })?;
        let created = dispatch_store
            .create_attempt_capability_invocation(
                storage_core::CreateAttemptCapabilityInvocationCommit {
                    workspace_id: workspace_id.clone(),
                    runtime_id: state.runtime_id.clone(),
                    runtime_incarnation_id: state.local_incarnation_id.clone(),
                    request_id: format!("golden-write-create:{idempotency}"),
                    invocation_id: invocation_id.clone(),
                    capability_grant_id: grant.capability_grant_id.clone(),
                    task_id: task_id.to_owned(),
                    attempt_id: attempt_id.to_owned(),
                    capability_ref: capability_ref.clone(),
                    operation: operation.to_owned(),
                    request_digest: request_digest.clone(),
                    execution_method: "STRUCTURED_API".to_owned(),
                    event: storage_core::CapabilityInvocationEventContext {
                        event_id: invocation_event_id.clone(),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: None,
                        recorded_at: now.clone(),
                    },
                },
            )
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Invocation create is unavailable",
                ))
            })?;
        let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
        let target = serde_json::json!({
            "kind": "CONNECTOR_WRITE",
            "connection_id": connection_id,
            "repository_owner": request.repository_owner,
            "repository_name": request.repository_name,
            "issue_number": request.issue_number,
            "body_digest": digest_hex(
                crate::capability_broker::prepare_golden_write_body(request)
                    .map_err(|_| {
                        no_store(operator_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "DEPENDENCY_UNAVAILABLE",
                            "Golden write digest is unavailable",
                        ))
                    })?
                    .as_bytes(),
            ),
        });
        let effect = domain_effects::EffectRecord {
            effect_id: effect_id.clone(),
            task_id: task_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            capability_ref: Some(capability_ref.clone()),
            operation: operation.to_owned(),
            target: target.clone(),
            idempotency_key: None,
            state: domain_effects::EffectState::Proposed,
            request_digest: request_digest.clone(),
            capability_invocation_id: invocation_id.clone(),
            execution_method: domain_effects::ExecutionMethod::StructuredApi,
            dispatch_ordinal: 0,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            version: 1,
        };
        effect_store
            .propose_effect(storage_core::ProposeEffectCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-propose:{idempotency}"),
                fence: fence.clone(),
                effect,
                event: storage_core::EffectEvidenceEventContext {
                    event_id: effect_event_id.clone(),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: Some(invocation_event_id.clone()),
                    recorded_at: now.clone(),
                },
            })
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Effect propose is unavailable",
                ))
            })?;
        let policy_version = crate::trust::PolicyEngine::core_v1()
            .version()
            .ok_or_else(|| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Trust policy is unavailable",
                ))
            })?;
        let target_digest = canonical_digest(&target).ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write target digest is unavailable",
            ))
        })?;
        let action_digest = canonical_digest(&serde_json::json!({
            "capability_ref": capability_ref,
            "operation": operation,
            "target_digest": target_digest,
            "execution_method": "STRUCTURED_API",
            "effect_id": effect_id,
        }))
        .ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write action digest is unavailable",
            ))
        })?;
        let scope_digest = canonical_digest(&serde_json::json!({
            "workspace_id": workspace_id,
            "scope": {
                "kind": "ATTEMPT_EXECUTION",
                "task_id": task_id,
                "attempt_id": attempt_id,
            },
        }))
        .ok_or_else(|| {
            no_store(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write scope digest is unavailable",
            ))
        })?;
        let admitted = dispatch_store
            .admit_capability_dispatch(storage_core::AdmitCapabilityDispatchCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-dispatch:{idempotency}"),
                invocation_id: invocation_id.clone(),
                expected_invocation_version: created.invocation.version,
                effect_id: effect_id.clone(),
                expected_effect_version: 1,
                approval_id: approval_id.to_owned(),
                approval_use_id: format!("use_golden_write_{idempotency}"),
                trust_decision: storage_core::TrustDispatchDecision {
                    decision: "REQUIRE_APPROVAL".to_owned(),
                    reason_code: "APPROVAL_REQUIRED".to_owned(),
                    policy_id: policy_version.policy_id.clone(),
                    policy_revision: policy_version.revision,
                    policy_content_digest: policy_version.content_digest.clone(),
                    request_digest: request_digest.clone(),
                    action_digest,
                    scope_digest,
                    invocation_id: invocation_id.clone(),
                    capability_grant_id: grant.capability_grant_id.clone(),
                    activation_id: ensured.activation_id.clone(),
                    effect_id: effect_id.clone(),
                },
                events: storage_core::CapabilityDispatchEvents {
                    invocation: storage_core::CapabilityInvocationEventContext {
                        event_id: format!("event-golden-write-dispatch-{idempotency}"),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: Some(invocation_event_id.clone()),
                        recorded_at: now.clone(),
                    },
                    effect: storage_core::EffectEvidenceEventContext {
                        event_id: format!("event-golden-write-effect-dispatch-{idempotency}"),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: Some(invocation_event_id.clone()),
                        recorded_at: now.clone(),
                    },
                    approval_use: storage_core::EffectEvidenceEventContext {
                        event_id: approval_use_event_id.clone(),
                        origin_runtime_id: state.runtime_id.clone(),
                        origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation_id.clone(),
                        causation_id: Some(effect_event_id.clone()),
                        recorded_at: now.clone(),
                    },
                },
            })
            .map_err(|_| {
                no_store(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Golden write Effect admission is unavailable",
                ))
            })?;
        Ok((effect_id.clone(), admitted.effect_version))
    })();
    let (effect_id, effect_version) = match admission {
        Ok(value) => value,
        Err(response) => return response,
    };

    // Brokered POST outside the admission transaction.
    let service = Arc::clone(&state.connection_service);
    let post_result = service
        .brokered_golden_issue_comment_post(&workspace_id, request, required_digest)
        .await;
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    match post_result {
        Ok(result) => {
            let _ = effect_store.transition_effect(storage_core::TransitionEffectCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-ack:{idempotency}"),
                effect_id: effect_id.clone(),
                expected_version: effect_version,
                next_state: domain_effects::EffectState::Acknowledged,
                fence: Some(fence.clone()),
                metadata: storage_core::EffectTransitionMetadata {
                    result_ref: Some(serde_json::json!({
                        "comment_id": result.comment_id,
                        "http_status": result.http_status,
                    })),
                    observed_state: None,
                    observation_evidence_ref: None,
                    verification_ref: None,
                    retry_authorization: None,
                    failure_code: None,
                    failure_retryable: None,
                    failure_digest: None,
                    ambiguity_reason_digest: None,
                },
                event: storage_core::EffectEvidenceEventContext {
                    event_id: format!("event-golden-write-ack-{idempotency}"),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: now.clone(),
                },
            });
            no_store(
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "connection_id": result.connection_id,
                        "repository": result.repository,
                        "issue_number": result.issue_number,
                        "operation_id": result.operation_id,
                        "invocation_id": result.invocation_id,
                        "action_digest": result.action_digest,
                        "http_status": result.http_status,
                        "body_bytes": result.body_bytes,
                        "effect_id": effect_id,
                        "comment_id": result.comment_id,
                    })),
                )
                    .into_response(),
            )
        }
        Err(_) => {
            let reason_digest = canonical_digest(&serde_json::json!({
                "reason_code": "BROKER_POST_FAILED",
                "effect_id": effect_id,
            }))
            .unwrap_or_default();
            let _ = effect_store.transition_effect(storage_core::TransitionEffectCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: state.runtime_id.clone(),
                runtime_incarnation_id: state.local_incarnation_id.clone(),
                request_id: format!("golden-write-ambiguous:{idempotency}"),
                effect_id: effect_id.clone(),
                expected_version: effect_version,
                next_state: domain_effects::EffectState::Ambiguous,
                fence: Some(fence.clone()),
                metadata: storage_core::EffectTransitionMetadata {
                    result_ref: None,
                    observed_state: None,
                    observation_evidence_ref: None,
                    verification_ref: None,
                    retry_authorization: None,
                    failure_code: None,
                    failure_retryable: None,
                    failure_digest: None,
                    ambiguity_reason_digest: Some(reason_digest),
                },
                event: storage_core::EffectEvidenceEventContext {
                    event_id: format!("event-golden-write-ambiguous-{idempotency}"),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: now.clone(),
                },
            });
            no_store(operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Golden write brokered POST failed; effect is AMBIGUOUS pending reconciliation",
                Some(serde_json::json!({
                    "effect_id": effect_id,
                    "effect_state": "AMBIGUOUS",
                })),
            ))
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueConnectorReadGrantBody {
    conversation_id: String,
    repository_owner: String,
    repository_name: String,
    #[serde(default)]
    expires_at: Option<String>,
}

#[derive(Serialize)]
struct ConnectorReadGrantView {
    capability_grant_id: String,
    connection_id: String,
    conversation_id: Option<String>,
    operation_id: String,
    repository_owner: String,
    repository_name: String,
    expires_at: String,
}

/// Owner-issue ACTIVE connector read grant. CONNECTED alone never invents a grant.
async fn issue_connector_read_grant(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<IssueConnectorReadGrantBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return no_store(response);
    }
    let request_id = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return no_store(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Connector read grant body is invalid",
            ));
        }
    };
    if body.conversation_id.trim().is_empty()
        || body.repository_owner.trim().is_empty()
        || body.repository_name.trim().is_empty()
        || body.conversation_id.len() > 200
        || body.repository_owner.len() > 200
        || body.repository_name.len() > 200
    {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connector read grant fields are invalid",
        ));
    }
    let expires_at = body
        .expires_at
        .unwrap_or_else(|| "2099-01-01T00:00:00Z".to_owned());
    let mut grant_bytes = [0_u8; 16];
    if getrandom::fill(&mut grant_bytes).is_err() {
        return no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Secure entropy is unavailable",
        ));
    }
    let capability_grant_id = format!("grant_{}", hex::encode(grant_bytes));
    let created_at = {
        let now = time::OffsetDateTime::now_utc();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
        )
    };
    let store = SqliteConnectionStore::new(state.store);
    let principal_id = state.principal_id.clone();
    match tokio::task::spawn_blocking(move || {
        store.issue_connector_read_grant(
            &workspace_id,
            &principal_id,
            &connection_id,
            &body.conversation_id,
            &body.repository_owner,
            &body.repository_name,
            &request_id,
            &capability_grant_id,
            &expires_at,
            &created_at,
        )
    })
    .await
    {
        Ok(Ok(grant)) => no_store(
            (
                StatusCode::CREATED,
                Json(ConnectorReadGrantView {
                    capability_grant_id: grant.capability_grant_id,
                    connection_id: grant.connection_id,
                    conversation_id: grant.conversation_id,
                    operation_id: grant.operation_id,
                    repository_owner: grant.repository_owner,
                    repository_name: grant.repository_name,
                    expires_at: grant.expires_at,
                }),
            )
                .into_response(),
        ),
        Ok(Err(storage_core::StoreError::Invalid(message)))
            if message.contains("CONNECTED Connection") =>
        {
            no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connector read grant requires a CONNECTED Connection",
            ))
        }
        Ok(Err(storage_core::StoreError::Invalid(message)))
            if message.contains("Conversation") =>
        {
            no_store(operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Connector read grant requires a Conversation in this Workspace",
            ))
        }
        Ok(Err(storage_core::StoreError::Invalid(_))) => no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connector read grant request is invalid",
        )),
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connector read grant could not be issued",
        )),
    }
}

async fn disconnect_connection(
    State(state): State<ConnectionsApiState>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if let Err(response) = idempotency_key(&headers) {
        return no_store(response);
    }
    let expected_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    if !valid_connection_id(&connection_id) {
        return no_store(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Connection identifier is invalid",
        ));
    }
    let service = Arc::clone(&state.connection_service);
    match tokio::task::spawn_blocking(move || {
        service.disconnect_connection(
            &workspace_id,
            &connection_id,
            expected_version,
            &storage_sqlite::OsSecretStore,
        )
    })
    .await
    {
        Ok(Ok(outcome)) => {
            let mut response = no_store(Json(connection_view(outcome.projection)).into_response());
            if outcome.keystore_cleanup_failed {
                response.headers_mut().insert(
                    axum::http::HeaderName::from_static("x-litecowork-secret-cleanup"),
                    HeaderValue::from_static("FAILED"),
                );
            }
            response
        }
        Ok(Err(crate::connection_service::ConnectError::ConnectionNotFound)) => {
            no_store(operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Connection is unavailable",
            ))
        }
        Ok(Err(crate::connection_service::ConnectError::ConnectionConflict)) => {
            no_store(operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "Connection version does not match If-Match",
            ))
        }
        Ok(Err(_)) | Err(_) => no_store(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Connections are unavailable",
        )),
    }
}

include!("../connection_operator_tests.rs");
