async fn probe_local_agent_profile(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<ProbeLocalAgentProfileBody>,
) -> Result<Json<AgentProfileResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    if !matches!(body.provider_key.as_str(), "CODEX" | "OPENCODE") {
        return Err(operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "This coding-agent profile probe is unavailable for the selected provider",
        ));
    }
    let now = operator_now()?;
    let runtime_binding = state
        .store
        .get_current_local_binding(LocalRuntimeWorkspaceBindingLookup {
            owner_principal_id: state.principal_id.clone(),
            workspace_id: workspace_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        })
        .map_err(|error| {
            map_agent_store_error(error, "Workspace Runtime enrollment is unavailable")
        })?;
    if runtime_binding.is_none() {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Enroll this local Runtime in the Workspace before probing coding agents",
        ));
    }
    if body.provider_key == "OPENCODE" {
        return probe_local_opencode_profile(state, workspace_id, now).await;
    }
    // The explicit owner action is the only code path that resolves and records this
    // private executable locator. It is admitted only for the current local Runtime.
    let executable = resolve_local_executable("codex").ok_or_else(|| {
        operator_error(
            StatusCode::NOT_FOUND,
            "AGENT_UNAVAILABLE",
            "Codex is not available on this local Runtime",
        )
    })?;
    let cwd = std::env::current_dir().map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "AGENT_UNAVAILABLE",
            "The local Runtime working directory is unavailable",
        )
    })?;
    let environment = codex_native_environment();
    let state_for_probe = state.clone();
    let scoped_workspace = workspace_id.clone();
    let runtime_id = state.runtime_id.clone();
    let incarnation_id = state.local_incarnation_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut now = now;
        let profile_id = "agent_profile_codex_cli".to_owned();
        let endpoint_id = "agent_endpoint_codex_app_server".to_owned();
        let profile = AgentProfileRecord {
            agent_profile_id: profile_id.clone(),
            provider_key: "CODEX".to_owned(),
            display_name: "Codex".to_owned(),
            discovered_at: now.clone(),
        };
        let endpoint = AgentEndpointRecord {
            endpoint_id: endpoint_id.clone(),
            agent_profile_id: profile_id.clone(),
            protocol: "API".to_owned(),
            topology: "PROCESS_ADAPTER".to_owned(),
            protocol_version: None,
            capabilities: codex_endpoint_capabilities(),
        };
        let existing = state_for_probe
            .store
            .list_agent_profiles(&state_for_probe.principal_id, &scoped_workspace, &now)
            .map_err(|error| map_agent_store_error(error, "Agent profile could not be read"))?
            .into_iter()
            .find(|entry| entry.profile.agent_profile_id == profile_id);
        let stable_profile = existing.map_or(profile.clone(), |entry| entry.profile);
        state_for_probe
            .store
            .put_agent_profile(stable_profile, vec![endpoint])
            .map_err(|error| {
                map_agent_store_error(error, "Codex profile identity could not be recorded")
            })?;
        let locator = executable.to_string_lossy().into_owned();
        state_for_probe
            .store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: endpoint_id.clone(),
                runtime_id: runtime_id.clone(),
                runtime_incarnation_id: incarnation_id.clone(),
                endpoint_ref: locator,
                observed_at: now.clone(),
                expires_at: Some(add_seconds(&now, 300)?),
            })
            .map_err(|error| {
                map_agent_store_error(
                    error,
                    "Codex endpoint could not be admitted on this Runtime",
                )
            })?;

        let probe = crate::agents::probe_codex_profile(&executable, &cwd, environment);
        now = operator_now_value().map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Probe time could not be recorded",
            )
        })?;
        let crate::agents::RuntimeOfferAssessment {
            compatible,
            readiness,
        } = crate::agents::codex_runtime_offer_assessment(&probe);
        let constraints = serde_json::to_value(&probe).map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Probe observations could not be normalized",
            )
        })?;
        publish_runtime_offer_and_notify(
            &state_for_probe.store,
            &state_for_probe.runtime_inventory_revision,
            RuntimeOfferRecord {
                runtime_id: runtime_id.clone(),
                runtime_incarnation_id: incarnation_id.clone(),
                offer_kind: "AGENT_ENDPOINT".to_owned(),
                offer_ref: endpoint_id,
                compatible,
                readiness: readiness.to_owned(),
                constraints,
                observed_at: now.clone(),
                expires_at: add_seconds(&now, 120)?,
            },
            "Codex Runtime offer could not be recorded",
        )?;
        let profiles = state_for_probe
            .store
            .list_agent_profiles(&state_for_probe.principal_id, &scoped_workspace, &now)
            .map_err(|error| {
                map_agent_store_error(error, "Codex profile observation is unavailable")
            })?;
        profiles
            .into_iter()
            .find(|entry| entry.profile.agent_profile_id == profile_id)
            .map(agent_profile_response)
            .ok_or_else(|| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "AGENT_UNAVAILABLE",
                    "The current Workspace has no eligible local Runtime offer",
                )
            })
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Codex profile probe did not complete",
        )
    })??;
    Ok(Json(result))
}

