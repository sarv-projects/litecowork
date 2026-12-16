//! Feature 015 T04 storage: pause request/confirm/resume transactions.

use super::conversation_turn_tests::fixture;
use super::*;
use storage_core::{
    EventDraft, RequestPauseCommit, ResumePacketRecord, ResumeTaskCommit, TaskControlKind,
    TaskControlRequestStatus, TaskControlStore, TaskCreateCommit, TaskRecord, TaskStore,
    TaskSpecRevisionRecord, TaskStatus, WorkspaceCreateRequest,
};

const WS: &str = "workspace-turn";
const OWNER: &str = "owner-local";
const NOW: &str = "2026-10-17T12:00:00.000000000Z";

fn event(event_id: &str, task_id: &str, event_type: &str, payload: serde_json::Value) -> EventDraft {
    event_rev(event_id, task_id, event_type, payload, 1)
}

fn event_rev(event_id: &str, task_id: &str, event_type: &str, payload: serde_json::Value, entity_revision: u64) -> EventDraft {
    EventDraft {
        event_id: event_id.to_owned(),
        workspace_id: WS.into(),
        entity_type: "Task".into(),
        entity_id: task_id.into(),
        origin_runtime_id: "runtime-local".into(),
        entity_revision,
        hlc_timestamp: NOW.into(),
        correlation_id: format!("corr-{event_id}"),
        causation_id: None,
        schema_version: 1,
        event_type: event_type.into(),
        payload,
        recorded_at: NOW.into(),
    }
}

fn seed_task(dir: &tempfile::TempDir, store: &SqliteWorkspaceStore, task_id: &str, status: &str, version: u64) {
    let created_by = json!({"kind": "USER", "principal_id": OWNER});
    let commit = TaskCreateCommit {
        request: WorkspaceCreateRequest {
            principal_id: OWNER.into(),
            request_id: format!("task-create-{task_id}"),
            request_payload: json!({
                "workspace_id": WS,
                "source_message_refs": [],
                "objective": "Control test task",
                "constraints": [], "non_goals": [], "input_refs": [],
                "required_outputs": [], "acceptance_criteria": [], "approvals_required": [],
                "preferred_lead_agent_binding_id": "binding-turn",
                "placement_preference": "AUTO",
            }),
        },
        idempotency_payload: None,
        expected_coworker_version: None,
        routine_admission: None,
        automation_admission: None,
        automation_test_admission: None,
        task: TaskRecord {
            task_id: task_id.into(),
            workspace_id: WS.into(),
            conversation_id: None,
            current_spec_revision: 1,
            current_plan_revision: None,
            status: "READY".into(),
            resume_status: None,
            routine_id: None,
            routine_revision: None,
            automation_id: None,
            automation_occurrence_id: None,
            automation_test_run_id: None,
            origin_coworker_id: None,
            origin_coworker_revision: None,
            lead_agent_binding_id: "binding-turn".into(),
            blocking_conditions: Vec::new(),
            priority: "NORMAL".into(),
            created_by: created_by.clone(),
            created_at: NOW.into(),
            updated_at: NOW.into(),
            completed_at: None,
            version,
        },
        initial_spec_revision: TaskSpecRevisionRecord {
            task_id: task_id.into(),
            workspace_id: WS.into(),
            revision: 1,
            parent_revisions: Vec::new(),
            objective: "Control test task".into(),
            task_category: None,
            constraints: Vec::new(),
            non_goals: Vec::new(),
            input_refs: Vec::new(),
            workspace_instruction_revision: None,
            required_outputs: Vec::new(),
            acceptance_criteria: Vec::new(),
            approvals_required: Vec::new(),
            budget: None,
            delegation_budget_policy: None,
            lead_failover_policy: json!({"mode":"DISABLED","triggers":[],"fallback_agent_binding_ids":[],"max_lead_changes":0}),
            deadline: None,
            source_message_refs: Vec::new(),
            placement_preference: json!("AUTO"),
            preferred_lead_agent_binding_id: Some("binding-turn".into()),
            authored_by: created_by.clone(),
            created_at: NOW.into(),
            delegation_policy_snapshot: None,
        },
        event: {
            let mut draft = event(&format!("event-{task_id}-create"), task_id, "task.created.v1", json!({}));
            draft.payload = json!({
                "task_id": task_id,
                "initial_spec_revision": 1,
                "created_by": created_by,
                "origin_coworker_id": null,
                "origin_coworker_revision": null,
                "routine_id": null,
                "routine_revision": null,
                "automation_id": null,
                "automation_occurrence_id": null,
                "automation_test_run_id": null,
            });
            draft
        },
    };
    store.create_task(commit).expect("seed task");
    if status != "READY" {
        let connection = Connection::open(state_database(dir)).expect("open db for status update");
        connection
            .execute(
                "UPDATE tasks SET status = ?1 WHERE task_id = ?2",
                rusqlite::params![status, task_id],
            )
            .expect("apply seed status");
    }
}

