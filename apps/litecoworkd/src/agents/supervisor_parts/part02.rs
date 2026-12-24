#[allow(clippy::too_many_arguments)]
fn execute_contained_acp_planning_turn(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    local_incarnation_id: &str,
    principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    expected_task_version: u64,
    request_id: &str,
    provider_key: &str,
    acp_executable: std::path::PathBuf,
    acp_args: Vec<String>,
    attestation: Option<&crate::environment_isolation::IsolationAttestation>,
) -> Result<storage_core::PendingPlanProposalRecord, String> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let proof = attestation
        .and_then(|row| super::planning::planning_isolation_admission_proof(row, now_ms))
        .ok_or_else(|| {
            "TASK_PLANNING_ISOLATION_UNAVAILABLE: no current ENFORCED IsolationAttestation for planning".to_owned()
        })?;
    let now = canonical_now();
    // Conformance gate FIRST (cheap, typed): ACP rows refuse here today
    // before any profile, session, or process exists (002-T20).
    let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
    let loaded_descriptor = descriptor_service
        .module_for_provider(provider_key)
        .and_then(|manifest| {
            descriptor_service
                .current(store, manifest, runtime_id, local_incarnation_id, &now)
                .ok()
                .flatten()
        });
    let selection = crate::agents::turn_dispatch::resolve_production_turn_dispatch(
        provider_key,
        loaded_descriptor.as_ref(),
        std::time::SystemTime::now(),
    )
    .map_err(|refuse| {
        format!(
            "contained planning dispatch refused before session reservation: {}",
            refuse.reason_code()
        )
    })?;
    crate::agents::adapter_factory::require_production_dispatchable(&selection).map_err(
        |refuse| {
            format!(
                "contained planning dispatch refused before session reservation: {}",
                refuse.reason_code()
            )
        },
    )?;
    let harness_descriptor_digest =
        crate::agents::turn_dispatch::starting_session_harness_digest(&selection)
            .ok_or_else(|| "planning module selection is missing its descriptor pin".to_owned())?;

    let preflight = super::planning::prepare_local_task_planning(
        store.clone(),
        domain_task::PreparePlanningAssignment {
            owner_principal_id: principal_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: local_incarnation_id.to_owned(),
            now: now.clone(),
        },
        attestation,
        now_ms,
    )
    .map_err(|error| format!("planning preflight failed: {error:?}"))?;
    preflight.require_dispatch().map_err(|error| error.to_string())?;
    let packet = preflight.packet().clone();
    let view = preflight.view().clone();
    let binding_id = view.lead_agent_binding_id.clone();
    let endpoint_id = view.endpoint_id.clone();
    let task_spec_revision = packet.task_spec_revision();
    let binding = store
        .get_agent_binding(principal_id, workspace_id, &binding_id)
        .map_err(|error| format!("planning binding lookup failed: {error:?}"))?
        .ok_or_else(|| "planning lead binding not found".to_owned())?;

    // The v33 session-environment guard requires a durable READY TASK_SHARED
    // Environment row for the attested environment before STARTING admission.
    // Held-scope prepare persists only the journal intent + attestation, so
    // materialize the row here (idempotent exact replay returns READY).
    crate::task_attempt_service::ensure_task_shared_environment_ready(
        store,
        crate::environment_task_prep::TaskEnvironmentPrepRequest {
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: local_incarnation_id.to_owned(),
            principal_id: principal_id.to_owned(),
            environment_id: proof.environment_id.clone(),
            request_id: format!("{request_id}:planning-environment"),
            recorded_at: now.clone(),
            provider_observed_at: now.clone(),
            provider_locator_ref: proof.environment_id.clone(),
        },
    )
    .map_err(|error| format!("planning environment prep failed: {error:?}"))?;

    let session_id = generate_id("ses");
    let host_instance_id = format!("host-{session_id}");
    let correlation_id = format!("planning-{session_id}");
    store
        .start_task_planning_session(TaskPlanningSessionStart {
            principal_id: principal_id.to_owned(),
            request_id: request_id.to_owned(),
            request_payload: json!({ "agent_session_id": session_id, "task_id": task_id }),
            expected_task_version,
            session: AgentSessionRecord {
                agent_session_id: session_id.clone(),
                workspace_id: workspace_id.to_owned(),
                scope_kind: "TASK_PLANNING".to_owned(),
                conversation_id: None,
                conversation_turn_id: None,
                task_id: Some(task_id.to_owned()),
                task_spec_revision: Some(task_spec_revision),
                attempt_id: None,
                agent_binding_id: binding_id.clone(),
                endpoint_id: endpoint_id.clone(),
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: local_incarnation_id.to_owned(),
                configuration_digest: None,
                harness_descriptor_digest: Some(harness_descriptor_digest),
                status: "STARTING".to_owned(),
                started_at: now.clone(),
                last_event_at: None,
                closed_at: None,
                version: 1,
            },
            event: EventDraft {
                event_id: generate_id("ev"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: session_id.clone(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: 1,
                hlc_timestamp: now.clone(),
                correlation_id: correlation_id.clone(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.starting.v1".to_owned(),
                payload: json!({
                    "agent_session_id": session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": binding_id,
                    "endpoint_id": endpoint_id,
                    "runtime_id": runtime_id,
                    "runtime_incarnation_id": local_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "STARTING",
                    "reported_at": now,
                }),
                recorded_at: now.clone(),
            },
            isolation_admission: Some(proof.clone()),
        })
        .map_err(|error| format!("contained planning session start failed: {error:?}"))?;

    let mut activated = false;
    let result = contained_acp_drive(
        store,
        runtime_id,
        local_incarnation_id,
        principal_id,
        workspace_id,
        task_id,
        session_id.clone(),
        host_instance_id.clone(),
        binding_id.clone(),
        endpoint_id.clone(),
        binding.clone(),
        packet.text().to_owned(),
        proof.clone(),
        expected_task_version,
        acp_executable.clone(),
        acp_args.clone(),
        correlation_id.clone(),
        task_spec_revision,
        now_ms,
        now.clone(),
        &mut activated,
    );
    match result {
        Ok(record) => {
            // The producer session stays ACTIVE until owner Accept consumes the
            // staged proposal (acceptance requires an ACTIVE producer with its
            // host binding); the accept handler settles it CLOSED afterward.
            // The contained AppContainer + Job process already stopped cleanly.
            Ok(record)
        }
        Err(error) => {
            if activated {
                let _ = settle_planning_session(
                    store,
                    workspace_id,
                    &session_id,
                    2,
                    "LOST",
                    runtime_id,
                    local_incarnation_id,
                    &correlation_id,
                    &binding_id,
                    &endpoint_id,
                    task_id,
                    task_spec_revision,
                );
            } else {
                let occurred = canonical_now();
                let _ = store.mark_starting_task_planning_session_lost(
                    MarkStartingAgentSessionLost {
                        workspace_id: workspace_id.to_owned(),
                        agent_session_id: session_id.clone(),
                        expected_version: 1,
                        occurred_at: occurred.clone(),
                        event: EventDraft {
                            event_id: generate_id("ev"),
                            workspace_id: workspace_id.to_owned(),
                            entity_type: "AgentSession".to_owned(),
                            entity_id: session_id.clone(),
                            origin_runtime_id: runtime_id.to_owned(),
                            entity_revision: 2,
                            hlc_timestamp: occurred.clone(),
                            correlation_id: correlation_id.clone(),
                            causation_id: None,
                            schema_version: 1,
                            event_type: "agent.session.lost.v1".to_owned(),
                            payload: json!({
                                "agent_session_id": session_id,
                                "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                                "agent_binding_id": binding_id,
                                "endpoint_id": endpoint_id,
                                "runtime_id": runtime_id,
                                "runtime_incarnation_id": local_incarnation_id,
                                "task_spec_revision": task_spec_revision,
                                "session_state": "LOST",
                                "reported_at": occurred,
                            }),
                            recorded_at: occurred.clone(),
                        },
                    },
                );
            }
            Err(error)
        }
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn contained_acp_drive(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    local_incarnation_id: &str,
    principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    session_id: String,
    host_instance_id: String,
    binding_id: String,
    endpoint_id: String,
    binding: storage_core::AgentBindingRecord,
    packet_text: String,
    proof: storage_core::PlanningIsolationAdmissionProof,
    expected_task_version: u64,
    acp_executable: std::path::PathBuf,
    acp_args: Vec<String>,
    correlation_id: String,
    task_spec_revision: u64,
    now_ms: i64,
    now: String,
    activated: &mut bool,
) -> Result<storage_core::PendingPlanProposalRecord, String> {
    let working_dir = resolve_workspace_working_dir(
        store,
        principal_id,
        workspace_id,
        runtime_id,
        local_incarnation_id,
    )
    .ok_or_else(|| "no active Workspace root resolves to an existing directory".to_owned())?;
    store
        .create_agent_host_instance(AgentHostInstanceRecord {
            host_instance_id: host_instance_id.clone(),
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: local_incarnation_id.to_owned(),
            agent_profile_id: binding.agent_profile_id.clone(),
            endpoint_id: endpoint_id.clone(),
            hosting_mode: "LOCAL_PER_SESSION".to_owned(),
            state: "STARTING".to_owned(),
            process_identity_ref: None,
            ownership: "LITECOWORK".to_owned(),
            started_at: now.clone(),
            last_used_at: now.clone(),
            idle_since: None,
        })
        .map_err(|error| format!("contained planning host record failed: {error:?}"))?;

    struct AppContainerProfileGuard(Option<windows_local_security::AppContainerProfile>);
    impl Drop for AppContainerProfileGuard {
        fn drop(&mut self) {
            if let Some(profile) = self.0.take() {
                let _ = profile.delete();
            }
        }
    }
    let profile_token = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(session_id.as_bytes()))[..16].to_owned()
    };
    let mut profile_guard = AppContainerProfileGuard(Some(
        windows_local_security::AppContainerProfile::create_or_open(
            &format!("LiteCowork.Plan.{profile_token}"),
            "LiteCowork Contained Planner",
            "Zero-capability AppContainer for one planning turn",
        )
        .map_err(|error| format!("contained planner profile failed: {error:?}"))?,
    ));
    let profile = profile_guard
        .0
        .as_ref()
        .expect("profile initialized");
    let config = super::acp_subprocess::AcpSubprocessConfig::bounded(
        acp_executable.clone(),
        working_dir.clone(),
    )
    .with_args(acp_args.clone());
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let grant_rx_dirs: Vec<PathBuf> = acp_executable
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
    .map_err(|error| format!("contained planner spawn failed: {error:?}"))?;
    host.initialize()
        .map_err(|error| format!("contained planner initialize failed: {error:?}"))?;
    store
        .transition_agent_host_instance(
            runtime_id,
            local_incarnation_id,
            &host_instance_id,
            "STARTING",
            "READY",
            &canonical_now(),
            host.process_identity_ref().as_deref(),
        )
        .map_err(|error| format!("contained planner host READY transition failed: {error:?}"))?;
    let mut host_guard = ReadyHostStateGuard::new(
        store.clone(),
        runtime_id,
        local_incarnation_id,
        &host_instance_id,
    );

    let task_view = store
        .get_task(workspace_id, task_id)
        .map_err(|error| format!("planning Task lookup failed: {error:?}"))?
        .ok_or_else(|| "planning Task not found".to_owned())?;
    let occurrence = canonical_now();
    let task_status_event = if task_view.task.status == "READY" {
        let next_version = task_view.task.version.saturating_add(1);
        Some(EventDraft {
            event_id: generate_id("ev"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "Task".to_owned(),
            entity_id: task_id.to_owned(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: next_version,
            hlc_timestamp: occurrence.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: "task.status.changed.v1".to_owned(),
            payload: json!({
                "task_id": task_id,
                "from": "READY",
                "to": "RUNNING",
                "reason_code": "LEAD_PLANNING_SESSION_READY",
                "actor": {"service_id":"PlanningCoordinator"},
                "aggregate_version": next_version,
                "blocking_conditions": task_view.task.blocking_conditions,
            }),
            recorded_at: occurrence.clone(),
        })
    } else {
        None
    };
    store
        .activate_task_planning_session(ActivateTaskPlanningSession {
            workspace_id: workspace_id.to_owned(),
            agent_session_id: session_id.clone(),
            expected_session_version: 1,
            expected_task_version,
            occurred_at: occurrence.clone(),
            host_instance_id: host_instance_id.clone(),
            native_session_ref: None,
            session_event: EventDraft {
                event_id: generate_id("ev"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: session_id.clone(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: 2,
                hlc_timestamp: occurrence.clone(),
                correlation_id: correlation_id.clone(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({
                    "agent_session_id": session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": binding_id,
                    "endpoint_id": endpoint_id,
                    "runtime_id": runtime_id,
                    "runtime_incarnation_id": local_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "ACTIVE",
                    "reported_at": occurrence,
                }),
                recorded_at: occurrence.clone(),
            },
            task_status_event,
            isolation_admission: Some(proof.clone()),
        })
        .map_err(|error| format!("contained planning activation failed: {error:?}"))?;
    *activated = true;
    host_guard.mark_busy();

    let proposal_store =
        storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
    let record = super::planning::execute_acp_planning_turn(
        &mut host,
        &proposal_store,
        working_dir.clone(),
        workspace_id,
        task_id,
        runtime_id,
        local_incarnation_id,
        &session_id,
        task_spec_revision,
        now_ms,
        &packet_text,
    )
    .map_err(|error| format!("contained planning turn failed: {error}"))?;
    let stopped = host.stop();
    if let Some(owned_profile) = profile_guard.0.take() {
        let _ = owned_profile.delete();
    }
    if !stopped {
        host_guard.transition("READY")?;
        host_guard.begin_stopping()?;
        host_guard.retain_stopping_pending();
        return Err("contained planning host did not stop cleanly".to_owned());
    }
    // The producer session stays ACTIVE until owner Accept consumes the
    // staged proposal (acceptance requires an ACTIVE producer with its
    // host binding in READY/BUSY); the accept handler settles it CLOSED afterward.
    host_guard.transition("READY")?;
    host_guard.retain_live_session_reference();
    Ok(record)
}
#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
fn contained_acp_drive(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    local_incarnation_id: &str,
    principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    session_id: String,
    host_instance_id: String,
    binding_id: String,
    endpoint_id: String,
    binding: storage_core::AgentBindingRecord,
    packet_text: String,
    proof: storage_core::PlanningIsolationAdmissionProof,
    expected_task_version: u64,
    acp_executable: std::path::PathBuf,
    acp_args: Vec<String>,
    correlation_id: String,
    task_spec_revision: u64,
    now_ms: i64,
    now: String,
    activated: &mut bool,
) -> Result<storage_core::PendingPlanProposalRecord, String> {
    let _ = (store, runtime_id, local_incarnation_id, principal_id, workspace_id, task_id, session_id, host_instance_id, binding_id, endpoint_id, binding, packet_text, proof, expected_task_version, acp_executable, acp_args, correlation_id, task_spec_revision, now_ms, now, activated);
    Err("contained ACP planning spawn is available only on the Windows B-35 row".to_owned())
}

#[allow(clippy::too_many_arguments)]
fn execute_task_planning_turn(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    local_incarnation_id: &str,
    principal_id: &str,
    workspace_id: &str,
    task_id: &str,
    expected_task_version: u64,
    request_id: &str,
    attestation: Option<&crate::environment_isolation::IsolationAttestation>,
) -> Result<storage_core::PendingPlanProposalRecord, String> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let proof = attestation
        .and_then(|row| {
            super::planning::planning_isolation_admission_proof(row, now_ms)
        })
        .ok_or_else(|| {
            "TASK_PLANNING_ISOLATION_UNAVAILABLE: no current ENFORCED IsolationAttestation for planning".to_owned()
        })?;
    let now = canonical_now();
    let preflight = super::planning::prepare_local_task_planning(
        store.clone(),
        domain_task::PreparePlanningAssignment {
            owner_principal_id: principal_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: local_incarnation_id.to_owned(),
            now: now.clone(),
        },
        attestation,
        now_ms,
    )
    .map_err(|error| format!("planning preflight failed: {error:?}"))?;
    preflight
        .require_dispatch()
        .map_err(|error| error.to_string())?;
    let packet = preflight.packet().clone();
    let view = preflight.view().clone();
    let binding_id = view.lead_agent_binding_id.clone();
    let endpoint_id = view.endpoint_id.clone();
    let task_spec_revision = packet.task_spec_revision();

    let binding = store
        .get_agent_binding(principal_id, workspace_id, &binding_id)
        .map_err(|error| format!("planning binding lookup failed: {error:?}"))?
        .ok_or_else(|| "planning lead binding not found".to_owned())?;
    let profiles = store
        .list_agent_profiles(principal_id, workspace_id, &now)
        .map_err(|error| format!("planning profile lookup failed: {error:?}"))?;
    let provider_key = profiles
        .iter()
        .find(|entry| entry.profile.agent_profile_id == binding.agent_profile_id)
        .map(|entry| entry.profile.provider_key.clone())
        .ok_or_else(|| "planning lead profile not found".to_owned())?;

    // Selection before STARTING (001-T33 pattern): exact module + fresh sealed
    // descriptor + production-dispatchable factory gate.
    let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
    let loaded_descriptor = descriptor_service
        .module_for_provider(&provider_key)
        .and_then(|manifest| {
            descriptor_service
                .current(store, manifest, runtime_id, local_incarnation_id, &now)
                .ok()
                .flatten()
        });
    let selection = crate::agents::turn_dispatch::resolve_production_turn_dispatch(
        &provider_key,
        loaded_descriptor.as_ref(),
        std::time::SystemTime::now(),
    )
    .map_err(|refuse| {
        format!(
            "planning dispatch refused before session reservation: {}",
            refuse.reason_code()
        )
    })?;
    crate::agents::adapter_factory::require_production_dispatchable(&selection).map_err(
        |refuse| {
            format!(
                "planning dispatch refused before session reservation: {}",
                refuse.reason_code()
            )
        },
    )?;
    let harness_descriptor_digest =
        crate::agents::turn_dispatch::starting_session_harness_digest(&selection)
            .ok_or_else(|| "planning module selection is missing its descriptor pin".to_owned())?;

    // The v33 session-environment guard requires a durable READY TASK_SHARED
    // Environment row for the attested environment before STARTING admission.
    // Held-scope prepare persists only the journal intent + attestation, so
    // materialize the row here (idempotent exact replay returns READY).
    crate::task_attempt_service::ensure_task_shared_environment_ready(
        store,
        crate::environment_task_prep::TaskEnvironmentPrepRequest {
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: local_incarnation_id.to_owned(),
            principal_id: principal_id.to_owned(),
            environment_id: proof.environment_id.clone(),
            request_id: format!("{request_id}:planning-environment"),
            recorded_at: now.clone(),
            provider_observed_at: now.clone(),
            provider_locator_ref: proof.environment_id.clone(),
        },
    )
    .map_err(|error| format!("planning environment prep failed: {error:?}"))?;

    let session_id = generate_id("ses");
    let host_instance_id = format!("host-{session_id}");
    let correlation_id = format!("planning-{session_id}");
    let started = store
        .start_task_planning_session(TaskPlanningSessionStart {
            principal_id: principal_id.to_owned(),
            request_id: request_id.to_owned(),
            request_payload: json!({ "agent_session_id": session_id, "task_id": task_id }),
            expected_task_version,
            session: AgentSessionRecord {
                agent_session_id: session_id.clone(),
                workspace_id: workspace_id.to_owned(),
                scope_kind: "TASK_PLANNING".to_owned(),
                conversation_id: None,
                conversation_turn_id: None,
                task_id: Some(task_id.to_owned()),
                task_spec_revision: Some(task_spec_revision),
                attempt_id: None,
                agent_binding_id: binding_id.clone(),
                endpoint_id: endpoint_id.clone(),
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: local_incarnation_id.to_owned(),
                configuration_digest: None,
                harness_descriptor_digest: Some(harness_descriptor_digest),
                status: "STARTING".to_owned(),
                started_at: now.clone(),
                last_event_at: None,
                closed_at: None,
                version: 1,
            },
            event: EventDraft {
                event_id: generate_id("ev"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: session_id.clone(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: 1,
                hlc_timestamp: now.clone(),
                correlation_id: correlation_id.clone(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.starting.v1".to_owned(),
                payload: json!({
                    "agent_session_id": session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": binding_id,
                    "endpoint_id": endpoint_id,
                    "runtime_id": runtime_id,
                    "runtime_incarnation_id": local_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "STARTING",
                    "reported_at": now,
                }),
                recorded_at: now.clone(),
            },
            isolation_admission: Some(proof.clone()),
        })
        .map_err(|error| format!("planning session start failed: {error:?}"))?;
    let _ = started;
    let mut activated = false;
    let mut host_guard: Option<ReadyHostStateGuard> = None;
    let result = (|| -> Result<storage_core::PendingPlanProposalRecord, String> {
        // Endpoint executable drift check (same fence as conversation dispatch).
        let endpoint_binding = store
            .get_local_endpoint_binding(runtime_id, local_incarnation_id, &endpoint_id, &now)
            .map_err(|error| format!("planning endpoint binding lookup failed: {error:?}"))?
            .ok_or_else(|| "no fresh Runtime-local endpoint binding for planning".to_owned())?;
        let registered = PathBuf::from(&endpoint_binding.endpoint_ref);
        let canonical_registered = std::fs::canonicalize(&registered)
            .map_err(|_| "registered planning endpoint executable no longer resolves".to_owned())?;
        if !canonical_registered.is_file() {
            return Err("registered planning endpoint executable is not a file".to_owned());
        }
        let canonical_registered =
            crate::agents::strip_windows_extended_path_prefix(canonical_registered);
        let resolved = crate::agents::resolve_opencode_executable()
            .ok_or_else(|| "opencode executable not found".to_owned())?;
        if resolved != canonical_registered {
            return Err(
                "OpenCode executable drifted from the registered endpoint reference".to_owned(),
            );
        }
        // B-35 / Invariant 29: on Windows, never spawn an uncontained loopback
        // OpenCodeServer for Task planning. Route the verified OpenCode
        // executable through the zero-capability AppContainer + Job Object
        // piped ACP boundary (`opencode acp`).
        #[cfg(windows)]
        {
            let record = contained_acp_drive(
                store,
                runtime_id,
                local_incarnation_id,
                principal_id,
                workspace_id,
                task_id,
                session_id.clone(),
                host_instance_id.clone(),
                binding_id.clone(),
                endpoint_id.clone(),
                binding.clone(),
                packet.text().to_owned(),
                proof.clone(),
                expected_task_version,
                canonical_registered,
                vec!["acp".to_owned()],
                correlation_id.clone(),
                task_spec_revision,
                now_ms,
                now.clone(),
                &mut activated,
            )?;
            activated = false;
            return Ok(record);
        }
        #[cfg(not(windows))]
        {
        let working_dir = resolve_workspace_working_dir(
            store,
            principal_id,
            workspace_id,
            runtime_id,
            local_incarnation_id,
        )
        .ok_or_else(|| "no active Workspace root resolves to an existing directory".to_owned())?;
        let mut config = OpenCodeServerConfig::bounded(canonical_registered, working_dir.clone())
            .with_protocol(OpenCodeServerProtocol::V2_0_32)
            .with_environment(OpenCodeEnvironment::from_current_process());
        // Planning never attaches the LiteCowork gateway bridge: the planner
        // holds PROPOSE_ONLY authority and native write tools stay unmediated
        // by design of the closed planning allowlist (A-89).
        if let Ok(model) = std::env::var("LITECOWORK_OPENCODE_MODEL") {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                config = config.with_mcp_bridge_config_json(
                    serde_json::json!({ "model": trimmed }).to_string(),
                );
            }
        }
        let host_started_at = canonical_now();
        let mut native_start_error = None;
        let server = start_host_process(
            store,
            AgentHostInstanceRecord {
                host_instance_id: host_instance_id.clone(),
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: local_incarnation_id.to_owned(),
                agent_profile_id: binding.agent_profile_id.clone(),
                endpoint_id: endpoint_id.clone(),
                hosting_mode: "LOCAL_PER_SESSION".to_owned(),
                state: "STARTING".to_owned(),
                process_identity_ref: None,
                ownership: "LITECOWORK".to_owned(),
                started_at: host_started_at.clone(),
                last_used_at: host_started_at.clone(),
                idle_since: None,
            },
            || canonical_now(),
            || {
                OpenCodeServer::spawn(config).map_err(|error| {
                    native_start_error = Some(error);
                })
            },
            OpenCodeServer::process_identity_ref,
            |mut process| match process.stop() {
                super::opencode_server::OpenCodeProcessState::Exited => Ok(()),
                super::opencode_server::OpenCodeProcessState::Running
                | super::opencode_server::OpenCodeProcessState::ObservationFailed => Err(process),
            },
        )
        .map_err(|error| match error {
            HostStartError::InvalidStartingRecord => {
                "planning host lifecycle rejected its STARTING record".to_owned()
            }
            HostStartError::StoreUnavailable => {
                "planning host lifecycle state could not be committed".to_owned()
            }
            HostStartError::ProcessStartFailed => format!(
                "planning host process failed readiness: {:?}",
                native_start_error.unwrap_or(OpenCodeError::SpawnFailed)
            ),
            HostStartError::StateUnconfirmed => {
                "planning host readiness state is unconfirmed".to_owned()
            }
            HostStartError::CleanupPending(mut process) => {
                let _ = process.stop();
                "planning host cleanup remains unconfirmed".to_owned()
            }
        })?;
        host_guard = Some(ReadyHostStateGuard::new(
            store.clone(),
            runtime_id,
            local_incarnation_id,
            &host_instance_id,
        ));
        let mut adapter = OpenCodeAdapter::new(server);
        adapter.probe_version().map_err(|failure| {
            format!(
                "planning OpenCode version probe failed: {}",
                failure.reason_code()
            )
        })?;
        let native_session = adapter.create_session(&working_dir).map_err(|failure| {
            format!(
                "planning OpenCode create_session failed: {}",
                failure.reason_code()
            )
        })?;

        // Activation: READY Task → RUNNING in the same transaction when first.
        let task_view = store
            .get_task(workspace_id, task_id)
            .map_err(|error| format!("planning Task lookup failed: {error:?}"))?
            .ok_or_else(|| "planning Task not found".to_owned())?;
        let occurrence = canonical_now();
        let (task_status_event, _expected) = if task_view.task.status == "READY" {
            let next_version = task_view.task.version.saturating_add(1);
            (
                Some(EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "Task".to_owned(),
                    entity_id: task_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: next_version,
                    hlc_timestamp: occurrence.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "task.status.changed.v1".to_owned(),
                    payload: json!({
                        "task_id": task_id,
                        "from": "READY",
                        "to": "RUNNING",
                        "reason_code": "LEAD_PLANNING_SESSION_READY",
                        "actor": {"service_id":"PlanningCoordinator"},
                        "aggregate_version": next_version,
                        "blocking_conditions": task_view.task.blocking_conditions,
                    }),
                    recorded_at: occurrence.clone(),
                }),
                next_version,
            )
        } else {
            (None, task_view.task.version)
        };
        store
            .activate_task_planning_session(ActivateTaskPlanningSession {
                workspace_id: workspace_id.to_owned(),
                agent_session_id: session_id.clone(),
                expected_session_version: 1,
                expected_task_version,
                occurred_at: occurrence.clone(),
                host_instance_id: host_instance_id.clone(),
                native_session_ref: Some(native_session.clone()),
                session_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: session_id.clone(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: 2,
                    hlc_timestamp: occurrence.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.started.v1".to_owned(),
                    payload: json!({
                        "agent_session_id": session_id,
                        "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                        "agent_binding_id": binding_id,
                        "endpoint_id": endpoint_id,
                        "runtime_id": runtime_id,
                        "runtime_incarnation_id": local_incarnation_id,
                        "task_spec_revision": task_spec_revision,
                        "session_state": "ACTIVE",
                        "reported_at": occurrence,
                    }),
                    recorded_at: occurrence.clone(),
                },
                task_status_event,
                isolation_admission: Some(proof.clone()),
            })
            .map_err(|error| format!("planning session activation failed: {error:?}"))?;
        activated = true;
        if let Some(guard) = host_guard.as_mut() {
            guard.mark_busy();
        }

        let package = storage_core::conversation::ConversationContextPackage {
            conversation_id: task_id.to_owned(),
            target_agent_binding_id: binding_id.clone(),
            through_message_id: "planning-packet".to_owned(),
            messages: vec![storage_core::conversation::ConversationContextMessage {
                message_id: "planning-packet".to_owned(),
                role: "USER".to_owned(),
                turn_id: None,
                source_agent_binding_id: None,
                content: json!([{ "kind": "TEXT", "text": packet.text() }]),
                resource_refs: json!([]),
                created_at: canonical_now(),
            }],
            omitted_message_count: 0,
        };
        let native_message_id = format!("msg_plan_{session_id}");
        adapter
            .send_context(&native_session, &native_message_id, &package)
            .map_err(|failure| format!("planning send failed: {}", failure.reason_code()))?;
        let answer_text = match adapter.drive_turn(&native_session, StreamBudget::default()) {
            Ok(TurnObservation::Completed { answer_text }) => answer_text,
            Ok(other) => {
                return Err(format!("planning turn did not complete: {other:?}"));
            }
            Err(failure) => {
                return Err(format!(
                    "planning turn failed closed: {}",
                    failure.reason_code()
                ));
            }
        };
        let observed_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let proposal_store = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
        let record = super::planning::stage_plan_proposal_from_native_output_sqlite(
            &proposal_store,
            workspace_id,
            task_id,
            runtime_id,
            local_incarnation_id,
            &session_id,
            task_spec_revision,
            observed_ms,
            answer_text.as_bytes(),
        )
        .map_err(|error| format!("planning proposal staging failed: {error:?}"))?;

        // The producer session stays ACTIVE until owner Accept consumes the
        // staged proposal (acceptance requires an ACTIVE producer with its
        // host binding); the accept handler settles it CLOSED afterward.
        // The per-session process stops when the adapter drops at scope end.
        activated = false;
        if let Some(guard) = host_guard.as_mut() {
            guard.transition("READY")?;
            guard.retain_live_session_reference();
        }
        Ok(record)
        }
    })();
    if let Err(error) = &result {
        // Best-effort session settlement; the original error stays authoritative.
        if activated {
            let _ = settle_planning_session(
                store,
                workspace_id,
                &session_id,
                2,
                "LOST",
                runtime_id,
                local_incarnation_id,
                &correlation_id,
                &binding_id,
                &endpoint_id,
                task_id,
                task_spec_revision,
            );
        } else {
            let occurred = canonical_now();
            let _ = store.mark_starting_task_planning_session_lost(MarkStartingAgentSessionLost {
                workspace_id: workspace_id.to_owned(),
                agent_session_id: session_id.clone(),
                expected_version: 1,
                occurred_at: occurred.clone(),
                event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: session_id.clone(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: 2,
                    hlc_timestamp: occurred.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.lost.v1".to_owned(),
                    payload: json!({
                        "agent_session_id": session_id,
                        "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                        "agent_binding_id": binding_id,
                        "endpoint_id": endpoint_id,
                        "runtime_id": runtime_id,
                        "runtime_incarnation_id": local_incarnation_id,
                        "task_spec_revision": task_spec_revision,
                        "session_state": "LOST",
                        "reported_at": occurred,
                    }),
                    recorded_at: occurred.clone(),
                },
            });
        }
        let _ = error;
    }
    result
}

#[allow(clippy::too_many_arguments)]
/// Outcome of one mediated attempt-execution dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AttemptExecutionOutcome {
    pub attempt_id: String,
    pub approval_id: String,
    pub effect_id: String,
    /// True when approval already existed and the write executed inline.
    pub executed_now: bool,
}

