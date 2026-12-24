#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)]
fn execute_attempt_execution_turn(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    local_incarnation_id: &str,
    principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    attempt_id: &str,
    session_id: &str,
    expected_attempt_version: u64,
    workspace_root_id: &str,
    target_relative_path: &str,
    request_id: &str,
    attestation: Option<&crate::environment_isolation::IsolationAttestation>,
    park: Option<&std::sync::Arc<crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark>>,
    stop_rx: &tokio::sync::watch::Receiver<Option<crate::task_control_service::AttemptStopReason>>,
    revocation_gate: &crate::task_control_service::RevocationGate,
) -> Result<AttemptExecutionOutcome, String> {
    if let Some(reason) = *stop_rx.borrow() {
        let cause = revocation_gate.mark_settled(reason.into());
        return Err(format!("ATTEMPT_CANCELLED_BEFORE_SPAWN:{cause:?}"));
    }
    use sha2::{Digest, Sha256};
    use storage_core::{
        AgentSessionStore as _, CapabilityGrantStore as _, StepAttemptStore as _,
        TaskStore as _,
    };
    use storage_sqlite::{
        SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
        SqliteStepAttemptStore,
    };

    let park = park.ok_or_else(|| {
        "attempt execution requires the Runtime-local file-write handoff park".to_owned()
    })?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let proof = attestation
        .and_then(|row| super::planning::planning_isolation_admission_proof(row, now_ms))
        .ok_or_else(|| {
            "TASK_PLANNING_ISOLATION_UNAVAILABLE: no current ENFORCED IsolationAttestation for attempt execution".to_owned()
        })?;
    let now = canonical_now();
    let correlation_id = format!("attempt-exec-{session_id}");

    // Admit already reserved and activated the session (post-admit activation):
    // the executor drives the ACTIVE session and never re-activates it.
    let session = store
        .get_agent_session(workspace_id, session_id)
        .map_err(|error| format!("attempt session lookup failed: {error:?}"))?
        .ok_or_else(|| "attempt execution session not found".to_owned())?;
    if session.scope_kind != "ATTEMPT_EXECUTION"
        || session.status != "ACTIVE"
        || session.task_id.as_deref() != Some(task_id)
        || session.attempt_id.as_deref() != Some(attempt_id)
        || session.runtime_id != runtime_id
        || session.runtime_incarnation_id != local_incarnation_id
    {
        return Err("attempt execution session is not the admitted ACTIVE session".to_owned());
    }
    revocation_gate
        .assert_run_write_allowed(store, workspace_id)
        .map_err(|error| format!("attempt write authority revoked: {error:?}"))?;
    let binding_id = session.agent_binding_id.clone();
    let endpoint_id = session.endpoint_id.clone();
    let task_spec_revision = session
        .task_spec_revision
        .ok_or_else(|| "attempt session task_spec_revision is missing".to_owned())?;

    let attempts = SqliteStepAttemptStore::new(store.clone());
    let attempt = attempts
        .get_step_attempt(workspace_id, task_id, attempt_id)
        .map_err(|error| format!("attempt lookup failed: {error:?}"))?
        .ok_or_else(|| "attempt not found".to_owned())?;
    if attempt.status != storage_core::AttemptState::Running
        || attempt.version != expected_attempt_version
        || attempt.agent_session_id.as_deref() != Some(session_id)
        || attempt.agent_binding_id != binding_id
        || attempt.environment_id != proof.environment_id
    {
        return Err("attempt is not RUNNING for its admitted ACTIVE session".to_owned());
    }
    let lease_id = attempt
        .execution_lease_id
        .clone()
        .ok_or_else(|| "attempt has no execution lease".to_owned())?;
    let lease = attempts
        .get_execution_lease(workspace_id, task_id, &lease_id)
        .map_err(|error| format!("attempt lease lookup failed: {error:?}"))?
        .ok_or_else(|| "attempt execution lease not found".to_owned())?;

    let task_view = store
        .get_task(workspace_id, task_id)
        .map_err(|error| format!("attempt Task lookup failed: {error:?}"))?
        .ok_or_else(|| "attempt Task not found".to_owned())?;
    let plan_revision = task_view
        .task
        .current_plan_revision
        .ok_or_else(|| "attempt Task has no accepted plan revision".to_owned())?;
    let steps = store
        .list_steps(workspace_id, task_id, Some(plan_revision))
        .map_err(|error| format!("attempt step lookup failed: {error:?}"))?;
    let step = steps
        .iter()
        .find(|candidate| candidate.step_id == attempt.step_id)
        .ok_or_else(|| "attempt Step not found in accepted plan".to_owned())?;
    let step_objective = step.objective.clone();
    let step_id = step.step_id.clone();

    let binding = store
        .get_agent_binding(principal_id, workspace_id, &binding_id)
        .map_err(|error| format!("attempt binding lookup failed: {error:?}"))?
        .ok_or_else(|| "attempt lead binding not found".to_owned())?;

    let working_dir = resolve_workspace_working_dir(
        store,
        principal_id,
        workspace_id,
        runtime_id,
        local_incarnation_id,
    )
    .ok_or_else(|| "no active Workspace root resolves to an existing directory".to_owned())?;

    let endpoint_binding = store
        .get_local_endpoint_binding(runtime_id, local_incarnation_id, &endpoint_id, &now)
        .map_err(|error| format!("attempt endpoint binding lookup failed: {error:?}"))?
        .ok_or_else(|| "no fresh Runtime-local endpoint binding for attempt execution".to_owned())?;
    let registered = PathBuf::from(&endpoint_binding.endpoint_ref);
    let canonical_registered = std::fs::canonicalize(&registered)
        .map_err(|_| "registered attempt endpoint executable no longer resolves".to_owned())?;
    if !canonical_registered.is_file() {
        return Err("registered attempt endpoint executable is not a file".to_owned());
    }
    let canonical_registered =
        crate::agents::strip_windows_extended_path_prefix(canonical_registered);
    let resolved = crate::agents::resolve_opencode_executable()
        .ok_or_else(|| "opencode executable not found".to_owned())?;
    if resolved != canonical_registered {
        return Err("OpenCode executable drifted from the registered endpoint reference".to_owned());
    }

    let prompt_text = format!(
        "Execute this admitted step now. Do not use any tools or the filesystem; the Runtime captures your reply text as the candidate. Objective: {step_objective}\nReturn only the complete new content for the workspace file `{target_relative_path}`. No explanations and no code fences."
    );
    // Admit post-activation already created the READY host row for this
    // session (`host-{session}`); reuse its identity instead of reserving a
    // second lifecycle row. The guard stops it when the drive ends.
    let host_instance_id = format!("host-{session_id}");
    let mut host_guard = ReadyHostStateGuard::new(
        store.clone(),
        runtime_id,
        local_incarnation_id,
        &host_instance_id,
    );
    // Admit post-activation set the DB host row BUSY; mirror it in the guard.
    host_guard.mark_busy();

    #[cfg(windows)]
    let answer_text = {
        // B-35 / Invariant 29: on Windows, spawn the Attempt execution host
        // inside a zero-capability AppContainer + Job Object over piped ACP
        // stdio rather than an uncontained loopback OpenCodeServer.
        struct AppContainerProfileGuard(Option<windows_local_security::AppContainerProfile>);
        impl Drop for AppContainerProfileGuard {
            fn drop(&mut self) {
                if let Some(profile) = self.0.take() {
                    let _ = profile.delete();
                }
            }
        }
        let profile_token = hex::encode(Sha256::digest(session_id.as_bytes()))[..16].to_owned();
        let mut profile_guard = AppContainerProfileGuard(Some(
            windows_local_security::AppContainerProfile::create_or_open(
                &format!("LiteCowork.Attempt.{profile_token}"),
                "LiteCowork Contained Attempt",
                "Zero-capability AppContainer for one Attempt execution turn",
            )
            .map_err(|error| format!("contained attempt profile failed: {error:?}"))?,
        ));
        let profile = profile_guard
            .0
            .as_ref()
            .expect("attempt profile initialized");
        let config = super::acp_subprocess::AcpSubprocessConfig::bounded(
            canonical_registered,
            working_dir.clone(),
        )
        .with_args(vec!["acp".to_owned()]);
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let grant_rx_dirs: Vec<PathBuf> = config
            .executable
            .parent()
            .filter(|parent| !parent.starts_with(&system_root) && *parent != working_dir.as_path())
            .map(|parent| vec![parent.to_path_buf()])
            .unwrap_or_default();
        let mut host = super::acp_subprocess::AcpSubprocessHost::spawn_contained_with_access(
            config,
            profile,
            &[working_dir.clone()],
            &grant_rx_dirs,
        )
        .map_err(|error| format!("contained attempt spawn failed: {error:?}"))?;
        host.initialize()
            .map_err(|error| format!("contained attempt initialize failed: {error:?}"))?;
        let native_session_id = host
            .create_session_with_mcp(&[])
            .map_err(|error| format!("contained attempt session/new failed: {error:?}"))?;
        let mut handler =
            super::acp_subprocess::planning_acp_handler(working_dir.clone());
        let outcome = host
            .prompt(&native_session_id, &prompt_text, &mut handler, None)
            .map_err(|error| format!("contained attempt prompt failed: {error:?}"))?;
        if outcome.stop_reason != super::acp_client::AcpStopReason::EndTurn {
            return Err(format!(
                "contained attempt turn ended with {:?}, not end_turn",
                outcome.stop_reason
            ));
        }
        host_guard.transition("READY")?;
        host_guard.begin_stopping()?;
        let stopped = host.stop();
        if let Some(owned_profile) = profile_guard.0.take() {
            let _ = owned_profile.delete();
        }
        if !stopped {
            host_guard.retain_stopping_pending();
            return Err("contained attempt host did not stop cleanly".to_owned());
        }
        host_guard.finish_stopped()?;
        let mut assembled = String::new();
        for update in &outcome.updates {
            if let super::adapter::AcpSessionUpdate::AgentMessageChunk { text } = update {
                assembled.push_str(text);
            }
        }
        assembled
    };

    #[cfg(not(windows))]
    let answer_text = {
        let mut config = OpenCodeServerConfig::bounded(canonical_registered, working_dir.clone())
            .with_protocol(OpenCodeServerProtocol::V2_0_32)
            .with_environment(OpenCodeEnvironment::from_current_process());
        if let Ok(model) = std::env::var("LITECOWORK_OPENCODE_MODEL") {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                config =
                    config.with_mcp_bridge_config_json(serde_json::json!({ "model": trimmed }).to_string());
            }
        }
        let server = OpenCodeServer::spawn(config)
            .map_err(|error| format!("attempt host process failed readiness: {error:?}"))?;
        let mut adapter = OpenCodeAdapter::new(server);
        adapter.probe_version().map_err(|failure| {
            format!("attempt OpenCode version probe failed: {}", failure.reason_code())
        })?;
        let native_session = adapter.create_session(&working_dir).map_err(|failure| {
            format!("attempt OpenCode create_session failed: {}", failure.reason_code())
        })?;
        let package = storage_core::conversation::ConversationContextPackage {
            conversation_id: task_id.to_owned(),
            target_agent_binding_id: binding_id.clone(),
            through_message_id: "attempt-step".to_owned(),
            messages: vec![storage_core::conversation::ConversationContextMessage {
                message_id: "attempt-step".to_owned(),
                role: "USER".to_owned(),
                turn_id: None,
                source_agent_binding_id: None,
                content: json!([{ "kind": "TEXT", "text": prompt_text }]),
                resource_refs: json!([]),
                created_at: now.clone(),
            }],
            omitted_message_count: 0,
        };
        let native_message_id = format!("msg_attempt_{}", generate_id("turn"));
        adapter
            .send_context(&native_session, &native_message_id, &package)
            .map_err(|failure| format!("attempt send failed: {}", failure.reason_code()))?;
        let answer_text = match adapter.drive_turn(&native_session, StreamBudget::default()) {
            Ok(TurnObservation::Completed { answer_text }) => answer_text,
            Ok(other) => return Err(format!("attempt turn did not complete: {other:?}")),
            Err(failure) => {
                return Err(format!(
                    "attempt turn failed closed: {}",
                    failure.reason_code()
                ));
            }
        };
        host_guard.transition("READY")?;
        finish_per_session_host(&mut adapter, &mut host_guard)?;
        answer_text
    };
    let candidate_text = strip_code_fence(answer_text.trim());
    if candidate_text.trim().is_empty() {
        return Err("attempt turn produced an empty candidate".to_owned());
    }
    let candidate_bytes = candidate_text.as_bytes().to_vec();

    let base_bytes = std::fs::read(working_dir.join(target_relative_path)).unwrap_or_default();
    let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let base_revision_digest = digest_hex(&base_bytes);
    let plan_action_digest = {
        let canonical = serde_json_canonicalizer::to_vec(&json!({
            "workspace_id": workspace_id,
            "task_id": task_id,
            "plan_revision": plan_revision,
            "step_id": step_id,
            "operation": "workspace.file.replace",
            "workspace_root_id": workspace_root_id,
            "target_relative_path": target_relative_path,
            "base_revision_digest": base_revision_digest,
            "max_bytes": candidate_bytes.len() as u64,
        }))
        .map_err(|_| "attempt plan action canonicalization failed".to_owned())?;
        digest_hex(&canonical)
    };

    // Cancel-before-replace: check revocation and SQLite write authority before
    // committing candidate resources or issuing grants, and settle before drop.
    if let Some(reason) = *stop_rx.borrow() {
        let cause = revocation_gate.mark_settled(reason.into());
        return Err(format!("ATTEMPT_CANCELLED_BEFORE_COMMIT:{cause:?}"));
    }
    revocation_gate
        .assert_run_write_allowed(store, workspace_id)
        .map_err(|error| format!("attempt write authority revoked before commit: {error:?}"))?;

    let capture = crate::task_file_proposal::CandidateCapture {
        attempt_id: attempt_id.to_owned(),
        bytes: candidate_bytes.clone(),
    };
    let resource_id = generate_id("res");
    let revision_id = generate_id("rev");
    let committed_resource = crate::task_file_proposal::commit_attempt_candidate_resource(
        store,
        workspace_id,
        principal_id,
        runtime_id,
        attempt_id,
        &resource_id,
        &revision_id,
        &format!("{request_id}-candidate"),
        target_relative_path,
        &capture,
        &now,
    )
    .map_err(|error| format!("attempt candidate resource commit failed: {error}"))?;

    let request = crate::task_file_proposal::FileProposalRequest {
        admitted_attempt_id: attempt_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_root_id: workspace_root_id.to_owned(),
        target_relative_path: target_relative_path.to_owned(),
        base_revision_digest: base_revision_digest.clone(),
        plan_action_digest: plan_action_digest.clone(),
        content_resource_id: committed_resource.resource_id.clone(),
        content_revision_id: committed_resource.revision_id.clone(),
        capture: capture.clone(),
    };

    let grants = SqliteApprovalStore::new(store.clone());
    let grant_ids = crate::task_attempt_service::FileWriteGrantIssueIds {
        request_id: format!("{request_id}-grant"),
        capability_grant_id: generate_id("grant"),
        event_id: generate_id("ev"),
        runtime_id: runtime_id.to_owned(),
        expires_at: lease.expires_at.clone(),
        recorded_at: now.clone(),
    };
    let grant = crate::task_attempt_service::issue_file_write_grant(
        &grants,
        &request,
        &step_id,
        &grant_ids,
    )
    .map_err(|error| format!("attempt file-write grant issue failed: {error:?}"))?;
    let capability_grant_id = grant.grant.capability_grant_id.clone();

    let invocation_id = generate_id("inv");
    let activation_id = generate_id("act");
    let effect_id = generate_id("eff");
    let approval_id = generate_id("app");
    let approval_use_id = generate_id("use");
    let request_digest = digest_hex(
        serde_json_canonicalizer::to_vec(&json!({
            "operation": "workspace.file.replace",
            "invocation_id": invocation_id,
            "activation_id": activation_id,
            "attempt_id": attempt_id,
            "task_id": task_id,
        }))
        .map_err(|_| "attempt request digest canonicalization failed".to_owned())?
        .as_slice(),
    );

    let dispatch_store = SqliteCapabilityDispatchStore::new(store.clone());
    let ensure = storage_core::EnsureCoreBuiltinAttemptActivationCommit {
        workspace_id: workspace_id.to_owned(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: local_incarnation_id.to_owned(),
        request_id: format!("{request_id}-ensure"),
        activation_id: activation_id.clone(),
        task_id: task_id.to_owned(),
        attempt_id: attempt_id.to_owned(),
        capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
        recorded_at: now.clone(),
    };
    let cap_activation =
        crate::task_attempt_service::ensure_core_file_replace_activation(&dispatch_store, ensure)
            .map_err(|error| format!("attempt capability activation failed: {error:?}"))?;
    let create = storage_core::CreateAttemptCapabilityInvocationCommit {
        workspace_id: workspace_id.to_owned(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: local_incarnation_id.to_owned(),
        request_id: format!("{request_id}-create"),
        invocation_id: invocation_id.clone(),
        capability_grant_id: capability_grant_id.clone(),
        task_id: task_id.to_owned(),
        attempt_id: attempt_id.to_owned(),
        capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
        operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        request_digest: request_digest.clone(),
        execution_method: "DETERMINISTIC_LOCAL".to_owned(),
        event: storage_core::CapabilityInvocationEventContext {
            event_id: generate_id("ev"),
            origin_runtime_id: runtime_id.to_owned(),
            origin_runtime_incarnation_id: local_incarnation_id.to_owned(),
            hlc_timestamp: now.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            recorded_at: now.clone(),
        },
    };
    let invocation =
        crate::task_attempt_service::create_attempt_file_write_invocation(&dispatch_store, create)
            .map_err(|error| format!("attempt invocation create failed: {error:?}"))?;

    let load_pre = crate::task_attempt_service::AttemptFileWriteLivePinLoad {
        workspace_id: workspace_id.to_owned(),
        task_id: task_id.to_owned(),
        attempt_id: attempt_id.to_owned(),
        agent_session_id: session_id.to_owned(),
        capability_grant_id: capability_grant_id.clone(),
        invocation_id: String::new(),
        activation_id: String::new(),
        workspace_owner_principal_id: principal_id.to_owned(),
        agent_principal_id: format!("agent:{binding_id}"),
        workspace_policy_digest: digest_hex(
            format!("workspace-policy:{workspace_id}").as_bytes(),
        ),
        capability_manifest_digest: storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST
            .to_owned(),
        activation_manifest_digest: digest_hex(
            serde_json_canonicalizer::to_vec(
                &crate::task_attempt_service::core_file_replace_capability_ref(),
            )
            .unwrap_or_default()
            .as_slice(),
        ),
        input_digest: request_digest.clone(),
        task_spec_revision_digest: digest_hex(
            format!("task-spec:{task_id}:{task_spec_revision}").as_bytes(),
        ),
    };
    let load = crate::task_attempt_service::attempt_file_write_live_pin_load_with_invocation(
        load_pre,
        &cap_activation,
        &invocation,
    )
    .map_err(|error| format!("attempt pin load completion failed: {error:?}"))?;

    let policy_version = crate::trust::PolicyEngine::core_v1()
        .version()
        .ok_or_else(|| "core Trust policy version is unavailable".to_owned())?;
    let trust_policy = crate::task_attempt_service::FileWriteTrustPolicyBinding {
        decision: "REQUIRE_APPROVAL".to_owned(),
        reason_code: "APPROVAL_REQUIRED".to_owned(),
        policy_id: policy_version.policy_id.clone(),
        policy_revision: policy_version.revision,
        policy_content_digest: policy_version.content_digest.clone(),
        request_digest: request_digest.clone(),
    };
    let propose_ids = crate::task_attempt_service::FileWriteProposeEffectIds {
        request_id: format!("{request_id}-propose"),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: local_incarnation_id.to_owned(),
        fence: storage_core::EffectFenceBinding {
            lease_id: lease.lease_id.clone(),
            epoch: lease.epoch,
            fencing_token_digest: lease.fencing_token_digest.clone(),
        },
        event_id: generate_id("ev"),
        correlation_id: correlation_id.clone(),
        recorded_at: now.clone(),
        hlc_timestamp: format!("{now}#0@{runtime_id}"),
    };
    let dispatch_ids = crate::task_attempt_service::FileWriteDispatchCommitIds {
        request_id: format!("{request_id}-dispatch"),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: local_incarnation_id.to_owned(),
        invocation_id: invocation_id.clone(),
        expected_invocation_version: 1,
        effect_id: effect_id.clone(),
        expected_effect_version: 1,
        approval_id: approval_id.clone(),
        approval_use_id: approval_use_id.clone(),
        capability_grant_id: capability_grant_id.clone(),
        activation_id: activation_id.clone(),
        correlation_id: correlation_id.clone(),
        recorded_at: now.clone(),
        invocation_event_id: generate_id("ev"),
        effect_event_id: generate_id("ev"),
        approval_use_event_id: generate_id("ev"),
    };
    let digests = crate::task_attempt_service::build_mediated_file_write_candidate_digests(
        &request,
        task_id,
        &trust_policy,
        &propose_ids,
        &dispatch_ids,
    )
    .map_err(|error| format!("attempt mediated digests failed: {error:?}"))?;
    let envelope = crate::trust::ApprovalRequestEnvelope {
        approval_id: approval_id.clone(),
        request_id: format!("{request_id}-approval"),
        event_id: generate_id("ev"),
        hlc_timestamp: now.clone(),
        correlation_id: correlation_id.clone(),
        causation_id: None,
        requested_at: now.clone(),
    };

    #[cfg(target_os = "linux")]
    let confined = {
        use rustix::fs::{Mode, OFlags, open};
        let handle = open(
            &working_dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|_| "attempt workspace root open failed".to_owned())?;
        let root =
            local_environment_staging::WorkspaceRootHandle::from_runtime_verified_linux_directory(
                handle,
            )
            .map_err(|_| "attempt workspace root verification failed".to_owned())?;
        local_environment_staging::WorkspaceConfinedPath::new(root, target_relative_path, &effect_id)
            .map_err(|_| "attempt confined target construction failed".to_owned())?
    };
    #[cfg(not(target_os = "linux"))]
    let confined: local_environment_staging::WorkspaceConfinedPath = {
        return Err(
            "attempt execution confined file writes are available only on the Linux row"
                .to_owned(),
        );
    };
    let base = local_environment_staging::ContentDigest::from_sha256_bytes(
        Sha256::digest(&base_bytes).into(),
    );

    let attempts_store = SqliteStepAttemptStore::new(store.clone());
    let approval_store = SqliteApprovalStore::new(store.clone());
    let effect_store = SqliteEffectEvidenceStore::new(store.clone());
    let policy_engine = crate::trust::PolicyEngine::core_v1();
    let (pending_approval, progress) =
        crate::task_attempt_service::request_poll_and_park_approved_file_write_from_live_stores(
            park.as_ref(),
            store,
            &attempts_store,
            &grants,
            &approval_store,
            &effect_store,
            &dispatch_store,
            &policy_engine,
            &load,
            &digests.effect_target,
            &digests.effect_id,
            envelope,
            principal_id,
            &digests.scope_digest,
            time::OffsetDateTime::now_utc(),
            digests.propose,
            digests.admit,
            &confined,
            &base,
            &digests.content,
        )
        .map_err(|error| format!("attempt mediated file-write producer failed: {error:?}"))?;

    // The harness process has already stopped cleanly above; the
    // session/attempt remain ACTIVE/RUNNING awaiting owner approval,
    // and the resume tick executes the mediated replace after approval.
    Ok(AttemptExecutionOutcome {
        attempt_id: attempt_id.to_owned(),
        approval_id: pending_approval.approval_id.clone(),
        effect_id,
        executed_now: progress.is_some(),
    })
}
fn strip_code_fence(text: &str) -> &str {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest.strip_prefix(|c: char| c.is_alphabetic()).unwrap_or(rest);
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end) = rest.rfind("```") {
            return rest[..end].trim_end();
        }
    }
    trimmed
}
fn settle_planning_session(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    session_id: &str,
    expected_version: u64,
    outcome: &str,
    runtime_id: &str,
    local_incarnation_id: &str,
    correlation_id: &str,
    binding_id: &str,
    endpoint_id: &str,
    task_id: &str,
    task_spec_revision: u64,
) -> Result<(), String> {
    let occurred = canonical_now();
    let event_type = if outcome == "CLOSED" {
        "agent.session.closed.v1"
    } else {
        "agent.session.lost.v1"
    };
    store
        .settle_task_planning_session(SettleTaskPlanningSession {
            workspace_id: workspace_id.to_owned(),
            agent_session_id: session_id.to_owned(),
            expected_version,
            occurred_at: occurred.clone(),
            outcome: outcome.to_owned(),
            event: EventDraft {
                event_id: generate_id("ev"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: session_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: expected_version.saturating_add(1),
                hlc_timestamp: occurred.clone(),
                correlation_id: correlation_id.to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: event_type.to_owned(),
                payload: json!({
                    "agent_session_id": session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": binding_id,
                    "endpoint_id": endpoint_id,
                    "runtime_id": runtime_id,
                    "runtime_incarnation_id": local_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": outcome,
                    "reported_at": occurred,
                }),
                recorded_at: occurred.clone(),
            },
        })
        .map_err(|error| format!("planning session settle failed: {error:?}"))?;
    Ok(())
}

/// Converts a blocking-worker panic/cancellation into an exact-attempt reconciliation.
/// The JoinError itself is never formatted because its payload is outside the diagnostic
/// contract and may contain implementation or provider details.
pub(crate) async fn join_dispatch_or_recover(
    joined: Result<Result<(), DispatchFailureClass>, tokio::task::JoinError>,
    recover: impl FnOnce() -> DispatchFailureClass + Send + 'static,
) -> Result<(), DispatchFailureClass> {
    match joined {
        Ok(result) => result,
        Err(_) => {
            let recovered = tokio::task::spawn_blocking(recover)
                .await
                .unwrap_or(DispatchFailureClass::Settlement);
            Err(recovered)
        }
    }
}

/// How a dispatched turn attempt ended when it did not fail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TurnOutcome {
    /// The final response was committed atomically (COMPLETED).
    Committed,
    /// A requested Stop was followed by observed quiescence and CANCELLED was committed.
    Cancelled,
    /// A Stop was requested but quiescence was not observed in time. The turn stays
    /// CANCEL_REQUESTED and the startup recovery sweep owns the rest; nothing is faked.
    StopUnconfirmed,
}

