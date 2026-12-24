#[test]
fn sqlite_planning_staging_stages_and_loads_current_proposal() {
    use storage_core::PendingPlanProposalStore;
    let directory = tempfile::tempdir().expect("staging fixture");
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("SQLite store opens");
    let workspace_id = "workspace-staging-route".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Staging route".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-staging-route".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: "2026-12-13T00:00:00Z".to_owned(),
                correlation_id: "correlation-staging-route".to_owned(),
                causation_id: None,
                recorded_at: "2026-12-13T00:00:00Z".to_owned(),
            },
        })
        .expect("workspace");
    // Seed the Task row the v41 workspace-match trigger requires
    // (prepared-Attempt fixtures seed durable rows the same way).
    let connection =
        rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    connection
        .execute_batch("PRAGMA foreign_keys=OFF")
        .expect("seed parent rows without FK seeding chain");
    connection
        .execute(
            "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES('task-staging','workspace-staging-route',1,'READY','binding-staging','NORMAL','{}','2026-12-13T00:00:00Z','2026-12-13T00:00:00Z',1)",
            [],
        )
        .expect("seed task row");
    drop(connection);

    let staging_store = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
    let output = br#"{"steps":[{"logical_key":"draft","title":"Draft","objective":"Write draft","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read source","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"proof","description":"Check output","mandatory":true,"required_evidence":"VERIFIED"}]}]}"#;
    let staged = crate::agents::stage_plan_proposal_from_native_output_sqlite(
        &staging_store,
        &workspace_id,
        "task-staging",
        "runtime-local",
        "incarnation-local",
        "planner-session",
        1,
        5_000,
        output,
    )
    .expect("stage into SQLite v41");
    assert!(staged.proposal_digest.starts_with("sha256:"));
    assert_eq!(staged.steps.len(), 1);
    assert_eq!(staged.steps[0].logical_key, "draft");

    let loaded = staging_store
        .get_pending_plan_proposal(&workspace_id, "task-staging", 6_000)
        .expect("load staged")
        .expect("present and current");
    assert_eq!(loaded, staged);

    // Malformed native output writes nothing and leaves the staged row.
    let malformed = crate::agents::stage_plan_proposal_from_native_output_sqlite(
        &staging_store,
        &workspace_id,
        "task-staging",
        "runtime-local",
        "incarnation-local",
        "planner-session",
        1,
        7_000,
        b"not-json",
    );
    assert!(malformed.is_err(), "malformed output must fail closed");
    let still = staging_store
        .get_pending_plan_proposal(&workspace_id, "task-staging", 8_000)
        .expect("load after malformed")
        .expect("previous proposal untouched");
    assert_eq!(still.proposal_digest, staged.proposal_digest);
}