async fn probe_local_opencode_profile(
    state: ApiState,
    workspace_id: String,
    now: String,
) -> Result<Json<AgentProfileResponse>, Response> {
    // This explicit owner action is the only code path that resolves and records
    // the private OpenCode executable locator. Inventory alone never probes it.
    // The shared resolver applies the Windows `.exe`/`.cmd`/npm/bun rules and
    // canonicalizes, so the probe and the supervisor bind the same executable.
    let executable = crate::agents::resolve_opencode_executable().ok_or_else(|| {
        operator_error(
            StatusCode::NOT_FOUND,
            "AGENT_UNAVAILABLE",
            "OpenCode is not available on this local Runtime",
        )
    })?;
    // Probe cwd must not be the daemon process directory. OpenCode walks the
    // serve working directory for location plugins; launching from
    // `target/release` (WMI CurrentDirectory) races `/api/model` with a huge
    // tree walk and returns 503 plugin-activation failures. Use a throwaway
    // empty directory owned by this probe instead.
    let cwd =
        std::env::temp_dir().join(format!("litecowork-opencode-probe-{}", std::process::id()));
    std::fs::create_dir_all(&cwd).map_err(|_| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "AGENT_UNAVAILABLE",
            "The local Runtime probe working directory is unavailable",
        )
    })?;
    let environment = crate::agents::opencode_native_environment();
    let state_for_probe = state.clone();
    let scoped_workspace = workspace_id.clone();
    let runtime_id = state.runtime_id.clone();
    let incarnation_id = state.local_incarnation_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut observed_at = now;
        let profile_id = "agent_profile_opencode_server".to_owned();
        let endpoint_id = "agent_endpoint_opencode_server".to_owned();
        let profile = AgentProfileRecord {
            agent_profile_id: profile_id.clone(),
            provider_key: "OPENCODE".to_owned(),
            display_name: "OpenCode".to_owned(),
            discovered_at: observed_at.clone(),
        };
        // AgentEndpoint identity is immutable once inserted (including
        // protocol_version/capabilities). Admit the stable row once before the
        // local binding FK check—same order as Codex. Live probe observations
        // (including protocol_version) live on the Runtime offer constraints.
        let endpoint = AgentEndpointRecord {
            endpoint_id: endpoint_id.clone(),
            agent_profile_id: profile_id.clone(),
            protocol: "API".to_owned(),
            topology: "PROCESS_ADAPTER".to_owned(),
            protocol_version: None,
            capabilities: opencode_endpoint_capabilities(None),
        };
        let existing = state_for_probe
            .store
            .list_agent_profiles(
                &state_for_probe.principal_id,
                &scoped_workspace,
                &observed_at,
            )
            .map_err(|error| map_agent_store_error(error, "Agent profile could not be read"))?
            .into_iter()
            .find(|entry| entry.profile.agent_profile_id == profile_id);
        let stable_profile = existing.map_or(profile, |entry| entry.profile);
        state_for_probe
            .store
            .put_agent_profile(stable_profile, vec![endpoint])
            .map_err(|error| {
                map_agent_store_error(error, "OpenCode profile identity could not be recorded")
            })?;

        // Register the Runtime-local endpoint locator the supervisor will
        // dispatch before the probe. It is re-validated as the same canonical
        // path at dispatch time, so probe/dispatch executable drift fails closed.
        let locator = executable.to_string_lossy().into_owned();
        state_for_probe
            .store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: endpoint_id.clone(),
                runtime_id: runtime_id.clone(),
                runtime_incarnation_id: incarnation_id.clone(),
                endpoint_ref: locator,
                observed_at: observed_at.clone(),
                expires_at: Some(add_seconds(&observed_at, 300)?),
            })
            .map_err(|error| {
                map_agent_store_error(
                    error,
                    "OpenCode endpoint could not be admitted on this Runtime",
                )
            })?;

        let probe = crate::agents::probe_opencode_profile(&executable, &cwd, environment);
        observed_at = operator_now_value().map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Probe time could not be recorded",
            )
        })?;

        // Offer compatibility is computed, never hard-coded. Only the exact
        // accepted route (2.0.32, a complete probe and an observed host stop)
        // publishes a compatible STARTABLE offer; every negative keeps
        // compatible=false, so the unchanged storage gate rejects the binding.
        let crate::agents::OfferAdmission {
            compatible,
            readiness,
            reason: _,
        } = crate::agents::opencode_offer_admission(&probe);
        let constraints = serde_json::to_value(&probe).map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Probe observations could not be normalized",
            )
        })?;
        publish_runtime_offer_and_notify(
            &state_for_probe.store,
            &state_for_probe.runtime_inventory_revision,
            RuntimeOfferRecord {
                runtime_id: runtime_id.clone(),
                runtime_incarnation_id: incarnation_id.clone(),
                offer_kind: "AGENT_ENDPOINT".to_owned(),
                offer_ref: endpoint_id,
                compatible,
                readiness: readiness.to_owned(),
                constraints,
                observed_at: observed_at.clone(),
                expires_at: add_seconds(&observed_at, 120)?,
            },
            "OpenCode Runtime offer could not be recorded",
        )?;
        let profiles = state_for_probe
            .store
            .list_agent_profiles(
                &state_for_probe.principal_id,
                &scoped_workspace,
                &observed_at,
            )
            .map_err(|error| {
                map_agent_store_error(error, "OpenCode profile observation is unavailable")
            })?;
        profiles
            .into_iter()
            .find(|entry| entry.profile.agent_profile_id == profile_id)
            .map(agent_profile_response)
            .map(Json)
            .ok_or_else(|| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "AGENT_UNAVAILABLE",
                    "The current Workspace has no eligible local Runtime offer",
                )
            })
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "OpenCode profile probe did not complete",
        )
    })??;
    Ok(result)
}