#[derive(Clone, Copy)]
pub(crate) struct TurnSettlementScope<'a> {
    pub(crate) store: &'a SqliteWorkspaceStore,
    pub(crate) runtime_id: &'a str,
    pub(crate) principal_id: &'a str,
    pub(crate) workspace_id: &'a str,
    pub(crate) conversation_id: &'a str,
    pub(crate) turn_id: &'a str,
    pub(crate) session_id: &'a str,
    pub(crate) correlation_id: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ObservedTurnDisposition {
    Response(String),
    Cancelled,
    Unconfirmed,
    Failed {
        reason_code: &'static str,
        settlement_succeeded: bool,
    },
}

pub(crate) fn apply_observed_turn(
    scope: TurnSettlementScope<'_>,
    observation: Result<TurnObservation, TurnFailure>,
    usage: Option<ConversationTurnUsage>,
) -> Result<ObservedTurnDisposition, String> {
    match observation {
        Ok(TurnObservation::Completed { answer_text }) => {
            Ok(ObservedTurnDisposition::Response(answer_text))
        }
        Ok(TurnObservation::Stopped) => {
            settle_attempt_cancelled(
                scope.store,
                scope.runtime_id,
                scope.principal_id,
                scope.workspace_id,
                scope.conversation_id,
                scope.turn_id,
                scope.session_id,
                scope.correlation_id,
                usage,
            )?;
            Ok(ObservedTurnDisposition::Cancelled)
        }
        Ok(TurnObservation::StopUnconfirmed) => Ok(ObservedTurnDisposition::Unconfirmed),
        Ok(TurnObservation::Failed { reason_code }) | Err(reason_code) => {
            let failure_settlement = settle_attempt_failed(
                scope.store,
                scope.runtime_id,
                scope.principal_id,
                scope.workspace_id,
                scope.conversation_id,
                scope.turn_id,
                Some(scope.session_id),
                reason_code.reason_code(),
                scope.correlation_id,
                usage,
            );
            Ok(ObservedTurnDisposition::Failed {
                reason_code: reason_code.reason_code(),
                settlement_succeeded: failure_settlement.is_ok(),
            })
        }
    }
}

