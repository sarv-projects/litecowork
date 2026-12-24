async fn create_skill_proposal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let body: CreateSkillProposalBody = parse_body(&body)?;
    if body.draft_resource_ref.workspace_id != workspace.workspace_id {
        return Err(forbidden());
    }
    if !valid_id(&body.source_task_id)
        || !valid_id(&body.source_artifact_id)
        || !valid_id(&body.draft_resource_ref.resource_id)
        || !storage_core::is_sha256_digest(&body.draft_digest)
    {
        return Err(invalid());
    }
    let request_id = super::idempotency_key(&headers)?;
    let proposal_id = idempotent_id(
        "sp",
        &state.principal_id,
        &request_id,
        &format!("skill-proposal.create.{}", workspace.workspace_id),
    );
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;

    // The redaction attestation is bound to the exact draft digest. A draft that
    // cannot prove it was redacted stays a DRAFT and never becomes reviewable.
    let attestation_workspace_id = workspace.workspace_id.clone();
    let attestation_resource_id = body.draft_resource_ref.resource_id.clone();
    let attestation_digest = body.draft_digest.clone();
    let attestation_store = state.store.clone();
    let attestation = tokio::task::spawn_blocking(move || {
        attestation_store.get_resource_record(&attestation_workspace_id, &attestation_resource_id)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })?
    .map_err(|_| unavailable())?
    .and_then(|resource| {
        resource
            .provenance
            .get("redaction")
            .cloned()
            .filter(|value| {
                value.get("status").and_then(serde_json::Value::as_str) == Some("PASSED")
                    && value.get("digest").and_then(serde_json::Value::as_str)
                        == Some(attestation_digest.as_str())
            })
    });
    let redaction = match attestation {
        Some(_) => SkillRedactionSummary {
            status: SkillRedactionStatus::Passed,
            redacted_spans: 0,
            finding_codes: vec!["REDACTION_ATTESTED_BY_CAPTURE".to_owned()],
            redacted_digest: body.draft_digest.clone(),
        },
        None => SkillRedactionSummary {
            status: SkillRedactionStatus::Pending,
            redacted_spans: 0,
            finding_codes: vec!["REDACTION_NOT_ATTESTED".to_owned()],
            redacted_digest: String::new(),
        },
    };
    let status = if redaction.status == SkillRedactionStatus::Passed {
        SkillProposalStatus::Review
    } else {
        SkillProposalStatus::Draft
    };
    let now = store.recorded_at();
    let proposal = SkillProposalRecord {
        proposal_id: proposal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        source: SkillProposalSource::OwnerAuthored,
        source_task_id: body.source_task_id.clone(),
        source_artifact_id: body.source_artifact_id.clone(),
        draft_resource_ref: body.draft_resource_ref.resource_id.clone(),
        draft_digest: body.draft_digest.clone(),
        redaction,
        placeholders: Vec::new(),
        declared_capabilities: Vec::new(),
        status,
        proposed_by: state.principal_id.clone(),
        approved_by: None,
        published_capability_ref: None,
        drift: None,
        created_at: now.clone(),
        updated_at: now,
        version: 1,
    };
    let request = SkillProposalCreateRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "skill.proposal.create.v1",
            "workspace_id": workspace.workspace_id,
            "proposal_id": proposal_id,
            "source_task_id": body.source_task_id,
            "source_artifact_id": body.source_artifact_id,
            "draft_resource_ref": body.draft_resource_ref,
            "draft_digest": body.draft_digest,
        }),
        proposal,
    };
    let proposal_store = store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        proposal_store
            .create_skill_proposal(request)
            .map_err(storage_error)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })??;
    Ok(no_store(
        (
            StatusCode::CREATED,
            Json(proposal_view(&committed.proposal)),
        )
            .into_response(),
    ))
}

async fn approve_skill_proposal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(proposal_id): Path<String>,
) -> Result<Response, Response> {
    review_skill_proposal(state, headers, proposal_id, SkillProposalDecision::Approve).await
}