fn opencode_endpoint_capabilities(protocol_version: Option<&str>) -> serde_json::Value {
    // Record the observed protocol version and declare only `input.text`, the
    // single input the Conversation supervisor path sends. Every other capability
    // stays false until it is implemented and qualified.
    json!({
        "protocol": "OPENCODE_SERVER",
        "protocol_version": protocol_version,
        "session": {"resume":false,"steer":false,"interrupt":false,"cancel":false,"fork":false},
        "input": {"text":true,"image":false,"file":false,"resources":false},
        "extension": {"mcp_stdio":false,"mcp_http":false,"skills":false,"plugins":false,"dynamic_attach":false},
        "reporting": {"tool_calls":false,"plan":false,"usage":false,"native_subagents":false,"approvals":false},
        "environment": {"cwd":false,"extra_directories":false},
        "limits": {"max_context_hint":null,"max_concurrent_sessions":null}
    })
}

async fn list_agent_bindings(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<AgentBindingPageResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let items = state
        .store
        .list_agent_bindings(&state.principal_id, &workspace_id)
        .map_err(|error| {
            map_agent_store_error(error, "Workspace agent bindings are unavailable")
        })?;
    Ok(Json(AgentBindingPageResponse {
        items,
        next_cursor: None,
    }))
}

async fn get_agent_binding(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(agent_binding_id): Path<String>,
) -> Result<Json<AgentBindingRecord>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let binding = state
        .store
        .get_agent_binding(&state.principal_id, &workspace_id, &agent_binding_id)
        .map_err(|error| map_agent_store_error(error, "Workspace agent binding is unavailable"))?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace agent binding is unavailable",
            )
        })?;
    Ok(Json(binding))
}