/// Keeps the Runtime-local host row from claiming READY after the per-turn
/// process has been dropped on an early return. The guard is declared before
/// the adapter so the adapter's process owner drops first.
struct ReadyHostStateGuard {
    store: SqliteWorkspaceStore,
    runtime_id: String,
    runtime_incarnation_id: String,
    host_instance_id: String,
    state: &'static str,
    active: bool,
}

impl ReadyHostStateGuard {
    fn new(
        store: SqliteWorkspaceStore,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        host_instance_id: &str,
    ) -> Self {
        Self {
            store,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: runtime_incarnation_id.to_owned(),
            host_instance_id: host_instance_id.to_owned(),
            state: "READY",
            active: true,
        }
    }

    fn mark_busy(&mut self) {
        self.state = "BUSY";
    }

    /// A durable CLOSED-session transaction returns the host row to READY.
    /// The per-session process is still owned here until observed shutdown.
    fn mark_ready_after_session_close(&mut self) {
        self.state = "READY";
    }

    fn mark_degraded_after_session_loss(&mut self) -> Result<(), String> {
        self.transition("DEGRADED")
    }

    fn begin_stopping(&mut self) -> Result<(), String> {
        self.transition("STOPPING")
    }

    fn finish_stopped(&mut self) -> Result<(), String> {
        self.transition("STOPPED")?;
        self.active = false;
        Ok(())
    }

