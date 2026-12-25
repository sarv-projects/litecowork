#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceContentQuery {
    revision_id: Option<String>,
    max_bytes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RebuildResourceTextIndexBody {
    resource_revision_id: String,
    content_digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResourceSearchCursor {
    workspace_id: String,
    query: Option<String>,
    mode: String,
    kind: Option<String>,
    freshness: Option<String>,
    created_at: String,
    resource_id: String,
}

#[derive(Serialize)]
struct ResourceSearchPageResponse {
    items: Vec<ResourceSearchResultResponse>,
    next_cursor: Option<String>,
    mode: String,
    content_scan: Option<ResourceContentScanInfo>,
}

#[derive(Serialize)]
struct ResourceContentScanInfo {
    candidates_scanned: usize,
    text_resources_checked: usize,
    skipped_unsupported_type: usize,
    skipped_over_file_limit: usize,
    skipped_revision_changed: usize,
    byte_budget_exhausted: bool,
    candidate_budget_exhausted: bool,
    max_candidates: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
}

#[derive(Serialize)]
struct ResourceSearchResultResponse {
    resource_ref: ResourceSearchRefResponse,
    source_content_digest: String,
    source_matches: Vec<ResourceTextMatchSpanResponse>,
    display_name: String,
    locations: Vec<ResourceSearchLocationResponse>,
    freshness: String,
    match_reasons: Vec<String>,
    snippet: Option<String>,
}

#[derive(Serialize)]
struct ResourceSearchRefResponse {
    workspace_id: String,
    resource_id: String,
    revision_id: String,
}

#[derive(Serialize)]
struct ResourceTextMatchSpanResponse {
    term: String,
    start_utf8_byte: u64,
    end_utf8_byte_exclusive: u64,
}

#[derive(Serialize)]
struct ResourceSearchLocationResponse {
    location_id: String,
    resource_id: String,
    runtime_id: Option<String>,
    environment_id: Option<String>,
    connection_id: Option<String>,
    availability: String,
    writable: bool,
    observed_revision_id: Option<String>,
    observed_digest: Option<String>,
    observed_at: String,
    last_checked_at: Option<String>,
    freshness: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateResourceUploadBody {
    workspace_id: String,
    display_name: String,
    media_type: String,
    size_bytes: u64,
    expected_digest: String,
    context_document: Option<serde_json::Value>,
    folder_import: Option<FolderImportMetadata>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateResourceRevisionUploadBody {
    media_type: String,
    size_bytes: u64,
    expected_digest: String,
    parent_revision_ids: Vec<String>,
}

#[derive(Serialize)]
struct CommittedResourceResponse {
    resource: ResourceRecord,
    revision: ResourceRevisionRecord,
    event: storage_core::DomainEvent,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResourceListCursor {
    workspace_id: String,
    created_at: String,
    resource_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceRevisionListQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResourceRevisionListCursor {
    workspace_id: String,
    resource_id: String,
    resource_revision_id: String,
}

#[derive(Serialize)]
struct ResourceRevisionPageResponse {
    items: Vec<storage_core::ResourceRevisionViewRecord>,
    next_cursor: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceRootListCursor {
    workspace_id: String,
    status: Option<String>,
    created_at: String,
    workspace_root_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstructionHistoryQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InstructionHistoryCursor {
    workspace_id: String,
    after_revision: u64,
}

#[derive(Serialize)]
struct InstructionHistoryPage {
    items: Vec<WorkspaceInstructionRevisionRecord>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct OperatorError {
    code: &'static str,
    message: &'static str,
    retryable: bool,
    correlation_id: String,
    details: Option<Value>,
}

impl OperatorServer {
    pub fn start(
        data_directory: &FsPath,
        store: SqliteWorkspaceStore,
        principal_id: String,
        runtime_id: String,
        runtime_incarnation_id: String,
        lifecycle_blockers: Vec<RuntimeLifecycleBlocker>,
        runtime_identity: storage_sqlite::RuntimeOsPrincipalIdentity,
        runtime_stop_sender: Option<std::sync::mpsc::SyncSender<()>>,
    ) -> Result<Self, String> {
        #[cfg(any(unix, windows))]
        {
            #[cfg(test)]
            let test_failure_marker = std::env::var_os("LITECOWORK_TEST_OPERATOR_FAILURE_MARKER")
                .map(std::path::PathBuf::from);
            let endpoint = OperatorIpcEndpoint::derive(data_directory, &runtime_identity)?;
            let (stream_shutdown_sender, stream_shutdown) = tokio::sync::watch::channel(false);
            // Built once, before the router: every route projection clones this Arc so
            // an admitted turn and the Stop that interrupts it share one registry.
            let supervisor = Arc::new(crate::agents::AgentSessionSupervisor::new(
                store.clone(),
                runtime_id.clone(),
            ));
            let connection_service = connection_service_for_store(&store);
            let isolation_store = crate::environment_isolation::RuntimeLocalIsolationStore::open(
                data_directory,
                &runtime_id,
                &runtime_incarnation_id,
            )
            .ok()
            .map(Arc::new);
            let preparation_journal =
                crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                    data_directory,
                    &runtime_id,
                )
                .ok()
                .map(Arc::new);
            let file_write_handoff_park =
                crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::open_in_dir(
                    data_directory.join("file-write-handoff-park"),
                )
                .ok()
                .map(Arc::new)
                .or_else(|| {
                    Some(Arc::new(
                        crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new(),
                    ))
                });
            let state = ApiState {
                store,
                principal_id,
                runtime_id,
                local_incarnation_id: runtime_incarnation_id,
                lifecycle_blockers,
                runtime_identity: Arc::new(runtime_identity),
                // Allow simultaneous runtime_inventory, conversation, task, and overlapping
                // reconnect subscriptions without starving unary IPC (MAX_CONCURRENT_CONNECTIONS = 32).
                stream_admission: Arc::new(tokio::sync::Semaphore::new(12)),
                runtime_inventory_revision: Arc::new(AtomicU64::new(1)),
                stream_shutdown,
                supervisor,
                connection_service,
                isolation_store,
                preparation_journal,
                file_write_handoff_park,
                runtime_stop_sender,
            };
            let sweeper_state = state.clone();
            let trigger_host_context = automation_operator::trigger_host_context(&state);
            let app = build_operator_router(state);
            let (shutdown, mut shutdown_receiver) = tokio_oneshot::channel();
            let (admission_stopped_sender, admission_stopped) = mpsc::sync_channel(1);
            let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
            // The local trigger host is the single recurring scheduler for local
            // Automations. A Runtime that cannot host triggers must not claim to
            // serve them, so a failed worker start fails the endpoint startup.
            let trigger_host_worker =
                match automation_operator::AutomationTriggerHostWorker::start(trigger_host_context)
                {
                    Ok(worker) => Some(worker),
                    Err(_) => {
                        let _ = ready_sender.send(false);
                        return Err(
                            "local Automation trigger host worker failed to initialize".to_owned()
                        );
                    }
                };
            let thread = thread::Builder::new()
            .name("litecowork-operator-ipc".to_owned())
            .spawn(move || -> Result<(), String> {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(_) => {
                        let _ = ready_sender.send(false);
                        return Err("local Operator endpoint thread failed to initialize".to_owned());
                    }
                };
                let run_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    runtime.block_on(async move {
                    let listener = match endpoint.bind() {
                        Ok(listener) => listener,
                        Err(_) => {
                            let _ = ready_sender.send(false);
                            return Err("local Operator endpoint thread failed to initialize".to_owned());
                        }
                    };
                    let budget = match InFlightBodyBudget::new(DEFAULT_MAX_IN_FLIGHT_BODY_BYTES) {
                        Ok(budget) => budget,
                        Err(_) => {
                            let _ = ready_sender.send(false);
                            return Err("local Operator endpoint thread failed to initialize".to_owned());
                        }
                    };
                    if ready_sender.send(true).is_err() {
                        return Err("local Operator endpoint thread failed to initialize".to_owned());
                    }
                    let mut workers: JoinSet<OperatorRequestSettlement> = JoinSet::new();
                    let mut worker_failed = false;
                    let mut listener_failed = false;
                    let mut expiry_tick = tokio::time::interval(std::time::Duration::from_secs(30));
                    expiry_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    #[cfg(test)]
                    let test_failure = wait_for_test_operator_failure(test_failure_marker.as_deref());
                    #[cfg(not(test))]
                    let test_failure = std::future::pending::<()>();
                    tokio::pin!(test_failure);
                    loop {
                        tokio::select! {
                            _ = &mut test_failure => {
                                listener_failed = true;
                                break;
                            }
                            _ = &mut shutdown_receiver => {
                                if let Some(Err(error)) = poll_ready_future(listener.accept()).await {
                                    listener_failed |= error == OperatorAcceptError::Failed;
                                }
                                break;
                            }
                            worker = workers.join_next(), if !workers.is_empty() => {
                                worker_failed |= worker.is_some_and(request_worker_failed);
                            }
                            accepted = listener.accept() => {
                                match accepted {
                                    Ok(connection) => {
                                        let router = app.clone();
                                        let budget = budget.clone();
                                        workers.spawn(async move {
                                            match dispatch_ipc_exchange(
                                                router,
                                                connection,
                                                budget,
                                                OPERATOR_HANDLER_DEADLINE,
                                            )
                                            .await
                                            {
                                                Ok(settlement) => settlement,
                                                Err(_) => OperatorRequestSettlement::Failed,
                                            }
                                        });
                                    }
                                    Err(OperatorAcceptError::Rejected)
                                    | Err(OperatorAcceptError::Capacity) => {}
                                    Err(OperatorAcceptError::Failed) => {
                                        listener_failed = true;
                                        break;
                                    }
                                }
                            }
                            _ = expiry_tick.tick() => {
                                expire_due_upload_sessions(&sweeper_state).await;
                                let park_state = sweeper_state.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    task_attempt_operator::resume_parked_file_write_handoffs(
                                        &park_state,
                                    );
                                    let _ = notification_operator::drain_due_notification_deliveries(
                                        &park_state,
                                    );
                                })
                                .await;
                            }
                        }
                    }
                    let _ = stream_shutdown_sender.send(true);
                    drop(listener);
                    let _ = admission_stopped_sender.send(());
                    drain_operator_workers(
                        &mut workers,
                        worker_failed,
                        std::time::Duration::from_secs(60),
                        OPERATOR_ABORT_SETTLE_TIMEOUT,
                    )
                    .await?;
                    if listener_failed {
                        return Err("local Operator listener stopped unexpectedly".to_owned());
                    }
                    Ok(())
                    })
                }));
                let run_result = run_result.unwrap_or_else(|_| {
                    Err("local Operator endpoint thread panicked".to_owned())
                });
                finish_operator_runtime(
                    runtime,
                    run_result,
                    OPERATOR_RUNTIME_SHUTDOWN_TIMEOUT,
                )
            })
            .map_err(|_| "could not start the local Operator endpoint".to_owned())?;
            match ready_receiver.recv() {
                Ok(true) => Ok(Self {
                    shutdown: Some(shutdown),
                    admission_stopped: Some(admission_stopped),
                    thread: Some(thread),
                    trigger_host_worker,
                }),
                _ => {
                    let _ = finish_operator_thread_with_timeout(
                        thread,
                        OPERATOR_THREAD_SHUTDOWN_TIMEOUT,
                    );
                    Err("local Operator endpoint failed to initialize".to_owned())
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (
                data_directory,
                store,
                principal_id,
                runtime_id,
                runtime_incarnation_id,
                runtime_identity,
            );
            Err("authenticated local Operator IPC is unsupported on this platform".to_owned())
        }
    }

    pub fn stop(mut self) -> Result<(), String> {
        self.shutdown_server()
    }

    pub fn stop_admission(&mut self) -> Result<(), String> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(stopped) = self.admission_stopped.take() {
            stopped
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(|_| "local Operator did not stop admission in time".to_owned())?;
        }
        Ok(())
    }

    pub fn endpoint_finished(&self) -> bool {
        self.thread.as_ref().is_some_and(JoinHandle::is_finished)
    }

    fn shutdown_server(&mut self) -> Result<(), String> {
        let admission_result = self.stop_admission();
        let trigger_host_result = self
            .trigger_host_worker
            .take()
            .map(|worker| worker.stop())
            .unwrap_or(Ok(()));
        let thread_result = self.thread.take().map_or(Ok(()), |thread| {
            #[cfg(any(unix, windows))]
            {
                finish_operator_thread_with_timeout(thread, OPERATOR_THREAD_SHUTDOWN_TIMEOUT)
            }
            #[cfg(not(any(unix, windows)))]
            {
                finish_operator_thread(thread.join())
            }
        });
        admission_result.and(trigger_host_result).and(thread_result)
    }
}

#[cfg(test)]
async fn wait_for_test_operator_failure(marker: Option<&FsPath>) {
    let Some(marker) = marker else {
        std::future::pending::<()>().await;
        return;
    };
    loop {
        if marker.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

fn runtime_lifecycle_routes() -> Router<RuntimeLifecycleApiState> {
    Router::new()
        .route("/v1/runtime-lifecycle", get(get_runtime_lifecycle))
        .route(
            "/v1/runtime-lifecycle/stop-preview",
            get(preview_local_runtime_stop),
        )
        .route(
            "/v1/runtime-lifecycle/stop",
            post(request_local_runtime_stop),
        )
}

fn runtime_workspace_bindings_routes() -> Router<RuntimeWorkspaceBindingsApiState> {
    Router::new()
        .route(
            "/v1/workspaces/{workspace_id}/runtime-bindings",
            get(list_workspace_runtime_bindings),
        )
        .route(
            "/v1/workspaces/{workspace_id}/runtime-bindings/current-local",
            get(get_current_local_runtime_binding),
        )
}

fn workspace_instruction_routes() -> Router<WorkspaceInstructionApiState> {
    Router::new().route(
        "/v1/workspaces/{workspace_id}/instructions/revisions",
        get(list_workspace_instruction_revisions).post(create_workspace_instruction_revision),
    )
}

#[cfg(test)]
fn workspace_policy_routes() -> Router<WorkspacePolicyApiState> {
    Router::new().route(
        "/v1/workspaces/{workspace_id}",
        patch(update_workspace_policy),
    )
}

fn workspace_archive_routes() -> Router<WorkspaceArchiveApiState> {
    Router::new()
        .route(
            "/v1/workspaces/{workspace_id}/archive",
            post(archive_workspace),
        )
        .route("/v1/workspaces/{workspace_id}/name", put(rename_workspace))
}

#[cfg(test)]
fn runtime_workspace_bindings_router(state: RuntimeWorkspaceBindingsApiState) -> Router {
    runtime_workspace_bindings_routes()
        .route_layer(middleware::from_fn(authenticate))
        .with_state(state)
}

#[cfg(test)]
fn runtime_lifecycle_router(state: RuntimeLifecycleApiState) -> Router {
    runtime_lifecycle_routes()
        .route_layer(middleware::from_fn(authenticate))
        .with_state(state)
}

fn build_operator_router(state: ApiState) -> Router {
    let lifecycle_state = RuntimeLifecycleApiState::from_ref(&state);
    let runtime_workspace_bindings_state = RuntimeWorkspaceBindingsApiState::from_ref(&state);
    let workspace_instruction_state = WorkspaceInstructionApiState::from_ref(&state);
    let workspace_archive_state = WorkspaceArchiveApiState::from_ref(&state);
    let runtime_offers_state = runtime_offers_operator::RuntimeOffersApiState::from_ref(&state);
    let runtime_capability_hosts_state =
        runtime_capability_hosts_operator::RuntimeCapabilityHostsApiState::from_ref(&state);
    let dependency_invalidations_state =
        dependency_invalidations_operator::DependencyInvalidationsApiState::from_ref(&state);
    let resource_dependencies_state =
        resource_dependencies_operator::ResourceDependenciesApiState::from_ref(&state);
    let needs_you_state = needs_you_operator::NeedsYouApiState::from_ref(&state);
    let user_request_state = user_request_operator::UserRequestApiState::from_ref(&state);
    let verification_runs_state =
        verification_runs_operator::VerificationRunsApiState::from_ref(&state);
    Router::new()
        .merge(artifact_operator::routes())
        .merge(capability_invocations_operator::routes())
        .merge(agent_quota_observation_operator::routes())
        .merge(agent_control_operator::routes())
        .merge(agent_auth_operator::routes())
        .merge(agent_native_config_operator::routes())
        .merge(agent_credentials_routes::routes())
        .merge(approval_operator::routes())
        .merge(agent_registry_operator::routes())
        .merge(trust_operator::routes())
        .merge(resource_archive_operator::routes())
        .merge(
            dependency_invalidations_operator::routes().with_state(dependency_invalidations_state),
        )
        .merge(resource_dependencies_operator::routes().with_state(resource_dependencies_state))
        .merge(needs_you_operator::routes().with_state(needs_you_state))
        .merge(user_request_operator::routes().with_state(user_request_state))
        .merge(verification_runs_operator::routes().with_state(verification_runs_state))
        .merge(automation_operator::router())
        .merge(coworker_operator::routes())
        .merge(conversation_operator::routes())
        .merge(connection_operator::routes())
        .merge(delegation_profiles_operator::routes())
        .merge(goal_operator::routes())
        .merge(skill_operator::routes())
        .merge(discover_operator::routes())
        .merge(notification_operator::routes())
        .merge(task_attempt_operator::routes())
        .merge(task_lead_handoff_operator::routes())
        .merge(task_control_operator::routes())
        .merge(suggestions_operator::routes())
        .merge(presentation_operator::routes())
        .merge(routine_operator::routes())
        .merge(workspace_root_scan_operator::routes())
        .merge(runtime_workspace_bindings_routes().with_state(runtime_workspace_bindings_state))
        .merge(workspace_instruction_routes().with_state(workspace_instruction_state))
        .merge(workspace_archive_routes().with_state(workspace_archive_state))
        .merge(runtime_offers_operator::runtime_offers_routes().with_state(runtime_offers_state))
        .merge(
            runtime_capability_hosts_operator::runtime_capability_hosts_routes()
                .with_state(runtime_capability_hosts_state),
        )
        .merge(zip_intake_operator::routes())
        .merge(wave8_operator::routes())
        .merge(rag_retrieval_operator::routes())
        .merge(rag_local_model_operator::routes())
        // This route is accepted only over authenticated local IPC. It is not part of
        // OpenAPI and no HTTP listener is mounted by the desktop Runtime.
        .route(
            operator_ipc::PRIVATE_LOCAL_ROOT_SELECTION_PATH,
            post(create_workspace_root_from_native_selection)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/v1/operator/readiness", get(operator_readiness))
        .merge(runtime_lifecycle_routes().with_state(lifecycle_state))
        .route("/v1/agent-installations", get(list_agent_installations))
        .route("/v1/agent-profiles", get(list_agent_profiles))
        .route("/v1/agent-profiles/probe", post(probe_local_agent_profile))
        .route(
            "/v1/agent-bindings",
            get(list_agent_bindings).post(create_agent_binding),
        )
        .route(
            "/v1/agent-bindings/{agent_binding_id}",
            get(get_agent_binding),
        )
        .route(
            "/v1/agent-bindings/{agent_binding_id}/enable",
            post(enable_agent_binding),
        )
        .route(
            "/v1/agent-bindings/{agent_binding_id}/disable",
            post(disable_agent_binding),
        )
        .route("/v1/tasks", get(list_tasks).post(create_task))
        .route("/v1/tasks/{task_id}", get(get_task))
        .route(
            "/v1/tasks/{task_id}/planning-readiness",
            get(get_task_planning_readiness),
        )
        .route(
            "/v1/tasks/{task_id}/planning-sessions",
            post(task_attempt_operator::start_task_planning),
        )
        .route(
            "/v1/tasks/{task_id}/spec-revisions",
            get(list_task_spec_revisions).post(revise_task_spec),
        )
        .route(
            "/v1/tasks/{task_id}/plan-revisions",
            get(list_task_plan_revisions).post(task_attempt_operator::submit_task_plan),
        )
        .route(
            "/v1/tasks/{task_id}/proposed-plan",
            get(get_task_proposed_plan),
        )
        .route("/v1/tasks/{task_id}/steps", get(list_task_steps))
        .route(
            "/v1/conversations/{conversation_id}/tasks",
            get(list_conversation_tasks),
        )
        .route("/v1/resources/uploads", post(create_resource_upload))
        .route(
            "/v1/resources/uploads/{upload_id}",
            get(get_resource_upload),
        )
        .route(
            "/v1/resources/uploads/{upload_id}/chunks/{chunk_index}",
            axum::routing::put(put_resource_upload_chunk),
        )
        .route(
            "/v1/resources/uploads/{upload_id}/commit",
            post(commit_resource_upload),
        )
        .route("/v1/resources/quick-import", post(create_resource))
        .route(
            "/v1/resources/{resource_id}/revisions",
            get(list_resource_revisions),
        )
        .route(
            "/v1/resources/{resource_id}/locations",
            get(list_resource_locations),
        )
        .route(
            "/v1/resources/{resource_id}/text-index/rebuild",
            post(rebuild_resource_text_index),
        )
        .route(
            "/v1/resources/{resource_id}/revision-uploads",
            post(create_resource_revision_upload),
        )
        .route(
            "/v1/resources/{resource_id}/context-document/status",
            axum::routing::patch(set_context_document_status),
        )
        .route(
            "/v1/resources/{resource_id}/context-document/deletion",
            post(begin_context_document_deletion)
                .get(get_context_document_deletion)
                .layer(DefaultBodyLimit::max(1024)),
        )
        .route("/v1/resources/{resource_id}", get(get_resource_detail))
        .route("/v1/resources/search", get(search_resources))
        .route("/v1/resources", get(list_resources))
        .route("/v1/workspace-roots", get(list_workspace_roots))
        .route(
            "/v1/workspace-roots/{workspace_root_id}/pause",
            post(pause_workspace_root),
        )
        .route(
            "/v1/workspace-roots/{workspace_root_id}/resume",
            post(resume_workspace_root),
        )
        .route(
            "/v1/workspace-roots/{workspace_root_id}/revoke",
            post(revoke_workspace_root),
        )
        .route(
            "/v1/resources/{resource_id}/content",
            get(read_resource_content),
        )
        .route(
            "/v1/workspaces",
            post(create_workspace).get(list_workspaces),
        )
        .route(
            "/v1/workspaces/{workspace_id}",
            get(get_workspace).patch(update_workspace_policy),
        )
        .route(
            "/v1/workspaces/{workspace_id}/default-agent-binding",
            axum::routing::patch(set_workspace_default_agent_binding),
        )
        .route(
            "/v1/workspaces/{workspace_id}/runtime-bindings/local-enrollment",
            post(enroll_local_runtime),
        )
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .route_layer(middleware::from_fn(authenticate))
        .with_state(state)
}

#[cfg(any(unix, windows))]
async fn dispatch_ipc_exchange(
    router: Router,
    mut connection: OperatorIpcConnection,
    budget: std::sync::Arc<InFlightBodyBudget>,
    handler_deadline: std::time::Duration,
) -> Result<OperatorRequestSettlement, String> {
    let frame = connection.read_request(&budget).await?;
    let (frame_header, budgeted_body) = frame.into_parts();
    let is_stream = frame_header.method == "POST"
        && frame_header
            .path_and_query
            .split('?')
            .next()
            .is_some_and(|path| path == "/v1/stream");
    // Reserve bounded response capacity before dispatching unary requests. Stream
    // frames are reserved individually by the framed writer so a long session does
    // not hold a 16 MiB unary-response reservation.
    let response_permit = if is_stream {
        Some(
            budget
                .reserve_bytes(OPERATOR_STREAM_OUTPUT_RESERVATION_BYTES)
                .map_err(|_| "local Operator IPC is at capacity".to_owned())?,
        )
    } else {
        Some(
            budget
                .reserve_bytes(MAX_OPERATOR_RESPONSE_BYTES)
                .map_err(|_| "local Operator IPC is at capacity".to_owned())?,
        )
    };
    let method = axum::http::Method::from_bytes(frame_header.method.as_bytes())
        .map_err(|_| "local Operator IPC method is invalid".to_owned())?;
    let uri = frame_header
        .path_and_query
        .parse::<axum::http::Uri>()
        .map_err(|_| "local Operator IPC path is invalid".to_owned())?;
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::new(budgeted_body))
        .map_err(|_| "local Operator IPC request could not be constructed".to_owned())?;
    for logical_header in frame_header.headers {
        let name = axum::http::header::HeaderName::from_bytes(logical_header.name.as_bytes())
            .map_err(|_| "local Operator IPC header is invalid".to_owned())?;
        let value = axum::http::header::HeaderValue::from_str(&logical_header.value)
            .map_err(|_| "local Operator IPC header is invalid".to_owned())?;
        request.headers_mut().insert(name, value);
    }
    request.extensions_mut().insert(AuthenticatedLocalPeer);

    let (response, may_still_be_running) = match timeout(handler_deadline, router.oneshot(request))
        .await
    {
        Ok(Ok(response)) => (response, false),
        Ok(Err(never)) => match never {},
        Err(_) => (
            operator_error(
                StatusCode::GATEWAY_TIMEOUT,
                "TIMEOUT",
                "The local Operator request exceeded its time limit; check current state before retrying",
            ),
            true,
        ),
    };
    if is_stream && !may_still_be_running {
        let status = response.status().as_u16();
        let response_headers = operator_response_headers(response.headers());
        if status == StatusCode::OK.as_u16()
            && response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|value| value == "application/vnd.litecowork.operator-stream+json")
        {
            let handshake = operator_ipc::ResponseFrame::new_bytes(
                ResponseHeader {
                    protocol_version: PROTOCOL_VERSION,
                    request_id: frame_header.request_id,
                    status,
                    headers: response_headers,
                    body_length: 0,
                },
                Bytes::new(),
                &budget,
            )
            .map_err(|_| "local Operator stream handshake could not be framed".to_owned())?;
            match connection.write_stream_response(&handshake).await? {
                StreamWriteOutcome::Sent => {}
                StreamWriteOutcome::PeerDisconnected => {
                    return Ok(OperatorRequestSettlement::Complete);
                }
            }
            // Cover the bounded initial snapshot and one generated update before
            // their Bytes allocations enter the response body. The framed writer
            // applies an additional exact-size reservation while writing each frame.
            let _stream_output_permit = response_permit;
            let mut body = Box::pin(response.into_body());
            loop {
                let frame = tokio::select! {
                    biased;
                    disconnect = connection.wait_for_stream_disconnect() => {
                        return disconnect.map(|()| OperatorRequestSettlement::Complete);
                    }
                    frame = std::future::poll_fn(|context| body.as_mut().poll_frame(context)) => frame,
                };
                match frame {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            match connection.write_stream_message(&data, &budget).await? {
                                StreamWriteOutcome::Sent => {}
                                StreamWriteOutcome::PeerDisconnected => {
                                    return Ok(OperatorRequestSettlement::Complete);
                                }
                            }
                        }
                    }
                    Some(Err(_)) => {
                        return Err("local Operator stream projection failed".to_owned());
                    }
                    None => return Ok(OperatorRequestSettlement::Complete),
                }
            }
        }
        // Invalid subscriptions and stream admission failures remain ordinary
        // correlated unary responses on the same authenticated transport.
        drop(response_permit);
        let permit = budget
            .reserve_bytes(MAX_OPERATOR_RESPONSE_BYTES)
            .map_err(|_| "local Operator IPC is at capacity".to_owned())?;
        let response_body = to_bytes(response.into_body(), MAX_OPERATOR_RESPONSE_BYTES)
            .await
            .map_err(|_| "local Operator IPC response exceeded its limit".to_owned())?;
        let response_frame = operator_ipc::ResponseFrame::new_bytes_with_reservation(
            ResponseHeader {
                protocol_version: PROTOCOL_VERSION,
                request_id: frame_header.request_id,
                status,
                headers: response_headers,
                body_length: response_body.len() as u64,
            },
            response_body,
            permit,
        )
        .map_err(|_| "local Operator IPC response could not be framed".to_owned())?;
        connection.write_response(&response_frame).await?;
        return Ok(OperatorRequestSettlement::Complete);
    }
    let status = response.status().as_u16();
    let response_headers = operator_response_headers(response.headers());
    let settlement = if may_still_be_running {
        OperatorRequestSettlement::MayStillBeRunning
    } else {
        OperatorRequestSettlement::Complete
    };
    let response_body = match to_bytes(response.into_body(), MAX_OPERATOR_RESPONSE_BYTES).await {
        Ok(response_body) => response_body,
        Err(_) if may_still_be_running => return Ok(settlement),
        Err(_) => return Err("local Operator IPC response exceeded its limit".to_owned()),
    };
    let response_frame = match operator_ipc::ResponseFrame::new_bytes_with_reservation(
        ResponseHeader {
            protocol_version: PROTOCOL_VERSION,
            request_id: frame_header.request_id,
            status,
            headers: response_headers,
            body_length: response_body.len() as u64,
        },
        response_body,
        match response_permit {
            Some(permit) => permit,
            None => budget
                .reserve_bytes(MAX_OPERATOR_RESPONSE_BYTES)
                .map_err(|_| "local Operator IPC is at capacity".to_owned())?,
        },
    ) {
        Ok(response_frame) => response_frame,
        Err(_) if may_still_be_running => return Ok(settlement),
        Err(_) => return Err("local Operator IPC response could not be framed".to_owned()),
    };
    match connection.write_response(&response_frame).await {
        Ok(()) => Ok(settlement),
        Err(_) if may_still_be_running => Ok(settlement),
        Err(_) => Err("local Operator IPC response could not be sent".to_owned()),
    }
}

#[cfg(any(unix, windows))]
fn operator_response_headers(headers: &HeaderMap) -> Vec<LogicalHeader> {
    let mut response_headers = Vec::new();
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CACHE_CONTROL,
        header::ETAG,
    ] {
        if let Some(value) = headers.get(&name)
            && let Ok(value) = value.to_str()
        {
            response_headers.push(LogicalHeader {
                name: name.as_str().to_owned(),
                value: value.to_owned(),
            });
        }
    }
    for name in [
        "x-content-type-options",
        "x-resource-media-type",
        "x-resource-revision-id",
        "x-correlation-id",
    ] {
        if let Some(value) = headers.get(name)
            && let Ok(value) = value.to_str()
        {
            response_headers.push(LogicalHeader {
                name: name.to_owned(),
                value: value.to_owned(),
            });
        }
    }
    response_headers
}