fn pause_commit(task_id: &str, expected: u64, request_id: &str) -> RequestPauseCommit {
    let payload = json!({"operation":"task.pause.request.v1","task_id":task_id,"expected_task_version":expected});
    RequestPauseCommit {
        principal_id: OWNER.into(),
        request_id: request_id.into(),
        workspace_id: WS.into(),
        task_id: task_id.into(),
        expected_task_version: expected,
        requested_by: json!({"kind":"USER","principal_id":OWNER}),
        payload_digest: digest(canonical_json(&payload).expect("canonical payload").as_slice()),
        request_payload: payload,
        recorded_at: NOW.into(),
        event: event_rev(
            &format!("event-{request_id}"),
            task_id,
            "task.pause.requested.v1",
            json!({"task_id":task_id,"resume_status":"READY","request_id":request_id,"requested_by":{"kind":"USER","principal_id":OWNER},"aggregate_version":expected+1}),
            expected + 1,
        ),
    }
}

fn packet(task_id: &str, prior: TaskStatus) -> ResumePacketRecord {
    ResumePacketRecord {
        resume_packet_id: format!("packet-{task_id}"),
        workspace_id: WS.into(),
        task_id: task_id.into(),
        prior_status: prior,
        packet_digest: format!("sha256:{}", "a".repeat(64)),
        payload: json!({"prior_status": prior.as_storage_str()}),
        created_at: NOW.into(),
        version: 1,
    }
}

#[test]
fn pause_confirm_resume_round_trip_with_replay() {
    let (dir, store, _commit) = fixture();
    seed_task(&dir, &store, "task-ctl", "READY", 1);

    let first = store.request_task_pause(pause_commit("task-ctl", 1, "pause-req-1")).expect("pause request");
    assert_eq!(first.task_status, TaskStatus::PauseRequested);
    assert_eq!(first.task_version, 2);
    assert_eq!(first.request.kind, TaskControlKind::PauseRequest);
    assert_eq!(first.request.status, TaskControlRequestStatus::Pending);
    assert!(!first.replayed);

    // Exact replay returns the stored receipt.
    let replay = store.request_task_pause(pause_commit("task-ctl", 1, "pause-req-1")).expect("pause replay");
    assert!(replay.replayed);
    assert_eq!(replay.task_version, 2);

    // Confirm: packet prior READY matches resume_status recorded at pause.
    let confirm_payload = json!({"operation":"task.pause.confirm.v1","task_id":"task-ctl"});
    let confirmed = store
        .confirm_task_paused(storage_core::ConfirmPausedCommit {
            principal_id: OWNER.into(),
            request_id: "pause-confirm-1".into(),
            workspace_id: WS.into(),
            task_id: "task-ctl".into(),
            expected_task_version: 2,
            pause_request_id: "pause-req-1".into(),
            packet: packet("task-ctl", TaskStatus::Ready),
            request_payload: confirm_payload,
            recorded_at: NOW.into(),
            event: event_rev("event-pause-confirm-1", "task-ctl", "task.paused.v1", json!({}), 3),
        })
        .expect("confirm paused");
    assert_eq!(confirmed.task_status, TaskStatus::Paused);
    assert_eq!(confirmed.request.status, TaskControlRequestStatus::Settled);
    let stored_packet = store.get_resume_packet(WS, "packet-task-ctl").expect("get packet").expect("packet exists");
    assert_eq!(stored_packet.prior_status, TaskStatus::Ready);

    // Resume restores READY.
    let resume_payload = json!({"operation":"task.resume.v1","task_id":"task-ctl"});
    let resumed = store
        .resume_task(ResumeTaskCommit {
            principal_id: OWNER.into(),
            request_id: "resume-req-1".into(),
            workspace_id: WS.into(),
            task_id: "task-ctl".into(),
            expected_task_version: 3,
            resume_packet_id: "packet-task-ctl".into(),
            requested_by: json!({"kind":"USER","principal_id":OWNER}),
            payload_digest: digest(canonical_json(&resume_payload).expect("canonical").as_slice()),
            request_payload: resume_payload,
            recorded_at: NOW.into(),
            event: event_rev("event-resume-1", "task-ctl", "task.resumed.v1", json!({}), 4),
        })
        .expect("resume");
    assert_eq!(resumed.task_status, TaskStatus::Ready);
    assert_eq!(resumed.task_version, 4);
}