    fn retain_stopping_pending(&mut self) {
        // STOPPING remains durable when exit is unknown; startup reconciliation
        // owns any later retry and must not infer success from this stack.
        self.active = false;
    }

    fn retain_live_session_reference(&mut self) {
        // StopUnconfirmed leaves the AgentSession and its durable host binding
        // nonterminal. Keep the host's last confirmed BUSY state; a stack guard
        // must not mark it DEGRADED merely because this worker returned.
        self.active = false;
    }

    fn transition(&mut self, next_state: &'static str) -> Result<(), String> {
        self.store
            .transition_agent_host_instance(
                &self.runtime_id,
                &self.runtime_incarnation_id,
                &self.host_instance_id,
                self.state,
                next_state,
                &now_utc_rfc3339(),
                None,
            )
            .map_err(|_| "Could not reconcile the native host process state".to_owned())?;
        self.state = next_state;
        Ok(())
    }
}

impl Drop for ReadyHostStateGuard {
    fn drop(&mut self) {
        if self.active && self.state != "STOPPING" {
            let _ = self.store.transition_agent_host_instance(
                &self.runtime_id,
                &self.runtime_incarnation_id,
                &self.host_instance_id,
                self.state,
                "DEGRADED",
                &now_utc_rfc3339(),
                None,
            );
        }
    }
}