async fn reject_skill_proposal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(proposal_id): Path<String>,
) -> Result<Response, Response> {
    review_skill_proposal(state, headers, proposal_id, SkillProposalDecision::Reject).await
}

async fn review_skill_proposal(
    state: ApiState,
    headers: HeaderMap,
    proposal_id: String,
    decision: SkillProposalDecision,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&proposal_id) {
        return Err(invalid());
    }
    let request_id = super::idempotency_key(&headers)?;
    let expected = expected_version(&headers)?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let request = SkillProposalReviewRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "skill.proposal.review.v1",
            "workspace_id": workspace.workspace_id,
            "proposal_id": proposal_id,
            "decision": decision,
            "expected_version": expected,
        }),
        proposal_id: proposal_id.clone(),
        expected_version: expected,
        decision,
        reviewer: SkillProposalReviewer {
            principal_id: state.principal_id.clone(),
            principal_kind: "USER".to_owned(),
            assurance_level: "APPROVE_SAFE".to_owned(),
        },
    };
    let review_store = store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        review_store
            .review_skill_proposal(request)
            .map_err(storage_error)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })??;
    let status = if decision == SkillProposalDecision::Approve {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok(no_store(
        (status, Json(proposal_view(&committed.proposal))).into_response(),
    ))
}

// ---------------------------------------------------------------------------
// MCP App sandbox routes
// ---------------------------------------------------------------------------

/// The origin LiteCowork serves one isolated App frame from.
///
/// The origin is host-assigned. A client never declares it, so a forged App
/// cannot claim an origin that another App already owns.
fn app_frame_origin(frame_id: &str) -> String {
    format!("https://app.litecowork.local/mcp-app/{frame_id}")
}

