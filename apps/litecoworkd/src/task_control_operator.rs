//! Feature 015 T04: pause/resume Operator routes on TaskControlService.

#![allow(clippy::result_large_err)]

use super::*;
use serde::Deserialize;

#[derive(Clone)]
pub(super) struct TaskControlApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    service: std::sync::Arc<crate::task_control_service::TaskControlService>,
}

impl axum::extract::FromRef<ApiState> for TaskControlApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            service: std::sync::Arc::new(
                crate::task_control_service::TaskControlService::with_stop_registry(
                    state.store.clone(),
                    state.supervisor.attempt_stop_registry(),
                ),
            ),
        }
    }
}

pub(super) fn routes() -> Router<ApiState> {
    routes_with_state::<ApiState>()
        .route_layer(middleware::from_fn(super::authenticate))
        .route_layer(middleware::from_fn(no_store_middleware))
}

fn routes_with_state<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    TaskControlApiState: FromRef<S>,
{
    Router::new()
        .route("/v1/tasks/{task_id}/pause", post(pause_task))
        .route("/v1/tasks/{task_id}/resume", post(resume_task))
        .route("/v1/tasks/{task_id}/steering", post(post_steering))
        .layer(DefaultBodyLimit::max(65536))
}

async fn no_store_middleware(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseTaskBody {
    reason: Option<String>,
}

fn control_error(error: StoreError) -> Response {
    match &error {
        StoreError::Invalid(message) if message == "IDEMPOTENCY_CONFLICT" => {
            operator_error(StatusCode::CONFLICT, "IDEMPOTENCY_CONFLICT", "Idempotency-Key was already used with a different payload")
        }
        StoreError::Invalid(message) if message == "TASK_CANCEL_UNSAFE" => {
            operator_error(StatusCode::CONFLICT, "TASK_CANCEL_UNSAFE", "Task cancellation has not settled yet")
        }
        StoreError::Invalid(message) if message == "TASK_STEER_UNSAFE" => {
            operator_error(StatusCode::CONFLICT, "TASK_STEER_UNSAFE", "Task does not accept steering in its current state")
        }
        StoreError::Invalid(message) if message == "TASK_NOT_FOUND" => {
            operator_error(StatusCode::NOT_FOUND, "TASK_NOT_FOUND", "Task or base spec revision is unavailable")
        }
        StoreError::Invalid(message) if message == "INVALID_ARGUMENT" => {
            operator_error(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "Steering request is invalid")
        }
        StoreError::Invalid(message) if message == "TASK_ALREADY_PAUSED" => {
            operator_error(StatusCode::CONFLICT, "TASK_ALREADY_PAUSED", "Task is already paused")
        }
        StoreError::Invalid(message) if message == "TASK_TERMINAL" => {
            operator_error(StatusCode::CONFLICT, "TASK_TERMINAL", "Task is terminal")
        }
        StoreError::Invalid(message) if message == "TASK_NOT_PAUSED" => {
            operator_error(StatusCode::CONFLICT, "TASK_NOT_PAUSED", "Task is not paused")
        }
        StoreError::Invalid(message) if message == "TASK_PAUSE_UNSAFE" => {
            operator_error(StatusCode::CONFLICT, "TASK_PAUSE_UNSAFE", "Task pause is unsafe at the current boundary")
        }
        StoreError::Invalid(message) if message == "WORKSPACE_ARCHIVED" => {
            operator_error(StatusCode::CONFLICT, "WORKSPACE_ARCHIVED", "Workspace is not active and cannot resume Tasks")
        }
        StoreError::Invalid(message) if message == "COWORKER_PAUSED" => {
            operator_error(StatusCode::CONFLICT, "COWORKER_PAUSED", "Origin Coworker is paused and cannot resume this Task")
        }
        StoreError::Invalid(message) if message == "COWORKER_ARCHIVED" => {
            operator_error(StatusCode::CONFLICT, "COWORKER_ARCHIVED", "Origin Coworker is archived and cannot resume this Task")
        }
        StoreError::Invalid(message) if message == "RESUME_CONTEXT_DRIFT" => {
            operator_error(StatusCode::CONFLICT, "RESUME_CONTEXT_DRIFT", "Task context changed while paused and must be reconciled before resuming")
        }
        StoreError::Invalid(message) if message == "RESUME_POSTURE_UNAVAILABLE" => {
            operator_error(StatusCode::CONFLICT, "RESUME_POSTURE_UNAVAILABLE", "Task lead agent binding or effective posture is unavailable")
        }
        StoreError::Conflict { .. } => operator_error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Task version does not match If-Match",
        ),
        StoreError::NotFound => operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable"),
        _ => operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Task control is unavailable"),
    }
}