fn status_wire(status: ConversationTurnStatus) -> &'static str {
    match status {
        ConversationTurnStatus::Open => "OPEN",
        ConversationTurnStatus::Running => "RUNNING",
        ConversationTurnStatus::WaitingUser => "WAITING_USER",
        ConversationTurnStatus::WaitingDependency => "WAITING_DEPENDENCY",
        ConversationTurnStatus::Completed => "COMPLETED",
        ConversationTurnStatus::Failed => "FAILED",
        ConversationTurnStatus::CancelRequested => "CANCEL_REQUESTED",
        ConversationTurnStatus::Cancelled => "CANCELLED",
    }
}

/// UTC timestamp in the storage layer's canonical nine-digit fractional form.
pub(crate) fn canonical_now() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.nanosecond()
    )
}

/// Schema-shaped `agent.session.closed.v1` / `agent.session.lost.v1` payload.
fn session_end_event(
    workspace_id: &str,
    runtime_id: &str,
    session: &AgentSessionRecord,
    end: ConversationSessionEnd,
    correlation_id: &str,
    now: &str,
) -> EventDraft {
    let (event_type, state) = match end {
        ConversationSessionEnd::Closed => ("agent.session.closed.v1", "CLOSED"),
        ConversationSessionEnd::Lost => ("agent.session.lost.v1", "LOST"),
    };
    EventDraft {
        event_id: generate_id("ev"),
        workspace_id: workspace_id.to_owned(),
        entity_type: "AgentSession".to_owned(),
        entity_id: session.agent_session_id.clone(),
        origin_runtime_id: runtime_id.to_owned(),
        entity_revision: session.version + 1,
        hlc_timestamp: now.to_owned(),
        correlation_id: correlation_id.to_owned(),
        causation_id: None,
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload: json!({
            "agent_session_id": session.agent_session_id,
            "scope": {
                "kind": "CONVERSATION",
                "conversation_id": session.conversation_id,
                "conversation_turn_id": session.conversation_turn_id,
            },
            "task_spec_revision": null,
            "agent_binding_id": session.agent_binding_id,
            "endpoint_id": session.endpoint_id,
            "runtime_id": session.runtime_id,
            "runtime_incarnation_id": session.runtime_incarnation_id,
            "session_state": state,
            "reported_at": now,
        }),
        recorded_at: now.to_owned(),
    }
}