async fn issue_app_frame(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let body: CreateAppFrameBody = parse_body(&body)?;
    if !valid_id(&body.host_instance_id) {
        return Err(invalid());
    }
    if body.ttl_seconds == 0 || body.ttl_seconds > 3_600 {
        return Err(invalid());
    }
    if let Some(task_id) = body.task_id.as_deref()
        && !valid_id(task_id)
    {
        return Err(invalid());
    }
    // The App's server identity, resource URI, and content digest come from the
    // MCP capability host this Runtime already observes. The host-authenticated
    // identity is never taken from the request body, so a client cannot claim
    // another server's identity.
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    // The host observation is compared against the current instant, so a
    // correlation identity would make every observation look expired.
    let observed_at = store.recorded_at();
    let hosts = {
        let hosts_store = state.store.clone();
        let hosts_principal_id = state.principal_id.clone();
        let hosts_workspace_id = workspace.workspace_id.clone();
        let hosts_runtime_id = state.runtime_id.clone();
        let hosts_incarnation_id = state.local_incarnation_id.clone();
        let hosts_now = observed_at.clone();
        tokio::task::spawn_blocking(move || {
            hosts_store.list_runtime_capability_hosts(RuntimeCapabilityHostPageRequest {
                owner_principal_id: hosts_principal_id,
                workspace_id: hosts_workspace_id,
                runtime_id: hosts_runtime_id,
                expected_incarnation_id: Some(hosts_incarnation_id),
                now: hosts_now,
                after: None,
                limit: 200,
            })
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(|_| unavailable())?
    };
    let Some(host) = hosts
        .iter()
        .find(|host| host.host_instance_id == body.host_instance_id)
    else {
        return Err(operator_error_with_details(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The MCP provider that publishes this App is not observed by this Runtime",
            Some(json!({
                "reason": "MCP_PROVIDER_NOT_OBSERVED",
                "host_instance_id": body.host_instance_id,
            })),
        ));
    };
    if host.health != "HEALTHY" {
        return Err(operator_error_with_details(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The MCP provider that publishes this App is not healthy",
            Some(json!({
                "reason": "MCP_PROVIDER_UNHEALTHY",
                "host_instance_id": body.host_instance_id,
                "health": host.health,
            })),
        ));
    }
    let RuntimeCapabilityRef::McpSkill {
        capability_id: _,
        source,
        digest,
        component,
    } = &host.capability_ref
    else {
        return Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "NOT_AN_APP_PUBLISHER",
            "The observed capability host does not publish an MCP App",
            Some(json!({
                "reason": "NOT_AN_APP_PUBLISHER",
                "host_instance_id": body.host_instance_id,
            })),
        ));
    };
    let request_id = super::idempotency_key(&headers)?;
    let frame_id = idempotent_id(
        "frm",
        &state.principal_id,
        &request_id,
        &format!("mcp-app-frame.{}", workspace.workspace_id),
    );
    let issued_at = observed_at.clone();
    let expires_at =
        time::OffsetDateTime::parse(&issued_at, &time::format_description::well_known::Rfc3339)
            .ok()
            .and_then(|instant| {
                instant.checked_add(time::Duration::seconds(i64::from(body.ttl_seconds)))
            })
            .and_then(|instant| {
                instant
                    .format(&time::format_description::well_known::Rfc3339)
                    .ok()
            })
            .ok_or_else(invalid)?;
    let policy = McpAppFramePolicy {
        frame_id: frame_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        server_identity: source.clone(),
        resource_uri: component.clone(),
        content_digest: digest.clone(),
        package_version: None,
        origin: app_frame_origin(&frame_id),
        csp: body.csp,
        task_id: body.task_id.clone(),
        expires_at: expires_at.clone(),
    };
    let descriptor = build_app_frame(&policy).map_err(invalid_guard)?;
    let nonce = new_id("nonce").map_err(|_| unavailable())?;
    let frame = McpAppFrameRecord {
        frame_id: frame_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        descriptor: descriptor.clone(),
        nonce: nonce.clone(),
        created_at: issued_at.clone(),
        updated_at: issued_at,
        version: 1,
    };
    let request = AppFrameCreateRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "mcp-app.frame.issue.v1",
            "workspace_id": workspace.workspace_id,
            "frame_id": frame_id,
            "host_instance_id": body.host_instance_id,
            "server_identity": source,
            "resource_uri": component,
            "content_digest": digest,
            "expires_at": expires_at,
        }),
        frame,
    };
    let frame_store = store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        frame_store.put_app_frame(request).map_err(storage_error)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })??;
    Ok(no_store(
        (
            StatusCode::CREATED,
            Json(AppFrameView {
                frame_id: committed.frame.frame_id.clone(),
                workspace_id: committed.frame.workspace_id.clone(),
                origin: committed.frame.descriptor.origin.clone(),
                sandbox: committed.frame.descriptor.sandbox.clone(),
                csp: committed.frame.descriptor.csp.clone(),
                connect_domains: committed.frame.descriptor.connect_domains.clone(),
                resource_domains: committed.frame.descriptor.resource_domains.clone(),
                bridge_methods: committed.frame.descriptor.bridge_methods.clone(),
                server_identity: committed.frame.descriptor.server_identity.clone(),
                resource_uri: committed.frame.descriptor.resource_uri.clone(),
                content_digest: committed.frame.descriptor.content_digest.clone(),
                package_version: committed.frame.descriptor.package_version.clone(),
                task_id: committed.frame.descriptor.task_id.clone(),
                expires_at: committed.frame.descriptor.expires_at.clone(),
                nonce: committed.frame.nonce.clone(),
            }),
        )
            .into_response(),
    ))
}