#[test]
fn pause_rejections_write_nothing() {
    let (dir, store, _commit) = fixture();
    seed_task(&dir, &store, "task-ctl-stale", "READY", 1);
    let stale = store.request_task_pause(pause_commit("task-ctl-stale", 99, "pause-stale"));
    assert!(matches!(stale, Err(StoreError::Conflict { .. })), "{stale:?}");

    seed_task(&dir, &store, "task-ctl-done", "COMPLETED", 1);
    let terminal = store.request_task_pause(pause_commit("task-ctl-done", 1, "pause-terminal"));
    assert!(
        matches!(&terminal, Err(StoreError::Invalid(message)) if message == "TASK_TERMINAL"),
        "{terminal:?}"
    );

    // Resume on a non-PAUSED task is TASK_NOT_PAUSED.
    let payload = json!({"operation":"task.resume.v1","task_id":"task-ctl-stale"});
    let resumed = store.resume_task(ResumeTaskCommit {
        principal_id: OWNER.into(),
        request_id: "resume-not-paused".into(),
        workspace_id: WS.into(),
        task_id: "task-ctl-stale".into(),
        expected_task_version: 1,
        resume_packet_id: "packet-missing".into(),
        requested_by: json!({"kind":"USER","principal_id":OWNER}),
        payload_digest: digest(canonical_json(&payload).expect("canonical").as_slice()),
        request_payload: payload,
        recorded_at: NOW.into(),
        event: event_rev("event-resume-not-paused", "task-ctl-stale", "task.resumed.v1", json!({}), 2),
    });
    assert!(
        matches!(&resumed, Err(StoreError::Invalid(message)) if message == "TASK_NOT_PAUSED"),
        "{resumed:?}"
    );
}