async fn create_agent_binding(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateAgentBindingBody>,
) -> Result<Response, Response> {
    if body.auth_ref.is_some() {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "AgentBinding credentials require a declared credential slot",
        ));
    }
    let workspace_id = selected_workspace(&headers)?;
    if body.workspace_id != workspace_id {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Agent binding Workspace does not match the selected Workspace",
        ));
    }
    ensure_workspace_owner(&state, &workspace_id)?;
    let request_id = idempotency_key(&headers)?;
    let now = operator_now()?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding request could not be initialized",
        )
    })?;
    let binding_id = new_id("ab").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding request could not be initialized",
        )
    })?;
    let payload = json!({
        "operation": "agent.binding.create.v1",
        "workspace_id": workspace_id,
        "agent_profile_id": body.agent_profile_id,
        "runtime_id": body.runtime_id,
        "lead_eligible": body.lead_eligible,
        "endpoint_selection_policy": body.endpoint_selection_policy,
        "auth_ref": body.auth_ref,
        "configuration": body.configuration,
    });
    let policy = body.endpoint_selection_policy.unwrap_or_else(
        || json!({"mode":"AUTO_COMPATIBLE","required_features":[],"preferred_topologies":[]}),
    );
    let configuration = body.configuration.unwrap_or_else(|| json!({}));
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding event could not be initialized",
        )
    })?;
    let binding = AgentBindingRecord {
        agent_binding_id: binding_id.clone(),
        workspace_id: workspace_id.clone(),
        agent_profile_id: body.agent_profile_id,
        runtime_id: body.runtime_id,
        endpoint_selection_policy: policy,
        auth_ref: body.auth_ref,
        configuration,
        enabled: false,
        lead_eligible: body.lead_eligible,
        created_at: now.clone(),
        version: 1,
    };
    let mut created_payload = json!({
        "agent_binding_id": binding.agent_binding_id,
        "workspace_id": binding.workspace_id,
        "agent_profile_id": binding.agent_profile_id,
        "from_enabled": false,
        "to_enabled": false,
        "aggregate_version": binding.version,
        "requested_by": {"principal_id": state.principal_id, "kind":"USER"},
    });
    if let Some(runtime_id) = &binding.runtime_id {
        created_payload["runtime_id"] = json!(runtime_id);
    }
    let event = storage_core::EventDraft {
        event_id: context.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "AgentBinding".to_owned(),
        entity_id: binding_id,
        origin_runtime_id: context.origin_runtime_id,
        entity_revision: 1,
        hlc_timestamp: context.hlc_timestamp,
        correlation_id: context.correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "agent.binding.created.v1".to_owned(),
        payload: created_payload,
        recorded_at: context.recorded_at,
    };
    let committed = state
        .store
        .create_agent_binding(AgentBindingCreateRequest {
            request: WorkspaceCreateRequest {
                principal_id: state.principal_id.clone(),
                request_id,
                request_payload: payload,
            },
            binding,
            now,
            event,
        })
        .map_err(|error| map_agent_store_error(error, "Agent binding could not be created"))?;
    Ok((StatusCode::CREATED, Json(committed.binding)).into_response())
}

/// Optional `X-Agent-Descriptor-Revision` header: the descriptor digest the caller read.
fn parse_descriptor_revision(headers: &HeaderMap) -> Result<Option<String>, Response> {
    let Some(value) = headers.get("x-agent-descriptor-revision") else {
        return Ok(None);
    };
    let text = value.to_str().ok().filter(|text| {
        text.len() == 71
            && text.strip_prefix("sha256:").is_some_and(|hex| {
                hex.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    });
    text.map(|text| Some(text.to_owned())).ok_or_else(|| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "X-Agent-Descriptor-Revision must be a sha256 digest",
        )
    })
}