/// Settles a turn attempt FAILED (no answer is committed) and ends its AgentSession
/// LOST, from whatever state the store currently holds, so Retry can reserve a fresh
/// session. A turn that is already settled is left untouched; only a session still
/// STARTING behind it is released.
#[allow(clippy::too_many_arguments)]
pub(crate) fn settle_attempt_failed(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    principal_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    session_id: Option<&str>,
    reason_code: &str,
    correlation_id: &str,
    usage: Option<ConversationTurnUsage>,
) -> Result<(), storage_core::StoreError> {
    let conv_store = SqliteConversationStore::new(store.clone());
    let turn = conv_store
        .get_conversation_turn(workspace_id, conversation_id, turn_id)?
        .ok_or(storage_core::StoreError::NotFound)?;
    let session = match session_id.or(turn.agent_session_id.as_deref()) {
        Some(id) => store.get_agent_session(workspace_id, id)?,
        None => None,
    }
    .filter(|record| !matches!(record.status.as_str(), "CLOSED" | "LOST"));
    let now = canonical_now();
    if turn.status.is_terminal() {
        if let Some(record) = session.filter(|record| record.status == "STARTING") {
            let event = session_end_event(
                workspace_id,
                runtime_id,
                &record,
                ConversationSessionEnd::Lost,
                correlation_id,
                &now,
            );
            store.mark_starting_conversation_agent_session_lost(
                MarkStartingConversationAgentSessionLost {
                    workspace_id: workspace_id.to_owned(),
                    agent_session_id: record.agent_session_id.clone(),
                    expected_version: record.version,
                    occurred_at: now.clone(),
                    event,
                },
            )?;
        }
        return Ok(());
    }
    let mut payload = json!({
        "turn_id": turn_id,
        "from": status_wire(turn.status),
        "to": "FAILED",
        "reason_code": reason_code,
        "aggregate_version": turn.version + 1,
    });
    if let Some(pointer) = turn.agent_session_id.as_deref() {
        payload["agent_session_id"] = json!(pointer);
    }
    let turn_event = EventDraft {
        event_id: generate_id("ev"),
        workspace_id: workspace_id.to_owned(),
        entity_type: "ConversationTurn".to_owned(),
        entity_id: turn_id.to_owned(),
        origin_runtime_id: runtime_id.to_owned(),
        entity_revision: turn.version + 1,
        hlc_timestamp: now.clone(),
        correlation_id: correlation_id.to_owned(),
        causation_id: None,
        schema_version: 1,
        event_type: "conversation.turn.settled.v1".to_owned(),
        payload,
        recorded_at: now.clone(),
    };
    let ended = session.map(|record| SettleConversationSession {
        expected_session_version: record.version,
        end: ConversationSessionEnd::Lost,
        occurred_at: now.clone(),
        session_event: session_end_event(
            workspace_id,
            runtime_id,
            &record,
            ConversationSessionEnd::Lost,
            correlation_id,
            &now,
        ),
        agent_session_id: record.agent_session_id,
    });
    conv_store
        .settle_conversation_turn(SettleConversationTurn {
            control_event: None,
            principal_id: principal_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            turn_id: turn_id.to_owned(),
            expected_turn_version: turn.version,
            command: TurnCommand::Fail {
                settled_at: now.clone(),
            },
            turn_event,
            session: ended,
            usage,
        })
        .map(|_| ())
}