#[tokio::test]
async fn submit_task_plan_route_accepts_staged_proposal_with_enforced_isolation() {
    use crate::environment_isolation::{
        HeldScopeObservation, IsolationIdentity, PreparedRootDigests,
        RuntimeLocalIsolationStore, persist_attestation_from_held_observation,
    };
    use storage_core::{
        AgentEndpointRecord, AgentProfileRecord, PendingPlanProposalRecord,
        PendingPlanProposalStore, PlannedStepRecord,
    };

    const WS: &str = "accept-route-workspace";
    const OWNER: &str = "accept-route-owner";
    const RUNTIME: &str = "runtime-local";
    const INCARNATION: &str = "incarnation-local";
    const AT: &str = "2026-12-13T00:00:00.000000000Z";

    let directory = tempfile::tempdir().expect("accept route fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict fixture directory");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 8,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("real SQLite store opens");
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: WS.to_owned(),
            name: "Accept route Workspace".to_owned(),
            owner_principal_id: OWNER.to_owned(),
            event: EventContext {
                event_id: "event-accept-route-workspace".to_owned(),
                origin_runtime_id: RUNTIME.to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-accept-route".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("owner Workspace commits");

    // Producer fixture (raw SQL, FK relaxed for seeding only): ONLINE/READY
    // Runtime, EXECUTOR enrollment, lead binding, RUNNING Task + spec,
    // READY host, ACTIVE TASK_PLANNING session bound to that host.
    let connection =
        rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("relax fk for seed");
    connection
    .execute_batch(&format!(
        "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
         VALUES('{RUNTIME}','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','{INCARNATION}','{{}}','{AT}',1);
         INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
         VALUES('{INCARNATION}','{RUNTIME}','{AT}','0.1',0,'READY','{AT}',1);
         INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
         VALUES('rwb-accept','{RUNTIME}','{WS}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
         INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
         VALUES('binding-accept','{WS}','profile-accept',NULL,'{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
         INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
         VALUES('task-accept','{WS}',1,NULL,'RUNNING','binding-accept','[]','NORMAL','{{\"principal_id\":\"{OWNER}\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
         INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
         VALUES('task-accept','{WS}',1,'[]','Accept route','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"{OWNER}\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
         INSERT INTO agent_host_instances(host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,hosting_mode,state,ownership,started_at,last_used_at)
         VALUES('host-accept','{RUNTIME}','{INCARNATION}','profile-accept','endpoint-accept','LOCAL_PER_SESSION','READY','LITECOWORK','{AT}','{AT}');
         INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,created_at,updated_at)
         VALUES('environment-accept','{RUNTIME}','local-bubblewrap','LOCAL_WORKSPACE','TASK_RETAINED','{WS}','task-accept','TASK_SHARED','Accept planner','{INCARNATION}','READY','HEALTHY','REQUIRE_PROVIDER_ENFORCED','PROVIDER_ENFORCED','{{}}','{{}}','{{}}','EXCLUDED','{AT}','{AT}');
         INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id)
         VALUES('session-accept','{WS}','TASK_PLANNING','task-accept',1,NULL,'binding-accept','endpoint-accept','{RUNTIME}','{INCARNATION}','ACTIVE','{AT}','{AT}',1,'environment-accept');
         INSERT INTO agent_session_host_bindings(agent_session_id,host_instance_id,bound_at)
         VALUES('session-accept','host-accept','{AT}');"
    ))
    .expect("seed producer fixture");
    drop(connection);
    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: "profile-accept".to_owned(),
                provider_key: "opencode".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-accept".to_owned(),
                agent_profile_id: "profile-accept".to_owned(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: json!({"streaming": true}),
            }],
        )
        .expect("profile+endpoint");
    store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: "endpoint-accept".to_owned(),
            runtime_id: RUNTIME.to_owned(),
            runtime_incarnation_id: INCARNATION.to_owned(),
            endpoint_ref: "ipc:///private/accept-route-test".to_owned(),
            observed_at: AT.to_owned(),
            expires_at: Some("2099-10-15T10:02:00Z".to_owned()),
        })
        .expect("endpoint binding");

    let digest = |nibble: char| format!("sha256:{}", nibble.to_string().repeat(64));
    let isolation_store = Arc::new(
        RuntimeLocalIsolationStore::open(directory.path(), RUNTIME, INCARNATION)
            .expect("isolation store"),
    );
    let identity = IsolationIdentity {
        environment_id: "environment-accept".to_owned(),
        workspace_id: WS.to_owned(),
        task_id: "task-accept".to_owned(),
        runtime_id: RUNTIME.to_owned(),
        runtime_incarnation_id: INCARNATION.to_owned(),
        normalized_policy_digest: digest('a'),
    };
    let prepared = PreparedRootDigests {
        pinned_input_set_digest: digest('b'),
        readable_root_set_digest: digest('c'),
        writable_root_set_digest: digest('d'),
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    persist_attestation_from_held_observation(
        isolation_store.as_ref(),
        &identity,
        &prepared,
        &HeldScopeObservation {
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0-test".to_owned(),
            filesystem_roots_enforced: true,
            process_tree_identity_rechecked: true,
            network_namespace_denied: true,
            resource_limits_matched: true,
        },
        now_ms,
        60_000,
    )
    .expect("attestation");

    let staging_store = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
    let output = br#"{"steps":[{"logical_key":"draft","title":"Draft","objective":"Write draft","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read source","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"proof","description":"Check output","mandatory":true,"required_evidence":"VERIFIED"}]}]}"#;
    let staged = crate::agents::stage_plan_proposal_from_native_output_sqlite(
        &staging_store,
        WS,
        "task-accept",
        RUNTIME,
        INCARNATION,
        "session-accept",
        1,
        now_ms,
        output,
    )
    .expect("stage proposal");

    let router = axum::Router::new()
        .route(
            "/v1/tasks/{task_id}/plan-revisions",
            axum::routing::post(submit_task_plan),
        )
        .with_state(crate::operator::ApiState {
            runtime_stop_sender: None,
            store: store.clone(),
            principal_id: OWNER.to_owned(),
            runtime_id: RUNTIME.to_owned(),
            local_incarnation_id: INCARNATION.to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support(RUNTIME)
                    .expect("test OS identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(2)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, RUNTIME),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: Some(isolation_store.clone()),
            preparation_journal: None,
            file_write_handoff_park: None,
        });

    let accept_body = serde_json::json!({
        "task_spec_revision": staged.task_spec_revision,
        "proposal_digest": staged.proposal_digest,
        "steps": staged.steps.iter().map(|s| serde_json::json!({
            "logical_key": s.logical_key,
            "title": s.title,
            "objective": s.objective,
            "depends_on_logical_keys": s.depends_on_logical_keys,
            "required_capabilities": s.required_capabilities,
            "acceptance_criteria": s.acceptance_criteria,
        })).collect::<Vec<_>>(),
        "reason_for_revision": null,
    });
    let mut accept = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-accept/plan-revisions")
        .header("x-workspace-id", HeaderValue::from_str(WS).expect("ws header"))
        .header("idempotency-key", "accept-route-1")
        .header("if-match", "1")
        .header("content-type", "application/json")
        .body(Body::from(accept_body.to_string()))
        .expect("accept request");
    accept.extensions_mut().insert(AuthenticatedLocalPeer);
    let accepted = router.oneshot(accept).await.expect("accept responds");
    let accept_status = accepted.status();
    let accept_bytes = axum::body::to_bytes(accepted.into_body(), 64 * 1024)
        .await
        .expect("accept body");
    assert_eq!(
        accept_status,
        StatusCode::CREATED,
        "staged proposal must accept; body={}",
        String::from_utf8_lossy(&accept_bytes)
    );
    let after = staging_store
        .get_pending_plan_proposal(WS, "task-accept", now_ms)
        .expect("load after accept");
    assert!(after.is_none(), "consumed proposal is no longer current");
}

fn arm_test_store(directory: &tempfile::TempDir) -> SqliteWorkspaceStore {
    SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("SQLite store opens")
}

fn enforced_attestation_fixture() -> crate::environment_isolation::IsolationAttestation {
    let digest = |c: char| format!("sha256:{}", c.to_string().repeat(64));
    crate::environment_isolation::IsolationAttestation {
        environment_id: "environment-arm".to_owned(),
        workspace_id: "workspace-arm".to_owned(),
        task_id: "task-arm".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
        provider_kind: "local-bubblewrap".to_owned(),
        provider_version: "test".to_owned(),
        operating_system: "linux".to_owned(),
        operating_system_build: "test".to_owned(),
        normalized_policy_digest: digest('a'),
        pinned_input_set_digest: digest('b'),
        readable_root_set_digest: digest('c'),
        writable_root_set_digest: digest('d'),
        filesystem_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
        process_tree_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
        network_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
        resource_limit_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
        observed_at_ms: 1_000,
        expires_at_ms: 9_999_999_999_999,
    }
}

fn count_agent_sessions(directory: &tempfile::TempDir) -> i64 {
    let connection =
        rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    connection
        .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
        .expect("count agent sessions")
}

#[tokio::test]
async fn contained_acp_dispatch_refuses_before_session_for_unqualified_row() {
    let directory = tempfile::tempdir().expect("acp arm fixture");
    let store = arm_test_store(&directory);
    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let result = supervisor
        .dispatch_contained_acp_planning_turn(
            "incarnation-local",
            "principal-1",
            "workspace-arm",
            "task-arm",
            1,
            "req-acp-gate",
            "CLAUDE_CODE",
            std::path::PathBuf::from("claude.exe"),
            Vec::new(),
            Some(enforced_attestation_fixture()),
        )
        .await;
    let error = result.expect_err("unqualified ACP row must refuse at the conformance gate");
    assert!(
        error.contains("refused before session reservation"),
        "typed gate refusal expected, got: {error}"
    );
    assert_eq!(count_agent_sessions(&directory), 0, "no STARTING row written");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_b35_planning_and_attempt_fail_closed_without_attestation() {
    let directory = tempfile::tempdir().expect("b35 fail-closed fixture");
    let store = arm_test_store(&directory);
    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let plan_err = supervisor
        .dispatch_task_planning_turn(
            "incarnation-local",
            "principal-1",
            "workspace-arm",
            "task-arm",
            1,
            "req-b35-no-att-plan",
            None,
        )
        .await
        .expect_err("planning without ENFORCED attestation must fail closed");
    assert!(
        plan_err.contains("TASK_PLANNING_ISOLATION_UNAVAILABLE"),
        "expected TASK_PLANNING_ISOLATION_UNAVAILABLE, got: {plan_err}"
    );
    let acp_err = supervisor
        .dispatch_contained_acp_planning_turn(
            "incarnation-local",
            "principal-1",
            "workspace-arm",
            "task-arm",
            1,
            "req-b35-no-att-acp",
            "OPENCODE",
            std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            Vec::new(),
            None,
        )
        .await
        .expect_err("contained ACP planning without ENFORCED attestation must fail closed");
    assert!(
        acp_err.contains("TASK_PLANNING_ISOLATION_UNAVAILABLE"),
        "expected TASK_PLANNING_ISOLATION_UNAVAILABLE, got: {acp_err}"
    );
    assert_eq!(count_agent_sessions(&directory), 0, "no session rows written");
}

/// Full native Windows B-35 round-trip:
/// Prepare isolation (ENFORCEDx4 AppContainer+Job) -> Contained ACP planner
/// spawn inside zero-capability AppContainer + Job Object -> SQLite v41
/// PendingPlanProposal staging -> Owner Accept (`POST plan-revisions`, 201) ->
/// Admit Attempt (`POST attempts`, 201).
/// Marked `#[ignore]` because nested AppContainer creation is blocked inside
/// sandboxed runners; run unsandboxed on native Windows with `-- --ignored`.
#[cfg(windows)]
#[ignore = "requires unsandboxed native Windows AppContainer creation"]
#[tokio::test]
async fn windows_b35_prepare_isolation_contained_plan_accept_and_admit_round_trip() {
    use crate::environment_isolation::RuntimeLocalIsolationStore;
    use storage_core::{
        AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord,
        LocalAgentEndpointBindingInput, PendingPlanProposalStore, RuntimeOfferRecord,
    };

    const AT: &str = "2026-12-22T00:00:00.000000000Z";
    let directory = tempfile::tempdir().expect("b35 e2e fixture");
    let store = arm_test_store(&directory);
    let workspace_id = "workspace-b35-e2e".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Windows B35 E2E".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-b35-ws".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-b35-ws".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace commits");

    let connection =
        rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("relax fk for seed");
    connection
        .execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
             VALUES('runtime-local','{{}}','0.1','windows','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
             VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
             VALUES('rwb-b35','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
             VALUES('binding-b35','{workspace_id}','profile-b35',NULL,'{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
             VALUES('task-b35','{workspace_id}',1,NULL,'RUNNING','binding-b35','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
             VALUES('task-b35','{workspace_id}',1,'[]','Draft contained plan','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');"
        ))
        .expect("seed b35 fixture");
    drop(connection);

    let system_root =
        std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let cmd_exe = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("cmd.exe");
    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: "profile-b35".to_owned(),
                provider_key: "OPENCODE".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-b35".to_owned(),
                agent_profile_id: "profile-b35".to_owned(),
                protocol: "API".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: None,
                capabilities: serde_json::json!({"environment":{"cwd":false,"extra_directories":false},"extension":{"dynamic_attach":false,"mcp_http":false,"mcp_stdio":false,"plugins":false,"skills":false},"input":{"file":false,"image":false,"resources":false,"text":true},"limits":{"max_concurrent_sessions":null,"max_context_hint":null},"protocol":"OPENCODE_SERVER","protocol_version":"2.0.32","reporting":{"approvals":false,"native_subagents":false,"plan":false,"tool_calls":false,"usage":false},"session":{"cancel":false,"fork":false,"interrupt":false,"resume":false,"steer":false}}),
            }],
        )
        .expect("profile+endpoint");
    store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: "endpoint-b35".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            endpoint_ref: cmd_exe.display().to_string(),
            observed_at: AT.to_owned(),
            expires_at: Some("2099-01-01T00:00:00.000000000Z".to_owned()),
        })
        .expect("endpoint binding");

    let workdir = directory.path().join("workdir");
    std::fs::create_dir_all(&workdir).expect("workdir");
    let script_path = workdir.join("mock_b35_acp.cmd");
    let plan_json_escaped = r#"{\"steps\":[{\"logical_key\":\"draft\",\"title\":\"Draft\",\"objective\":\"Write draft\",\"depends_on_logical_keys\":[],\"required_capabilities\":[{\"semantic_requirement\":\"Read source\",\"operation_ids\":[\"read\"]}],\"acceptance_criteria\":[{\"criterion_id\":\"proof\",\"description\":\"Check output\",\"mandatory\":true,\"required_evidence\":\"VERIFIED\"}]}]}"#;
    let cmd_script = format!(
        "@echo off\r\n\
         set /p _r1=\r\n\
         echo {{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{}}}}}}\r\n\
         set /p _r2=\r\n\
         echo {{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"sessionId\":\"ses-b35-1\"}}}}\r\n\
         set /p _r3=\r\n\
         echo {{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"ses-b35-1\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"{plan_json_escaped}\"}}}}}}}}\r\n\
         echo {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"stopReason\":\"end_turn\"}}}}\r\n"
    );
    std::fs::write(&script_path, cmd_script).expect("write mock b35 peer");

    let opened = crate::local_filesystem::open_selected_directory(&workdir).expect("open workdir");
    opened.revalidate().expect("revalidate workdir");
    let identity = opened.identity();
    let runtime_identity = storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
        .expect("test identity");
    let (identity_digest, file_identity) = identity.keyed_projection(&runtime_identity);
    let file_identity_binding = identity.binding_record(
        "loc-b35".to_owned(),
        "runtime-local".to_owned(),
        "incarnation-local".to_owned(),
        AT.to_owned(),
    );
    domain_workspace::WorkspaceRootService::new(store.clone())
        .add_root(domain_workspace::AddWorkspaceRoot {
            workspace_id: workspace_id.clone(),
            expected_workspace_version: 1,
            principal_id: "principal-1".to_owned(),
            request_id: "req-b35-root".to_owned(),
            resource_id: "res-b35".to_owned(),
            identity_digest,
            file_identity,
            location_id: "loc-b35".to_owned(),
            locator_ref_id: "lr-b35".to_owned(),
            workspace_root_id: "wroot-b35".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            private_locator: opened.private_locator().to_owned(),
            file_identity_binding,
            display_name: opened.display_name().to_owned(),
            watch_policy: "METADATA".to_owned(),
            replication_policy: "NONE".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-b35-root".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-b35-root".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace root");

    let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
    let manifest = descriptor_service
        .module_for_provider("OPENCODE")
        .expect("opencode module manifest");
    descriptor_service
        .refresh(
            &store,
            &manifest,
            "profile-b35",
            "runtime-local",
            "incarnation-local",
            time::OffsetDateTime::now_utc(),
        )
        .expect("descriptor refresh");
    store
        .publish_runtime_offer(RuntimeOfferRecord {
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            offer_kind: "AGENT_ENDPOINT".to_owned(),
            offer_ref: "endpoint-b35".to_owned(),
            compatible: true,
            readiness: "STARTABLE".to_owned(),
            constraints: serde_json::json!({}),
            observed_at: AT.to_owned(),
            expires_at: "2099-01-01T00:00:00.000000000Z".to_owned(),
        })
        .expect("runtime offer publishes");

    let isolation_store = Arc::new(
        RuntimeLocalIsolationStore::open(directory.path(), "runtime-local", "incarnation-local")
            .expect("isolation store"),
    );
    let preparation_journal = Arc::new(
        crate::environment_isolation::RuntimeLocalPreparationJournal::open(
            directory.path(),
            "runtime-local",
        )
        .expect("journal"),
    );
    let attempt_router = routes_with_state::<TestApiState>().with_state(TestApiState {
        store: store.clone(),
        principal_id: "principal-1".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        local_incarnation_id: "incarnation-local".to_owned(),
        runtime_identity: Arc::new(
            storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                .expect("test OS identity"),
        ),
        isolation_store: Some(isolation_store.clone()),
        preparation_journal: Some(preparation_journal),
    });

    // 1. Prepare Windows isolation (live AppContainer + Job Object probe + staging)
    let mut prepare = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-b35/attempts/prepare-isolation")
        .header("idempotency-key", "idem-b35-prepare")
        .body(Body::empty())
        .expect("prepare request");
    prepare.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    prepare.extensions_mut().insert(AuthenticatedLocalPeer);
    let prepared = attempt_router
        .clone()
        .oneshot(prepare)
        .await
        .expect("prepare response");
    assert_eq!(prepared.status(), StatusCode::OK, "Windows B-35 prepare must attest");

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let attestation = isolation_store
        .find_current_for_task(&workspace_id, "task-b35", now_ms)
        .expect("find attestation")
        .expect("attestation persisted");
    assert_eq!(
        attestation.provider_kind,
        crate::windows_environment_provider::WINDOWS_PROVIDER_KIND
    );

    // 2. Spawn contained ACP planner inside zero-capability AppContainer + Job Object
    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let record = supervisor
        .dispatch_contained_acp_planning_turn(
            "incarnation-local",
            "principal-1",
            &workspace_id,
            "task-b35",
            1,
            "req-b35-plan",
            "OPENCODE",
            cmd_exe,
            vec![
                "/d".to_owned(),
                "/c".to_owned(),
                script_path.to_string_lossy().into_owned(),
            ],
            Some(attestation),
        )
        .await
        .expect("contained Windows ACP planning turn must stage proposal");
    assert_eq!(record.steps.len(), 1);
    assert_eq!(record.steps[0].logical_key, "draft");

    let loaded = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone())
        .get_pending_plan_proposal(&workspace_id, "task-b35", now_ms + 1_000)
        .expect("load staged")
        .expect("staged proposal present");
    assert_eq!(loaded.proposal_digest, record.proposal_digest);

    // 3. Accept staged plan (`POST /v1/tasks/task-b35/plan-revisions`)
    let accept_router = axum::Router::new()
        .route(
            "/v1/tasks/{task_id}/plan-revisions",
            axum::routing::post(submit_task_plan),
        )
        .with_state(crate::operator::ApiState {
            runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(2)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: Some(isolation_store.clone()),
            preparation_journal: None,
            file_write_handoff_park: None,
        });
    let accept_body = serde_json::json!({
        "task_spec_revision": record.task_spec_revision,
        "proposal_digest": record.proposal_digest,
        "steps": record.steps.iter().map(|s| serde_json::json!({
            "logical_key": s.logical_key,
            "title": s.title,
            "objective": s.objective,
            "depends_on_logical_keys": s.depends_on_logical_keys,
            "required_capabilities": s.required_capabilities,
            "acceptance_criteria": s.acceptance_criteria,
        })).collect::<Vec<_>>(),
        "reason_for_revision": null,
    });
    let mut accept = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-b35/plan-revisions")
        .header("x-workspace-id", HeaderValue::from_str(&workspace_id).expect("ws header"))
        .header("idempotency-key", "accept-b35-1")
        .header("if-match", "1")
        .header("content-type", "application/json")
        .body(Body::from(accept_body.to_string()))
        .expect("accept request");
    accept.extensions_mut().insert(AuthenticatedLocalPeer);
    let accepted = accept_router.oneshot(accept).await.expect("accept responds");
    let accept_status = accepted.status();
    let accept_bytes = axum::body::to_bytes(accepted.into_body(), 64 * 1024)
        .await
        .expect("accept body");
    assert_eq!(
        accept_status,
        StatusCode::CREATED,
        "Windows B-35 staged proposal must accept; body={}",
        String::from_utf8_lossy(&accept_bytes)
    );
    let accepted_json: serde_json::Value =
        serde_json::from_slice(&accept_bytes).expect("accepted json");
    let step_id = accepted_json["materialized_steps"][0]["step_id"]
        .as_str()
        .expect("materialized step_id")
        .to_owned();

    // 4. Admit Attempt (`POST /v1/tasks/task-b35/attempts`)
    let admit_body = serde_json::json!({
        "plan_revision": 1,
        "step_id": step_id,
    });
    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-b35/attempts")
        .header("x-workspace-id", HeaderValue::from_str(&workspace_id).expect("ws header"))
        .header("idempotency-key", "admit-b35-1")
        .header("if-match", "2")
        .header("content-type", "application/json")
        .body(Body::from(admit_body.to_string()))
        .expect("admit request");
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admitted = attempt_router.oneshot(admit).await.expect("admit responds");
    let admit_status = admitted.status();
    let admit_bytes = axum::body::to_bytes(admitted.into_body(), 64 * 1024)
        .await
        .expect("admit body");
    assert_eq!(
        admit_status,
        StatusCode::CREATED,
        "Windows B-35 admit must create Attempt; body={}",
        String::from_utf8_lossy(&admit_bytes)
    );
}