async fn enable_agent_binding(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(agent_binding_id): Path<String>,
) -> Result<Json<AgentBindingRecord>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let descriptor_revision = parse_descriptor_revision(&headers)?;
    let mut request_payload = json!({"operation":"agent.binding.enable.v1", "workspace_id":workspace_id, "agent_binding_id":agent_binding_id, "expected_version":expected_version});
    if let Some(revision) = &descriptor_revision {
        // Bound into the receipt digest so reusing a key with another revision conflicts.
        request_payload["descriptor_revision"] = json!(revision);
    }
    if let Some(replay) = state
        .store
        .get_agent_binding_mutation_receipt(&state.principal_id, &request_id, &request_payload)
        .map_err(|error| map_agent_store_error(error, "Agent binding receipt is unavailable"))?
    {
        if replay.binding.workspace_id != workspace_id
            || replay.binding.agent_binding_id != agent_binding_id
        {
            return Err(operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Stored AgentBinding receipt does not match the request",
            ));
        }
        return Ok(Json(replay.binding));
    }
    let now = operator_now()?;
    let binding = state
        .store
        .get_agent_binding(&state.principal_id, &workspace_id, &agent_binding_id)
        .map_err(|error| map_agent_store_error(error, "Workspace agent binding is unavailable"))?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace agent binding is unavailable",
            )
        })?;
    // A profile whose provider selects a trusted AgentModule may be enabled only against
    // the latest fresh descriptor revision; module-less providers keep their existing gate.
    let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
    let require_descriptor = state
        .store
        .list_agent_profiles(&state.principal_id, &workspace_id, &now)
        .map_err(|error| map_agent_store_error(error, "Agent profiles are unavailable"))?
        .into_iter()
        .find(|view| view.profile.agent_profile_id == binding.agent_profile_id)
        .and_then(|view| {
            descriptor_service
                .module_for_provider(&view.profile.provider_key)
                .map(|module| {
                    crate::agents::descriptor_service::AgentDescriptorService::gate(
                        module,
                        &state.runtime_id,
                        &state.local_incarnation_id,
                    )
                })
        });
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding event could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding event could not be initialized",
        )
    })?;
    let mut enabled_payload = json!({
        "agent_binding_id": agent_binding_id,
        "workspace_id": workspace_id,
        "agent_profile_id": binding.agent_profile_id,
        "from_enabled": false,
        "to_enabled": true,
        "aggregate_version": expected_version.saturating_add(1),
        "requested_by": {"principal_id": state.principal_id, "kind":"USER"},
    });
    if let Some(runtime_id) = &binding.runtime_id {
        enabled_payload["runtime_id"] = json!(runtime_id);
    }
    let event = storage_core::EventDraft {
        event_id: context.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "AgentBinding".to_owned(),
        entity_id: agent_binding_id.clone(),
        origin_runtime_id: context.origin_runtime_id,
        entity_revision: expected_version.saturating_add(1),
        hlc_timestamp: context.hlc_timestamp,
        correlation_id: context.correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "agent.binding.changed.v1".to_owned(),
        payload: enabled_payload,
        recorded_at: context.recorded_at,
    };
    let committed = state
        .store
        .enable_agent_binding(AgentBindingEnableRequest {
            request: WorkspaceCreateRequest {
                principal_id: state.principal_id.clone(),
                request_id,
                request_payload,
            },
            workspace_id,
            agent_binding_id,
            expected_version,
            now,
            event,
            require_descriptor,
            descriptor_revision,
        })
        .map_err(|error| {
            if matches!(&error, storage_core::StoreError::Invalid(message) if message.starts_with("DESCRIPTOR_STALE")) {
                return operator_error(
                    StatusCode::CONFLICT,
                    "RESOURCE_STALE",
                    "The agent control descriptor is missing, stale or changed; refresh it and try again",
                );
            }
            map_agent_store_error(error, "Agent binding could not be enabled")
        })?;
    Ok(Json(committed.binding))
}

async fn disable_agent_binding(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(agent_binding_id): Path<String>,
) -> Result<Json<AgentBindingRecord>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let request_payload = json!({"operation":"agent.binding.disable.v1", "workspace_id":workspace_id, "agent_binding_id":agent_binding_id, "expected_version":expected_version});
    if let Some(replay) = state
        .store
        .get_agent_binding_mutation_receipt(&state.principal_id, &request_id, &request_payload)
        .map_err(|error| map_agent_store_error(error, "Agent binding receipt is unavailable"))?
    {
        if replay.binding.workspace_id != workspace_id
            || replay.binding.agent_binding_id != agent_binding_id
        {
            return Err(operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Stored AgentBinding receipt does not match the request",
            ));
        }
        return Ok(Json(replay.binding));
    }
    let now = operator_now()?;
    let binding = state
        .store
        .get_agent_binding(&state.principal_id, &workspace_id, &agent_binding_id)
        .map_err(|error| map_agent_store_error(error, "Workspace agent binding is unavailable"))?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace agent binding is unavailable",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding event could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Agent binding event could not be initialized",
        )
    })?;
    let mut disabled_payload = json!({
        "agent_binding_id": agent_binding_id,
        "workspace_id": workspace_id,
        "agent_profile_id": binding.agent_profile_id,
        "from_enabled": true,
        "to_enabled": false,
        "aggregate_version": expected_version.saturating_add(1),
        "requested_by": {"principal_id": state.principal_id, "kind":"USER"},
    });
    if let Some(runtime_id) = &binding.runtime_id {
        disabled_payload["runtime_id"] = json!(runtime_id);
    }
    let event = storage_core::EventDraft {
        event_id: context.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "AgentBinding".to_owned(),
        entity_id: agent_binding_id.clone(),
        origin_runtime_id: context.origin_runtime_id,
        entity_revision: expected_version.saturating_add(1),
        hlc_timestamp: context.hlc_timestamp,
        correlation_id: context.correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "agent.binding.changed.v1".to_owned(),
        payload: disabled_payload,
        recorded_at: context.recorded_at,
    };
    let committed = state
        .store
        .disable_agent_binding(AgentBindingDisableRequest {
            request: WorkspaceCreateRequest {
                principal_id: state.principal_id.clone(),
                request_id,
                request_payload,
            },
            workspace_id,
            agent_binding_id,
            expected_version,
            now,
            event,
        })
        .map_err(|error| map_agent_store_error(error, "Agent binding could not be disabled"))?;
    Ok(Json(committed.binding))
}