#[test]
fn confirm_paused_refuses_while_lease_active() {
    let (dir, store, _commit) = fixture();
    seed_task(&dir, &store, "task-ctl-lease", "RUNNING", 1);
    let paused = store.request_task_pause(pause_commit("task-ctl-lease", 1, "pause-req-lease")).expect("pause");
    assert_eq!(paused.task_status, TaskStatus::PauseRequested);

    // Seed an ACTIVE execution lease for the task.
    let connection = Connection::open(state_database(&dir)).expect("open db");
    connection.execute("PRAGMA foreign_keys=OFF", []).expect("relax fixture FKs");
    connection
        .execute(
            "INSERT INTO execution_leases(lease_id, task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id, epoch, issuer_key_version, fencing_token_digest, state, checkpoint_ref_json, acquired_at, renew_by, expires_at, version) VALUES ('lease-ctl-1', 'task-ctl-lease', 'step-1', 'attempt-1', 'runtime-local', 'incarnation-local', 1, 1, 'sha256:0000000000000000000000000000000000000000000000000000000000000000', 'ACTIVE', NULL, ?1, ?1, '2099-01-01T00:00:00.000000000Z', 1)",
            [NOW],
        )
        .expect("seed active lease");
    drop(connection);

    let refused = store.confirm_task_paused(storage_core::ConfirmPausedCommit {
        principal_id: OWNER.into(),
        request_id: "pause-confirm-lease".into(),
        workspace_id: WS.into(),
        task_id: "task-ctl-lease".into(),
        expected_task_version: 2,
        pause_request_id: "pause-req-lease".into(),
        packet: packet("task-ctl-lease", TaskStatus::Running),
        request_payload: json!({"operation":"task.pause.confirm.v1","task_id":"task-ctl-lease"}),
        recorded_at: NOW.into(),
        event: event_rev("event-pause-confirm-lease", "task-ctl-lease", "task.paused.v1", json!({}), 3),
    });
    assert!(
        matches!(&refused, Err(StoreError::Invalid(message)) if message == "TASK_PAUSE_UNSAFE"),
        "{refused:?}"
    );
}

fn steer_commit(
    task_id: &str,
    expected: u64,
    request_id: &str,
    classification: storage_core::SteeringClass,
    message: &str,
    base_spec_revision: Option<u64>,
) -> storage_core::SteerTaskCommit {
    let class_text = match classification {
        storage_core::SteeringClass::ChatOnly => "CHAT_ONLY",
        storage_core::SteeringClass::TaskSpecChange => "TASK_SPEC_CHANGE",
        storage_core::SteeringClass::PlanHint => "PLAN_HINT",
        storage_core::SteeringClass::UrgentInterrupt => "URGENT_INTERRUPT",
        storage_core::SteeringClass::Cancel => "CANCEL",
    };
    let payload = json!({
        "operation": "task.steer.v1", "task_id": task_id,
        "expected_task_version": expected, "classification": class_text,
        "message": message, "expected_task_spec_revision": base_spec_revision,
    });
    storage_core::SteerTaskCommit {
        principal_id: OWNER.into(),
        request_id: request_id.into(),
        workspace_id: WS.into(),
        task_id: task_id.into(),
        expected_task_version: expected,
        classification,
        message: message.into(),
        base_spec_revision,
        requested_by: json!({"kind": "USER", "principal_id": OWNER}),
        payload_digest: digest(canonical_json(&payload).expect("canonical payload").as_slice()),
        request_payload: payload,
        recorded_at: NOW.into(),
        event: event_rev(
            &format!("event-{request_id}"),
            task_id,
            "task.steering.recorded.v1",
            json!({
                "task_id": task_id, "classification": class_text,
                "request_id": request_id, "aggregate_version": expected + 1,
            }),
            expected + 1,
        ),
    }
}