fn receipt_response(
    committed: &storage_core::CommittedTaskControlRequest,
    correlation_id: &str,
) -> Response {
    let body = serde_json::json!({
        "command_id": committed.request.request_id,
        "entity_ref": committed.request.task_id,
        "accepted_at": committed.request.created_at,
        "correlation_id": correlation_id,
    });
    let mut response = (StatusCode::ACCEPTED, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn pause_task(
    State(state): State<TaskControlApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    body: Option<Json<PauseTaskBody>>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let _reason = body.and_then(|Json(body)| body.reason);
    let correlation_id = idempotent_id("cor", &state.principal_id, &request_id, "task-pause");
    let committed = state
        .service
        .pause_task(
            &state.principal_id,
            &workspace_id,
            &task_id,
            expected_version,
            &request_id,
            &state.runtime_id,
            &correlation_id,
        )
        .await
        .map_err(control_error)?;
    Ok(receipt_response(&committed, &correlation_id))
}

async fn resume_task(
    State(state): State<TaskControlApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let correlation_id = idempotent_id("cor", &state.principal_id, &request_id, "task-resume");
    let committed = state
        .service
        .resume_task(
            &state.principal_id,
            &workspace_id,
            &task_id,
            expected_version,
            &request_id,
            &state.runtime_id,
            &correlation_id,
        )
        .await
        .map_err(control_error)?;
    Ok(receipt_response(&committed, &correlation_id))
}


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SteerTaskBody {
    message: Option<String>,
    classification: String,
    expected_task_spec_revision: Option<u64>,
    review_comment_batch: Option<serde_json::Value>,
}

async fn post_steering(
    State(state): State<TaskControlApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    body: Json<SteerTaskBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let expected_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let classification = match body.classification.as_str() {
        "CHAT_ONLY" => storage_core::SteeringClass::ChatOnly,
        "TASK_SPEC_CHANGE" => storage_core::SteeringClass::TaskSpecChange,
        "PLAN_HINT" => storage_core::SteeringClass::PlanHint,
        "URGENT_INTERRUPT" => storage_core::SteeringClass::UrgentInterrupt,
        "CANCEL" => storage_core::SteeringClass::Cancel,
        _ => {
            return Err(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Unknown steering classification",
            ));
        }
    };
    let message = if let Some(batch) = &body.review_comment_batch {
        if body.message.is_some()
            || classification != storage_core::SteeringClass::ChatOnly
            || body.expected_task_spec_revision.unwrap_or(0) == 0
        {
            return Err(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Review batch steering is CHAT_ONLY and requires expected_task_spec_revision",
            ));
        }
        serde_json::to_string(batch).map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Review comment batch is invalid",
            )
        })?
    } else {
        body.message.clone().unwrap_or_default()
    };
    let correlation_id = idempotent_id("cor", &state.principal_id, &request_id, "task-steering");
    let service = crate::task_control_service::TaskControlService::new(state.store.clone());
    let committed = service
        .steer_task(
            &state.principal_id,
            &workspace_id,
            &task_id,
            classification,
            &message,
            body.expected_task_spec_revision,
            expected_version,
            &request_id,
            &state.runtime_id,
            &correlation_id,
        )
        .await
        .map_err(control_error)?;
    Ok(receipt_response(&committed, &correlation_id))
}

