/// Live-only: admitted Attempt executes one step through the supervisor
/// arm; the mediated file write must park PENDING_APPROVAL (no workspace
/// write yet). Requires Ready held Bubblewrap, pinned OpenCode 2.0.32
/// Linux binary, and `LITECOWORK_OPENCODE_MODEL`. Not E2E-04 QUALIFIED.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn live_linux_attempt_execution_parks_approval() {
    use crate::environment_isolation::RuntimeLocalIsolationStore;
    use crate::linux_environment_provider::{
        HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
    };
    use rusqlite::Connection;
    use storage_core::{
        AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord,
        LocalAgentEndpointBindingInput,
    };

    match held_scope_prerequisite_status() {
        HeldScopePrerequisiteStatus::Ready { .. } => {}
        HeldScopePrerequisiteStatus::Unavailable(reason) => {
            panic!("live attempt execution requires Ready held scope: {reason}");
        }
    }
    const AT: &str = "2026-12-14T00:00:00.000000000Z";
    const ROOT_ID: &str = "wroot-live-exec";
    const EMPTY_SHA256: &str =
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let directory = tempfile::tempdir().expect("live execution fixture");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict live execution fixture");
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
    let workspace_id = "workspace-live-exec".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Live execution".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-exec-ws".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-exec".to_owned(),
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
                agent_profile_id: "profile-live-exec".to_owned(),
                provider_key: "OPENCODE".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-live-exec".to_owned(),
                agent_profile_id: "profile-live-exec".to_owned(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: serde_json::json!({ "streaming": true }),
            }],
        )
        .expect("profile+endpoint");

    let capabilities = serde_json::json!([{
        "semantic_requirement": "workspace.file.replace",
        "operation_ids": ["workspace.file.replace"],
        "resource_scope": {
            "operation_ids": ["workspace.file.replace"],
            "resource_refs": [],
            "constraints": {
                "workspace_root_id": ROOT_ID,
                "target_relative_path": "haiku.txt",
                "base_revision_digest": EMPTY_SHA256,
                "max_bytes": 65536
            }
        }
    }]);
    let planned = serde_json::json!([{
        "logical_key": "write-haiku",
        "title": "Write haiku file",
        "objective": "Write a haiku about autumn leaves as the complete file content.",
        "depends_on_logical_keys": [],
        "required_capabilities": capabilities,
        "acceptance_criteria": [{
            "criterion_id": "haiku-written",
            "description": "haiku.txt contains a haiku",
            "mandatory": true,
            "required_evidence": "VERIFIED"
        }]
    }]);
    let planned_json = serde_json::to_string(&planned).expect("plan json");
    let capabilities_json = serde_json::to_string(&capabilities).expect("capabilities json");
    let acceptance_json = serde_json::to_string(&planned[0]["acceptance_criteria"]).expect("acceptance json");
    {
        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection.pragma_update(None, "foreign_keys", false).expect("relax fk");
        connection.execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;").expect("relax preview");
        connection.execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES('rwb-live-exec','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-live-exec','{workspace_id}','profile-live-exec','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version) VALUES ('task-live-exec','{workspace_id}',1,1,'READY','binding-live-exec','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-live-exec','{workspace_id}',1,'[]','Write a haiku file.','[]','[]','[]','[]','[{{\"criterion_id\":\"haiku-written\",\"description\":\"haiku.txt contains a haiku\",\"mandatory\":true,\"required_evidence\":\"VERIFIED\"}}]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id) VALUES('planner-live-exec','{workspace_id}','TASK_PLANNING','task-live-exec',1,NULL,'binding-live-exec','endpoint-live-exec','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1,NULL);
             INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-live-exec',1,1,'planner-live-exec',NULL,'{planned_json}','{AT}');
             INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-live-exec','task-live-exec',1,'write-haiku','Write haiku file','Write a haiku about autumn leaves as the complete file content.','[]','{capabilities_json}','{acceptance_json}','READY',NULL,'{AT}','{AT}',1);"
        )).expect("seed execution fixture");
    }
    store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: "endpoint-live-exec".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            endpoint_ref: exe.display().to_string(),
            observed_at: AT.to_owned(),
            expires_at: Some("2099-01-01T00:00:00.000000000Z".to_owned()),
        })
        .expect("endpoint binding");

    let workdir = directory.path().join("workdir");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::write(workdir.join("haiku.txt"), b"").expect("empty base target");
    let opened = crate::local_filesystem::open_selected_directory(&workdir).expect("open workdir");
    opened.revalidate().expect("revalidate workdir");
    let identity = opened.identity();
    let runtime_identity = storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
        .expect("test identity");
    let (identity_digest, file_identity) = identity.keyed_projection(&runtime_identity);
    let recorded_at = "2026-12-14T00:00:00.000000000Z".to_owned();
    let file_identity_binding = identity.binding_record(
        "loc-live-exec".to_owned(),
        "runtime-local".to_owned(),
        "incarnation-local".to_owned(),
        recorded_at.clone(),
    );
    domain_workspace::WorkspaceRootService::new(store.clone())
        .add_root(domain_workspace::AddWorkspaceRoot {
            workspace_id: workspace_id.clone(),
            expected_workspace_version: 1,
            principal_id: "principal-1".to_owned(),
            request_id: "req-live-exec-root".to_owned(),
            resource_id: "res-live-exec".to_owned(),
            identity_digest,
            file_identity,
            location_id: "loc-live-exec".to_owned(),
            locator_ref_id: "lr-live-exec".to_owned(),
            workspace_root_id: ROOT_ID.to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            private_locator: opened.private_locator().to_owned(),
            file_identity_binding,
            display_name: opened.display_name().to_owned(),
            watch_policy: "METADATA".to_owned(),
            replication_policy: "NONE".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-exec-root".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-exec-root".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace root");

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
        .uri("/v1/tasks/task-live-exec/attempts/prepare-isolation")
        .header("idempotency-key", "idem-live-exec-prepare")
        .body(Body::empty())
        .expect("request");
    prepare.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    prepare.extensions_mut().insert(AuthenticatedLocalPeer);
    let prepared = router.clone().oneshot(prepare).await.expect("prepare response");
    let prepared_status = prepared.status();
    let prepared_body = axum::body::to_bytes(prepared.into_body(), 64 * 1024).await.expect("prepare body");
    assert_eq!(prepared_status, StatusCode::OK, "held prepare must attest; body={}", String::from_utf8_lossy(&prepared_body));
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let attestation = isolation_store
        .find_current_for_task(&workspace_id, "task-live-exec", now_ms)
        .expect("find attestation")
        .expect("attestation persisted");

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-live-exec/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-live-exec-admit")
        .header("if-match", "1")
        .body(Body::from(r#"{"plan_revision":1,"step_id":"step-live-exec"}"#))
        .expect("admit request");
    admit.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admitted = router.oneshot(admit).await.expect("admit responds");
    let admit_status = admitted.status();
    let admit_bytes = axum::body::to_bytes(admitted.into_body(), 64 * 1024)
        .await
        .expect("admit body");
    assert_eq!(
        admit_status,
        StatusCode::CREATED,
        "live admit must create Attempt; body={}",
        String::from_utf8_lossy(&admit_bytes)
    );
    let admit_payload: serde_json::Value =
        serde_json::from_slice(&admit_bytes).expect("admit json");
    let attempt_id = admit_payload["attempt"]["attempt_id"]
        .as_str()
        .expect("attempt id")
        .to_owned();
    let session_id = admit_payload["attempt"]["agent_session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let attempt_version = admit_payload["attempt"]["version"]
        .as_u64()
        .expect("attempt version");

    let park = Arc::new(crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new());
    let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
    let outcome = supervisor
        .dispatch_attempt_execution_turn(
            "incarnation-local",
            "principal-1",
            &workspace_id,
            "task-live-exec",
            &attempt_id,
            &session_id,
            attempt_version,
            ROOT_ID,
            "haiku.txt",
            "req-live-exec-drive",
            Some(attestation),
            Some(park.clone()),
        )
        .await
        .expect("live attempt execution parks approval");
    assert!(!outcome.executed_now, "write must park pending approval first");
    assert!(!outcome.approval_id.is_empty());
    eprintln!(
        "LIVE_EXEC_PARKED approval={} effect={}",
        outcome.approval_id, outcome.effect_id
    );
    assert_eq!(std::fs::read(workdir.join("haiku.txt")).expect("base read"), b"", "mediated write must not touch the workspace before approval");

    // Approve and let the Runtime tick execute the mediated replace,
    // complete the Attempt, and settle verification to Task COMPLETED.
    let resolve_now = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| AT.to_owned());
    let approval_store = storage_sqlite::SqliteApprovalStore::new(store.clone());
    {
        use storage_core::ApprovalStore as _;
        approval_store
            .resolve_approval(storage_core::ResolveApprovalCommit {
                workspace_id: workspace_id.clone(),
                actor: storage_core::ApprovalActor {
                    principal_id: "principal-1".to_owned(),
                    principal_kind: "USER".to_owned(),
                    owner_principal_id: "principal-1".to_owned(),
                    assurance_level: "LOCAL_STRONG".to_owned(),
                },
                request_id: "req-live-exec-resolve".to_owned(),
                approval_id: outcome.approval_id.clone(),
                expected_version: 1,
                decision: storage_core::ApprovalDecision::Approve,
                confirmation_digest: None,
                event: storage_core::EventDraft {
                    event_id: "ev-live-exec-resolved".to_owned(),
                    workspace_id: workspace_id.clone(),
                    entity_type: "approval".to_owned(),
                    entity_id: outcome.approval_id.clone(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    entity_revision: 2,
                    hlc_timestamp: resolve_now.clone(),
                    correlation_id: "corr-live-exec".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "approval.resolved.v1".to_owned(),
                    payload: serde_json::json!({}),
                    recorded_at: resolve_now.clone(),
                },
            })
            .expect("resolve approval");
    }
    let tick_state = ApiState {
            runtime_stop_sender: None,
        store: store.clone(),
        principal_id: "principal-1".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        local_incarnation_id: "incarnation-local".to_owned(),
        lifecycle_blockers: Vec::new(),
        runtime_identity: Arc::new(
            storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                .expect("identity"),
        ),
        stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
        runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        stream_shutdown: tokio::sync::watch::channel(false).1,
        supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
        connection_service: crate::operator::connection_service_for_store(&store),
        isolation_store: None,
        preparation_journal: None,
        file_write_handoff_park: Some(park.clone()),
    };
    resume_parked_file_write_handoffs(&tick_state);
    let written = std::fs::read(workdir.join("haiku.txt")).expect("mediated write landed");
    assert!(!written.is_empty(), "live candidate content landed");
    let effect_store = storage_sqlite::SqliteEffectEvidenceStore::new(store.clone());
    let effect = storage_core::EffectEvidenceStore::get_effect(
        &effect_store,
        &workspace_id,
        &outcome.effect_id,
    )
    .expect("reload effect")
    .expect("effect present");
    assert_eq!(effect.state, domain_effects::EffectState::Verified);
    let task_after = storage_core::TaskStore::get_task(&store, &workspace_id, "task-live-exec")
        .expect("reload task")
        .expect("task present");
    assert_eq!(task_after.task.status, "COMPLETED");
    eprintln!("LIVE_EXEC_COMPLETED effect=Verified task=COMPLETED");
}
/// Live prepare→admit on Ready held Bubblewrap: Operator prepare attests, then
/// admit reuses the prepared ATTEMPT_PRIVATE Attempt/Environment with a catalog
/// lead endpoint. Not packaged E2E-04 QUALIFIED.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn attempt_prepare_then_admit_live_held_bubblewrap() {
    use crate::environment_isolation::RuntimeLocalIsolationStore;
    use crate::linux_environment_provider::{
        HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
    };
    use rusqlite::Connection;
    use storage_core::{AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord};

    match held_scope_prerequisite_status() {
        HeldScopePrerequisiteStatus::Ready { .. } => {}
        HeldScopePrerequisiteStatus::Unavailable(reason) => {
            panic!("live prepare→admit requires Ready held scope on this host: {reason}");
        }
    }

    const AT: &str = "2026-12-04T12:00:00.000000000Z";
    let directory = tempfile::tempdir().expect("live prepare→admit fixture");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict live prepare→admit fixture directory");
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
    let workspace_id = "workspace-live-admit".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Live prepare admit".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-admit".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-admit".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace");

    let planned = serde_json::json!([{
        "logical_key": "work",
        "title": "Work",
        "objective": "Do work",
        "depends_on_logical_keys": [],
        "required_capabilities": [],
        "acceptance_criteria": [],
    }]);
    let planned_json = serde_json::to_string(&planned).expect("plan json");
    {
        let connection = Connection::open(directory.path().join("state.sqlite3"))
            .expect("open live prepare→admit fixture db");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk");
        connection
            .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
            .expect("relax preview");
        connection
            .execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-live-admit','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-live-admit','{workspace_id}','profile-live-admit','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(
                    task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,
                    blocking_conditions_json,priority,created_by_json,created_at,updated_at,version
                 ) VALUES (
                    'task-live-admit','{workspace_id}',1,1,'READY','binding-live-admit',
                    '[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}',
                    '{AT}','{AT}',1
                 );
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-live-admit','{workspace_id}',1,'[]','Live admit','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('planner-live-admit','{workspace_id}','TASK_PLANNING','task-live-admit',1,NULL,'binding-live-admit','endpoint-live-admit','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                 VALUES('task-live-admit',1,1,'planner-live-admit',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                 VALUES('step-live-admit','task-live-admit',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);"
            ))
            .expect("seed live prepare→admit Task catalog");
    }

    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: "profile-live-admit".to_owned(),
                provider_key: "opencode".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-live-admit".to_owned(),
                agent_profile_id: "profile-live-admit".to_owned(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: serde_json::json!({ "streaming": true }),
            }],
        )
        .expect("profile+endpoint");

    let isolation_store = Arc::new(
        RuntimeLocalIsolationStore::open(
            directory.path(),
            "runtime-local",
            "incarnation-local",
        )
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
        isolation_store: Some(isolation_store),
        preparation_journal: Some(preparation_journal),
    });

    let mut prepare = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-live-admit/attempts/prepare-isolation")
        .header("idempotency-key", "idem-live-admit-prepare-1")
        .body(Body::empty())
        .expect("prepare request");
    prepare.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    prepare.extensions_mut().insert(AuthenticatedLocalPeer);
    let prepare = router.clone().oneshot(prepare).await.expect("prepare");
    let prepare_status = prepare.status();
    let prepare_body = axum::body::to_bytes(prepare.into_body(), 64 * 1024)
        .await
        .expect("prepare body");
    let prepare_payload: serde_json::Value =
        serde_json::from_slice(&prepare_body).expect("prepare json");
    assert_eq!(
        prepare_status,
        StatusCode::OK,
        "live prepare must attest before admit; body={prepare_payload}"
    );
    let prepared_attempt_id = prepare_payload["attempt_id"]
        .as_str()
        .expect("prepare attempt_id")
        .to_owned();
    let prepared_environment_id = prepare_payload["environment_id"]
        .as_str()
        .expect("prepare environment_id")
        .to_owned();
    assert_eq!(
        prepare_payload["filesystem_enforcement"].as_str(),
        Some("ENFORCED")
    );
    assert_eq!(
        prepare_payload["process_tree_enforcement"].as_str(),
        Some("ENFORCED")
    );
    let network = prepare_payload["network_enforcement"].as_str();
    let resources = prepare_payload["resource_limit_enforcement"].as_str();
    assert!(
        matches!(network, Some("ENFORCED") | Some("UNKNOWN")),
        "network_enforcement honest ENFORCED|UNKNOWN, got {network:?}"
    );
    assert!(
        matches!(resources, Some("ENFORCED") | Some("UNKNOWN")),
        "resource_limit_enforcement honest ENFORCED|UNKNOWN, got {resources:?}"
    );
    // Admit evaluates IsolationAttestation fail-closed: every dimension must be
    // ENFORCED. WSL often leaves network UNKNOWN — that is a host gate, not a
    // false QUALIFIED skip. Journal→admit recovery is still exercised when all
    // dimensions are ENFORCED.
    if network != Some("ENFORCED") || resources != Some("ENFORCED") {
        eprintln!(
            "LIVE_ADMIT_HOST_GATED prepare_ok filesystem=ENFORCED process=ENFORCED network={network:?} resources={resources:?} attempt={prepared_attempt_id} environment={prepared_environment_id}"
        );
        return;
    }

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-live-admit/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-live-admit-1")
        .header("if-match", "1")
        .body(Body::from(
            r#"{"plan_revision":1,"step_id":"step-live-admit"}"#,
        ))
        .expect("admit request");
    admit.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admit = router.oneshot(admit).await.expect("admit");
    let admit_status = admit.status();
    assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");
    let admit_body = axum::body::to_bytes(admit.into_body(), 64 * 1024)
        .await
        .expect("admit body");
    let admit_payload: serde_json::Value =
        serde_json::from_slice(&admit_body).expect("admit json");
    assert_eq!(
        admit_status,
        StatusCode::CREATED,
        "live admit after prepare must create Attempt; body={admit_payload}"
    );
    eprintln!(
        "LIVE_ADMIT_CREATED prepare_ok filesystem=ENFORCED process=ENFORCED network={network:?} resources={resources:?} attempt={prepared_attempt_id} environment={prepared_environment_id}"
    );
    assert_eq!(
        admit_payload["attempt"]["attempt_id"].as_str(),
        Some(prepared_attempt_id.as_str()),
        "admit must reuse prepared Attempt id"
    );
    assert_eq!(
        admit_payload["attempt"]["environment_id"].as_str(),
        Some(prepared_environment_id.as_str()),
        "admit must reuse prepared Environment id"
    );
    let session_id = admit_payload["attempt"]["agent_session_id"]
        .as_str()
        .expect("ACTIVE AgentSession id");
    assert_eq!(
        admit_payload["attempt"]["status"].as_str(),
        Some("RUNNING"),
        "live admit response Attempt must be RUNNING after post-admit activation"
    );
    let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    let (session_status, endpoint_id): (String, String) = connection
        .query_row(
            "SELECT status, endpoint_id FROM agent_sessions WHERE agent_session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("session row");
    assert_eq!(session_status, "ACTIVE");
    assert_eq!(endpoint_id, "endpoint-live-admit");
    let attempt_status: String = connection
        .query_row(
            "SELECT status FROM attempts WHERE attempt_id = ?1",
            [prepared_attempt_id.as_str()],
            |row| row.get(0),
        )
        .expect("attempt row");
    assert_eq!(attempt_status, "RUNNING");
}