#[test]
fn task_steering_chat_and_spec_change_siblings() {
    let (dir, store, _commit) = fixture();
    seed_task(&dir, &store, "task-steer", "READY", 1);

    let noted = store
        .steer_task(steer_commit(
            "task-steer", 1, "steer-chat", storage_core::SteeringClass::ChatOnly,
            "please prefer concise summaries", None,
        ))
        .expect("chat steering");
    assert_eq!(noted.task_status, TaskStatus::Ready);
    assert_eq!(noted.task_version, 2);
    assert_eq!(noted.request.kind, TaskControlKind::Steering);
    assert_eq!(noted.request.status, TaskControlRequestStatus::Settled);
    let result_ref = noted.request.result_ref.expect("steering result_ref");
    assert_eq!(result_ref["classification"], "CHAT_ONLY");
    assert_eq!(result_ref["message"], "please prefer concise summaries");

    let first = store
        .steer_task(steer_commit(
            "task-steer", 2, "steer-spec-1", storage_core::SteeringClass::TaskSpecChange,
            "also cover error paths", Some(1),
        ))
        .expect("first spec change");
    assert_eq!(first.task_version, 3);
    let revisions = store
        .list_task_spec_revisions(WS, "task-steer")
        .expect("list revisions");
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[1].revision, 2);
    assert_eq!(revisions[1].parent_revisions, vec![1]);
    assert!(revisions[1].objective.contains("also cover error paths"));

    // A second change from the same base becomes a sibling, never an overwrite.
    let second = store
        .steer_task(steer_commit(
            "task-steer", 3, "steer-spec-2", storage_core::SteeringClass::TaskSpecChange,
            "use structured logging", Some(1),
        ))
        .expect("second spec change");
    assert_eq!(second.task_version, 4);
    let revisions = store
        .list_task_spec_revisions(WS, "task-steer")
        .expect("list revisions after sibling");
    assert_eq!(revisions.len(), 3);
    assert_eq!(revisions[2].revision, 3);
    assert_eq!(revisions[2].parent_revisions, vec![1]);
    let view = store.get_task(WS, "task-steer").expect("load").expect("exists");
    assert_eq!(view.task.current_spec_revision, 3);
}

#[test]
fn task_steering_terminal_rejected_and_cancel_supersedes_pause() {
    let (dir, store, _commit) = fixture();
    seed_task(&dir, &store, "task-steer-done", "COMPLETED", 1);
    let terminal = store.steer_task(steer_commit(
        "task-steer-done", 1, "steer-terminal", storage_core::SteeringClass::ChatOnly,
        "too late", None,
    ));
    assert!(
        matches!(&terminal, Err(StoreError::Invalid(message)) if message == "TASK_TERMINAL"),
        "{terminal:?}"
    );
    assert!(
        store.get_task_control_request(WS, "steer-terminal").expect("lookup").is_none(),
        "rejection writes nothing"
    );

    seed_task(&dir, &store, "task-steer-cancel", "READY", 1);
    store.request_task_pause(pause_commit("task-steer-cancel", 1, "pause-before-cancel")).expect("pause");
    let cancelled = store
        .steer_task(steer_commit(
            "task-steer-cancel", 2, "steer-cancel", storage_core::SteeringClass::Cancel,
            "stop everything", None,
        ))
        .expect("cancel steering");
    assert_eq!(cancelled.task_status, TaskStatus::CancelRequested);
    let pause_row = store
        .get_task_control_request(WS, "pause-before-cancel")
        .expect("load pause row")
        .expect("pause row exists");
    assert_eq!(pause_row.status, TaskControlRequestStatus::Superseded);
}

fn confirm_cancel_commit(
    task_id: &str,
    expected: u64,
    request_id: &str,
    cancel_request_id: &str,
) -> storage_core::ConfirmCancelledCommit {
    let payload = json!({
        "operation": "task.cancel.confirm.v1", "task_id": task_id,
        "cancel_request_id": cancel_request_id,
    });
    storage_core::ConfirmCancelledCommit {
        principal_id: OWNER.into(),
        request_id: request_id.into(),
        workspace_id: WS.into(),
        task_id: task_id.into(),
        expected_task_version: expected,
        cancel_request_id: cancel_request_id.into(),
        requested_by: json!({"kind": "USER", "principal_id": OWNER}),
        payload_digest: digest(canonical_json(&payload).expect("canonical payload").as_slice()),
        request_payload: payload,
        recorded_at: NOW.into(),
        event: event_rev(
            &format!("event-{request_id}"),
            task_id,
            "task.cancelled.v1",
            json!({
                "task_id": task_id, "settled_attempt_ids": [],
                "released_lease_ids": [], "aggregate_version": expected + 1,
            }),
            expected + 1,
        ),
    }
}