async fn validate_app_message(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let body: AppBridgeMessageBody = parse_body(&body)?;
    if !valid_id(&body.frame_id) {
        return Err(invalid());
    }
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let frame = {
        let frame_lookup_store = store.clone();
        let frame_principal_id = state.principal_id.clone();
        let frame_workspace_id = workspace.workspace_id.clone();
        let frame_lookup_id = body.frame_id.clone();
        tokio::task::spawn_blocking(move || {
            frame_lookup_store
                .get_app_frame(&frame_principal_id, &frame_workspace_id, &frame_lookup_id)
                .map_err(storage_error)?
                .ok_or_else(not_found)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    let envelope = McpAppBridgeEnvelope {
        frame_id: body.frame_id,
        origin: body.origin,
        nonce: body.nonce,
        method: body.method,
        payload: body.payload,
    };
    let now = store.recorded_at();
    // The host-issued frame and its nonce decide. A message from another origin,
    // a wrong or missing nonce, an unknown method, or a payload carrying a
    // credential is refused before anything is dispatched. Matching the
    // host-issued nonce is not a single-use replay ledger; reuse is allowed
    // until the frame expires.
    let request = validate_app_bridge_message(&frame.descriptor, &envelope, &frame.nonce, &now)
        .map_err(invalid_guard)?;
    Ok(no_store(
        Json(AppBridgeRequestView {
            frame_id: request.frame_id,
            method: request.method,
            payload: request.payload,
        })
        .into_response(),
    ))
}

async fn append_demonstration_action(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(demonstration_id): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&demonstration_id) {
        return Err(invalid());
    }
    let body: DemonstrationActionBody = parse_body(&body)?;
    if !valid_id(&body.environment_id) {
        return Err(invalid());
    }
    if body.sequence == 0 {
        return Err(invalid());
    }
    if body.kind.trim().is_empty() || body.kind.len() > 120 {
        return Err(invalid());
    }
    if body.target.trim().is_empty() || body.target.len() > 512 {
        return Err(invalid());
    }
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let session = {
        let session_store = store.clone();
        let session_principal_id = state.principal_id.clone();
        let session_workspace_id = workspace.workspace_id.clone();
        let session_demonstration_id = demonstration_id.clone();
        tokio::task::spawn_blocking(move || {
            session_store
                .get_demonstration_session(
                    &session_principal_id,
                    &session_workspace_id,
                    &session_demonstration_id,
                )
                .map_err(storage_error)?
                .ok_or_else(not_found)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    // The observation must name the very Environment the capture runs in. An
    // observation from another Environment is refused before it reaches the
    // storage transaction.
    if session.environment_id != body.environment_id {
        return Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "ENVIRONMENT_MISMATCH",
            "The observation does not come from the capture Environment",
            Some(json!({
                "reason": "ENVIRONMENT_MISMATCH",
                "demonstration_session_id": demonstration_id,
            })),
        ));
    }
    let action = storage_core::DemonstrationAction {
        sequence: body.sequence,
        kind: body.kind,
        target: body.target,
        value: body.value,
        sensitive: body.sensitive,
        coordinate_hint: body.coordinate_hint,
    };
    let outcome = append_captured_action(
        &state,
        &workspace.workspace_id,
        &demonstration_id,
        &body.environment_id,
        action,
    )
    .map_err(storage_error)?;
    match outcome {
        DemonstrationAppendOutcome::Recorded { session } => {
            Ok(no_store(Json(demonstration_view(&session)).into_response()))
        }
        DemonstrationAppendOutcome::Refused { reason } => Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "CAPTURE_REFUSED",
            "The capture refused the observation",
            Some(json!({"reason": reason})),
        )),
    }
}

// ---------------------------------------------------------------------------
// Demonstration capture routes
// ---------------------------------------------------------------------------

async fn start_demonstration(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    let body: StartDemonstrationBody = parse_body(&body)?;
    if body.workspace_id != workspace.workspace_id {
        return Err(forbidden());
    }
    if !body.consent_semantic_capture {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "CONSENT_REQUIRED",
            "Semantic capture requires explicit owner consent",
        ));
    }
    if !valid_id(&body.environment_id) {
        return Err(invalid());
    }
    let policy = DemonstrationCapturePolicy {
        max_duration_ms: body.capture_policy.max_duration_ms,
        max_actions: body.capture_policy.max_actions,
        max_trace_bytes: body.capture_policy.max_trace_bytes,
        allowed_environment_class: body.capture_policy.allowed_environment_class.clone(),
        sensitive_region_policy: body.capture_policy.sensitive_region_policy,
    };
    if policy.validate().is_err() {
        return Err(invalid());
    }
    // The capture runs inside exactly one Environment. Its class must match the
    // immutable policy, and it must be owned by the Task whose workflow is
    // demonstrated: a SkillProposal always names its source Task.
    let environment = {
        let environment_store = state.store.clone();
        let environment_workspace_id = workspace.workspace_id.clone();
        let environment_id = body.environment_id.clone();
        tokio::task::spawn_blocking(move || {
            SqliteEnvironmentStore::new(environment_store)
                .get_environment(&environment_workspace_id, &environment_id)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(|_| unavailable())?
        .ok_or_else(not_found)?
    };
    let environment_class = serde_json::to_value(environment.config().class)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    if environment_class != policy.allowed_environment_class {
        return Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "ENVIRONMENT_CLASS_MISMATCH",
            "The capture Environment class does not match the capture policy",
            Some(json!({
                "reason": "ENVIRONMENT_CLASS_MISMATCH",
                "environment_class": environment_class,
                "allowed_environment_class": policy.allowed_environment_class,
            })),
        ));
    }
    let Some(source_task_id) = environment
        .identity()
        .owner
        .task_id
        .as_ref()
        .map(|task_id| task_id.as_str().to_owned())
    else {
        return Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "SOURCE_REFERENCE_REQUIRED",
            "The capture Environment must be owned by the Task whose workflow is demonstrated",
            Some(json!({"reason": "SOURCE_REFERENCE_REQUIRED"})),
        ));
    };
    let request_id = super::idempotency_key(&headers)?;
    let session_id = idempotent_id(
        "demo",
        &state.principal_id,
        &request_id,
        &format!("demonstration.start.{}", workspace.workspace_id),
    );
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let now = store.recorded_at();
    let session = DemonstrationSessionRecord {
        session_id: session_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        environment_id: body.environment_id.clone(),
        source_task_id: Some(source_task_id),
        source_artifact_id: None,
        status: DemonstrationStatus::Capturing,
        capture_policy: policy,
        consent: DemonstrationCaptureConsent {
            granted_by_principal_id: state.principal_id.clone(),
            granted_at: now.clone(),
            scope: "SEMANTIC_CAPTURE".to_owned(),
        },
        captured_action_count: 0,
        captured_trace_bytes: 0,
        started_at: now.clone(),
        completed_at: None,
        trace_resource_id: None,
        skill_proposal_id: None,
        actions: Vec::new(),
        created_at: now.clone(),
        updated_at: now,
        version: 1,
    };
    let request = DemonstrationCreateRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "demonstration.start.v1",
            "workspace_id": workspace.workspace_id,
            "demonstration_session_id": session_id,
            "environment_id": body.environment_id,
            "capture_policy": body.capture_policy,
        }),
        session,
    };
    let create_store = store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        create_store
            .create_demonstration_session(request)
            .map_err(storage_error)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })??;
    Ok(no_store(
        (
            StatusCode::CREATED,
            Json(demonstration_view(&committed.session)),
        )
            .into_response(),
    ))
}