async fn create_workspace(
    State(state): State<WorkspaceCreateApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateWorkspaceBody>,
) -> Result<Response, Response> {
    let request_id = idempotency_key(&headers)?;
    let normalized_name = body.name.trim().to_owned();
    if normalized_name.is_empty() || normalized_name.chars().count() > 160 {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Workspace name must contain 1 to 160 bytes",
        ));
    }
    let policy = body
        .replication_policy
        .unwrap_or(ReplicationPolicy::LocalOnly);
    if policy == ReplicationPolicy::SelectedFolders {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Selected-folder replication requires Workspace roots after creation",
        ));
    }
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let command = CreateWorkspace {
        workspace_id: new_id("ws").map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace request could not be initialized",
            )
        })?,
        name: normalized_name.clone(),
        owner_principal_id: state.principal_id.clone(),
        event: context,
    };
    let committed =
        commit_workspace_creation(&state.store, command, policy, request_id, normalized_name)
            .map_err(|error| match error {
                storage_core::StoreError::Invalid(_) => operator_error(
                    StatusCode::BAD_REQUEST,
                    "INVALID_ARGUMENT",
                    "Workspace request is invalid",
                ),
                storage_core::StoreError::Conflict { .. } => operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Idempotency key was already used for a different request",
                ),
                _ => operator_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Workspace could not be created",
                ),
            })?;
    let mut response = (StatusCode::CREATED, Json(committed.workspace)).into_response();
    let correlation_id = header::HeaderValue::from_bytes(committed.event.correlation_id.as_bytes())
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace response could not be created",
            )
        })?;
    response.headers_mut().insert(
        header::HeaderName::from_static("x-correlation-id"),
        correlation_id,
    );
    Ok(response)
}

fn commit_workspace_creation(
    store: &SqliteWorkspaceStore,
    command: CreateWorkspace,
    policy: ReplicationPolicy,
    request_id: String,
    normalized_name: String,
) -> Result<storage_core::CommittedWorkspace, StoreError> {
    WorkspaceService::new(store.clone()).create_idempotent_with_policy(
        command,
        policy.clone(),
        request_id,
        json!({
            "operation": "workspace.create.v1",
            "name": normalized_name,
            "replication_policy": policy.as_str()
        }),
    )
}

async fn get_workspace(
    State(state): State<ApiState>,
    Path(workspace_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Workspace>, Response> {
    let selected = headers
        .get("x-workspace-id")
        .and_then(|value| value.to_str().ok());
    if selected != Some(workspace_id.as_str()) {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let workspace = state.store.get_workspace(&workspace_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace is unavailable",
        )
    })?;
    match workspace.filter(|workspace| workspace.owner_principal_id == state.principal_id) {
        Some(workspace) => Ok(Json(workspace)),
        None => Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        )),
    }
}