/// Commits CANCELLED for a CANCEL_REQUESTED turn after the native session was observed
/// quiescent, closing its AgentSession in the same transaction. Fails (so the caller
/// takes the failure path) if the turn is not CANCEL_REQUESTED.
#[allow(clippy::too_many_arguments)]
fn settle_attempt_cancelled(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    principal_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    session_id: &str,
    correlation_id: &str,
    usage: Option<ConversationTurnUsage>,
) -> Result<(), String> {
    let conv_store = SqliteConversationStore::new(store.clone());
    let turn = conv_store
        .get_conversation_turn(workspace_id, conversation_id, turn_id)
        .map_err(|e| format!("Read turn error: {e:?}"))?
        .ok_or_else(|| "ConversationTurn not found".to_owned())?;
    if turn.status != ConversationTurnStatus::CancelRequested {
        return Err(format!(
            "native stop observed but the turn is {} rather than CANCEL_REQUESTED",
            status_wire(turn.status)
        ));
    }
    let session = store
        .get_agent_session(workspace_id, session_id)
        .map_err(|e| format!("Read session error: {e:?}"))?
        .ok_or_else(|| "AgentSession not found".to_owned())?;
    let now = canonical_now();
    let mut payload = json!({
        "turn_id": turn_id,
        "from": "CANCEL_REQUESTED",
        "to": "CANCELLED",
        "reason_code": "USER_REQUESTED",
        "aggregate_version": turn.version + 1,
    });
    if let Some(pointer) = turn.agent_session_id.as_deref() {
        payload["agent_session_id"] = json!(pointer);
    }
    let turn_event = EventDraft {
        event_id: generate_id("ev"),
        workspace_id: workspace_id.to_owned(),
        entity_type: "ConversationTurn".to_owned(),
        entity_id: turn_id.to_owned(),
        origin_runtime_id: runtime_id.to_owned(),
        entity_revision: turn.version + 1,
        hlc_timestamp: now.clone(),
        correlation_id: correlation_id.to_owned(),
        causation_id: None,
        schema_version: 1,
        event_type: "conversation.turn.settled.v1".to_owned(),
        payload,
        recorded_at: now.clone(),
    };
    conv_store
        .settle_conversation_turn(SettleConversationTurn {
            control_event: None,
            principal_id: principal_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            turn_id: turn_id.to_owned(),
            expected_turn_version: turn.version,
            command: TurnCommand::SettleCancelled {
                settled_at: now.clone(),
            },
            turn_event,
            session: Some(SettleConversationSession {
                expected_session_version: session.version,
                end: ConversationSessionEnd::Closed,
                occurred_at: now.clone(),
                session_event: session_end_event(
                    workspace_id,
                    runtime_id,
                    &session,
                    ConversationSessionEnd::Closed,
                    correlation_id,
                    &now,
                ),
                agent_session_id: session.agent_session_id,
            }),
            usage,
        })
        .map(|_| ())
        .map_err(|e| format!("Settle cancelled turn error: {e:?}"))
}