async fn pause_demonstration(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(demonstration_id): Path<String>,
) -> Result<Response, Response> {
    transition_demonstration(
        state,
        headers,
        demonstration_id,
        DemonstrationTransition::Pause,
    )
    .await
}

async fn resume_demonstration(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(demonstration_id): Path<String>,
) -> Result<Response, Response> {
    transition_demonstration(
        state,
        headers,
        demonstration_id,
        DemonstrationTransition::Resume,
    )
    .await
}

async fn abort_demonstration(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(demonstration_id): Path<String>,
) -> Result<Response, Response> {
    transition_demonstration(
        state,
        headers,
        demonstration_id,
        DemonstrationTransition::Abort,
    )
    .await
}

async fn transition_demonstration(
    state: ApiState,
    headers: HeaderMap,
    demonstration_id: String,
    transition: DemonstrationTransition,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&demonstration_id) {
        return Err(invalid());
    }
    let request_id = super::idempotency_key(&headers)?;
    let expected = expected_version(&headers)?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let request = DemonstrationTransitionRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "demonstration.transition.v1",
            "workspace_id": workspace.workspace_id,
            "demonstration_session_id": demonstration_id,
            "transition": transition.as_str(),
            "expected_version": expected,
        }),
        session_id: demonstration_id.clone(),
        expected_version: expected,
        transition,
    };
    let transition_store = store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        transition_store
            .transition_demonstration_session(request)
            .map_err(storage_error)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })??;
    Ok(no_store(
        Json(demonstration_view(&committed.session)).into_response(),
    ))
}