#[test]
fn task_cancel_settles_only_after_attempts_terminal() {
    let (dir, store, _commit) = fixture();
    seed_task(&dir, &store, "task-cancel-settle", "READY", 1);

    // Wrong state: confirm on READY refuses and writes nothing.
    let early = store.confirm_task_cancelled(confirm_cancel_commit(
        "task-cancel-settle", 1, "cancel-confirm-early", "cancel-req-early",
    ));
    assert!(
        matches!(&early, Err(StoreError::Invalid(m)) if m == "TASK_CANCEL_UNSAFE"),
        "{early:?}"
    );

    // Fence via steering CANCEL (v1 -> v2 CANCEL_REQUESTED).
    let fenced = store
        .steer_task(steer_commit(
            "task-cancel-settle", 1, "cancel-req-1", storage_core::SteeringClass::Cancel,
            "stop now", None,
        ))
        .expect("cancel fence");
    assert_eq!(fenced.task_status, TaskStatus::CancelRequested);
    assert_eq!(fenced.task_version, 2);

    // Seed a RUNNING child Attempt: settlement must refuse.
    let connection = Connection::open(state_database(&dir)).expect("open db");
    connection.execute("PRAGMA foreign_keys=OFF", []).expect("relax fixture FKs");
    connection.execute("INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-1','task-cancel-settle',1,'step','Step','Do work','[]','[]','[]','RUNNING','att-cancel-1',?1,?1,2)", [NOW]).expect("seed step");
    connection.execute("INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES ('rwb-cancel-1','runtime-local',?2,'LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]',?1,?1,1)", rusqlite::params![NOW, WS]).expect("seed runtime workspace binding");
    connection.execute("INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at,version) VALUES ('env-1','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT',?2,'task-cancel-settle','att-cancel-1','ATTEMPT_PRIVATE','att-cancel-1-environment','incarnation-local','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]','{}','{}','{}','EXCLUDED','{}',?1,?1,1)", rusqlite::params![NOW, WS]).expect("seed environment");
    connection
        .execute(
            "INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,capability_grant_ids_json,failover_class,status,created_at,version) VALUES ('att-cancel-1','task-cancel-settle','step-1','binding-turn','runtime-local','incarnation-local','env-1','[]','SAFE_PORTABLE','RUNNING',?1,1)",
            [NOW],
        )
        .expect("seed running attempt");
    drop(connection);

    let refused = store.confirm_task_cancelled(confirm_cancel_commit(
        "task-cancel-settle", 2, "cancel-confirm-1", "cancel-req-1",
    ));
    assert!(
        matches!(&refused, Err(StoreError::Invalid(m)) if m == "TASK_CANCEL_UNSAFE"),
        "{refused:?}"
    );
    let view = store.get_task(WS, "task-cancel-settle").expect("load").expect("exists");
    assert_eq!(view.task.status, "CANCEL_REQUESTED");
    assert_eq!(view.task.version, 2);

    // Attempt terminal -> settlement succeeds and records it.
    let connection = Connection::open(state_database(&dir)).expect("open db");
    connection
        .execute("UPDATE attempts SET status = 'COMPLETED' WHERE attempt_id = 'att-cancel-1'", [])
        .expect("complete attempt");
    drop(connection);

    let settled = store
        .confirm_task_cancelled(confirm_cancel_commit(
            "task-cancel-settle", 2, "cancel-confirm-1", "cancel-req-1",
        ))
        .expect("settle cancelled");
    assert_eq!(settled.task_status, TaskStatus::Cancelled);
    assert_eq!(settled.task_version, 3);
    assert_eq!(settled.request.kind, TaskControlKind::Cancel);
    let result_ref = settled.request.result_ref.expect("cancel result_ref");
    assert_eq!(result_ref["settled_attempt_ids"], json!(["att-cancel-1"]));

    // Exact replay returns the stored receipt without rewriting.
    let replay = store
        .confirm_task_cancelled(confirm_cancel_commit(
            "task-cancel-settle", 2, "cancel-confirm-1", "cancel-req-1",
        ))
        .expect("confirm replay");
    assert!(replay.replayed);
    assert_eq!(replay.task_version, 3);
}