#[cfg(test)]
mod tests {
    use super::super::SqliteWorkspaceStore;
    use super::*;
    use storage_core::TaskControlStore as _;
    use axum::{body::to_bytes, http::HeaderValue};
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use rusqlite::Connection;
    use std::{fs, sync::Arc, time::Duration};
    use storage_core::{
        EventDraft, TaskCreateCommit, TaskRecord, TaskSpecRevisionRecord, TaskStore,
        WorkspaceCreateRequest,
    };
    use storage_sqlite::{
        FileBlobStore, RuntimeOsPrincipalIdentity, SqliteConfig, WorkspaceBlobKey,
        WorkspaceBlobKeyProvider,
    };
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    const WORKSPACE: &str = "task-control-workspace";
    const OWNER: &str = "task-control-owner";
    const RUNTIME: &str = "task-control-runtime";
    const INCARNATION: &str = "task-control-incarnation";
    const BINDING: &str = "task-control-binding";
    const NOW: &str = "2026-10-18T12:00:00.000000000Z";

    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: storage_core::BlobPurpose,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            Ok(WorkspaceBlobKey { version: 1, bytes: Zeroizing::new([47_u8; 32]) })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: storage_core::BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            if version != 1 {
                return Err(storage_core::StoreError::Blob(
                    "unknown task-control test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn seed_task(store: &SqliteWorkspaceStore, task_id: &str) {
        let created_by = serde_json::json!({"kind": "USER", "principal_id": OWNER});
        let commit = TaskCreateCommit {
            request: WorkspaceCreateRequest {
                principal_id: OWNER.into(),
                request_id: format!("task-create-{task_id}"),
                request_payload: serde_json::json!({
                    "workspace_id": WORKSPACE,
                    "conversation_id": null,
                    "source_message_refs": [],
                    "objective": "Control route test task",
                    "constraints": [], "non_goals": [], "input_refs": [],
                    "required_outputs": [], "acceptance_criteria": [], "approvals_required": [],
                    "preferred_lead_agent_binding_id": BINDING,
                    "placement_preference": "AUTO",
                }),
            },
            idempotency_payload: None,
            expected_coworker_version: None,
            routine_admission: None,
            automation_admission: None,
            automation_test_admission: None,
            task: TaskRecord {
                task_id: task_id.into(), workspace_id: WORKSPACE.into(), conversation_id: None,
                current_spec_revision: 1, current_plan_revision: None, status: "READY".into(),
                resume_status: None, routine_id: None, routine_revision: None,
                automation_id: None, automation_occurrence_id: None, automation_test_run_id: None,
                origin_coworker_id: None, origin_coworker_revision: None,
                lead_agent_binding_id: BINDING.into(), blocking_conditions: Vec::new(),
                priority: "NORMAL".into(), created_by: created_by.clone(),
                created_at: NOW.into(), updated_at: NOW.into(), completed_at: None, version: 1,
            },
            initial_spec_revision: TaskSpecRevisionRecord {
                task_id: task_id.into(), workspace_id: WORKSPACE.into(), revision: 1,
                parent_revisions: Vec::new(), objective: "Control route test task".into(),
                task_category: None, constraints: Vec::new(), non_goals: Vec::new(),
                input_refs: Vec::new(), workspace_instruction_revision: None,
                required_outputs: Vec::new(), acceptance_criteria: Vec::new(),
                approvals_required: Vec::new(), budget: None, delegation_budget_policy: None,
                lead_failover_policy: serde_json::json!({"mode":"DISABLED","triggers":[],"fallback_agent_binding_ids":[],"max_lead_changes":0}),
                deadline: None, source_message_refs: Vec::new(),
                placement_preference: serde_json::json!("AUTO"),
                preferred_lead_agent_binding_id: Some(BINDING.into()),
                authored_by: created_by.clone(), created_at: NOW.into(),
                delegation_policy_snapshot: None,
            },
            event: EventDraft {
                event_id: format!("event-{task_id}-create"), workspace_id: WORKSPACE.into(),
                entity_type: "Task".into(), entity_id: task_id.into(),
                origin_runtime_id: RUNTIME.into(), entity_revision: 1,
                hlc_timestamp: NOW.into(), correlation_id: "corr-create".into(),
                causation_id: None, schema_version: 1, event_type: "task.created.v1".into(),
                payload: serde_json::json!({
                    "task_id": task_id, "initial_spec_revision": 1, "created_by": created_by,
                    "origin_coworker_id": null, "origin_coworker_revision": null,
                    "routine_id": null, "routine_revision": null, "automation_id": null,
                    "automation_occurrence_id": null, "automation_test_run_id": null,
                }),
                recorded_at: NOW.into(),
            },
        };
        store.create_task(commit).expect("seed task");
    }

    fn test_state() -> (ApiState, tempfile::TempDir, tokio::sync::watch::Sender<bool>) {
        let directory = tempfile::tempdir().expect("private task-control fixture directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                .expect("restrict fixture directory");
        }
        let database = directory.path().join("state.sqlite3");
        let store = SqliteWorkspaceStore::open(
            &database,
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig { writer_queue_capacity: 8, busy_timeout: Duration::from_secs(2) },
        )
        .expect("SQLite store opens");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: WORKSPACE.to_owned(), name: "Task control fixture".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "task-control-workspace-created".to_owned(),
                    origin_runtime_id: RUNTIME.to_owned(), hlc_timestamp: NOW.to_owned(),
                    correlation_id: "task-control-workspace-correlation".to_owned(),
                    causation_id: None, recorded_at: NOW.to_owned(),
                },
            })
            .expect("Workspace commits");
        let connection = Connection::open(&database).expect("fixture SQLite connection");
        connection
            .execute_batch(&format!(
                "BEGIN; INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES ('{RUNTIME}','{{}}','test','LINUX','X86_64','[\"EXECUTOR\",\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','{INCARNATION}','{{}}','{NOW}',1); INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,stopped_at,version) VALUES ('{INCARNATION}','{RUNTIME}','{NOW}','test',0,'READY','{NOW}',NULL,1); INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,revoked_at,version) VALUES ('task-control-runtime-workspace-binding','{RUNTIME}','{WORKSPACE}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\",\"OPERATOR_ENDPOINT\"]','{NOW}','{NOW}',NULL,1); INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES ('task-control-profile','fixture','Control fixture','{NOW}'); INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES ('{BINDING}','{WORKSPACE}','task-control-profile','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[]}}','{{}}',1,1,'{NOW}',1); COMMIT;"
            ))
            .expect("seed runtime and AgentBinding");
        drop(connection);
        seed_task(&store, "task-ctl-route");
        let runtime_identity = RuntimeOsPrincipalIdentity::test_support(RUNTIME).expect("test OS identity");
        let (shutdown_sender, stream_shutdown) = tokio::sync::watch::channel(false);
        (
            ApiState {
                runtime_stop_sender: None,
                supervisor: crate::operator::test_supervisor(&store, RUNTIME),
                connection_service: crate::operator::connection_service_for_store(&store),
                isolation_store: None,
                preparation_journal: None,
                file_write_handoff_park: None,
                store,
                principal_id: OWNER.to_owned(),
                runtime_id: RUNTIME.to_owned(),
                local_incarnation_id: INCARNATION.to_owned(),
                lifecycle_blockers: Vec::new(),
                runtime_identity: Arc::new(runtime_identity),
                stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
                runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
                stream_shutdown,
            },
            directory,
            shutdown_sender,
        )
    }

    async fn call(
        app: Router,
        uri: &str,
        if_match: u64,
        idempotency_key: &str,
    ) -> (StatusCode, serde_json::Value) {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("x-workspace-id", WORKSPACE)
            .header("if-match", format!("\"{if_match}\""))
            .header("idempotency-key", idempotency_key)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .expect("request builds");
        request.extensions_mut().insert(super::super::AuthenticatedLocalPeer);
        let response = app.oneshot(request).await.expect("route responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 8192).await.expect("bounded body");
        let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, value)
    }

    fn task_status_version(store: &SqliteWorkspaceStore) -> (String, u64) {
        let view = store.get_task(WORKSPACE, "task-ctl-route").expect("task loads").expect("task exists");
        (view.task.status, view.task.version)
    }

    #[tokio::test]
    async fn pause_then_resume_route_journey() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let (status, body) = call(app.clone(), "/v1/tasks/task-ctl-route/pause", 1, "pause-1").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["command_id"], "pause-1");
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));
        let (status, body) = call(app, "/v1/tasks/task-ctl-route/resume", 3, "resume-1").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(task_status_version(&state.store), ("READY".to_owned(), 4));
    }

    #[tokio::test]
    async fn resume_when_not_paused_conflicts() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state);
        let (status, body) = call(app, "/v1/tasks/task-ctl-route/resume", 1, "resume-early").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "TASK_NOT_PAUSED");
    }

    #[tokio::test]
    async fn pause_replay_is_idempotent() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let (first, _) = call(app.clone(), "/v1/tasks/task-ctl-route/pause", 1, "pause-replay").await;
        assert_eq!(first, StatusCode::ACCEPTED);
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));
        let (second, body) = call(app, "/v1/tasks/task-ctl-route/pause", 1, "pause-replay").await;
        assert_eq!(second, StatusCode::ACCEPTED, "{body}");
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));
    }

    async fn call_json(
        app: Router,
        uri: &str,
        if_match: u64,
        idempotency_key: &str,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("x-workspace-id", WORKSPACE)
            .header("if-match", format!("\"{if_match}\""))
            .header("idempotency-key", idempotency_key)
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .expect("request builds");
        request.extensions_mut().insert(super::super::AuthenticatedLocalPeer);
        let response = app.oneshot(request).await.expect("route responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 8192).await.expect("bounded body");
        let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn steer_chat_and_spec_change_routes() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let (status, body) = call_json(
            app.clone(),
            "/v1/tasks/task-ctl-route/steering",
            1,
            "steer-chat-route",
            "{\"message\":\"prefer concise summaries\",\"classification\":\"CHAT_ONLY\"}",
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(task_status_version(&state.store), ("READY".to_owned(), 2));

        let (status, body) = call_json(
            app,
            "/v1/tasks/task-ctl-route/steering",
            2,
            "steer-spec-route",
            "{\"message\":\"also cover error paths\",\"classification\":\"TASK_SPEC_CHANGE\",\"expected_task_spec_revision\":1}",
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let revisions = state
            .store
            .list_task_spec_revisions(WORKSPACE, "task-ctl-route")
            .expect("list revisions");
        assert_eq!(revisions.len(), 2);
        assert_eq!(revisions[1].parent_revisions, vec![1]);
        assert!(revisions[1].objective.contains("also cover error paths"));
    }

    #[tokio::test]
    async fn steer_unknown_class_and_oversize_rejected() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state);
        let (status, body) = call_json(
            app.clone(),
            "/v1/tasks/task-ctl-route/steering",
            1,
            "steer-bogus",
            "{\"message\":\"hi\",\"classification\":\"BOGUS\"}",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let long = "x".repeat(16001);
        let payload = format!(
            "{{\"message\":\"{long}\",\"classification\":\"CHAT_ONLY\"}}"
        );
        let (status, body) = call_json(
            app,
            "/v1/tasks/task-ctl-route/steering",
            1,
            "steer-oversize",
            &payload,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "INVALID_ARGUMENT");
    }

    #[tokio::test]
    async fn steer_spec_change_replay_no_duplicate_revision() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let body = "{\"message\":\"x-marker\",\"classification\":\"TASK_SPEC_CHANGE\",\"expected_task_spec_revision\":1}";
        let (first, _) = call_json(app.clone(), "/v1/tasks/task-ctl-route/steering", 1, "steer-replay", body).await;
        assert_eq!(first, StatusCode::ACCEPTED);
        let (second, value) = call_json(app, "/v1/tasks/task-ctl-route/steering", 1, "steer-replay", body).await;
        assert_eq!(second, StatusCode::ACCEPTED, "{value}");
        let revisions = state
            .store
            .list_task_spec_revisions(WORKSPACE, "task-ctl-route")
            .expect("list revisions");
        assert_eq!(revisions.len(), 2);
    }


    #[tokio::test]
    async fn steer_cancel_settles_cancelled() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let (status, body) = call_json(
            app,
            "/v1/tasks/task-ctl-route/steering",
            1,
            "steer-cancel-route",
            "{\"message\":\"stop everything\",\"classification\":\"CANCEL\"}",
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(task_status_version(&state.store), ("CANCELLED".to_owned(), 3));
        let settled = state
            .store
            .get_task_control_request(WORKSPACE, "steer-cancel-route:confirm-cancel")
            .expect("load cancel row")
            .expect("cancel settlement row exists");
        assert_eq!(settled.kind, storage_core::TaskControlKind::Cancel);
        assert_eq!(settled.status, storage_core::TaskControlRequestStatus::Settled);
    }

    #[tokio::test]
    async fn resume_blocks_when_lead_binding_disabled_or_workspace_archived() {
        let (state, directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let (status, _) = call(app.clone(), "/v1/tasks/task-ctl-route/pause", 1, "pause-d28-1").await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));

        // Disable the pinned lead AgentBinding while paused -> Delta28 must fail closed.
        let database = directory.path().join("state.sqlite3");
        {
            let connection = Connection::open(&database).expect("open sqlite");
            connection
                .execute(
                    "UPDATE agent_bindings SET enabled = 0 WHERE agent_binding_id = ?1",
                    [BINDING],
                )
                .expect("disable lead binding");
        }
        let (status, body) = call(app.clone(), "/v1/tasks/task-ctl-route/resume", 3, "resume-d28-disabled").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "RESUME_POSTURE_UNAVAILABLE");
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));

        // Re-enable binding, then archive the Workspace -> Delta28 must fail closed.
        {
            let connection = Connection::open(&database).expect("open sqlite");
            connection
                .execute(
                    "UPDATE agent_bindings SET enabled = 1 WHERE agent_binding_id = ?1",
                    [BINDING],
                )
                .expect("re-enable lead binding");
            connection
                .execute(
                    "UPDATE workspaces SET status = 'ARCHIVED' WHERE workspace_id = ?1",
                    [WORKSPACE],
                )
                .expect("archive workspace");
        }
        let (status, body) = call(app.clone(), "/v1/tasks/task-ctl-route/resume", 3, "resume-d28-archived").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "WORKSPACE_ARCHIVED");
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));

        // Restore active Workspace -> resume succeeds cleanly.
        {
            let connection = Connection::open(&database).expect("open sqlite");
            connection
                .execute(
                    "UPDATE workspaces SET status = 'ACTIVE' WHERE workspace_id = ?1",
                    [WORKSPACE],
                )
                .expect("restore workspace");
        }
        let (status, body) = call(app, "/v1/tasks/task-ctl-route/resume", 3, "resume-d28-ok").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(task_status_version(&state.store), ("READY".to_owned(), 4));
    }

    #[tokio::test]
    async fn resume_blocks_when_task_spec_drifted_while_paused() {
        let (state, _directory, _shutdown) = test_state();
        let app = routes().with_state(state.clone());
        let (status, _) = call(app.clone(), "/v1/tasks/task-ctl-route/pause", 1, "pause-d28-drift").await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 3));

        // Steer a TaskSpec revision change while paused -> bumps spec_revision 1 -> 2 and version 3 -> 4.
        let (status, body) = call_json(
            app.clone(),
            "/v1/tasks/task-ctl-route/steering",
            3,
            "steer-d28-while-paused",
            "{\"message\":\"revise scope while paused\",\"classification\":\"TASK_SPEC_CHANGE\",\"expected_task_spec_revision\":1}",
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 4));

        // Attempting to resume against the pre-drift ResumePacket must fail closed with RESUME_CONTEXT_DRIFT.
        let (status, body) = call(app, "/v1/tasks/task-ctl-route/resume", 4, "resume-d28-drift").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "RESUME_CONTEXT_DRIFT");
        assert_eq!(task_status_version(&state.store), ("PAUSED".to_owned(), 4));
    }

}