async fn complete_demonstration(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(demonstration_id): Path<String>,
) -> Result<Response, Response> {
    let workspace = authorized_workspace(&state, &headers)?;
    if !valid_id(&demonstration_id) {
        return Err(invalid());
    }
    let request_id = super::idempotency_key(&headers)?;
    let expected = expected_version(&headers)?;
    let correlation = new_id("cor").map_err(|_| unavailable())?;
    let store = adapter(&state, &correlation)?;
    let session = {
        let session_store = store.clone();
        let session_principal_id = state.principal_id.clone();
        let session_workspace_id = workspace.workspace_id.clone();
        let session_demonstration_id = demonstration_id.clone();
        tokio::task::spawn_blocking(move || {
            session_store
                .get_demonstration_session(
                    &session_principal_id,
                    &session_workspace_id,
                    &session_demonstration_id,
                )
                .map_err(storage_error)?
                .ok_or_else(not_found)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    if session.version != expected {
        return Err(conflict());
    }
    if session.captured_action_count == 0 {
        return Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "EMPTY_CAPTURE",
            "The demonstration recorded no steps to convert",
            Some(json!({"reason": "EMPTY_CAPTURE"})),
        ));
    }
    let (source_task_id, source_artifact_id) = match (
        session.source_task_id.clone(),
        session.source_artifact_id.clone(),
    ) {
        (Some(task_id), Some(artifact_id)) => (task_id, artifact_id),
        _ => {
            // The demonstrated result is the Task's own current output Artifact.
            // The capture never invents one and never borrows another Task's.
            let Some(source_task_id) = session.source_task_id.clone() else {
                return Err(operator_error_with_details(
                    StatusCode::CONFLICT,
                    "SOURCE_REFERENCE_REQUIRED",
                    "The demonstration must name the Task it demonstrates before it can become a SkillProposal",
                    Some(json!({"reason": "SOURCE_REFERENCE_REQUIRED"})),
                ));
            };
            let artifacts = {
                let artifacts_store = state.store.clone();
                let artifacts_workspace_id = workspace.workspace_id.clone();
                let artifacts_task_id = source_task_id.clone();
                tokio::task::spawn_blocking(move || {
                    artifacts_store.list_artifacts_page(
                        &artifacts_workspace_id,
                        None,
                        Some(&artifacts_task_id),
                        None,
                        None,
                        1,
                    )
                })
                .await
                .map_err(|_| {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "The local workspace store is unavailable",
                    )
                })?
                .map_err(|_| unavailable())?
            };
            let Some(artifact) = artifacts.first() else {
                return Err(operator_error_with_details(
                    StatusCode::CONFLICT,
                    "SOURCE_REFERENCE_REQUIRED",
                    "The demonstrated Task has no output Artifact to bind the SkillProposal to",
                    Some(json!({"reason": "SOURCE_REFERENCE_REQUIRED"})),
                ));
            };
            (source_task_id, artifact.artifact_id.clone())
        }
    };
    let draft = derive_skill_proposal_draft(
        &session.trace(),
        &session.capture_policy,
        &format!("Demonstration {}", session.session_id),
    );
    if draft.redaction.status == SkillRedactionStatus::Failed {
        return Err(operator_error_with_details(
            StatusCode::CONFLICT,
            "REDACTION_FAILED",
            "The captured procedure still carries forbidden content and was not stored",
            Some(json!({"reason": "REDACTION_FAILED"})),
        ));
    }
    let draft_bytes = draft.body.clone().into_bytes();
    let draft_digest = format!("sha256:{}", hex::encode(Sha256::digest(&draft_bytes)));
    let resource_id = idempotent_id(
        "res",
        &state.principal_id,
        &request_id,
        &format!("demonstration.draft.{demonstration_id}"),
    );
    let revision_id = format!("{resource_id}-rev-1");
    let now = store.recorded_at();
    let draft_create_request = WorkspaceCreateRequest {
        principal_id: state.principal_id.clone(),
        request_id: format!("demonstration-draft-{demonstration_id}"),
        request_payload: json!({
            "operation": "demonstration.draft.create.v1",
            "workspace_id": workspace.workspace_id,
            "demonstration_session_id": demonstration_id,
            "content_digest": draft_digest,
            "size_bytes": draft_bytes.len(),
        }),
    };
    let draft_resource = storage_core::ResourceRecord {
        resource_id: resource_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        kind: "OTHER".to_owned(),
        provider_identity: json!({"kind": "LITECOWORK_DEMONSTRATION_DRAFT"}),
        identity_digest: None,
        display_name: format!("Demonstration draft {demonstration_id}"),
        current_revision_id: Some(revision_id.clone()),
        sensitivity: "INTERNAL".to_owned(),
        provenance: json!({
            "source_inputs": [],
            "transformations": ["DEMONSTRATION_CAPTURE_REDACTION"],
            "tool_reports": [],
            "redaction": {
                "status": "PASSED",
                "digest": draft_digest,
            },
        }),
        created_at: now.clone(),
        updated_at: now.clone(),
        version: 1,
    };
    let draft_revision = storage_core::ResourceRevisionRecord {
        resource_revision_id: revision_id,
        resource_id: resource_id.clone(),
        parent_revision_ids: Vec::new(),
        provider_revision: None,
        content_digest: Some(draft_digest.clone()),
        size_bytes: Some(draft_bytes.len() as u64),
        media_type: Some("text/markdown".to_owned()),
        observed_at: now.clone(),
        created_by: json!({"kind": "USER", "principal_id": state.principal_id}),
    };
    let draft_event = EventDraft {
        event_id: format!("event-demonstration-draft-{demonstration_id}"),
        workspace_id: workspace.workspace_id.clone(),
        entity_type: "Resource".to_owned(),
        entity_id: resource_id.clone(),
        origin_runtime_id: state.runtime_id.clone(),
        entity_revision: 1,
        hlc_timestamp: now.clone(),
        correlation_id: correlation.clone(),
        causation_id: None,
        schema_version: 1,
        event_type: "resource.created.v1".to_owned(),
        payload: json!({
            "resource_id": resource_id,
            "workspace_id": workspace.workspace_id,
            "kind": "OTHER",
            "aggregate_version": 1,
        }),
        recorded_at: now.clone(),
    };
    let created_resource = {
        let draft_store = state.store.clone();
        tokio::task::spawn_blocking(move || {
            draft_store.create_resource(
                draft_create_request,
                draft_resource,
                draft_revision,
                draft_event,
                draft_bytes,
            )
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(|_| unavailable())?
    };

    let proposal_id = idempotent_id(
        "sp",
        &state.principal_id,
        &request_id,
        &format!("demonstration.proposal.{demonstration_id}"),
    );
    let proposal_correlation = new_id("cor").map_err(|_| unavailable())?;
    let proposal_store = adapter(&state, &proposal_correlation)?;
    let proposal_now = proposal_store.recorded_at();
    let proposal = SkillProposalRecord {
        proposal_id: proposal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        source: SkillProposalSource::Demonstration,
        source_task_id,
        source_artifact_id,
        draft_resource_ref: created_resource.resource.resource_id.clone(),
        draft_digest: draft_digest.clone(),
        redaction: SkillRedactionSummary {
            status: SkillRedactionStatus::Passed,
            redacted_spans: draft.redaction.redacted_spans,
            finding_codes: draft.redaction.finding_codes.clone(),
            redacted_digest: draft_digest.clone(),
        },
        placeholders: draft.placeholders.clone(),
        declared_capabilities: draft.declared_capabilities.clone(),
        status: SkillProposalStatus::Review,
        proposed_by: format!("service:demonstration-capture:{}", state.runtime_id),
        approved_by: None,
        published_capability_ref: None,
        drift: None,
        created_at: proposal_now.clone(),
        updated_at: proposal_now,
        version: 1,
    };
    let proposal_request = SkillProposalCreateRequest {
        principal_id: state.principal_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        request_id: format!("demonstration-proposal-{demonstration_id}"),
        request_payload: json!({
            "operation": "demonstration.proposal.create.v1",
            "workspace_id": workspace.workspace_id,
            "demonstration_session_id": demonstration_id,
            "draft_resource_id": created_resource.resource.resource_id,
        }),
        proposal,
    };
    let proposal_create_store = proposal_store.clone();
    let committed_proposal = tokio::task::spawn_blocking(move || {
        proposal_create_store
            .create_skill_proposal(proposal_request)
            .map_err(storage_error)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "The local workspace store is unavailable",
        )
    })??;

    let complete_correlation = new_id("cor").map_err(|_| unavailable())?;
    let complete_store = adapter(&state, &complete_correlation)?;
    let completed = {
        let complete_lookup_store = complete_store.clone();
        let complete_principal_id = state.principal_id.clone();
        let complete_workspace_id = workspace.workspace_id.clone();
        let complete_demonstration_id = demonstration_id.clone();
        let complete_session_version = session.version;
        let complete_resource_id = created_resource.resource.resource_id.clone();
        let complete_proposal_id = committed_proposal.proposal.proposal_id.clone();
        tokio::task::spawn_blocking(move || {
            complete_lookup_store.complete_demonstration_session(
                &complete_principal_id,
                &complete_workspace_id,
                &complete_demonstration_id,
                complete_session_version,
                Some(complete_resource_id),
                Some(complete_proposal_id),
            )
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })?
        .map_err(storage_error)?
    };
    let _ = completed;
    let completed_session = {
        let session_lookup_store = complete_store.clone();
        let session_lookup_principal_id = state.principal_id.clone();
        let session_lookup_workspace_id = workspace.workspace_id.clone();
        let session_lookup_demonstration_id = demonstration_id.clone();
        tokio::task::spawn_blocking(move || {
            session_lookup_store
                .get_demonstration_session(
                    &session_lookup_principal_id,
                    &session_lookup_workspace_id,
                    &session_lookup_demonstration_id,
                )
                .map_err(storage_error)?
                .ok_or_else(not_found)
        })
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "The local workspace store is unavailable",
            )
        })??
    };
    Ok(no_store(
        Json(demonstration_view(&completed_session)).into_response(),
    ))
}

/// The capture-provider seam: a qualified Environment capture appends one
/// observed semantic action to a running demonstration.
///
/// This is intentionally not an HTTP route. The observation must come from the
/// qualified capture provider inside this Runtime, never from a client that
/// could forge a demonstration.
#[allow(dead_code)]
pub(super) fn append_captured_action(
    state: &ApiState,
    workspace_id: &str,
    session_id: &str,
    environment_id: &str,
    action: storage_core::DemonstrationAction,
) -> Result<DemonstrationAppendOutcome, StoreError> {
    let correlation = new_id("cor").map_err(|_| StoreError::Invalid("correlation".to_owned()))?;
    let store = adapter(state, &correlation).map_err(|_| StoreError::ExecutorStopped)?;
    let now = store.recorded_at();
    store.append_demonstration_action(DemonstrationAppendRequest {
        workspace_id: workspace_id.to_owned(),
        session_id: session_id.to_owned(),
        environment_id: environment_id.to_owned(),
        action,
        now,
    })
}

include!("../skill_operator_tests.rs");
