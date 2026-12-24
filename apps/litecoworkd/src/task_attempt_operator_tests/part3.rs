#[cfg(target_os = "linux")]
#[test]
fn begin_mediated_file_write_approval_refuses_without_park() {
    use crate::task_attempt_service::{
        AttemptFileWriteLivePinLoad, FileWriteDispatchCommitIds, FileWriteProposeEffectIds,
        FileWriteTrustPolicyBinding, build_file_write_dispatch_commit,
        build_file_write_propose_effect_commit, core_file_replace_capability_ref,
        file_write_attempt_scope_digest,
    };
    use domain_effects::{EffectRecord, EffectState, ExecutionMethod};
    use local_environment_staging::{
        BoundedBlob, ContentDigest, WorkspaceConfinedPath, WorkspaceRootHandle,
    };
    use rustix::fs::{Mode, OFlags, open};
    use sha2::{Digest, Sha256};
    use storage_core::{CORE_FILE_REPLACE_CAPABILITY_ID, EffectFenceBinding};

    let directory = tempfile::tempdir().expect("fixture");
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
    let state = ApiState {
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
        file_write_handoff_park: None,
    };

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"candidate".to_vec()).expect("blob");
    let digest =
        |label: &str| format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())));
    let load = AttemptFileWriteLivePinLoad {
        workspace_id: "workspace-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        agent_session_id: "session-1".to_owned(),
        capability_grant_id: "grant-1".to_owned(),
        invocation_id: "invocation-1".to_owned(),
        activation_id: "activation-1".to_owned(),
        workspace_owner_principal_id: "owner-1".to_owned(),
        agent_principal_id: "agent-1".to_owned(),
        workspace_policy_digest: digest("workspace policy"),
        capability_manifest_digest: digest("capability manifest"),
        activation_manifest_digest: digest("activation manifest"),
        input_digest: digest("input"),
        task_spec_revision_digest: digest("task spec revision"),
    };
    let effect_target = serde_json::json!({
        "kind": "FILE_REPLACEMENT",
        "workspace_root_id": "root-1",
        "target_relative_path": "answer.txt",
        "base_revision_digest": digest("base"),
        "content": {
            "workspace_id": "workspace-1",
            "resource_id": "resource-1",
            "revision_id": "revision-1"
        },
        "content_digest": digest("content"),
        "content_bytes": 9,
        "plan_action_digest": digest("plan"),
    });
    let effect = EffectRecord {
        effect_id: "effect-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        capability_ref: Some(core_file_replace_capability_ref()),
        operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        target: effect_target.clone(),
        idempotency_key: Some("file-write-1".to_owned()),
        state: EffectState::Proposed,
        request_digest: digest("request"),
        capability_invocation_id: "invocation-1".to_owned(),
        execution_method: ExecutionMethod::DeterministicLocal,
        dispatch_ordinal: 0,
        result_ref: None,
        observed_state: None,
        verification_ref: None,
        created_at: "2026-11-29T00:00:00Z".to_owned(),
        updated_at: "2026-11-29T00:00:00Z".to_owned(),
        version: 1,
    };
    let propose = build_file_write_propose_effect_commit(
        "workspace-1",
        effect,
        &FileWriteProposeEffectIds {
            request_id: "request-propose-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            fence: EffectFenceBinding {
                lease_id: "lease-1".to_owned(),
                epoch: 1,
                fencing_token_digest: digest("fence"),
            },
            event_id: "event-propose-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-local".to_owned(),
        },
    )
    .expect("propose");
    let admit = build_file_write_dispatch_commit(
        "workspace-1",
        "task-1",
        "attempt-1",
        &effect_target,
        &FileWriteTrustPolicyBinding {
            decision: "REQUIRE_APPROVAL".to_owned(),
            reason_code: "APPROVAL_REQUIRED".to_owned(),
            policy_id: "core-v1".to_owned(),
            policy_revision: 1,
            policy_content_digest: digest("policy"),
            request_digest: digest("request"),
        },
        &FileWriteDispatchCommitIds {
            request_id: "request-dispatch-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            invocation_id: "invocation-1".to_owned(),
            expected_invocation_version: 1,
            effect_id: "effect-1".to_owned(),
            expected_effect_version: 1,
            approval_id: "approval-1".to_owned(),
            approval_use_id: "approval-use-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            invocation_event_id: "ev-inv".to_owned(),
            effect_event_id: "ev-effect".to_owned(),
            approval_use_event_id: "ev-use".to_owned(),
        },
    )
    .expect("admit");
    let scope_digest =
        file_write_attempt_scope_digest("workspace-1", "task-1", "attempt-1").expect("scope");

    let result = begin_mediated_file_write_approval(
        &state,
        &load,
        &effect_target,
        "effect-1",
        crate::trust::ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: Some("corr-1".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        },
        &scope_digest,
        propose,
        admit,
        &confined,
        &base,
        &content,
    );
    assert!(
        matches!(
            result,
            Err(crate::task_attempt_service::TaskAttemptError::Storage(ref message))
                if message.contains("park is unavailable")
        ),
        "missing park must refuse before Approval/FS; got {result:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn activate_create_then_begin_mediated_from_candidate_refuses_without_park() {
    use crate::task_attempt_service::{
        AttemptFileWriteLivePinLoad, FileWriteDispatchCommitIds, FileWriteProposeEffectIds,
        FileWriteTrustPolicyBinding,
    };
    use crate::task_file_proposal::{CandidateCapture, FileProposalRequest};
    use local_environment_staging::{
        ContentDigest, WorkspaceConfinedPath, WorkspaceRootHandle,
    };
    use rustix::fs::{Mode, OFlags, open};
    use sha2::{Digest, Sha256};
    use storage_core::{
        ActivateAttemptExecutionSession, CreateAttemptCapabilityInvocationCommit,
        EnsureCoreBuiltinAttemptActivationCommit, EventDraft,
    };

    let directory = tempfile::tempdir().expect("fixture");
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
    let state = ApiState {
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
        file_write_handoff_park: None,
    };

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let digest =
        |label: &str| format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())));
    let request = FileProposalRequest {
        admitted_attempt_id: "attempt-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_root_id: "root-1".to_owned(),
        target_relative_path: "answer.txt".to_owned(),
        base_revision_digest: digest("base"),
        plan_action_digest: digest("plan"),
        content_resource_id: "resource-1".to_owned(),
        content_revision_id: "revision-1".to_owned(),
        capture: CandidateCapture {
            attempt_id: "attempt-1".to_owned(),
            bytes: b"candidate".to_vec(),
        },
    };
    let load = AttemptFileWriteLivePinLoad {
        workspace_id: "workspace-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        agent_session_id: "session-1".to_owned(),
        capability_grant_id: "grant-1".to_owned(),
        invocation_id: String::new(),
        activation_id: String::new(),
        workspace_owner_principal_id: "owner-1".to_owned(),
        agent_principal_id: "agent-1".to_owned(),
        workspace_policy_digest: digest("workspace policy"),
        capability_manifest_digest: digest("capability manifest"),
        activation_manifest_digest: digest("activation manifest"),
        input_digest: digest("input"),
        task_spec_revision_digest: digest("task spec revision"),
    };
    let activation = ActivateAttemptExecutionSession {
        workspace_id: "workspace-1".to_owned(),
        agent_session_id: "session-1".to_owned(),
        expected_session_version: 1,
        expected_attempt_version: 1,
        occurred_at: "2026-11-29T00:00:00Z".to_owned(),
        host_instance_id: "host-1".to_owned(),
        native_session_ref: Some("native-1".to_owned()),
        session_event: EventDraft {
            event_id: "ev-session".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            entity_type: "AgentSession".to_owned(),
            entity_id: "session-1".to_owned(),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "agent.session.started.v1".to_owned(),
            payload: serde_json::json!({}),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        },
        attempt_status_event: EventDraft {
            event_id: "ev-attempt".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            entity_type: "Attempt".to_owned(),
            entity_id: "attempt-1".to_owned(),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "attempt.status.changed.v1".to_owned(),
            payload: serde_json::json!({}),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        },
    };
    let ensure = EnsureCoreBuiltinAttemptActivationCommit {
        workspace_id: "workspace-1".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
        request_id: "req-ensure".to_owned(),
        activation_id: "activation-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
    };
    let create = CreateAttemptCapabilityInvocationCommit {
        workspace_id: "workspace-1".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
        request_id: "req-create".to_owned(),
        invocation_id: "invocation-1".to_owned(),
        capability_grant_id: "grant-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
        operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        request_digest: digest("request"),
        execution_method: "DETERMINISTIC_LOCAL".to_owned(),
        event: storage_core::CapabilityInvocationEventContext {
            event_id: "ev-inv".to_owned(),
            origin_runtime_id: "runtime-local".to_owned(),
            origin_runtime_incarnation_id: "incarnation-local".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: None,
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        },
    };

    let result = activate_create_then_begin_mediated_file_write_from_candidate(
        &state,
        activation,
        ensure,
        create,
        load,
        &request,
        "task-1",
        &FileWriteTrustPolicyBinding {
            decision: "REQUIRE_APPROVAL".to_owned(),
            reason_code: "APPROVAL_REQUIRED".to_owned(),
            policy_id: "core-v1".to_owned(),
            policy_revision: 1,
            policy_content_digest: digest("policy"),
            request_digest: digest("request"),
        },
        &FileWriteProposeEffectIds {
            request_id: "request-propose-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            fence: storage_core::EffectFenceBinding {
                lease_id: "lease-1".to_owned(),
                epoch: 1,
                fencing_token_digest: digest("fence"),
            },
            event_id: "event-propose-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-local".to_owned(),
        },
        &FileWriteDispatchCommitIds {
            request_id: "request-dispatch-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            invocation_id: "invocation-1".to_owned(),
            expected_invocation_version: 1,
            effect_id: "effect-1".to_owned(),
            expected_effect_version: 1,
            approval_id: "approval-1".to_owned(),
            approval_use_id: "approval-use-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            invocation_event_id: "ev-inv-dispatch".to_owned(),
            effect_event_id: "ev-effect".to_owned(),
            approval_use_event_id: "ev-use".to_owned(),
        },
        crate::trust::ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: Some("corr-1".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        },
        &confined,
        &base,
    );
    assert!(
        matches!(
            result,
            Err(crate::task_attempt_service::TaskAttemptError::Storage(ref message))
                if message.contains("park is unavailable")
        ),
        "missing park must refuse before activate/Approval/FS; got {result:?}"
    );
}