#[tokio::test]
async fn prepare_isolation_503_does_not_invent_attestation_for_admit() {
    // Hosts without held Bubblewrap (or without journal/attestation stores in
    // fixtures) must 503 prepare without inventing IsolationAttestation that
    // would unlock admit.
    let (router, _directory, workspace_id) = test_router();
    let mut prepare = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-1/attempts/prepare-isolation")
        .header("idempotency-key", "idem-prepare-no-invent")
        .body(Body::empty())
        .expect("request");
    prepare.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    prepare.extensions_mut().insert(AuthenticatedLocalPeer);
    let prepare = router.clone().oneshot(prepare).await.expect("prepare");
    assert_eq!(prepare.status(), StatusCode::SERVICE_UNAVAILABLE);

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-1/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-admit-after-prepare-503")
        .header("if-match", "1")
        .body(Body::from(r#"{"plan_revision":1,"step_id":"step-1"}"#))
        .expect("request");
    admit.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admit = router.oneshot(admit).await.expect("admit");
    assert_eq!(admit.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn attempt_admit_fails_closed_without_isolation_attestation() {
    let (router, _directory, workspace_id) = test_router();
    let unauth = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-1/attempts")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"plan_revision":1,"step_id":"step-1"}"#))
        .expect("request");
    let unauth = router
        .clone()
        .oneshot(unauth)
        .await
        .expect("unauth response");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-1/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-admit-1")
        .header("if-match", "1")
        .body(Body::from(r#"{"plan_revision":1,"step_id":"step-1"}"#))
        .expect("request");
    admit.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admit = router.clone().oneshot(admit).await.expect("admit response");
    assert_eq!(admit.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");

    let mut listed = Request::builder()
        .uri("/v1/tasks/task-1/attempts")
        .body(Body::empty())
        .expect("request");
    listed.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    listed.extensions_mut().insert(AuthenticatedLocalPeer);
    let listed = router.oneshot(listed).await.expect("list response");
    assert_eq!(listed.status(), StatusCode::OK);
    let body = axum::body::to_bytes(listed.into_body(), 64 * 1024)
        .await
        .expect("body");
    assert_eq!(body.as_ref(), b"[]");
}

#[tokio::test]
async fn task_cancel_and_recover_reconcile_empty_effects() {
    let (router, directory, workspace_id) = test_router();
    // Seed a READY Task so cancel can CAS to CANCEL_REQUESTED under If-Match.
    {
        use rusqlite::Connection;
        let connection =
            Connection::open(directory.path().join("state.sqlite3")).expect("open fixture db");
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO tasks(
                    task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,
                    blocking_conditions_json,priority,created_by_json,created_at,updated_at,version
                 ) VALUES (
                    'task-1','workspace-attempt-route',1,'READY','binding-1',
                    '[]','NORMAL','{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                    '2026-11-29T00:00:00Z','2026-11-29T00:00:00Z',1
                 );
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,task_category,constraints_json,non_goals_json,input_refs_json,workspace_instruction_revision,required_outputs_json,acceptance_criteria_json,approvals_required_json,budget_json,delegation_budget_policy_json,lead_failover_policy_json,deadline,source_message_refs_json,placement_preference,preferred_lead_agent_binding_id,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-1','workspace-attempt-route',1,'[]','objective',NULL,'[]','[]','[]',NULL,'[]','[]','[]',NULL,NULL,'{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}',NULL,'[]','\"AUTO\"','binding-1','{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}','2026-11-29T00:00:00Z','{\"source\":\"WORKSPACE_DEFAULT\",\"strategy\":\"NATIVE_DEFAULT\",\"coworker_id\":null,\"coworker_revision\":null,\"workspace_settings_revision\":1,\"native_child_model_policy\":\"AGENT_DEFAULT\",\"resolved_at\":\"2026-11-29T00:00:00Z\",\"worker_profiles\":[]}');",
            )
            .expect("seed cancel Task");
    }
    let mut cancel = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-1/cancel")
        .header("idempotency-key", "idem-cancel-task-1")
        .header("if-match", "1")
        .body(Body::empty())
        .expect("request");
    cancel.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    cancel.extensions_mut().insert(AuthenticatedLocalPeer);
    let cancel = router.clone().oneshot(cancel).await.expect("cancel");
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);
    assert_eq!(cancel.headers()[header::CACHE_CONTROL], "no-store");
    let cancel_body = axum::body::to_bytes(cancel.into_body(), 64 * 1024)
        .await
        .expect("cancel body");
    let cancel_payload: serde_json::Value =
        serde_json::from_slice(&cancel_body).expect("cancel json");
    assert_eq!(cancel_payload["task_id"], "task-1");
    assert_eq!(cancel_payload["task_status"], "CANCELLED");
    assert_eq!(cancel_payload["attempt_settlement"], "SETTLED");
    assert_eq!(cancel_payload["recovered_effects"], serde_json::json!([]));

    let mut recover = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-1/steps/step-1/recover")
        .header("idempotency-key", "idem-recover-1")
        .header("if-match", "3")
        .body(Body::empty())
        .expect("request");
    recover.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    recover.extensions_mut().insert(AuthenticatedLocalPeer);
    let recover = router.oneshot(recover).await.expect("recover");
    assert_eq!(recover.status(), StatusCode::OK);
    assert_eq!(recover.headers()[header::CACHE_CONTROL], "no-store");
    let body = axum::body::to_bytes(recover.into_body(), 64 * 1024)
        .await
        .expect("body");
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("recover json");
    assert_eq!(payload["task_id"], "task-1");
    assert_eq!(payload["step_id"], "step-1");
    assert_eq!(payload["observation"], "UNAVAILABLE");
    assert_eq!(payload["recovered_effects"], serde_json::json!([]));
}

#[tokio::test]
async fn task_effects_list_is_empty_and_authenticated() {
    let (router, _directory, workspace_id) = test_router();
    let unauth = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/tasks/task-1/effects")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("unauth");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let mut listed = Request::builder()
        .uri("/v1/tasks/task-1/effects")
        .body(Body::empty())
        .expect("request");
    listed.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    listed.extensions_mut().insert(AuthenticatedLocalPeer);
    let listed = router.oneshot(listed).await.expect("list");
    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(listed.headers()[header::CACHE_CONTROL], "no-store");
    let body = axum::body::to_bytes(listed.into_body(), 64 * 1024)
        .await
        .expect("body");
    assert_eq!(body.as_ref(), b"[]");
}

#[tokio::test]
async fn attempt_admit_reuses_prepared_private_environment_with_catalog_endpoint() {
    use crate::environment_isolation::{
        HeldScopeObservation, IsolationIdentity, PreparedRootDigests,
        RuntimeLocalIsolationStore, persist_attestation_from_held_observation,
    };
    use rusqlite::Connection;
    use storage_core::{AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord};

    const AT: &str = "2026-11-29T12:00:00.000000000Z";
    let directory = tempfile::tempdir().expect("admit catalog fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("store");
    let workspace_id = "workspace-admit-catalog".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Admit catalog".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-admit-catalog".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-admit-catalog".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace");

    let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("relax fk");
    connection
        .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
        .expect("relax preview");
    let planned = serde_json::json!([{
        "logical_key": "work",
        "title": "Work",
        "objective": "Do work",
        "depends_on_logical_keys": [],
        "required_capabilities": [],
        "acceptance_criteria": [],
    }]);
    let planned_json = serde_json::to_string(&planned).expect("plan json");
    connection
        .execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
             VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
             VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
             VALUES('rwb-admit','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
             VALUES('binding-admit','{workspace_id}','profile-admit','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
             VALUES('task-admit','{workspace_id}',1,1,'READY','binding-admit','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
             VALUES('task-admit','{workspace_id}',1,'[]','Admit','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
             VALUES('planner-admit','{workspace_id}','TASK_PLANNING','task-admit',1,NULL,'binding-admit','endpoint-admit','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1);
             INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
             VALUES('task-admit',1,1,'planner-admit',NULL,'{planned_json}','{AT}');
             INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
             VALUES('step-admit','task-admit',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);
             INSERT INTO environments(
                environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                isolation_json,created_at,updated_at,version
             ) VALUES (
                'environment-admit-prep','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','{workspace_id}',
                'task-admit','attempt-admit-prep','ATTEMPT_PRIVATE','attempt-admit-prep-environment','incarnation-local',
                'READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',
                '{{\"cpu_millis\":1000,\"memory_bytes\":268435456,\"storage_bytes\":67108864,\"max_processes\":32,\"max_lifetime_seconds\":300}}',
                '{{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}}',
                '{{\"max_wall_time_ms\":300000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":0,\"max_concurrency\":1}}',
                'EXCLUDED',
                '{{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"NAMESPACE\",\"network\":\"NONE\",\"write_scope\":{{\"workspace_id\":\"{workspace_id}\",\"resource_ids\":[]}}}}',
                '{AT}','{AT}',1
             );"
        ))
        .expect("seed admit catalog fixture");
    drop(connection);

    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: "profile-admit".to_owned(),
                provider_key: "opencode".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-admit".to_owned(),
                agent_profile_id: "profile-admit".to_owned(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: serde_json::json!({"streaming": true}),
            }],
        )
        .expect("profile+endpoint");

    let digest = |nibble: char| format!("sha256:{}", nibble.to_string().repeat(64));
    let isolation_store = Arc::new(
        RuntimeLocalIsolationStore::open(
            directory.path(),
            "runtime-local",
            "incarnation-local",
        )
        .expect("isolation store"),
    );
    let identity = IsolationIdentity {
        environment_id: "environment-admit-prep".to_owned(),
        workspace_id: workspace_id.clone(),
        task_id: "task-admit".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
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
        isolation_store: Some(isolation_store),
        preparation_journal: Some(preparation_journal),
    });

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-admit/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-admit-catalog-1")
        .header("if-match", "1")
        .body(Body::from(r#"{"plan_revision":1,"step_id":"step-admit"}"#))
        .expect("request");
    admit.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admit = router.oneshot(admit).await.expect("admit");
    assert_eq!(admit.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(admit.into_body(), 64 * 1024)
        .await
        .expect("body");
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        payload["attempt"]["attempt_id"].as_str(),
        Some("attempt-admit-prep")
    );
    assert_eq!(
        payload["attempt"]["environment_id"].as_str(),
        Some("environment-admit-prep")
    );
    let session_id = payload["attempt"]["agent_session_id"]
        .as_str()
        .expect("ACTIVE AgentSession id");
    assert_eq!(
        payload["attempt"]["status"].as_str(),
        Some("RUNNING"),
        "admit response Attempt must be RUNNING after post-admit activation"
    );
    let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    let (session_status, endpoint_id): (String, String) = connection
        .query_row(
            "SELECT status, endpoint_id FROM agent_sessions WHERE agent_session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("session row");
    assert_eq!(session_status, "ACTIVE");
    assert_eq!(endpoint_id, "endpoint-admit");
    let attempt_status: String = connection
        .query_row(
            "SELECT status FROM attempts WHERE attempt_id = 'attempt-admit-prep'",
            [],
            |row| row.get(0),
        )
        .expect("attempt row");
    assert_eq!(attempt_status, "RUNNING");
    let host_state: String = connection
        .query_row(
            "SELECT state FROM agent_host_instances WHERE endpoint_id = 'endpoint-admit'",
            [],
            |row| row.get(0),
        )
        .expect("host row");
    assert_eq!(host_state, "BUSY");
}

#[tokio::test]
async fn attempt_admit_refuses_activation_when_runtime_host_cannot_be_ensured() {
    use crate::environment_isolation::{
        HeldScopeObservation, IsolationIdentity, PreparedRootDigests,
        RuntimeLocalIsolationStore, persist_attestation_from_held_observation,
    };
    use rusqlite::Connection;
    use storage_core::{AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord};

    const AT: &str = "2026-11-29T12:00:00.000000000Z";
    let directory = tempfile::tempdir().expect("admit refuse-host fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("store");
    let workspace_id = "workspace-admit-refuse-host".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Admit refuse host".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-admit-refuse-host".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-admit-refuse-host".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        })
        .expect("workspace");

    let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("relax fk");
    connection
        .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
        .expect("relax preview");
    let planned = serde_json::json!([{
        "logical_key": "work",
        "title": "Work",
        "objective": "Do work",
        "depends_on_logical_keys": [],
        "required_capabilities": [],
        "acceptance_criteria": [],
    }]);
    let planned_json = serde_json::to_string(&planned).expect("plan json");
    // Runtime is OFFLINE so post-admit AgentHost ensure fails closed while admit
    // itself can still commit STARTING/PREPARING before activation.
    connection
        .execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
             VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','OFFLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
             VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
             VALUES('rwb-admit-refuse','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
             VALUES('binding-admit-refuse','{workspace_id}','profile-admit-refuse','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
             VALUES('task-admit-refuse','{workspace_id}',1,1,'READY','binding-admit-refuse','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
             VALUES('task-admit-refuse','{workspace_id}',1,'[]','Admit refuse','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
             VALUES('planner-admit-refuse','{workspace_id}','TASK_PLANNING','task-admit-refuse',1,NULL,'binding-admit-refuse','endpoint-admit-refuse','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1);
             INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
             VALUES('task-admit-refuse',1,1,'planner-admit-refuse',NULL,'{planned_json}','{AT}');
             INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
             VALUES('step-admit-refuse','task-admit-refuse',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);
             INSERT INTO environments(
                environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                isolation_json,created_at,updated_at,version
             ) VALUES (
                'environment-admit-refuse','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','{workspace_id}',
                'task-admit-refuse','attempt-admit-refuse','ATTEMPT_PRIVATE','attempt-admit-refuse-environment','incarnation-local',
                'READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',
                '{{\"cpu_millis\":1000,\"memory_bytes\":268435456,\"storage_bytes\":67108864,\"max_processes\":32,\"max_lifetime_seconds\":300}}',
                '{{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}}',
                '{{\"max_wall_time_ms\":300000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":0,\"max_concurrency\":1}}',
                'EXCLUDED',
                '{{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"NAMESPACE\",\"network\":\"NONE\",\"write_scope\":{{\"workspace_id\":\"{workspace_id}\",\"resource_ids\":[]}}}}',
                '{AT}','{AT}',1
             );"
        ))
        .expect("seed admit refuse-host fixture");
    drop(connection);

    store
        .put_agent_profile(
            AgentProfileRecord {
                agent_profile_id: "profile-admit-refuse".to_owned(),
                provider_key: "opencode".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-admit-refuse".to_owned(),
                agent_profile_id: "profile-admit-refuse".to_owned(),
                protocol: "ACP".to_owned(),
                topology: "PROCESS_ADAPTER".to_owned(),
                protocol_version: Some("1".to_owned()),
                capabilities: serde_json::json!({"streaming": true}),
            }],
        )
        .expect("profile+endpoint");

    let digest = |nibble: char| format!("sha256:{}", nibble.to_string().repeat(64));
    let isolation_store = Arc::new(
        RuntimeLocalIsolationStore::open(
            directory.path(),
            "runtime-local",
            "incarnation-local",
        )
        .expect("isolation store"),
    );
    let identity = IsolationIdentity {
        environment_id: "environment-admit-refuse".to_owned(),
        workspace_id: workspace_id.clone(),
        task_id: "task-admit-refuse".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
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
        isolation_store: Some(isolation_store),
        preparation_journal: Some(preparation_journal),
    });

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-admit-refuse/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-admit-refuse-host-1")
        .header("if-match", "1")
        .body(Body::from(
            r#"{"plan_revision":1,"step_id":"step-admit-refuse"}"#,
        ))
        .expect("request");
    admit.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    admit.extensions_mut().insert(AuthenticatedLocalPeer);
    let admit = router.oneshot(admit).await.expect("admit");
    assert_eq!(admit.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");
    let body = axum::body::to_bytes(admit.into_body(), 64 * 1024)
        .await
        .expect("body");
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        payload["code"].as_str(),
        Some("DEPENDENCY_UNAVAILABLE"),
        "typed fail-closed activation refusal; body={payload}"
    );

    let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
    let session_status: Option<String> = connection
        .query_row(
            "SELECT status FROM agent_sessions
             WHERE scope_kind = 'ATTEMPT_EXECUTION' AND attempt_id = 'attempt-admit-refuse'",
            [],
            |row| row.get(0),
        )
        .ok();
    assert_eq!(
        session_status.as_deref(),
        Some("STARTING"),
        "activation failure must leave session STARTING"
    );
    let attempt_status: String = connection
        .query_row(
            "SELECT status FROM attempts WHERE attempt_id = 'attempt-admit-refuse'",
            [],
            |row| row.get(0),
        )
        .expect("attempt row after fail-closed activation");
    assert_eq!(attempt_status, "PREPARING");
}