async fn archive_workspace(
    State(state): State<WorkspaceArchiveApiState>,
    headers: HeaderMap,
    Path(workspace_id): Path<String>,
) -> Result<Response, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let workspace = state
        .store
        .get_workspace(&workspace_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace is unavailable",
            )
        })?
        .filter(|workspace| workspace.owner_principal_id == state.principal_id)
        .ok_or_else(|| {
            operator_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Workspace access is unavailable",
            )
        })?;
    let expected_version = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().trim_matches('"').parse::<u64>())
        .transpose()
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match must contain a Workspace version",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match is required",
            )
        })?;
    let request_id = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 200
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "A valid Idempotency-Key is required",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let request_payload = json!({
        "operation": "workspace.archive.v1",
        "workspace_id": workspace_id,
        "expected_version": expected_version,
    });
    let committed = WorkspaceService::new(state.store.clone())
        .archive_idempotent(
            ArchiveWorkspace {
                workspace_id: workspace.workspace_id,
                expected_version,
                principal_id: state.principal_id,
                event: context,
            },
            request_id.to_owned(),
            request_payload,
        )
        .map_err(|error| match error {
            StoreError::Invalid(_) => operator_error(
                StatusCode::CONFLICT,
                "INVALID_TRANSITION",
                "Workspace cannot be archived from its current state",
            ),
            StoreError::Conflict {
                expected: None,
                actual: None,
            } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different Workspace archive request",
            ),
            StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "STALE_WORKSPACE_VERSION",
                "Workspace changed; refresh before archiving",
            ),
            StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace is unavailable",
            ),
            StoreError::WorkspaceNotQuiescent { blockers } => {
                let details = serde_json::to_value(blockers)
                    .unwrap_or_else(|_| json!({"blockers": "unavailable"}));
                operator_error_with_details(
                    StatusCode::CONFLICT,
                    "WORKSPACE_NOT_QUIESCENT",
                    "Workspace has active work or authority and cannot be archived yet",
                    Some(json!({"blockers": details})),
                )
            }
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace could not be archived",
            ),
        })?;
    let mut response = Json(committed.workspace).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

async fn rename_workspace(
    State(state): State<WorkspaceArchiveApiState>,
    headers: HeaderMap,
    Path(workspace_id): Path<String>,
    Json(body): Json<RenameWorkspaceBody>,
) -> Result<Response, Response> {
    if selected_workspace(&headers)? != workspace_id {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let workspace = ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let expected_version = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().trim_matches('"').parse::<u64>())
        .transpose()
        .map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match must contain a Workspace version",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "If-Match is required",
            )
        })?;
    let request_id = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 200
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .ok_or_else(|| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "A valid Idempotency-Key is required",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace request could not be initialized",
        )
    })?;
    let name = body.name.trim().to_owned();
    let request_payload = json!({
        "operation": "workspace.rename.v1",
        "workspace_id": workspace_id,
        "expected_version": expected_version,
        "name": name,
    });
    let committed = WorkspaceService::new(state.store.clone())
        .rename_idempotent(
            RenameWorkspace {
                workspace_id: workspace.workspace_id.clone(),
                expected_version,
                name,
                principal_id: state.principal_id.clone(),
                event: context,
            },
            request_id.to_owned(),
            request_payload,
        )
        .map_err(|error| match error {
            StoreError::Invalid(message) if message == "an archived Workspace is read-only" => {
                operator_error(
                    StatusCode::CONFLICT,
                    "WORKSPACE_ARCHIVED",
                    "Archived Workspaces are read-only",
                )
            }
            StoreError::Invalid(message)
                if message == domain_workspace::WORKSPACE_NAME_INVALID_MESSAGE =>
            {
                operator_error(
                    StatusCode::BAD_REQUEST,
                    "WORKSPACE_NAME_INVALID",
                    "Workspace name must be 1 to 200 characters without control characters",
                )
            }
            StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Workspace rename is invalid",
            ),
            StoreError::Conflict {
                expected: None,
                actual: None,
            } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different Workspace rename request",
            ),
            StoreError::Conflict { .. } => {
                let current = state
                    .store
                    .get_workspace(&workspace_id)
                    .ok()
                    .flatten()
                    .map(|latest| json!({"current_name": latest.name, "current_version": latest.version}));
                operator_error_with_details(
                    StatusCode::CONFLICT,
                    "STALE_WORKSPACE_VERSION",
                    "Workspace changed; refresh before renaming",
                    current,
                )
            }
            StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Workspace is unavailable",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Workspace could not be renamed",
            ),
        })?;
    let mut response = Json(committed.workspace).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