#[derive(Serialize)]
struct OperatorReadinessResponse {
    operator_state: &'static str,
    runtime_id: String,
    local_incarnation_id: String,
    api_contract_version: u32,
}

async fn operator_readiness(State(state): State<ApiState>) -> Json<OperatorReadinessResponse> {
    // This local bootstrap identity is returned only through the authenticated local
    // Operator handshake. It is not a registered Mesh Runtime/RuntimeIncarnation.
    Json(OperatorReadinessResponse {
        operator_state: "SERVING",
        runtime_id: state.runtime_id,
        local_incarnation_id: state.local_incarnation_id,
        api_contract_version: 1,
    })
}

async fn get_runtime_lifecycle(
    State(state): State<RuntimeLifecycleApiState>,
) -> Result<Response, Response> {
    let snapshot = state
        .store
        .read_local_lifecycle_snapshot(&state.runtime_id, &state.local_incarnation_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime lifecycle status is unavailable",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "RUNTIME_UNAVAILABLE",
                "Current Runtime incarnation could not be verified",
            )
        })?;

    runtime_lifecycle_response(
        snapshot,
        &state.runtime_id,
        &state.local_incarnation_id,
        state.lifecycle_blockers,
    )
}

/// Read-only stop preview. It never begins a drain and never reports QUIESCENT while the
/// live-work observer is absent (see `runtime_stop_operator`).
async fn preview_local_runtime_stop(
    State(state): State<RuntimeLifecycleApiState>,
) -> Result<Response, Response> {
    let observation = state
        .store
        .read_runtime_stop_observation(&state.runtime_id, &state.local_incarnation_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime stop preview is unavailable",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "RUNTIME_UNAVAILABLE",
                "Current Runtime incarnation could not be verified",
            )
        })?;
    let observed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime stop preview is unavailable",
            )
        })?;
    let view = crate::runtime_stop_operator::build_stop_preview(
        &state.runtime_id,
        &state.local_incarnation_id,
        &observed_at,
        observation,
        crate::runtime_stop_operator::LiveWorkObservation::Unobserved,
    );
    let mut response = Json(view).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