#[tokio::test]
async fn attempt_execution_refuses_without_handoff_park() {
    let directory = tempfile::tempdir().expect("attempt exec fixture");
    let store = arm_test_store(&directory);
    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let result = supervisor
        .dispatch_attempt_execution_turn(
            "incarnation-local",
            "principal-1",
            "workspace-arm",
            "task-arm",
            "attempt-arm",
            "session-arm",
            1,
            "root-arm",
            "haiku.txt",
            "req-attempt-nopark",
            None,
            None,
        )
        .await;
    let error = result.expect_err("missing park must refuse before any spawn");
    assert!(error.contains("handoff park"), "park refusal expected, got: {error}");
    assert_eq!(count_agent_sessions(&directory), 0, "no session rows written");
}

#[tokio::test]
async fn attempt_execution_refuses_missing_session() {
    let directory = tempfile::tempdir().expect("attempt exec fixture");
    let store = arm_test_store(&directory);
    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let park = Arc::new(crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new());
    let result = supervisor
        .dispatch_attempt_execution_turn(
            "incarnation-local",
            "principal-1",
            "workspace-arm",
            "task-arm",
            "attempt-arm",
            "session-arm",
            1,
            "root-arm",
            "haiku.txt",
            "req-attempt-nosession",
            Some(enforced_attestation_fixture()),
            Some(park),
        )
        .await;
    let error = result.expect_err("missing session must refuse before spawn");
    assert!(
        error.contains("session not found"),
        "session refusal expected, got: {error}"
    );
}
/// Live-only: requires a pinned OpenCode 2.0.32 Linux binary resolvable
/// (PATH-first candidate `~/oc2032/.../bin/opencode` in the dev fixture),
/// `LITECOWORK_OPENCODE_MODEL` set for the planner model pin, network
/// provider auth for that model, and a Ready held Bubblewrap scope.
/// Not packaged E2E-04 QUALIFIED.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn live_linux_planning_drive_stages_and_accepts_proposal() {
    use crate::environment_isolation::RuntimeLocalIsolationStore;
    use crate::linux_environment_provider::{
        HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
    };
    use rusqlite::Connection;
    use storage_core::{
        AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord,
        LocalAgentEndpointBindingInput, PendingPlanProposalStore, RuntimeOfferRecord,
    };

    match held_scope_prerequisite_status() {
        HeldScopePrerequisiteStatus::Ready { .. } => {}
        HeldScopePrerequisiteStatus::Unavailable(reason) => {
            panic!("live planning drive requires Ready held scope: {reason}");
        }
    }
    const AT: &str = "2026-12-14T00:00:00.000000000Z";
    let directory = tempfile::tempdir().expect("live planning fixture");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict live planning fixture");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("SQLite store opens");
    let workspace_id = "workspace-live-plan".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Live planning".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-plan-ws".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-plan".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace");

    let exe = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .and_then(|home| {
            [
                home.join("oc2032/node_modules/@opencode/cli-linux-x64/bin/opencode"),
                home.join(".opencode/bin/opencode"),
            ]
            .into_iter()
            .find(|candidate| candidate.exists())
        })
        .or_else(crate::agents::resolve_opencode_executable)
        .expect("opencode executable on PATH");
    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: "profile-live-plan".to_owned(),
                provider_key: "OPENCODE".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-live-plan".to_owned(),
                agent_profile_id: "profile-live-plan".to_owned(),
                protocol: "API".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: None,
                capabilities: serde_json::json!({"environment":{"cwd":false,"extra_directories":false},"extension":{"dynamic_attach":false,"mcp_http":false,"mcp_stdio":false,"plugins":false,"skills":false},"input":{"file":false,"image":false,"resources":false,"text":true},"limits":{"max_concurrent_sessions":null,"max_context_hint":null},"protocol":"OPENCODE_SERVER","protocol_version":"2.0.32","reporting":{"approvals":false,"native_subagents":false,"plan":false,"tool_calls":false,"usage":false},"session":{"cancel":false,"fork":false,"interrupt":false,"resume":false,"steer":false}}),
            }],
        )
        .expect("profile+endpoint");
    {
        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection.pragma_update(None, "foreign_keys", false).expect("relax fk");
        connection.execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1); INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1); INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES('rwb-live-plan','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1); INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-live-plan','{workspace_id}','profile-live-plan',NULL,'{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1); INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version) VALUES ('task-live-plan','{workspace_id}',1,'READY','binding-live-plan','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1); INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-live-plan','{workspace_id}',1,'[]','Write a one-step plan to draft a haiku and verify it has three lines. Return only the structured initial-plan JSON.','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');"
        )).expect("seed producer fixture");
    }
    store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: "endpoint-live-plan".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            endpoint_ref: exe.display().to_string(),
            observed_at: AT.to_owned(),
            expires_at: Some("2099-01-01T00:00:00.000000000Z".to_owned()),
        })
        .expect("endpoint binding");

    let workdir = directory.path().join("workdir");
    std::fs::create_dir_all(&workdir).expect("workdir");
    let opened = crate::local_filesystem::open_selected_directory(&workdir).expect("open workdir");
    opened.revalidate().expect("revalidate workdir");
    let identity = opened.identity();
    let runtime_identity = storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
        .expect("test identity");
    let (identity_digest, file_identity) = identity.keyed_projection(&runtime_identity);
    let recorded_at = "2026-12-14T00:00:00.000000000Z".to_owned();
    let file_identity_binding = identity.binding_record(
        "loc-live-plan".to_owned(),
        "runtime-local".to_owned(),
        "incarnation-local".to_owned(),
        recorded_at.clone(),
    );
    domain_workspace::WorkspaceRootService::new(store.clone())
        .add_root(domain_workspace::AddWorkspaceRoot {
            workspace_id: workspace_id.clone(),
            expected_workspace_version: 1,
            principal_id: "principal-1".to_owned(),
            request_id: "req-live-plan-root".to_owned(),
            resource_id: "res-live-plan".to_owned(),
            identity_digest,
            file_identity,
            location_id: "loc-live-plan".to_owned(),
            locator_ref_id: "lr-live-plan".to_owned(),
            workspace_root_id: "wroot-live-plan".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            private_locator: opened.private_locator().to_owned(),
            file_identity_binding,
            display_name: opened.display_name().to_owned(),
            watch_policy: "METADATA".to_owned(),
            replication_policy: "NONE".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-plan-root".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-plan-root".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace root");

    let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
    let manifest = descriptor_service
        .module_for_provider("OPENCODE")
        .expect("opencode module manifest");
    let descriptor = descriptor_service
        .refresh(
            &store,
            &manifest,
            "profile-live-plan",
            "runtime-local",
            "incarnation-local",
            time::OffsetDateTime::now_utc(),
        )
        .expect("descriptor refresh");
    eprintln!("LIVE_PLAN_DESCRIPTOR {}", descriptor.descriptor_digest);
    store
        .publish_runtime_offer(RuntimeOfferRecord {
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            offer_kind: "AGENT_ENDPOINT".to_owned(),
            offer_ref: "endpoint-live-plan".to_owned(),
            compatible: true,
            readiness: "STARTABLE".to_owned(),
            constraints: serde_json::json!({}),
            observed_at: AT.to_owned(),
            expires_at: "2099-01-01T00:00:00.000000000Z".to_owned(),
        })
        .expect("runtime offer publishes");

    let isolation_store = Arc::new(
        RuntimeLocalIsolationStore::open(directory.path(), "runtime-local", "incarnation-local")
            .expect("isolation store"),
    );
    let preparation_journal = Arc::new(
        crate::environment_isolation::RuntimeLocalPreparationJournal::open(
            directory.path(),
            "runtime-local",
        )
        .expect("journal"),
    );
    let router = routes_with_state::<TestApiState>().with_state(TestApiState {
        store: store.clone(),
        principal_id: "principal-1".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        local_incarnation_id: "incarnation-local".to_owned(),
        runtime_identity: Arc::new(
            storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                .expect("test OS identity"),
        ),
        isolation_store: Some(isolation_store.clone()),
        preparation_journal: Some(preparation_journal),
    });
    let mut prepare = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-live-plan/attempts/prepare-isolation")
        .header("idempotency-key", "idem-live-plan-prepare")
        .body(Body::empty())
        .expect("request");
    prepare.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    prepare.extensions_mut().insert(AuthenticatedLocalPeer);
    let prepared = router.oneshot(prepare).await.expect("prepare response");
    assert_eq!(prepared.status(), StatusCode::OK, "held prepare must attest");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let attestation = isolation_store
        .find_current_for_task(&workspace_id, "task-live-plan", now_ms)
        .expect("find attestation")
        .expect("attestation persisted");

    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let record = supervisor
        .dispatch_task_planning_turn(
            "incarnation-local",
            "principal-1",
            &workspace_id,
            "task-live-plan",
            1,
            "req-live-plan-drive",
            Some(attestation),
        )
        .await
        .expect("live planning drive stages a proposal");
    assert!(!record.steps.is_empty(), "planner returned steps");
    eprintln!("LIVE_PLAN_STAGED steps={} digest={}", record.steps.len(), record.proposal_digest);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let loaded = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone())
        .get_pending_plan_proposal(&workspace_id, "task-live-plan", now_ms)
        .expect("load staged")
        .expect("staged proposal present");
    assert_eq!(loaded.proposal_digest, record.proposal_digest);

    let accept_router = axum::Router::new()
        .route(
            "/v1/tasks/{task_id}/plan-revisions",
            axum::routing::post(submit_task_plan),
        )
        .with_state(crate::operator::ApiState {
            runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(2)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: Some(isolation_store.clone()),
            preparation_journal: None,
            file_write_handoff_park: None,
        });
    let accept_body = serde_json::json!({
        "task_spec_revision": record.task_spec_revision,
        "proposal_digest": record.proposal_digest,
        "steps": record.steps.iter().map(|s| serde_json::json!({
            "logical_key": s.logical_key,
            "title": s.title,
            "objective": s.objective,
            "depends_on_logical_keys": s.depends_on_logical_keys,
            "required_capabilities": s.required_capabilities,
            "acceptance_criteria": s.acceptance_criteria,
        })).collect::<Vec<_>>(),
        "reason_for_revision": null,
    });
    let mut accept = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-live-plan/plan-revisions")
        .header("x-workspace-id", HeaderValue::from_str(&workspace_id).expect("ws header"))
        .header("idempotency-key", "accept-live-plan-1")
        .header("if-match", "2")
        .header("content-type", "application/json")
        .body(Body::from(accept_body.to_string()))
        .expect("accept request");
    accept.extensions_mut().insert(AuthenticatedLocalPeer);
    let accepted = accept_router.oneshot(accept).await.expect("accept responds");
    let accept_status = accepted.status();
    let accept_bytes = axum::body::to_bytes(accepted.into_body(), 64 * 1024)
        .await
        .expect("accept body");
    assert_eq!(
        accept_status,
        StatusCode::CREATED,
        "live staged proposal must accept; body={}",
        String::from_utf8_lossy(&accept_bytes)
    );
}

