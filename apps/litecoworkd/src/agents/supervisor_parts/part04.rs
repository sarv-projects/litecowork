// Twelve distinct turn-identity inputs; a parameter struct would only relabel
// them at this executor's single call site in this module.
#[allow(clippy::too_many_arguments)]
fn execute_agent_turn(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    principal_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    turn_version: u64,
    retry_ordinal: u32,
    session_id: &str,
    starting_session_version: u64,
    host_instance_id: &str,
    agent_binding_id: &str,
    provider_key: &str,
    agent_profile_id: &str,
    endpoint_id: &str,
    host_runtime_id: &str,
    host_runtime_incarnation_id: &str,
    correlation_id: &str,
    cancel: &CancelSignal,
    native_permissions: &NativePermissionRegistry,
    host_supervisor: &DynHostSupervisor,
    presentation_binder: &crate::presentation_binder::PresentationBinder,
    selection: &crate::agents::turn_dispatch::TurnDispatchSelection,
) -> Result<TurnOutcome, String> {
    let conv_store = SqliteConversationStore::new(store.clone());

    // Parse the stored provider key once at the boundary. The canonical stored
    // form is upper case (`OPENCODE`); an unknown key fails closed below.
    let provider = NativeProviderKey::from_profile_key(provider_key);

    // 001-T33 / 002-T20: selection + harness_descriptor_digest were admitted on
    // STARTING. Re-load the sealed descriptor and refuse spawn if the digest
    // drifted. Production dispatch requires the OpenCode HTTP factory only.
    let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
    let selection_now_rfc = now_utc_rfc3339();
    let loaded_descriptor = descriptor_service
        .module_for_provider(provider_key)
        .and_then(|manifest| {
            descriptor_service
                .current(
                    store,
                    manifest,
                    host_runtime_id,
                    host_runtime_incarnation_id,
                    &selection_now_rfc,
                )
                .ok()
                .flatten()
        });
    let admitted_descriptor = match loaded_descriptor.as_ref() {
        Some(descriptor) if descriptor.descriptor_digest == selection.descriptor_digest => {
            descriptor
        }
        _ => {
            return Err(format!(
                "Agent turn dispatch refused before native spawn: {}",
                crate::agents::turn_dispatch::TurnDispatchRefuse::DescriptorStaleOrInvalid
                    .reason_code()
            ));
        }
    };
    crate::agents::turn_dispatch::refuse_unsupported_turn_capabilities(
        admitted_descriptor,
        &crate::agents::turn_dispatch::TurnCapabilityRequest::ordinary_text(),
    )
    .map_err(|refuse| {
        format!(
            "Agent turn dispatch refused before native spawn: {}",
            refuse.reason_code()
        )
    })?;
    let factory = crate::agents::adapter_factory::require_production_dispatchable(selection)
        .map_err(|refuse| {
            format!(
                "Agent turn dispatch refused before native spawn: {}",
                refuse.reason_code()
            )
        })?;
    let _ = factory;

    // Native session establishment. ACP kinds are matched explicitly so a future
    // production enablement cannot silently fall through an OpenCode-shaped path.
    match (provider, selection.kind) {
        (
            Some(NativeProviderKey::OpenCode),
            crate::agents::turn_dispatch::TurnDispatchKind::OpenCodeHttpV2_0_32,
        ) => {
            // Dispatch exactly the executable the probe registered for this
            // endpoint and re-validate it is the same canonical path. Probe or
            // dispatch executable drift fails the turn closed with no native spawn.
            let now = now_utc_rfc3339();
            let binding = store
                .get_local_endpoint_binding(
                    host_runtime_id,
                    host_runtime_incarnation_id,
                    endpoint_id,
                    &now,
                )
                .map_err(|e| format!("Query endpoint binding error: {e:?}"))?
                .ok_or_else(|| {
                    "no fresh Runtime-local endpoint binding for the OpenCode endpoint".to_owned()
                })?;
            let registered = PathBuf::from(&binding.endpoint_ref);
            let canonical_registered = std::fs::canonicalize(&registered).map_err(|_| {
                "registered OpenCode endpoint executable no longer resolves".to_owned()
            })?;
            if !canonical_registered.is_file() {
                return Err("registered OpenCode endpoint executable is not a file".to_owned());
            }
            // Match the probe locator form: strip Windows `\\?\` so CreateProcess
            // and the shared resolver compare equal after canonicalize.
            let canonical_registered =
                crate::agents::strip_windows_extended_path_prefix(canonical_registered);
            // Re-resolve through the shared resolver and require the same canonical
            // path, so a changed PATH or a replaced executable fails closed.
            let resolved = crate::agents::resolve_opencode_executable()
                .ok_or_else(|| "opencode executable not found".to_owned())?;
            if resolved != canonical_registered {
                return Err(
                    "OpenCode executable drifted from the registered endpoint reference".to_owned(),
                );
            }
            let exe = canonical_registered;
            let working_dir = resolve_workspace_working_dir(
                store,
                principal_id,
                workspace_id,
                runtime_id,
                host_runtime_incarnation_id,
            )
            .ok_or_else(|| {
                "no active Workspace root resolves to an existing directory".to_owned()
            })?;
            // The child is given the same bounded variable allow list that the adapter
            // clears the environment to, sourced from this process. Without it the agent
            // child starts with no HOME and no PATH and cannot run at all.
            let mut config = OpenCodeServerConfig::bounded(exe, working_dir.clone())
                .with_protocol(OpenCodeServerProtocol::V2_0_32)
                .with_environment(OpenCodeEnvironment::from_current_process());
            // Attach the local LiteCowork Gateway Bridge MCP server via inline
            // OPENCODE_CONFIG_CONTENT (preserving the user's native OpenCode model
            // unless LITECOWORK_OPENCODE_MODEL is explicitly configured).
            let disable_bridge = std::env::var("LITECOWORK_DISABLE_OPENCODE_MCP_BRIDGE")
                .map(|value| matches!(value.trim(), "1" | "true" | "TRUE"))
                .unwrap_or(false);
            if !disable_bridge && let Ok(daemon_exe) = std::env::current_exe() {
                let attachment = crate::mcp_bridge::McpServerAttachment::litecowork_bridge(
                    &daemon_exe,
                    None,
                    Some(workspace_id),
                    None,
                    crate::mcp_bridge::BridgeScope::Conversation,
                );
                config = config.with_mcp_bridge_config_json(attachment.to_opencode_config_json());
            } else if let Ok(model) = std::env::var("LITECOWORK_OPENCODE_MODEL") {
                let trimmed = model.trim();
                if !trimmed.is_empty() {
                    config = config.with_mcp_bridge_config_json(
                        serde_json::json!({ "model": trimmed }).to_string(),
                    );
                }
            }

            let host_started_at = now_utc_rfc3339();
            let mut native_start_error = None;
            let server = start_host_process(
                store,
                AgentHostInstanceRecord {
                    host_instance_id: host_instance_id.to_owned(),
                    runtime_id: host_runtime_id.to_owned(),
                    runtime_incarnation_id: host_runtime_incarnation_id.to_owned(),
                    agent_profile_id: agent_profile_id.to_owned(),
                    endpoint_id: endpoint_id.to_owned(),
                    hosting_mode: "LOCAL_PER_SESSION".to_owned(),
                    state: "STARTING".to_owned(),
                    process_identity_ref: None,
                    ownership: "LITECOWORK".to_owned(),
                    started_at: host_started_at.clone(),
                    last_used_at: host_started_at.clone(),
                    idle_since: None,
                },
                || now_utc_rfc3339(),
                || {
                    OpenCodeServer::spawn(config).map_err(|error| {
                        native_start_error = Some(error);
                    })
                },
                OpenCodeServer::process_identity_ref,
                |mut process| match process.stop() {
                    super::opencode_server::OpenCodeProcessState::Exited => Ok(()),
                    super::opencode_server::OpenCodeProcessState::Running
                    | super::opencode_server::OpenCodeProcessState::ObservationFailed => {
                        Err(process)
                    }
                },
            )
            .map_err(|error| match error {
                HostStartError::InvalidStartingRecord => {
                    "OpenCode host lifecycle rejected its STARTING record".to_owned()
                }
                HostStartError::StoreUnavailable => {
                    "OpenCode host lifecycle state could not be committed".to_owned()
                }
                HostStartError::ProcessStartFailed => format!(
                    "OpenCode host process failed readiness: {:?}",
                    native_start_error
                        .unwrap_or(super::opencode_server::OpenCodeError::SpawnFailed)
                ),
                HostStartError::StateUnconfirmed => {
                    "OpenCode host readiness state is unconfirmed".to_owned()
                }
                HostStartError::CleanupPending(mut process) => {
                    let process_identity_ref = process.process_identity_ref();
                    let exit_observed = matches!(
                        process.stop(),
                        super::opencode_server::OpenCodeProcessState::Exited
                    );
                    let cleanup_settled = super::host_supervisor::settle_host_cleanup_retry(
                        store,
                        host_runtime_id,
                        host_runtime_incarnation_id,
                        host_instance_id,
                        &process_identity_ref,
                        exit_observed,
                        &now_utc_rfc3339,
                    );
                    if cleanup_settled {
                        "OpenCode readiness commit failed; startup process was stopped".to_owned()
                    } else {
                        "OpenCode host cleanup remains unconfirmed".to_owned()
                    }
                }
            })?;
            let mut host_state_guard = ReadyHostStateGuard::new(
                store.clone(),
                host_runtime_id,
                host_runtime_incarnation_id,
                host_instance_id,
            );

            // Drive the native boundary through the provider-neutral AgentAdapter
            // (001-T04) rather than hand-parsing SSE. The host process is durable
            // STARTING before spawn and READY only after native health is observed.
            let mut adapter = OpenCodeAdapter::new(server).with_cancel(cancel.clone());

            // Phase 1: version/capability probe (B-03). A failed probe is a typed
            // FAILED turn with the USER message kept and no fallback (AC-015).
            adapter.probe_version().map_err(|f| {
                format!("OpenCode adapter version probe failed: {}", f.reason_code())
            })?;

            // Phase 2: create the native session; the handle binds to SQLite only.
            let native_session = adapter
                .create_session(&working_dir)
                .map_err(|f| format!("OpenCode create_session failed: {}", f.reason_code()))?;
            // Honor explicit host model override only when LITECOWORK_OPENCODE_MODEL
            // is set as `<provider>/<model>`; never silently override user config.
            if let Ok(model_override) = std::env::var("LITECOWORK_OPENCODE_MODEL")
                && let Some((provider_id, model_id)) = model_override.trim().split_once('/')
                && !provider_id.is_empty()
                && !model_id.is_empty()
            {
                adapter
                    .server_mut()
                    .set_session_model(&native_session, provider_id, model_id)
                    .map_err(|error| {
                        format!("OpenCode set_session_model failed: {error:?}")
                    })?;
            }

            // Attach observers only after the provider returned its exact native
            // session ID; permission correlation must never infer this identity.
            let usage_collector = UsageCollector::default();
            let permission_scope = NativePermissionScope {
                workspace_id: workspace_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                turn_id: turn_id.to_owned(),
                retry_ordinal,
                agent_session_id: session_id.to_owned(),
                runtime_incarnation_id: host_runtime_incarnation_id.to_owned(),
                native_session_id: native_session.clone(),
            };
            let (permission_sender, permission_receiver) =
                sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
            let permission_bus = crate::transient_frames::transient_bus().clone();
            let _permission_mailbox = native_permissions
                .register_mailbox(
                    permission_scope.clone(),
                    permission_sender,
                    permission_bus.clone(),
                )
                .map_err(|_| "OpenCode permission command mailbox unavailable".to_owned())?;
            let permission_registry = native_permissions.clone();
            let control_scope = permission_scope.clone();
            let control_cancel = cancel.clone();
            let control_bus = permission_bus.clone();
            let control_root = std::fs::canonicalize(&working_dir).ok();
            adapter = adapter.with_control_service(Box::new(move |server| {
                if !control_cancel.is_requested() {
                    // OpenCode v2 delivers permission requests by polling, not
                    // SSE: register any new pending native requests first.
                    let pending_result =
                        server.list_session_permissions(&control_scope.native_session_id);
                    if std::env::var_os("LITECOWORK_PERM_POLL_DEBUG").is_some() {
                        match &pending_result {
                            Ok(value) => eprintln!(
                                "[perm-poll] scope_turn={} pending={}",
                                control_scope.turn_id,
                                value.get("data").and_then(serde_json::Value::as_array).map(|items| items.len()).unwrap_or(usize::MAX)
                            ),
                            Err(error) => {
                                eprintln!("[perm-poll] list failed: {error:?}")
                            }
                        }
                    }
                    if let Ok(pending) = pending_result {
                        let known =
                            permission_registry.registered_native_ids(&control_scope);
                        if let Some(items) =
                            pending.get("data").and_then(serde_json::Value::as_array)
                        {
                            for item in items {
                                let request_id = item
                                    .get("id")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default();
                                if known.contains(request_id) {
                                    continue;
                                }
                                match permission_registry.register_polled(
                                    &control_scope,
                                    control_root.as_deref(),
                                    item,
                                ) {
                                    Ok(prompt) => {
                                        if std::env::var_os("LITECOWORK_PERM_POLL_DEBUG")
                                            .is_some()
                                        {
                                            eprintln!(
                                                "[perm-poll] REGISTERED token={} item={}",
                                                prompt.prompt_token, item
                                            );
                                        }
                                        publish_native_permission_prompt(
                                            &control_bus,
                                            &control_scope,
                                            &prompt,
                                        );
                                    }
                                    Err(error) => {
                                        if std::env::var_os("LITECOWORK_PERM_POLL_DEBUG")
                                            .is_some()
                                        {
                                            eprintln!(
                                                "[perm-poll] REGISTER_FAILED {error:?} item={item}"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    permission_registry.service_queued_commands(
                        server,
                        &control_scope,
                        &permission_receiver,
                        &control_bus,
                    );
                }
                Ok(())
            }));
            adapter = adapter.with_observer(Box::new(ObserverSet(vec![
                Box::new(NativePermissionObserver::new(
                    native_permissions.clone(),
                    permission_scope,
                    permission_bus.clone(),
                    std::fs::canonicalize(&working_dir).ok(),
                )),
                Box::new(crate::transient_frames::TurnFramePublisher::new(
                    crate::transient_frames::transient_bus().clone(),
                    workspace_id,
                    conversation_id,
                    turn_id,
                    session_id,
                    retry_ordinal,
                )),
                Box::new(usage_collector.clone()),
                Box::new(crate::transient_frames::TurnActivityRecorder::new(
                    crate::transient_frames::transient_bus().clone(),
                    workspace_id,
                    conversation_id,
                    turn_id,
                    retry_ordinal,
                    {
                        let activity_store = conv_store.clone();
                        Box::new(move |record| {
                            activity_store
                                .append_conversation_turn_activity(record)
                                .is_ok()
                        })
                    },
                )),
            ])));

            // Activate session in SQLite
            let now = now_utc_rfc3339();
            let (expected_session_version, active_session_version) =
                session_activation_versions(starting_session_version).ok_or_else(|| {
                    "AgentSession version cannot advance for activation".to_owned()
                })?;
            let activation = ActivateConversationAgentSession {
                principal_id: principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                agent_session_id: session_id.to_owned(),
                expected_session_version,
                expected_turn_version: turn_version,
                occurred_at: now.clone(),
                host_instance_id: host_instance_id.to_owned(),
                native_session_ref: Some(native_session.clone()),
                session_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: session_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: active_session_version,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.started.v1".to_owned(),
                    // Exact payload shape is enforced by
                    // `activate_conversation_agent_session` (endpoint/runtime pins
                    // from the reserved AgentSession row must be echoed here).
                    payload: json!({
                        "agent_session_id": session_id,
                        "task_spec_revision": null,
                        "scope": {
                            "kind": "CONVERSATION",
                            "conversation_id": conversation_id,
                            "conversation_turn_id": turn_id,
                        },
                        "agent_binding_id": agent_binding_id,
                        "endpoint_id": endpoint_id,
                        "runtime_id": host_runtime_id,
                        "runtime_incarnation_id": host_runtime_incarnation_id,
                        "session_state": "ACTIVE",
                        "reported_at": now,
                    }),
                    recorded_at: now.clone(),
                },
                turn_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "ConversationTurn".to_owned(),
                    entity_id: turn_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: turn_version + 1,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "conversation.turn.status.changed.v1".to_owned(),
                    payload: json!({
                        "turn_id": turn_id,
                        "from": "OPEN",
                        "to": "RUNNING",
                        "reason_code": "SESSION_READY",
                        "agent_session_id": session_id,
                        "aggregate_version": turn_version + 1,
                    }),
                    recorded_at: now.clone(),
                },
            };

            let activated = store
                .activate_conversation_agent_session(activation)
                .map_err(|e| format!("Activate session error: {e:?}"))?;
            host_state_guard.mark_busy();

            // Load context package
            let context = conv_store
                .load_conversation_context_for_turn(
                    principal_id,
                    workspace_id,
                    conversation_id,
                    turn_id,
                )
                .map_err(|e| format!("Load context error: {e:?}"))?;
            // B-08: reauthorize every attached Resource and inline its text before the
            // window runs; any refusal fails the turn before dispatch with a typed reason.
            let context = super::resource_materializer::materialize_conversation_resources(
                store,
                workspace_id,
                context,
            )
            .map_err(|e| format!("Resource materialization failed: {}", e.reason_code()))?;
            // B-07: reduce an over-budget prefix with the explicit notice, or refuse
            // the turn with a typed error. Never a silent truncation.
            let (context, _context_reduction) =
                super::conversation_prompt::window_conversation_context(
                    context,
                    super::conversation_prompt::MAX_NATIVE_CONVERSATION_INPUT_BYTES,
                )
                .map_err(|e| format!("Context window error: {e:?}"))?;
            let prompt_bytes =
                super::conversation_prompt::encode_conversation_context_prompt(&context)
                    .map(|prompt| prompt.len())
                    .unwrap_or(0);

            // Phase 3: dispatch the bounded committed context only after the
            // activation commit above. The native message id correlates native
            // events; it is not treated as an idempotency guarantee.
            let native_msg_id = format!("msg_{}", generate_id("m"));
            adapter
                .send_context(&native_session, &native_msg_id, &context)
                .map_err(|f| format!("Send context error: {}", f.reason_code()))?;

            // Phase 4: consume the correlated, bounded event stream through the
            // normalizer under a line-resetting idle/heartbeat watchdog (replaces
            // the old hard 60 s cap). Every event is correlated to the native
            // session; uncorrelated, foreign-session, oversized and unknown frames
            // are dropped and counted, never projected (AC-008).
            let observation = match adapter.drive_turn(&native_session, StreamBudget::default()) {
                Ok(TurnObservation::StopUnconfirmed) => adapter
                    .reconcile_stop(&native_session, &native_msg_id, Duration::from_secs(5))
                    .ok()
                    .flatten()
                    .map(Ok)
                    .unwrap_or(Ok(TurnObservation::StopUnconfirmed)),
                observation => observation,
            };
            // Temporary host-gated diagnosis for Batch 5 E2E-01 stream outcome.
            eprintln!(
                "{}",
                serde_json::json!({
                    "event": "conversation.opencode_drive_turn.outcome",
                    "turn_id": turn_id,
                    "native_session_id": native_session,
                    "native_message_id": native_msg_id,
                    "outcome": match &observation {
                        Ok(TurnObservation::Completed { answer_text }) => format!(
                            "Completed(len={})",
                            answer_text.len()
                        ),
                        Ok(other) => format!("{other:?}"),
                        Err(failure) => format!("Err({})", failure.reason_code()),
                    },
                })
            );

            let disposition = apply_observed_turn(
                TurnSettlementScope {
                    store,
                    runtime_id,
                    principal_id,
                    workspace_id,
                    conversation_id,
                    turn_id,
                    session_id,
                    correlation_id,
                },
                observation,
                turn_usage(usage_collector.snapshot(), prompt_bytes, 0),
            )?;

            let accumulated_text = match disposition {
                ObservedTurnDisposition::Response(answer_text) => answer_text,
                ObservedTurnDisposition::Cancelled => {
                    // The close transaction atomically returns the host row to
                    // READY. Stop the per-session process only after that durable
                    // settlement, then publish STOPPED only after exit is observed.
                    host_state_guard.mark_ready_after_session_close();
                    finish_per_session_host(&mut adapter, &mut host_state_guard)?;
                    return Ok(TurnOutcome::Cancelled);
                }
                ObservedTurnDisposition::Unconfirmed => {
                    // The interrupt was sent but quiescence was not observed in time.
                    // The turn stays CANCEL_REQUESTED; CANCELLED is never fabricated.
                    // Keep the durable AgentSessionHostBinding live and transfer the
                    // native process handle to the Runtime host owner. Dropping the
                    // per-turn adapter here would kill a process whose session is
                    // still unresolved and discard the only private wait handle.
                    let process: Box<dyn RetainedNativeHost> =
                        Box::new(adapter.into_server());
                    match host_supervisor.retain_process(host_instance_id, session_id, process) {
                        Ok(()) => host_state_guard.retain_live_session_reference(),
                        Err(mut process) => {
                            // Host identity is unique per AgentSession. If durable
                            // corruption or a collision violates that invariant,
                            // attempt owner cleanup but do not claim cancellation.
                            let _ = process.stop_and_observe_exit();
                            return Err(
                                "OpenCode host process could not be retained for reconciliation"
                                    .to_owned(),
                            );
                        }
                    }
                    return Ok(TurnOutcome::StopUnconfirmed);
                }
                ObservedTurnDisposition::Failed {
                    reason_code,
                    settlement_succeeded,
                } => {
                    // Settle FAILED here so whatever usage was observed is recorded;
                    // the dispatcher's later settle of an already-settled turn is a no-op.
                    if settlement_succeeded {
                        // LOST has released the AgentSession reference. Mark this
                        // per-turn host degraded, then stop it through STOPPING.
                        host_state_guard.mark_degraded_after_session_loss()?;
                        finish_per_session_host(&mut adapter, &mut host_state_guard)?;
                    }
                    return Err(format!("OpenCode turn failed closed: {reason_code}"));
                }
            };

            // The commit identity is deterministic in (turn, retry ordinal, native
            // message) so a repeated commit attempt replays the stored receipt instead
            // of writing a second answer (B-04).
            let final_message_id = format!("msg-agent-{turn_id}-{retry_ordinal}");
            let provider_response_id =
                provider_response_commit_identity(turn_id, retry_ordinal, &native_msg_id);
            let now = now_utc_rfc3339();
            let commit_resp = CommitConversationAgentResponse {
                request: WorkspaceCreateRequest {
                    principal_id: principal_id.to_owned(),
                    request_id: format!("req-commit-{turn_id}-{retry_ordinal}"),
                    request_payload: json!({
                        "turn_id": turn_id,
                        "retry_ordinal": retry_ordinal,
                        "provider_response_id": provider_response_id,
                    }),
                },
                principal_id: principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                turn_id: turn_id.to_owned(),
                agent_session_id: session_id.to_owned(),
                expected_turn_version: activated.turn.version,
                expected_session_version: activated.session.version,
                retry_ordinal,
                provider_response_id,
                usage: turn_usage(
                    usage_collector.snapshot(),
                    prompt_bytes,
                    accumulated_text.len(),
                ),
                turn_status: ConversationTurnStatus::Completed,
                message: ConversationMessageRecord {
                    message_id: final_message_id.clone(),
                    conversation_id: conversation_id.to_owned(),
                    author: json!({ "kind": "AGENT", "agent_binding_id": agent_binding_id }),
                    role: "AGENT".to_owned(),
                    agent_session_id: Some(session_id.to_owned()),
                    agent_binding_id: Some(agent_binding_id.to_owned()),
                    turn_id: Some(turn_id.to_owned()),
                    content: json!([{ "kind": "TEXT", "text": accumulated_text }]),
                    resource_refs: json!([]),
                    source_channel_ref: None,
                    created_at: now.clone(),
                },
                message_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "Conversation".to_owned(),
                    entity_id: conversation_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: 3,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "conversation.message.added.v1".to_owned(),
                    payload: json!({
                        "conversation_id": conversation_id,
                        "message_id": final_message_id,
                        "role": "AGENT",
                    }),
                    recorded_at: now.clone(),
                },
                turn_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "ConversationTurn".to_owned(),
                    entity_id: turn_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: activated.turn.version + 1,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "conversation.turn.settled.v1".to_owned(),
                    payload: json!({
                        "turn_id": turn_id,
                        "from": "RUNNING",
                        "to": "COMPLETED",
                        "aggregate_version": activated.turn.version + 1,
                    }),
                    recorded_at: now.clone(),
                },
                session_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: session_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: activated.session.version + 1,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.closed.v1".to_owned(),
                    payload: json!({
                        "agent_session_id": session_id,
                        "from": "ACTIVE",
                        "to": "CLOSED",
                        "aggregate_version": activated.session.version + 1,
                    }),
                    recorded_at: now.clone(),
                },
            };

            let committed_response =
                retry_transient_store_commit(3, Duration::from_millis(100), || {
                    conv_store.commit_conversation_agent_response(commit_resp.clone())
                })
                .map_err(|e| format!("Commit response error: {e:?}"))?;

            // Rich output is a best-effort immutable companion. The binder sees only
            // the exact committed record and runs after the Conversation transaction.
            // Its failure cannot roll back or retry the provider turn.
            let _ = presentation_binder.bind_after_commit(principal_id, &committed_response);

            // The response transaction closes the AgentSession and returns its
            // host row to READY. The process remains owned until after this commit;
            // only observed process exit can move the per-session row to STOPPED.
            host_state_guard.mark_ready_after_session_close();
            finish_per_session_host(&mut adapter, &mut host_state_guard)?;

            Ok(TurnOutcome::Committed)
        }
        (
            Some(NativeProviderKey::ClaudeCode),
            crate::agents::turn_dispatch::TurnDispatchKind::AcpClaudeAgentSdk,
        )
        | (
            Some(NativeProviderKey::Codex),
            crate::agents::turn_dispatch::TurnDispatchKind::AcpCodexAppServer,
        )
        | (
            Some(NativeProviderKey::Devin),
            crate::agents::turn_dispatch::TurnDispatchKind::AcpDevin,
        )
        | (
            Some(NativeProviderKey::Antigravity),
            crate::agents::turn_dispatch::TurnDispatchKind::AcpAntigravity,
        ) => {
            // Bounded ACP v1 subprocess spawn path. Remains gated above by
            // `require_production_dispatchable` until provider conformance is promoted.
            let now = now_utc_rfc3339();
            let binding = store
                .get_local_endpoint_binding(
                    host_runtime_id,
                    host_runtime_incarnation_id,
                    endpoint_id,
                    &now,
                )
                .map_err(|e| format!("Query ACP endpoint binding error: {e:?}"))?
                .ok_or_else(|| {
                    "no fresh Runtime-local endpoint binding for the ACP endpoint".to_owned()
                })?;
            let canonical_registered = std::fs::canonicalize(PathBuf::from(&binding.endpoint_ref))
                .map_err(|_| "registered ACP endpoint executable no longer resolves".to_owned())?;
            if !canonical_registered.is_file() {
                return Err("registered ACP endpoint executable is not a file".to_owned());
            }
            let working_dir = resolve_workspace_working_dir(
                store,
                principal_id,
                workspace_id,
                runtime_id,
                host_runtime_incarnation_id,
            )
            .ok_or_else(|| {
                "no active Workspace root resolves to an existing directory".to_owned()
            })?;
            let config = crate::agents::acp_subprocess::AcpSubprocessConfig::bounded(
                canonical_registered,
                working_dir.clone(),
            );
            let host_started_at = now_utc_rfc3339();
            let mut acp_spawn_error = None;
            let mut host = start_host_process(
                store,
                AgentHostInstanceRecord {
                    host_instance_id: host_instance_id.to_owned(),
                    runtime_id: host_runtime_id.to_owned(),
                    runtime_incarnation_id: host_runtime_incarnation_id.to_owned(),
                    agent_profile_id: agent_profile_id.to_owned(),
                    endpoint_id: endpoint_id.to_owned(),
                    hosting_mode: "LOCAL_PER_SESSION".to_owned(),
                    state: "STARTING".to_owned(),
                    process_identity_ref: None,
                    ownership: "LITECOWORK".to_owned(),
                    started_at: host_started_at.clone(),
                    last_used_at: host_started_at.clone(),
                    idle_since: None,
                },
                || now_utc_rfc3339(),
                || {
                    let mut spawned = crate::agents::acp_subprocess::AcpSubprocessHost::spawn(config)
                        .map_err(|error| {
                            acp_spawn_error = Some(error);
                        })?;
                    spawned.initialize().map_err(|error| {
                        let _ = spawned.stop();
                        acp_spawn_error = Some(error);
                    })?;
                    Ok(spawned)
                },
                |_| format!("acp:{host_instance_id}"),
                |mut process| {
                    if process.stop() {
                        Ok(())
                    } else {
                        Err(process)
                    }
                },
            )
            .map_err(|_| {
                format!(
                    "ACP host process failed readiness: {:?}",
                    acp_spawn_error.unwrap_or(crate::agents::acp_client::AcpClientFault::Io)
                )
            })?;
            let mut host_state_guard = ReadyHostStateGuard::new(
                store.clone(),
                host_runtime_id,
                host_runtime_incarnation_id,
                host_instance_id,
            );

            let mut mcp_servers = Vec::new();
            if let Ok(daemon_exe) = std::env::current_exe() {
                let attachment = crate::mcp_bridge::McpServerAttachment::litecowork_bridge(
                    &daemon_exe,
                    None,
                    Some(workspace_id),
                    None,
                    crate::mcp_bridge::BridgeScope::Conversation,
                );
                mcp_servers.push(attachment.to_acp_value());
            }
            let native_session = host
                .create_session_with_mcp(&mcp_servers)
                .map_err(|f| format!("ACP session/new failed: {f:?}"))?;

            // Activate AgentSession (STARTING -> ACTIVE) and ConversationTurn (OPEN -> RUNNING)
            let now = now_utc_rfc3339();
            let (expected_session_version, active_session_version) =
                session_activation_versions(starting_session_version).ok_or_else(|| {
                    "AgentSession version cannot advance for activation".to_owned()
                })?;
            let activation = ActivateConversationAgentSession {
                principal_id: principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                agent_session_id: session_id.to_owned(),
                expected_session_version,
                expected_turn_version: turn_version,
                occurred_at: now.clone(),
                host_instance_id: host_instance_id.to_owned(),
                native_session_ref: Some(native_session.clone()),
                session_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: session_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: active_session_version,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.started.v1".to_owned(),
                    payload: json!({
                        "agent_session_id": session_id,
                        "task_spec_revision": null,
                        "scope": {
                            "kind": "CONVERSATION",
                            "conversation_id": conversation_id,
                            "conversation_turn_id": turn_id,
                        },
                        "agent_binding_id": agent_binding_id,
                        "endpoint_id": endpoint_id,
                        "runtime_id": host_runtime_id,
                        "runtime_incarnation_id": host_runtime_incarnation_id,
                        "session_state": "ACTIVE",
                        "reported_at": now,
                    }),
                    recorded_at: now.clone(),
                },
                turn_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "ConversationTurn".to_owned(),
                    entity_id: turn_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: turn_version + 1,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "conversation.turn.status.changed.v1".to_owned(),
                    payload: json!({
                        "turn_id": turn_id,
                        "from": "OPEN",
                        "to": "RUNNING",
                        "reason_code": "SESSION_READY",
                        "agent_session_id": session_id,
                        "aggregate_version": turn_version + 1,
                    }),
                    recorded_at: now.clone(),
                },
            };
            let activated = store
                .activate_conversation_agent_session(activation)
                .map_err(|e| format!("Activate ACP session error: {e:?}"))?;

            let context = conv_store
                .load_conversation_context_for_turn(
                    principal_id,
                    workspace_id,
                    conversation_id,
                    turn_id,
                )
                .map_err(|e| format!("Load context error: {e:?}"))?;
            let context = super::resource_materializer::materialize_conversation_resources(
                store,
                workspace_id,
                context,
            )
            .map_err(|e| format!("Resource materialization failed: {}", e.reason_code()))?;
            let (context, _reduction) = super::conversation_prompt::window_conversation_context(
                context,
                super::conversation_prompt::MAX_NATIVE_CONVERSATION_INPUT_BYTES,
            )
            .map_err(|e| format!("Context window error: {e:?}"))?;
            let prompt_text =
                super::conversation_prompt::encode_conversation_context_prompt(&context)
                    .map_err(|e| format!("Encode prompt error: {e:?}"))?;
            let prompt_bytes = prompt_text.len();

            let mut handler =
                crate::agents::acp_subprocess::BoundedAcpClientHandler::new(working_dir, |_| {
                    crate::agents::adapter::AcpPermissionDecision::Deny
                });
            let outcome = host
                .prompt(&native_session, &prompt_text, &mut handler, Some(&cancel))
                .map_err(|f| {
                    let _ = host.stop();
                    format!("ACP session/prompt failed: {f:?}")
                })?;

            if outcome.stop_reason == crate::agents::acp_client::AcpStopReason::Cancelled {
                let exited = host.stop();
                if exited {
                    host_state_guard.mark_ready_after_session_close();
                    let _ = host_state_guard.begin_stopping();
                    let _ = host_state_guard.finish_stopped();
                } else {
                    host_state_guard.retain_stopping_pending();
                }
                return Ok(TurnOutcome::Cancelled);
            }

            let mut accumulated_text = String::new();
            for update in &outcome.updates {
                if let crate::agents::adapter::AcpSessionUpdate::AgentMessageChunk { text } =
                    update
                {
                    accumulated_text.push_str(text);
                }
            }
            if accumulated_text.trim().is_empty() {
                let _ = host.stop();
                return Err("ACP provider completed turn without text output".to_owned());
            }

            let final_message_id = format!("msg-agent-{turn_id}-{retry_ordinal}");
            let provider_response_id =
                provider_response_commit_identity(turn_id, retry_ordinal, &native_session);
            let now = now_utc_rfc3339();
            let commit_resp = CommitConversationAgentResponse {
                request: WorkspaceCreateRequest {
                    principal_id: principal_id.to_owned(),
                    request_id: format!("req-commit-{turn_id}-{retry_ordinal}"),
                    request_payload: json!({
                        "turn_id": turn_id,
                        "retry_ordinal": retry_ordinal,
                        "provider_response_id": provider_response_id,
                    }),
                },
                principal_id: principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                turn_id: turn_id.to_owned(),
                agent_session_id: session_id.to_owned(),
                expected_turn_version: activated.turn.version,
                expected_session_version: activated.session.version,
                retry_ordinal,
                provider_response_id,
                usage: turn_usage(
                    UsageCollector::default().snapshot(),
                    prompt_bytes,
                    accumulated_text.len(),
                ),
                turn_status: ConversationTurnStatus::Completed,
                message: ConversationMessageRecord {
                    message_id: final_message_id.clone(),
                    conversation_id: conversation_id.to_owned(),
                    author: json!({ "kind": "AGENT", "agent_binding_id": agent_binding_id }),
                    role: "AGENT".to_owned(),
                    agent_session_id: Some(session_id.to_owned()),
                    agent_binding_id: Some(agent_binding_id.to_owned()),
                    turn_id: Some(turn_id.to_owned()),
                    content: json!([{ "kind": "TEXT", "text": accumulated_text }]),
                    resource_refs: json!([]),
                    source_channel_ref: None,
                    created_at: now.clone(),
                },
                message_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "Conversation".to_owned(),
                    entity_id: conversation_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: 3,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "conversation.message.added.v1".to_owned(),
                    payload: json!({
                        "conversation_id": conversation_id,
                        "message_id": final_message_id,
                        "role": "AGENT",
                    }),
                    recorded_at: now.clone(),
                },
                turn_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "ConversationTurn".to_owned(),
                    entity_id: turn_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: activated.turn.version + 1,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "conversation.turn.settled.v1".to_owned(),
                    payload: json!({
                        "turn_id": turn_id,
                        "from": "RUNNING",
                        "to": "COMPLETED",
                        "aggregate_version": activated.turn.version + 1,
                    }),
                    recorded_at: now.clone(),
                },
                session_event: EventDraft {
                    event_id: generate_id("ev"),
                    workspace_id: workspace_id.to_owned(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: session_id.to_owned(),
                    origin_runtime_id: runtime_id.to_owned(),
                    entity_revision: activated.session.version + 1,
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.closed.v1".to_owned(),
                    payload: json!({
                        "agent_session_id": session_id,
                        "from": "ACTIVE",
                        "to": "CLOSED",
                        "aggregate_version": activated.session.version + 1,
                    }),
                    recorded_at: now.clone(),
                },
            };
            let committed_response =
                retry_transient_store_commit(3, Duration::from_millis(100), || {
                    conv_store.commit_conversation_agent_response(commit_resp.clone())
                })
                .map_err(|e| format!("Commit ACP response error: {e:?}"))?;
            let _ = presentation_binder.bind_after_commit(principal_id, &committed_response);

            host_state_guard.mark_ready_after_session_close();
            if host.stop() {
                let _ = host_state_guard.begin_stopping();
                let _ = host_state_guard.finish_stopped();
            } else {
                host_state_guard.retain_stopping_pending();
            }
            Ok(TurnOutcome::Committed)
        }
        _ => Err(format!(
            "Agent provider '{provider_key}' is not supported or not configured for execution in this runtime (selected module {})",
            selection.module_id
        )),
    }
}

fn finish_per_session_host(
    adapter: &mut OpenCodeAdapter,
    host_state_guard: &mut ReadyHostStateGuard,
) -> Result<(), String> {
    let host_state_guard = RefCell::new(host_state_guard);
    let exit_observed = reconcile_per_session_host_shutdown(
        || host_state_guard.borrow_mut().begin_stopping(),
        || adapter.shutdown(),
        || host_state_guard.borrow_mut().finish_stopped(),
    )?;
    if !exit_observed {
        host_state_guard.borrow_mut().retain_stopping_pending();
    }
    Ok(())
}

fn reconcile_per_session_host_shutdown(
    persist_stopping: impl FnOnce() -> Result<(), String>,
    stop: impl FnOnce() -> bool,
    persist_stopped: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    persist_stopping()?;
    if !stop() {
        return Ok(false);
    }
    persist_stopped()?;
    Ok(true)
}

#[path = "../supervisor_test_support.rs"]
#[cfg(test)]
pub(crate) mod test_support;

#[path = "../supervisor_tests.rs"]
#[cfg(test)]
mod tests;