/// Resume-tick leg without inference: producer parks a mediated file
/// write, owner approval resolves it, and the Runtime tick executes the
/// confined replace. Linux-root reopen path; not E2E-04 QUALIFIED.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn live_linux_attempt_resume_tick_executes_approved_write() {
    use crate::environment_isolation::RuntimeLocalIsolationStore;
    use crate::linux_environment_provider::{
        HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
    };
    use rusqlite::Connection;
    use sha2::{Digest, Sha256};
    use storage_core::{
        AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord, ApprovalActor, ApprovalStore as _,
        ApprovalDecision, EffectEvidenceStore as _, LocalAgentEndpointBindingInput,
        ResolveApprovalCommit, VerificationRunStore as _,
    };
    use storage_sqlite::{
        SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
        SqliteStepAttemptStore,
    };

    match held_scope_prerequisite_status() {
        HeldScopePrerequisiteStatus::Ready { .. } => {}
        HeldScopePrerequisiteStatus::Unavailable(reason) => {
            panic!("live resume requires Ready held scope: {reason}");
        }
    }
    const AT: &str = "2026-12-14T00:00:00.000000000Z";
    const ROOT_ID: &str = "wroot-live-resume";
    const EMPTY_SHA256: &str =
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let directory = tempfile::tempdir().expect("live resume fixture");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict live resume fixture");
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
    let workspace_id = "workspace-live-resume".to_owned();
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: workspace_id.clone(),
            name: "Live resume".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-resume-ws".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-resume".to_owned(),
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
                agent_profile_id: "profile-live-resume".to_owned(),
                provider_key: "OPENCODE".to_owned(),
                display_name: "OpenCode".to_owned(),
                discovered_at: AT.to_owned(),
            },
            vec![AgentEndpointRecord {
                endpoint_id: "endpoint-live-resume".to_owned(),
                agent_profile_id: "profile-live-resume".to_owned(),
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
    let acceptance_json =
        serde_json::to_string(&planned[0]["acceptance_criteria"]).expect("acceptance json");
    {
        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection.pragma_update(None, "foreign_keys", false).expect("relax fk");
        connection
            .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
            .expect("relax preview");
        connection.execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES('rwb-live-resume','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-live-resume','{workspace_id}','profile-live-resume','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version) VALUES ('task-live-resume','{workspace_id}',1,1,'READY','binding-live-resume','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-live-resume','{workspace_id}',1,'[]','Write a haiku file.','[]','[]','[]','[]','[{{\"criterion_id\":\"haiku-written\",\"description\":\"haiku.txt contains a haiku\",\"mandatory\":true,\"required_evidence\":\"VERIFIED\"}}]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id) VALUES('planner-live-resume','{workspace_id}','TASK_PLANNING','task-live-resume',1,NULL,'binding-live-resume','endpoint-live-resume','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1,NULL);
             INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-live-resume',1,1,'planner-live-resume',NULL,'{planned_json}','{AT}');
             INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-live-resume','task-live-resume',1,'write-haiku','Write haiku file','Write a haiku about autumn leaves as the complete file content.','[]','{capabilities_json}','{acceptance_json}','READY',NULL,'{AT}','{AT}',1);"
        )).expect("seed resume fixture");
    }
    store
        .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
            endpoint_id: "endpoint-live-resume".to_owned(),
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
        "loc-live-resume".to_owned(),
        "runtime-local".to_owned(),
        "incarnation-local".to_owned(),
        recorded_at.clone(),
    );
    domain_workspace::WorkspaceRootService::new(store.clone())
        .add_root(domain_workspace::AddWorkspaceRoot {
            workspace_id: workspace_id.clone(),
            expected_workspace_version: 1,
            principal_id: "principal-1".to_owned(),
            request_id: "req-live-resume-root".to_owned(),
            resource_id: "res-live-resume".to_owned(),
            identity_digest,
            file_identity,
            location_id: "loc-live-resume".to_owned(),
            locator_ref_id: "lr-live-resume".to_owned(),
            workspace_root_id: ROOT_ID.to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            private_locator: opened.private_locator().to_owned(),
            file_identity_binding,
            display_name: opened.display_name().to_owned(),
            watch_policy: "METADATA".to_owned(),
            replication_policy: "NONE".to_owned(),
            event: domain_workspace::EventContext {
                event_id: "event-live-resume-root".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-live-resume-root".to_owned(),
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
        .uri("/v1/tasks/task-live-resume/attempts/prepare-isolation")
        .header("idempotency-key", "idem-live-resume-prepare")
        .body(Body::empty())
        .expect("request");
    prepare.headers_mut().insert(
        "x-workspace-id",
        HeaderValue::from_str(&workspace_id).expect("workspace header"),
    );
    prepare.extensions_mut().insert(AuthenticatedLocalPeer);
    let prepared = router.clone().oneshot(prepare).await.expect("prepare response");
    assert_eq!(prepared.status(), StatusCode::OK, "held prepare must attest");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let attestation = isolation_store
        .find_current_for_task(&workspace_id, "task-live-resume", now_ms)
        .expect("find attestation")
        .expect("attestation persisted");

    let mut admit = Request::builder()
        .method("POST")
        .uri("/v1/tasks/task-live-resume/attempts")
        .header("content-type", "application/json")
        .header("idempotency-key", "idem-live-resume-admit")
        .header("if-match", "1")
        .body(Body::from(r#"{"plan_revision":1,"step_id":"step-live-resume"}"#))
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
    let admit_payload: serde_json::Value = serde_json::from_slice(&admit_bytes).expect("admit json");
    let attempt_id = admit_payload["attempt"]["attempt_id"].as_str().expect("attempt id").to_owned();
    let session_id = admit_payload["attempt"]["agent_session_id"].as_str().expect("session id").to_owned();
    let attempt_version = admit_payload["attempt"]["version"].as_u64().expect("attempt version");
    let _ = attestation;

    // Producer half (no inference): candidate + grant + ensure/create + park.
    let now = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| AT.to_owned());
    let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let candidate_bytes = b"autumn leaves drift down\ncrisp air whispers through bare branches\ngolden earth sleeps\n".to_vec();
    let base_revision_digest = EMPTY_SHA256.to_owned();
    let plan_action_digest = {
        let canonical = serde_json_canonicalizer::to_vec(&serde_json::json!({
            "workspace_id": workspace_id,
            "task_id": "task-live-resume",
            "plan_revision": 1,
            "step_id": "step-live-resume",
            "operation": "workspace.file.replace",
            "workspace_root_id": ROOT_ID,
            "target_relative_path": "haiku.txt",
            "base_revision_digest": base_revision_digest,
            "max_bytes": candidate_bytes.len() as u64,
        }))
        .expect("canonical plan action");
        digest_hex(&canonical)
    };
    let capture = crate::task_file_proposal::CandidateCapture {
        attempt_id: attempt_id.clone(),
        bytes: candidate_bytes.clone(),
    };
    let committed_resource = crate::task_file_proposal::commit_attempt_candidate_resource(
        &store,
        &workspace_id,
        "principal-1",
        "runtime-local",
        &attempt_id,
        "res-live-resume-candidate",
        "rev-live-resume-candidate",
        "req-live-resume-candidate",
        "haiku.txt",
        &capture,
        &now,
    )
    .expect("candidate resource");
    let request = crate::task_file_proposal::FileProposalRequest {
        admitted_attempt_id: attempt_id.clone(),
        workspace_id: workspace_id.clone(),
        workspace_root_id: ROOT_ID.to_owned(),
        target_relative_path: "haiku.txt".to_owned(),
        base_revision_digest: base_revision_digest.clone(),
        plan_action_digest,
        content_resource_id: committed_resource.resource_id.clone(),
        content_revision_id: committed_resource.revision_id.clone(),
        capture: capture.clone(),
    };
    let lease = {
        let attempts_pre = SqliteStepAttemptStore::new(store.clone());
        let attempt_pre = attempts_pre
            .get_step_attempt(&workspace_id, "task-live-resume", &attempt_id)
            .expect("load attempt")
            .expect("attempt present");
        attempts_pre
            .get_execution_lease(&workspace_id, "task-live-resume", attempt_pre.execution_lease_id.as_deref().expect("lease id"))
            .expect("load lease")
            .expect("lease present")
    };
    let grants = SqliteApprovalStore::new(store.clone());
    let grant = crate::task_attempt_service::issue_file_write_grant(
        &grants,
        &request,
        "step-live-resume",
        &crate::task_attempt_service::FileWriteGrantIssueIds {
            request_id: "req-live-resume-grant".to_owned(),
            capability_grant_id: "grant-live-resume".to_owned(),
            event_id: "ev-live-resume-grant".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            expires_at: lease.expires_at.clone(),
            recorded_at: now.clone(),
        },
    )
    .expect("grant issue");
    let capability_grant_id = grant.grant.capability_grant_id.clone();

    let dispatch_store = SqliteCapabilityDispatchStore::new(store.clone());
    let request_digest = digest_hex(
        serde_json_canonicalizer::to_vec(&serde_json::json!({
            "operation": "workspace.file.replace",
            "invocation_id": "invocation-live-resume",
            "activation_id": "activation-live-resume",
            "attempt_id": attempt_id,
            "task_id": "task-live-resume",
        }))
        .expect("canonical request digest")
        .as_slice(),
    );
    let cap_activation = crate::task_attempt_service::ensure_core_file_replace_activation(
        &dispatch_store,
        storage_core::EnsureCoreBuiltinAttemptActivationCommit {
            workspace_id: workspace_id.clone(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            request_id: "req-live-resume-ensure".to_owned(),
            activation_id: "activation-live-resume".to_owned(),
            task_id: "task-live-resume".to_owned(),
            attempt_id: attempt_id.clone(),
            capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
            recorded_at: now.clone(),
        },
    )
    .expect("ensure activation");
    let invocation = crate::task_attempt_service::create_attempt_file_write_invocation(
        &dispatch_store,
        storage_core::CreateAttemptCapabilityInvocationCommit {
            workspace_id: workspace_id.clone(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            request_id: "req-live-resume-create".to_owned(),
            invocation_id: "invocation-live-resume".to_owned(),
            capability_grant_id: capability_grant_id.clone(),
            task_id: "task-live-resume".to_owned(),
            attempt_id: attempt_id.clone(),
            capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
            operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
            request_digest: request_digest.clone(),
            execution_method: "DETERMINISTIC_LOCAL".to_owned(),
            event: storage_core::CapabilityInvocationEventContext {
                event_id: "ev-live-resume-inv".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                origin_runtime_incarnation_id: "incarnation-local".to_owned(),
                hlc_timestamp: now.clone(),
                correlation_id: "corr-live-resume".to_owned(),
                causation_id: None,
                recorded_at: now.clone(),
            },
        },
    )
    .expect("create invocation");

    let attempts_store = SqliteStepAttemptStore::new(store.clone());
    let attempt_now = attempts_store
        .get_step_attempt(&workspace_id, "task-live-resume", &attempt_id)
        .expect("reload attempt")
        .expect("attempt present");
    let _ = attempt_now;
    let load_pre = crate::task_attempt_service::AttemptFileWriteLivePinLoad {
        workspace_id: workspace_id.clone(),
        task_id: "task-live-resume".to_owned(),
        attempt_id: attempt_id.clone(),
        agent_session_id: session_id.clone(),
        capability_grant_id: capability_grant_id.clone(),
        invocation_id: String::new(),
        activation_id: String::new(),
        workspace_owner_principal_id: "principal-1".to_owned(),
        agent_principal_id: "agent:binding-live-resume".to_owned(),
        workspace_policy_digest: digest_hex(format!("workspace-policy:{workspace_id}").as_bytes()),
        capability_manifest_digest: storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST.to_owned(),
        activation_manifest_digest: digest_hex(
            serde_json_canonicalizer::to_vec(&crate::task_attempt_service::core_file_replace_capability_ref())
                .unwrap_or_default()
                .as_slice(),
        ),
        input_digest: request_digest.clone(),
        task_spec_revision_digest: digest_hex(
            format!("task-spec:task-live-resume:1").as_bytes(),
        ),
    };
    let load = crate::task_attempt_service::attempt_file_write_live_pin_load_with_invocation(
        load_pre,
        &cap_activation,
        &invocation,
    )
    .expect("complete pin load");

    let policy_version = crate::trust::PolicyEngine::core_v1().version().expect("policy version");
    let trust_policy = crate::task_attempt_service::FileWriteTrustPolicyBinding {
        decision: "REQUIRE_APPROVAL".to_owned(),
        reason_code: "APPROVAL_REQUIRED".to_owned(),
        policy_id: policy_version.policy_id.clone(),
        policy_revision: policy_version.revision,
        policy_content_digest: policy_version.content_digest.clone(),
        request_digest: request_digest.clone(),
    };
    let propose_ids = crate::task_attempt_service::FileWriteProposeEffectIds {
        request_id: "req-live-resume-propose".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
        fence: storage_core::EffectFenceBinding {
            lease_id: lease.lease_id.clone(),
            epoch: lease.epoch,
            fencing_token_digest: lease.fencing_token_digest.clone(),
        },
        event_id: "ev-live-resume-propose".to_owned(),
        correlation_id: "corr-live-resume".to_owned(),
        recorded_at: now.clone(),
        hlc_timestamp: format!("{now}#0@runtime-local"),
    };
    let dispatch_ids = crate::task_attempt_service::FileWriteDispatchCommitIds {
        request_id: "req-live-resume-dispatch".to_owned(),
        runtime_id: "runtime-local".to_owned(),
        runtime_incarnation_id: "incarnation-local".to_owned(),
        invocation_id: "invocation-live-resume".to_owned(),
        expected_invocation_version: 1,
        effect_id: "effect-live-resume".to_owned(),
        expected_effect_version: 1,
        approval_id: "approval-live-resume".to_owned(),
        approval_use_id: "use-live-resume".to_owned(),
        capability_grant_id: capability_grant_id.clone(),
        activation_id: "activation-live-resume".to_owned(),
        correlation_id: "corr-live-resume".to_owned(),
        recorded_at: now.clone(),
        invocation_event_id: "ev-live-resume-invd".to_owned(),
        effect_event_id: "ev-live-resume-eff".to_owned(),
        approval_use_event_id: "ev-live-resume-use".to_owned(),
    };
    let digests = crate::task_attempt_service::build_mediated_file_write_candidate_digests(
        &request,
        "task-live-resume",
        &trust_policy,
        &propose_ids,
        &dispatch_ids,
    )
    .expect("mediated digests");
    let envelope = crate::trust::ApprovalRequestEnvelope {
        approval_id: "approval-live-resume".to_owned(),
        request_id: "req-live-resume-approval".to_owned(),
        event_id: "ev-live-resume-appr".to_owned(),
        hlc_timestamp: now.clone(),
        correlation_id: "corr-live-resume".to_owned(),
        causation_id: None,
        requested_at: now.clone(),
    };
    let confined = {
        use rustix::fs::{Mode, OFlags, open};
        let handle = open(
            &workdir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root =
            local_environment_staging::WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
                .expect("verified root");
        local_environment_staging::WorkspaceConfinedPath::new(root, "haiku.txt", "effect-live-resume")
            .expect("confined")
    };
    let base = local_environment_staging::ContentDigest::from_sha256_bytes(
        Sha256::digest(b"").into(),
    );
    let park =
        Arc::new(crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new());
    let approval_store = SqliteApprovalStore::new(store.clone());
    let effect_store = SqliteEffectEvidenceStore::new(store.clone());
    let policy_engine = crate::trust::PolicyEngine::core_v1();
    let (pending, progress) =
        crate::task_attempt_service::request_poll_and_park_approved_file_write_from_live_stores(
            park.as_ref(),
            &store,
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
            "principal-1",
            &digests.scope_digest,
            time::OffsetDateTime::now_utc(),
            digests.propose,
            digests.admit,
            &confined,
            &base,
            &digests.content,
        )
        .expect("request+poll+park");
    assert_eq!(pending.status, "PENDING");
    assert!(progress.is_none());
    assert_eq!(std::fs::read(workdir.join("haiku.txt")).expect("base read"), b"", "no write before approval");
    eprintln!("LIVE_RESUME_PARKED approval={}", pending.approval_id);

    // Owner approval through the Trust store, then the Runtime tick.
    let resolved = approval_store
        .resolve_approval(ResolveApprovalCommit {
            workspace_id: workspace_id.clone(),
            actor: ApprovalActor {
                principal_id: "principal-1".to_owned(),
                principal_kind: "USER".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                assurance_level: "LOCAL_STRONG".to_owned(),
            },
            request_id: "req-live-resume-resolve".to_owned(),
            approval_id: pending.approval_id.clone(),
            expected_version: pending.version,
            decision: ApprovalDecision::Approve,
            confirmation_digest: None,
            event: storage_core::EventDraft {
                event_id: "ev-live-resume-resolved".to_owned(),
                workspace_id: workspace_id.clone(),
                entity_type: "approval".to_owned(),
                entity_id: pending.approval_id.clone(),
                origin_runtime_id: "runtime-local".to_owned(),
                entity_revision: pending.version.saturating_add(1),
                hlc_timestamp: now.clone(),
                correlation_id: "corr-live-resume".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "approval.resolved.v1".to_owned(),
                payload: serde_json::json!({}),
                recorded_at: now.clone(),
            },
        })
        .expect("resolve approval");
    assert_eq!(resolved.approval.status, "APPROVED");

    let state = ApiState {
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
    resume_parked_file_write_handoffs(&state);

    let written = std::fs::read(workdir.join("haiku.txt")).expect("mediated write landed");
    assert_eq!(written, candidate_bytes);
    assert!(
        park.pending_approval_ids().expect("pending ids").is_empty(),
        "park row consumed after execution"
    );
    let effect = effect_store
        .get_effect(&workspace_id, "effect-live-resume")
        .expect("load effect")
        .expect("effect present");
    eprintln!("LIVE_RESUME_EXECUTED effect_state={:?}", effect.state);
    assert_eq!(effect.state, domain_effects::EffectState::Verified);

    // The tick completed the Attempt, entered VERIFYING, and settled
    // the criterion run: effect Verified, run Passed, task VERIFYING.
    let verified_effect = effect_store
        .get_effect(&workspace_id, "effect-live-resume")
        .expect("reload effect")
        .expect("effect present");
    assert_eq!(verified_effect.state, domain_effects::EffectState::Verified);
    let task_after = store
        .get_task(&workspace_id, "task-live-resume")
        .expect("reload task")
        .expect("task present");
    assert_eq!(task_after.task.status, "COMPLETED");
    let runs = store
        .list_verification_runs("principal-1", &workspace_id, "task-live-resume", None, None, 50)
        .expect("list verification runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, domain_effects::VerificationRunStatus::Passed);
    eprintln!("LIVE_RESUME_VERIFIED effect_state=Verified run={}", runs[0].verification_run_id);
}