/// B-10 usage attribution: provider-reported tokens when the native stream carried
/// non-zero counts, else a local estimate of `max(1, bytes / 4)` per direction from the
/// bytes actually exchanged, else UNKNOWN (`None`). A zero-token report is not treated
/// as provider-reported usage. No cost is inferred.
fn turn_usage(
    reported: super::adapter::ReportedUsage,
    prompt_bytes: usize,
    output_bytes: usize,
) -> Option<ConversationTurnUsage> {
    if reported.observed && (reported.input_tokens > 0 || reported.output_tokens > 0) {
        return Some(ConversationTurnUsage {
            attribution_source: UsageAttributionSource::ProviderReported,
            input_tokens: reported.input_tokens,
            output_tokens: reported.output_tokens,
        });
    }
    if prompt_bytes == 0 && output_bytes == 0 {
        return None;
    }
    let estimate = |bytes: usize| {
        if bytes == 0 {
            0
        } else {
            (bytes as u64 / 4).max(1)
        }
    };
    Some(ConversationTurnUsage {
        attribution_source: UsageAttributionSource::EstimatedLocal,
        input_tokens: estimate(prompt_bytes),
        output_tokens: estimate(output_bytes),
    })
}

/// Runs one store commit and retries only transient storage failures. Every retry
/// repeats the same deterministic commit, so an earlier attempt whose acknowledgement
/// was lost is answered from its stored receipt (exact replay) rather than written
/// twice, and the provider prompt is never resent to repair a local write (T06).
fn retry_transient_store_commit<T>(
    attempts: usize,
    backoff: Duration,
    mut commit: impl FnMut() -> Result<T, storage_core::StoreError>,
) -> Result<T, storage_core::StoreError> {
    use storage_core::StoreError;
    let mut last = None;
    for attempt in 0..attempts.max(1) {
        match commit() {
            Ok(value) => return Ok(value),
            Err(
                error @ (StoreError::Busy
                | StoreError::Database(_)
                | StoreError::Io(_)
                | StoreError::Blob(_)
                | StoreError::ExecutorStopped),
            ) => {
                last = Some(error);
                if attempt + 1 < attempts {
                    std::thread::sleep(backoff);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or(StoreError::ExecutorStopped))
}

