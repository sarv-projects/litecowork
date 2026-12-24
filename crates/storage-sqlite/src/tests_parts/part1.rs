#[test]
fn conversation_origin_task_creation_persists_exact_completed_source_and_replays() {
    use storage_core::{
        ConversationTurnStore, EventDraft, ResourceRecord, ResourceRevisionRecord, ResourceStore,
        TaskCreateCommit, TaskRecord, TaskSpecRevisionRecord, WorkspaceCreateRequest,
    };

    const WORKSPACE: &str = "workspace-turn";
    const CONVERSATION: &str = "conversation-turn";
    const USER_MESSAGE: &str = "message-turn";
    const AGENT_MESSAGE: &str = "message-agent-promotion";
    const TURN: &str = "turn-one";
    const OWNER: &str = "owner-local";
    const NOW: &str = "2026-10-09T12:00:01Z";
    let pinned_input = serde_json::json!({
        "workspace_id": WORKSPACE,
        "resource_id": "resource-promotion-source",
        "revision_id": "revision-promotion-source",
    });
    fn canonical_string(value: &serde_json::Value) -> String {
        String::from_utf8(canonical_json(value).expect("canonical JSON")).expect("JSON is UTF-8")
    }

    let (directory, store, mut turn_create) = conversation_turn_tests::fixture();
    let resource_content = b"immutable promotion context";
    let resource_content_digest = digest(resource_content);
    store
        .create_resource(
            WorkspaceCreateRequest {
                principal_id: OWNER.into(),
                request_id: "request-create-resource-promotion-source".into(),
                request_payload: serde_json::json!({
                    "operation": "resource.quick_import.v1",
                    "workspace_id": WORKSPACE,
                    "display_name": "source.txt",
                    "media_type": "text/plain",
                    "content_digest": resource_content_digest,
                    "size_bytes": resource_content.len(),
                }),
            },
            ResourceRecord {
                resource_id: "resource-promotion-source".into(),
                workspace_id: WORKSPACE.into(),
                kind: "FILE".into(),
                provider_identity: serde_json::json!({}),
                identity_digest: None,
                display_name: "source.txt".into(),
                current_revision_id: Some("revision-promotion-source".into()),
                sensitivity: "PERSONAL".into(),
                provenance: serde_json::json!({
                    "source_inputs": [],
                    "transformations": [],
                    "tool_reports": []
                }),
                created_at: NOW.into(),
                updated_at: NOW.into(),
                version: 1,
            },
            ResourceRevisionRecord {
                resource_revision_id: "revision-promotion-source".into(),
                resource_id: "resource-promotion-source".into(),
                parent_revision_ids: Vec::new(),
                provider_revision: None,
                content_digest: Some(resource_content_digest.clone()),
                size_bytes: Some(resource_content.len() as u64),
                media_type: Some("text/plain".into()),
                observed_at: NOW.into(),
                created_by: serde_json::json!({"kind":"USER","principal_id":OWNER}),
            },
            EventDraft {
                event_id: "event-resource-promotion-source".into(),
                workspace_id: WORKSPACE.into(),
                entity_type: "Resource".into(),
                entity_id: "resource-promotion-source".into(),
                origin_runtime_id: "runtime-local".into(),
                entity_revision: 1,
                hlc_timestamp: NOW.into(),
                correlation_id: "correlation-resource-promotion-source".into(),
                causation_id: None,
                schema_version: 1,
                event_type: "resource.created.v1".into(),
                payload: serde_json::json!({
                    "resource_id":"resource-promotion-source",
                    "workspace_id":WORKSPACE,
                    "kind":"FILE",
                    "aggregate_version":1
                }),
                recorded_at: NOW.into(),
            },
            resource_content.to_vec(),
        )
        .expect("create the exact pinned source Resource");
    turn_create.message.resource_refs = serde_json::json!([pinned_input]);
    turn_create.message_event.payload["resource_refs"] = serde_json::json!([pinned_input]);
    turn_create.request.request_payload["resource_refs"] = serde_json::json!([pinned_input]);
    SqliteConversationStore::new(store.clone())
        .create_conversation_turn(turn_create)
        .expect("admit source USER message and turn");

    let answer = serde_json::json!([{"kind":"TEXT","text":"The answer is 42."}]);
    let author = serde_json::json!({"kind":"AGENT","agent_binding_id":"binding-turn"});
    let refs = serde_json::json!([]);
    let connection =
        Connection::open(state_database(&directory)).expect("inspect fixture database");
    connection.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    connection.execute(
        "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,agent_session_id,agent_binding_id,turn_id,content_json,resource_refs_json,source_channel_ref_json,created_at)
         VALUES (?1,?2,?3,'AGENT',NULL,?4,?5,?6,?7,NULL,?8)",
        rusqlite::params![AGENT_MESSAGE, CONVERSATION, canonical_string(&author), "binding-turn", TURN, canonical_string(&answer), canonical_string(&refs), NOW],
    ).expect("commit source AGENT message");
    connection.execute(
        "UPDATE conversation_turns SET status='COMPLETED', settled_at=?1, version=version+1 WHERE turn_id=?2 AND conversation_id=?3",
        rusqlite::params![NOW, TURN, CONVERSATION],
    ).expect("settle the exact source turn");
    let content_digest = digest(&canonical_json(&answer).unwrap());
    let payload = serde_json::json!({
        "message_id": AGENT_MESSAGE,
        "conversation_id": CONVERSATION,
        "author": author,
        "content_digest": content_digest,
        "resource_refs": refs,
    });
    let payload_json = canonical_string(&payload);
    let payload_digest = digest(payload_json.as_bytes());
    connection.execute(
        "INSERT INTO domain_events(event_id,workspace_id,entity_type,entity_id,origin_runtime_id,origin_sequence,entity_revision,hlc_timestamp,correlation_id,causation_id,schema_version,type,payload_json,aggregate_state_ref_json,recorded_at,payload_digest)
         SELECT ?1,?2,'Conversation',?3,'runtime-local',last_sequence+1,3,?4,'correlation-promotion',NULL,1,'conversation.message.added.v1',?5,'{}',?4,?6
         FROM workspace_origin_sequences WHERE workspace_id=?2 AND origin_runtime_id='runtime-local'",
        rusqlite::params!["event-agent-promotion", WORKSPACE, CONVERSATION, NOW, payload_json, payload_digest],
    ).expect("commit canonical source message event");
    connection.execute(
        "UPDATE workspace_origin_sequences SET last_sequence=last_sequence+1 WHERE workspace_id=?1 AND origin_runtime_id='runtime-local'",
        [WORKSPACE],
    ).expect("advance event sequence");
    drop(connection);

    let request_payload = serde_json::json!({
        "workspace_id": WORKSPACE,
        "conversation_id": CONVERSATION,
        "source_message_refs": [USER_MESSAGE, AGENT_MESSAGE],
        "objective": "Please summarize this.",
        "constraints": [], "non_goals": [], "input_refs": [pinned_input],
        "required_outputs": [], "acceptance_criteria": [], "approvals_required": [],
        "preferred_lead_agent_binding_id": "binding-turn",
        "placement_preference": "AUTO",
    });
    let created_by = serde_json::json!({"kind":"USER","principal_id":OWNER});
    let request_id = "promote-request-1";
    let commit = TaskCreateCommit {
        request: WorkspaceCreateRequest {
            principal_id: OWNER.into(),
            request_id: request_id.into(),
            request_payload: request_payload.clone(),
        },
        idempotency_payload: None,
        expected_coworker_version: None,
        routine_admission: None,
        automation_admission: None,
        automation_test_admission: None,
        task: TaskRecord {
            task_id: "task-from-conversation".into(),
            workspace_id: WORKSPACE.into(),
            conversation_id: Some(CONVERSATION.into()),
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
            version: 1,
        },
        initial_spec_revision: TaskSpecRevisionRecord {
            task_id: "task-from-conversation".into(),
            workspace_id: WORKSPACE.into(),
            revision: 1,
            parent_revisions: Vec::new(),
            objective: "Please summarize this.".into(),
            task_category: None,
            constraints: Vec::new(),
            non_goals: Vec::new(),
            input_refs: vec![pinned_input.clone()],
            workspace_instruction_revision: None,
            required_outputs: Vec::new(),
            acceptance_criteria: Vec::new(),
            approvals_required: Vec::new(),
            budget: None,
            delegation_budget_policy: None,
            lead_failover_policy: serde_json::json!({"mode":"DISABLED","triggers":[],"fallback_agent_binding_ids":[],"max_lead_changes":0}),
            deadline: None,
            source_message_refs: vec![USER_MESSAGE.into(), AGENT_MESSAGE.into()],
            placement_preference: serde_json::json!("AUTO"),
            preferred_lead_agent_binding_id: Some("binding-turn".into()),
            authored_by: created_by.clone(),
            created_at: NOW.into(),
            delegation_policy_snapshot: None,
        },
        event: EventDraft {
            event_id: "event-task-promotion".into(),
            workspace_id: WORKSPACE.into(),
            entity_type: "Task".into(),
            entity_id: "task-from-conversation".into(),
            origin_runtime_id: "runtime-local".into(),
            entity_revision: 1,
            hlc_timestamp: NOW.into(),
            correlation_id: "correlation-promotion-task".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "task.created.v1".into(),
            payload: serde_json::json!({"task_id":"task-from-conversation","conversation_id":CONVERSATION,
                "initial_spec_revision":1,"created_by":created_by,"origin_coworker_id":null,"origin_coworker_revision":null}),
            recorded_at: NOW.into(),
        },
    };

    let with_task_identity =
        |mut candidate: TaskCreateCommit, task_id: &str, event_id: &str, request_id: &str| {
            candidate.request.request_id = request_id.to_owned();
            candidate.task.task_id = task_id.to_owned();
            candidate.initial_spec_revision.task_id = task_id.to_owned();
            candidate.event.event_id = event_id.to_owned();
            candidate.event.entity_id = task_id.to_owned();
            candidate.event.payload["task_id"] = serde_json::json!(task_id);
            candidate
        };

    let with_source_pair = |mut candidate: TaskCreateCommit, source_refs: [&str; 2]| {
        let refs = serde_json::json!(source_refs);
        candidate.request.request_payload["source_message_refs"] = refs;
        candidate.initial_spec_revision.source_message_refs =
            source_refs.map(str::to_owned).to_vec();
        candidate
    };

    let missing_source = with_source_pair(
        with_task_identity(
            commit.clone(),
            "task-from-missing-source",
            "event-task-missing-source",
            "request-missing-source",
        ),
        ["message-does-not-exist", AGENT_MESSAGE],
    );
    assert!(
        matches!(store.create_task(missing_source), Err(StoreError::NotFound)),
        "a forged or missing source identity must not create a Task"
    );

    let duplicate_source = with_source_pair(
        with_task_identity(
            commit.clone(),
            "task-from-duplicate-source-ref",
            "event-task-duplicate-source-ref",
            "request-duplicate-source-ref",
        ),
        [USER_MESSAGE, USER_MESSAGE],
    );
    assert!(
        matches!(
            store.create_task(duplicate_source),
            Err(StoreError::Invalid(_))
        ),
        "a duplicate source identity must not create a Task"
    );

    let forged_user_author = serde_json::json!({"kind":"USER","principal_id":"other-owner"});
    let original_user_author = serde_json::json!({"kind":"USER","principal_id":OWNER});
    let source_event_read =
        Connection::open(state_database(&directory)).expect("inspect source prompt event");
    let original_user_event_json: String = source_event_read
        .query_row(
            "SELECT payload_json FROM domain_events WHERE workspace_id=?1 AND entity_type='Conversation' AND entity_id=?2 AND type='conversation.message.added.v1' AND json_extract(payload_json,'$.message_id')=?3",
            rusqlite::params![WORKSPACE, CONVERSATION, USER_MESSAGE],
            |row| row.get(0),
        )
        .expect("load source prompt event");
    drop(source_event_read);
    let mut forged_user_event: serde_json::Value =
        serde_json::from_str(&original_user_event_json).expect("parse source prompt event");
    forged_user_event["author"] = forged_user_author.clone();
    let forged_user_event_json = canonical_string(&forged_user_event);
    let forged_user_event_digest = digest(forged_user_event_json.as_bytes());
    let forge_owner = Connection::open(state_database(&directory)).expect("forge source author");
    forge_owner
        .execute(
            "UPDATE conversation_messages SET author_json=?1 WHERE message_id=?2",
            rusqlite::params![canonical_string(&forged_user_author), USER_MESSAGE],
        )
        .expect("change source prompt author");
    forge_owner
        .execute(
            "UPDATE domain_events SET payload_json=?1,payload_digest=?2 WHERE workspace_id=?3 AND entity_type='Conversation' AND entity_id=?4 AND type='conversation.message.added.v1' AND json_extract(payload_json,'$.message_id')=?5",
            rusqlite::params![forged_user_event_json, forged_user_event_digest, WORKSPACE, CONVERSATION, USER_MESSAGE],
        )
        .expect("keep the forged source event internally consistent");
    drop(forge_owner);
    let forged_owner = with_task_identity(
        commit.clone(),
        "task-from-forged-owner",
        "event-task-forged-owner",
        "request-forged-owner",
    );
    assert!(
        matches!(store.create_task(forged_owner), Err(StoreError::Invalid(_))),
        "a source prompt authored by another principal must not create a Task"
    );
    let restore_user_author =
        Connection::open(state_database(&directory)).expect("restore source author and event");
    restore_user_author
        .execute(
            "UPDATE conversation_messages SET author_json=?1 WHERE message_id=?2",
            rusqlite::params![canonical_string(&original_user_author), USER_MESSAGE],
        )
        .expect("restore source prompt author");
    let original_user_event_digest = digest(original_user_event_json.as_bytes());
    restore_user_author
        .execute(
            "UPDATE domain_events SET payload_json=?1,payload_digest=?2 WHERE workspace_id=?3 AND entity_type='Conversation' AND entity_id=?4 AND type='conversation.message.added.v1' AND json_extract(payload_json,'$.message_id')=?5",
            rusqlite::params![original_user_event_json, original_user_event_digest, WORKSPACE, CONVERSATION, USER_MESSAGE],
        )
        .expect("restore canonical source prompt event");
    drop(restore_user_author);

    let mismatched_turn = Connection::open(state_database(&directory)).expect("change source turn");
    mismatched_turn
        .execute(
            "UPDATE conversation_messages SET turn_id='turn-other' WHERE message_id=?1",
            [AGENT_MESSAGE],
        )
        .expect("move the reply to a different turn");
    drop(mismatched_turn);
    let cross_turn = with_task_identity(
        commit.clone(),
        "task-from-cross-turn-source",
        "event-task-cross-turn-source",
        "request-cross-turn-source",
    );
    assert!(
        matches!(store.create_task(cross_turn), Err(StoreError::Invalid(_))),
        "a USER prompt and AGENT reply from different turns must not create a Task"
    );
    let restore_turn = Connection::open(state_database(&directory)).expect("restore source turn");
    restore_turn
        .execute(
            "UPDATE conversation_messages SET turn_id=?1 WHERE message_id=?2",
            rusqlite::params![TURN, AGENT_MESSAGE],
        )
        .expect("restore the exact source turn");
    drop(restore_turn);

    service(store.clone())
        .create(CreateWorkspace {
            workspace_id: "workspace-promotion-foreign".into(),
            name: "Foreign promotion workspace".into(),
            owner_principal_id: OWNER.into(),
            event: context("event-create-promotion-foreign", 1),
        })
        .expect("create a separate Workspace for cross-boundary denial");
    let alternate_conversations =
        Connection::open(state_database(&directory)).expect("create alternate Conversations");
    alternate_conversations
        .execute_batch(
            "INSERT INTO conversations(conversation_id,workspace_id,title,active_agent_binding_id,created_at,version)
                 VALUES('conversation-promotion-other','workspace-turn',NULL,NULL,'2026-10-09T12:00:01Z',1);
             INSERT INTO conversations(conversation_id,workspace_id,title,active_agent_binding_id,created_at,version)
                 VALUES('conversation-promotion-foreign','workspace-promotion-foreign',NULL,NULL,'2026-10-09T12:00:01Z',1);",
        )
        .expect("create same-Workspace and foreign-Workspace Conversations");
    drop(alternate_conversations);

    for (conversation_id, task_id, request_id) in [
        (
            "conversation-promotion-other",
            "task-from-cross-conversation-source",
            "request-cross-conversation-source",
        ),
        (
            "conversation-promotion-foreign",
            "task-from-cross-workspace-source",
            "request-cross-workspace-source",
        ),
    ] {
        let move_source = Connection::open(state_database(&directory))
            .expect("move source reply to an alternate Conversation");
        move_source
            .execute(
                "UPDATE conversation_messages SET conversation_id=?1 WHERE message_id=?2",
                rusqlite::params![conversation_id, AGENT_MESSAGE],
            )
            .expect("move the source reply across its declared boundary");
        drop(move_source);
        let candidate = with_task_identity(
            commit.clone(),
            task_id,
            &format!("event-{request_id}"),
            request_id,
        );
        assert!(
            matches!(store.create_task(candidate), Err(StoreError::NotFound)),
            "a reply from another Conversation or Workspace must not create a Task"
        );
        let restore_source =
            Connection::open(state_database(&directory)).expect("restore source Conversation");
        restore_source
            .execute(
                "UPDATE conversation_messages SET conversation_id=?1 WHERE message_id=?2",
                rusqlite::params![CONVERSATION, AGENT_MESSAGE],
            )
            .expect("restore the source reply Conversation");
        drop(restore_source);
    }

    let connection = Connection::open(state_database(&directory)).expect("inspect rejected Tasks");
    let rejected_tasks: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE task_id LIKE 'task-from-%'",
            [],
            |row| row.get(0),
        )
        .expect("count rejected promotion Tasks");
    assert_eq!(
        rejected_tasks, 0,
        "every invalid source lineage must roll back Task creation"
    );
    drop(connection);

    let created = store
        .create_task(commit.clone())
        .expect("completed committed reply promotes to READY Task");
    assert_eq!(
        created.view.task.conversation_id.as_deref(),
        Some(CONVERSATION)
    );
    assert_eq!(
        created.view.current_spec_revision.source_message_refs,
        [USER_MESSAGE, AGENT_MESSAGE]
    );
    assert_eq!(created.event.payload["conversation_id"], CONVERSATION);
    assert_eq!(created.view.task.status, "READY");

    let connection = Connection::open(state_database(&directory)).expect("inspect Task admission");
    let (tasks, attempts, plans): (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM tasks WHERE task_id='task-from-conversation'),
                (SELECT COUNT(*) FROM attempts WHERE task_id='task-from-conversation'),
                (SELECT COUNT(*) FROM plan_revisions WHERE task_id='task-from-conversation')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("count Task and execution state");
    assert_eq!((tasks, attempts, plans), (1, 0, 0));
    drop(connection);

    let mut unpinned_input = with_task_identity(
        commit.clone(),
        "task-from-unpinned-input",
        "event-task-unpinned-input",
        "request-unpinned-input",
    );
    let forged_input = serde_json::json!({
        "workspace_id": WORKSPACE,
        "resource_id": "resource-not-on-source-prompt",
        "revision_id": "revision-unrelated",
    });
    unpinned_input.request.request_payload["input_refs"] = serde_json::json!([forged_input]);
    unpinned_input.initial_spec_revision.input_refs =
        vec![unpinned_input.request.request_payload["input_refs"][0].clone()];
    let error = store
        .create_task(unpinned_input)
        .expect_err("Task inputs cannot be added outside the exact source USER message pins");
    assert!(
        matches!(error, StoreError::Invalid(_)),
        "unexpected unpinned-input failure: {error:?}"
    );

    let mut reversed_pair = with_task_identity(
        commit.clone(),
        "task-from-reversed-pair",
        "event-task-reversed-pair",
        "request-reversed-pair",
    );
    reversed_pair.request.request_payload["source_message_refs"] =
        serde_json::json!([AGENT_MESSAGE, USER_MESSAGE]);
    reversed_pair.initial_spec_revision.source_message_refs =
        vec![AGENT_MESSAGE.into(), USER_MESSAGE.into()];
    let error = store
        .create_task(reversed_pair)
        .expect_err("source order must be USER then AGENT");
    assert!(
        matches!(error, StoreError::Invalid(_)),
        "unexpected reversed-source failure: {error:?}"
    );

    let changed_source_state =
        Connection::open(state_database(&directory)).expect("change source after commit");
    changed_source_state
        .execute(
            "UPDATE conversation_turns SET status='FAILED' WHERE turn_id=?1",
            [TURN],
        )
        .unwrap();
    drop(changed_source_state);
    assert_eq!(
        store
            .create_task(commit.clone())
            .expect("exact replay precedes source revalidation"),
        created
    );
    let incomplete_turn = with_task_identity(
        commit.clone(),
        "task-from-incomplete-turn",
        "event-task-incomplete-turn",
        "request-incomplete-turn",
    );
    let error = store
        .create_task(incomplete_turn)
        .expect_err("fresh promotion requires a completed source turn");
    assert!(
        matches!(error, StoreError::Invalid(_)),
        "unexpected incomplete-turn failure: {error:?}"
    );

    let connection =
        Connection::open(state_database(&directory)).expect("restore completed source turn");
    connection
        .execute(
            "UPDATE conversation_turns SET status='COMPLETED' WHERE turn_id=?1",
            [TURN],
        )
        .unwrap();
    connection.execute(
        "INSERT INTO domain_events(event_id,workspace_id,entity_type,entity_id,origin_runtime_id,origin_sequence,entity_revision,hlc_timestamp,correlation_id,causation_id,schema_version,type,payload_json,aggregate_state_ref_json,recorded_at,payload_digest)
         SELECT 'event-agent-promotion-duplicate',d.workspace_id,d.entity_type,d.entity_id,d.origin_runtime_id,s.last_sequence+1,d.entity_revision+1,d.hlc_timestamp,'correlation-duplicate',NULL,d.schema_version,d.type,d.payload_json,d.aggregate_state_ref_json,d.recorded_at,d.payload_digest
           FROM domain_events d CROSS JOIN workspace_origin_sequences s
          WHERE d.event_id='event-agent-promotion' AND s.workspace_id=?1 AND s.origin_runtime_id='runtime-local'",
        [WORKSPACE],
    ).expect("insert a duplicate source append event");
    connection.execute(
        "UPDATE workspace_origin_sequences SET last_sequence=last_sequence+1 WHERE workspace_id=?1 AND origin_runtime_id='runtime-local'",
        [WORKSPACE],
    ).expect("advance duplicated event sequence");
    drop(connection);

    let duplicated_source = with_task_identity(
        commit,
        "task-from-duplicate-source",
        "event-task-duplicate-source",
        "promote-request-with-duplicate-source-event",
    );
    let error = store
        .create_task(duplicated_source)
        .expect_err("ambiguous source event lineage must be refused");
    assert!(
        matches!(error, StoreError::Invalid(_)),
        "unexpected duplicate-source failure: {error:?}"
    );
}

#[cfg(windows)]
mod workspace_root_lifecycle_windows_tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use domain_workspace::{
        AddWorkspaceRoot, ChangeWorkspaceRootStatus, CreateWorkspace, EventContext,
        RevokeWorkspaceRoot, WorkspaceRootService, WorkspaceService,
    };
    use sha2::{Digest, Sha256};
    use std::{sync::Arc, time::Duration};
    use storage_core::{
        DeviceIdentityRecord, LocalFileIdentityBindingRecord,
        RuntimeIncarnationLocalObservationRecord, RuntimeIncarnationRecord,
        RuntimeIncarnationStateUpdate, RuntimeLifecycleStore, RuntimeRecord,
        RuntimeWorkspaceBindingStore, WorkspaceCreateRequest, WorkspaceRootStatusAction,
        WorkspaceRootStore,
    };

    const OWNER: &str = "windows-root-lifecycle-owner";
    const WORKSPACE: &str = "windows-root-lifecycle-workspace";
    const ROOT: &str = "windows-root-lifecycle-root";
    const RUNTIME: &str = "windows-root-lifecycle-runtime";
    const INCARNATION: &str = "windows-root-lifecycle-incarnation";
    const NOW: &str = "2026-11-15T10:00:00Z";

    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([31_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob(
                    "unknown Windows lifecycle test key".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    struct Fixture {
        database_directory: tempfile::TempDir,
        _root_directory: tempfile::TempDir,
        store: SqliteWorkspaceStore,
    }

    impl Fixture {
        fn connection(&self) -> rusqlite::Connection {
            rusqlite::Connection::open(
                self.database_directory
                    .path()
                    .join("state")
                    .join("state.sqlite3"),
            )
            .expect("inspect SQLite")
        }
    }

    fn event(id: &str) -> EventContext {
        EventContext {
            event_id: id.to_owned(),
            origin_runtime_id: RUNTIME.to_owned(),
            hlc_timestamp: NOW.to_owned(),
            correlation_id: format!("correlation-{id}"),
            causation_id: None,
            recorded_at: NOW.to_owned(),
        }
    }

    fn fixture() -> Fixture {
        let database_directory = tempfile::tempdir().expect("temporary SQLite directory");
        let root_directory = tempfile::tempdir().expect("real Windows root directory");
        let store = SqliteWorkspaceStore::open(
            database_directory
                .path()
                .join("state")
                .join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                database_directory.path().join("blobs"),
                TestKeys,
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(1),
            },
        )
        .expect("SQLite store opens");

        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: WORKSPACE.to_owned(),
                name: "Windows root lifecycle test".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: event("workspace-created"),
            })
            .expect("Workspace is created");

        let public_key = [23_u8; 32];
        store
            .register_local_incarnation(
                RuntimeRecord {
                    runtime_id: RUNTIME.to_owned(),
                    device_identity: DeviceIdentityRecord {
                        device_id: format!(
                            "ed25519-sha256:{}",
                            hex::encode(Sha256::digest(public_key))
                        ),
                        public_key: format!("ed25519:{}", hex::encode(public_key)),
                        key_version: 1,
                        issued_at: NOW.to_owned(),
                        display_name: None,
                    },
                    runtime_version: "0.1.0-windows-root-test".to_owned(),
                    platform: "windows".to_owned(),
                    architecture: "x86_64".to_owned(),
                    roles: vec!["OPERATOR_ENDPOINT".to_owned()],
                    trust_zone: "PERSONAL_DEVICE".to_owned(),
                    availability: "RECOVERING".to_owned(),
                    startup_policy: "MANUAL".to_owned(),
                    current_incarnation_id: INCARNATION.to_owned(),
                    resource_capacity: serde_json::json!({"sampled_at": NOW}),
                    last_seen: NOW.to_owned(),
                },
                RuntimeIncarnationRecord {
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    runtime_id: RUNTIME.to_owned(),
                    process_started_at: NOW.to_owned(),
                    litecowork_version: "0.1.0-windows-root-test".to_owned(),
                    recovered_from_unclean_shutdown: false,
                    recovery_state: "RECOVERING".to_owned(),
                    ready_at: None,
                    stopped_at: None,
                    version: 1,
                },
                RuntimeIncarnationLocalObservationRecord {
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    os_boot_id: Some("windows-root-test-boot".to_owned()),
                    observed_at: NOW.to_owned(),
                },
            )
            .expect("local Runtime registers");
        store
            .transition_local_incarnation(RuntimeIncarnationStateUpdate {
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                expected_version: 1,
                recovery_state: "DEGRADED".to_owned(),
                availability: "DEGRADED".to_owned(),
                observed_at: NOW.to_owned(),
                stopped_at: None,
            })
            .expect("Runtime becomes available for local work");
        store
            .enroll_local_runtime(storage_core::LocalRuntimeWorkspaceEnrollmentRequest {
                request: WorkspaceCreateRequest {
                    principal_id: OWNER.to_owned(),
                    request_id: "windows-root-runtime-enrollment".to_owned(),
                    request_payload: serde_json::json!({"workspace_id": WORKSPACE}),
                },
                expected_workspace_version: 1,
                runtime_workspace_binding_id: "windows-root-runtime-binding".to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                workspace_id: WORKSPACE.to_owned(),
                now: NOW.to_owned(),
                correlation_id: "windows-root-enrollment-correlation".to_owned(),
            })
            .expect("Runtime enrolls in Workspace");

        let root_path = std::fs::canonicalize(root_directory.path())
            .expect("canonicalize real Windows test directory");
        let root_path = root_path.to_string_lossy();
        let root_path = root_path
            .strip_prefix(r"\\?\")
            .unwrap_or(&root_path)
            .replace('/', "\\");
        let locator_bytes = root_path
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let marker = b"windows-root-lifecycle-test-identity";
        let identity_digest = format!("sha256:{}", hex::encode(Sha256::digest(marker)));
        let file_identity_digest = hex::encode(Sha256::digest(marker));
        WorkspaceRootService::new(store.clone())
            .add_root(AddWorkspaceRoot {
                workspace_id: WORKSPACE.to_owned(),
                expected_workspace_version: 1,
                principal_id: OWNER.to_owned(),
                request_id: "windows-root-create".to_owned(),
                resource_id: "windows-root-resource".to_owned(),
                identity_digest: identity_digest.clone(),
                file_identity: serde_json::json!({
                    "filesystem_instance_id": format!("sha256:{file_identity_digest}"),
                    "volume_id": null,
                    "file_id": format!("sha256:{file_identity_digest}"),
                    "generation": null,
                    "platform_kind": "WINDOWS_VOLUME_FILE_ID_128",
                }),
                location_id: "windows-root-location".to_owned(),
                locator_ref_id: "windows-root-locator-ref".to_owned(),
                workspace_root_id: ROOT.to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                private_locator: format!(
                    "windows-path-u16le-b64:{}",
                    URL_SAFE_NO_PAD.encode(locator_bytes)
                ),
                file_identity_binding: LocalFileIdentityBindingRecord {
                    location_id: "windows-root-location".to_owned(),
                    runtime_id: RUNTIME.to_owned(),
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    raw_filesystem_instance_id: "0123456789abcdef".to_owned(),
                    raw_volume_id: None,
                    raw_file_id: "0123456789abcdef0123456789abcdef".to_owned(),
                    raw_generation: None,
                    platform_kind: "WINDOWS_VOLUME_FILE_ID_128".to_owned(),
                    observed_at: NOW.to_owned(),
                },
                display_name: "Windows lifecycle root".to_owned(),
                watch_policy: "METADATA".to_owned(),
                replication_policy: "NONE".to_owned(),
                event: event("root-created"),
            })
            .expect("WorkspaceRoot is created with a canonical Windows locator");

        Fixture {
            database_directory,
            _root_directory: root_directory,
            store,
        }
    }

    fn status_change(
        action: WorkspaceRootStatusAction,
        request_id: &str,
        expected_version: u64,
    ) -> ChangeWorkspaceRootStatus {
        ChangeWorkspaceRootStatus {
            workspace_id: WORKSPACE.to_owned(),
            workspace_root_id: ROOT.to_owned(),
            principal_id: OWNER.to_owned(),
            request_id: request_id.to_owned(),
            expected_version,
            action,
            runtime_id: None,
            runtime_incarnation_id: None,
            event: event(&format!("event-{request_id}")),
        }
    }

    #[test]
    fn workspace_root_lifecycle_windows_pause_fences_and_stale_version_loses() {
        let fixture = fixture();
        let service = WorkspaceRootService::new(fixture.store.clone());
        let paused = service
            .change_root_status(status_change(WorkspaceRootStatusAction::Pause, "pause", 1))
            .expect("pause commits");
        assert_eq!(
            (paused.root.status.as_str(), paused.root.version),
            ("PAUSED", 2)
        );
        assert!(
            fixture
                .store
                .get_workspace_root_scan_candidate(OWNER, WORKSPACE, ROOT, RUNTIME, INCARNATION)
                .expect("read scan candidate")
                .is_none()
        );
        assert!(matches!(
            service
                .change_root_status(status_change(
                    WorkspaceRootStatusAction::Pause,
                    "stale-pause",
                    1
                ))
                .expect_err("stale pause must conflict"),
            StoreError::Conflict {
                expected: Some(1),
                actual: Some(2)
            }
        ));
    }

    #[test]
    fn workspace_root_lifecycle_windows_revoke_deletes_bindings_and_is_terminal() {
        let fixture = fixture();
        let revoked = WorkspaceRootService::new(fixture.store.clone())
            .revoke_root(RevokeWorkspaceRoot {
                workspace_id: WORKSPACE.to_owned(),
                workspace_root_id: ROOT.to_owned(),
                principal_id: OWNER.to_owned(),
                request_id: "revoke".to_owned(),
                expected_version: 1,
                event: event("event-revoke"),
            })
            .expect("revoke commits");
        assert_eq!(revoked.root.status, "REVOKED");

        let connection = fixture.connection();
        for table in ["resource_location_bindings", "file_identity_bindings"] {
            let count: i64 = connection
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE location_id=?1"),
                    ["windows-root-location"],
                    |row| row.get(0),
                )
                .expect("read private binding count");
            assert_eq!(count, 0, "{table} is removed during revoke");
        }

        let mut resume = status_change(WorkspaceRootStatusAction::Resume, "resume", 2);
        resume.runtime_id = Some(RUNTIME.to_owned());
        resume.runtime_incarnation_id = Some(INCARNATION.to_owned());
        assert!(
            WorkspaceRootService::new(fixture.store.clone())
                .change_root_status(resume)
                .is_err()
        );
        assert_eq!(
            fixture
                .store
                .get_workspace_root(WORKSPACE, ROOT)
                .expect("read root")
                .expect("root remains durable")
                .status,
            "REVOKED"
        );
    }

    #[test]
    fn workspace_root_lifecycle_windows_replays_and_hides_foreign_owner() {
        let fixture = fixture();
        let service = WorkspaceRootService::new(fixture.store.clone());
        let first = service
            .change_root_status(status_change(
                WorkspaceRootStatusAction::Pause,
                "pause-key",
                1,
            ))
            .expect("pause commits");
        let replay = service
            .change_root_status(status_change(
                WorkspaceRootStatusAction::Pause,
                "pause-key",
                1,
            ))
            .expect("identical replay returns receipt");
        assert_eq!(
            (replay.root.status.as_str(), replay.root.version),
            ("PAUSED", 2)
        );
        assert_eq!(replay, first);
        assert!(
            service
                .change_root_status(status_change(
                    WorkspaceRootStatusAction::Resume,
                    "pause-key",
                    1
                ))
                .is_err()
        );

        let mut foreign = status_change(WorkspaceRootStatusAction::Pause, "foreign", 2);
        foreign.principal_id = "foreign-owner".to_owned();
        assert_eq!(
            service
                .change_root_status(foreign)
                .expect_err("foreign owner is hidden"),
            StoreError::NotFound
        );
    }
}

/// Removes the v28-v32 objects and receipts so a fixture can return to the v27 boundary.
pub(crate) const DOWNGRADE_V29_TO_V27_SQL: &str =
    "DROP TABLE IF EXISTS conversation_owner_side_notes;
             DROP TABLE IF EXISTS conversation_control_events;
             DELETE FROM schema_migrations WHERE version = 32;
             DROP TABLE IF EXISTS conversation_history_state;
             DELETE FROM schema_migrations WHERE version = 31;
             DROP TRIGGER IF EXISTS conversation_turn_activity_record_immutable_update;
             DROP TABLE IF EXISTS conversation_turn_activity_records;
             DELETE FROM schema_migrations WHERE version = 30;
             DROP TRIGGER IF EXISTS conversation_turn_single_flight_insert;
             DROP TRIGGER IF EXISTS conversation_turn_single_flight_reopen;
             DROP TRIGGER IF EXISTS conversation_dispatch_intent_state_guard;
             DROP TRIGGER IF EXISTS conversation_dispatch_intent_no_delete;
             DROP TRIGGER IF EXISTS conversation_response_commit_immutable_update;
             DROP TRIGGER IF EXISTS conversation_response_commit_immutable_delete;
             DROP TRIGGER IF EXISTS conversation_turn_usage_record_immutable_update;
             DROP TRIGGER IF EXISTS conversation_turn_usage_record_immutable_delete;
             DROP TABLE IF EXISTS conversation_dispatch_intents;
             DROP TABLE IF EXISTS conversation_response_commits;
             DROP TABLE IF EXISTS conversation_turn_usage_records;
             DELETE FROM schema_migrations WHERE version = 29;
             DROP TRIGGER IF EXISTS task_spec_delegation_policy_snapshot_guard;
             DROP TRIGGER IF EXISTS coworker_revision_delegation_source_guard;
             DROP TRIGGER IF EXISTS workspace_delegation_settings_head_guard;
             DROP TRIGGER IF EXISTS workspace_delegation_settings_default_on_insert;
             DROP TRIGGER IF EXISTS workspace_delegation_settings_head_insert_guard;
             DROP TRIGGER IF EXISTS workspace_delegation_settings_revision_immutable_delete;
             DROP TRIGGER IF EXISTS workspace_delegation_settings_revision_immutable_update;
             DROP TRIGGER IF EXISTS workspace_delegation_settings_revision_insert_guard;
             DROP TABLE IF EXISTS workspace_delegation_settings_revisions;
             ALTER TABLE workspaces DROP COLUMN current_delegation_settings_revision;
             ALTER TABLE coworker_revisions DROP COLUMN delegation_policy_source;
             ALTER TABLE task_spec_revisions DROP COLUMN delegation_policy_snapshot_json;
             ALTER TABLE delegation_profile_revisions DROP COLUMN worker_model_selection_policy;
             DELETE FROM schema_migrations WHERE version = 28;";

fn schema_definition<'a>(source: &'a str, start_marker: &str, end_marker: &str) -> &'a str {
    let start = source
        .find(start_marker)
        .expect("baseline schema contains the requested definition");
    let tail = &source[start..];
    let end = tail
        .find(end_marker)
        .expect("baseline schema definition has its closing marker")
        + end_marker.len();
    &tail[..end]
}

/// Restore the v32 AgentSession table shape and its attached objects before a
/// historical migration fixture lowers its user_version below v32. SQLite's
/// DROP COLUMN rewrites table SQL, so dropping only the v33 column cannot
/// recreate the exact v32 fingerprint used by the production migration guard.
pub(crate) fn downgrade_v33_to_v32_for_test(connection: &Connection) {
    let environment_bindings: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM agent_sessions WHERE environment_id IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .expect("inspect fixture AgentSession Environment bindings");
    assert_eq!(
        environment_bindings, 0,
        "historical migration fixtures must not discard a public Environment binding"
    );

    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("disable foreign keys while replacing the test fixture table");

    let current_version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read current user_version before historical downgrade");

    let views: Vec<(String, String)> = connection
        .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'view' ORDER BY name")
        .expect("prepare schema view snapshot")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query schema views")
        .collect::<Result<_, _>>()
        .expect("collect schema views");
    for (name, _) in &views {
        let quoted_name = name.replace('"', "\"\"");
        connection
            .execute_batch(&format!("DROP VIEW \"{quoted_name}\";"))
            .expect("temporarily remove views while reverting historical schema versions");
    }

    if current_version >= 41 {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS pending_plan_proposals_no_delete;
                 DROP TRIGGER IF EXISTS pending_plan_proposals_consume_only;
                 DROP TRIGGER IF EXISTS pending_plan_proposals_workspace_match;
                 DROP INDEX IF EXISTS idx_pending_plan_proposals_expiry;
                 DROP TABLE IF EXISTS pending_plan_proposals;",
            )
            .expect("drop v41 pending_plan_proposals objects");
    }

    if current_version >= 40 {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS artifact_export_receipts_no_delete;
                 DROP TRIGGER IF EXISTS artifact_export_receipts_immutable;
                 DROP TRIGGER IF EXISTS artifact_export_receipts_workspace_match;
                 DROP TRIGGER IF EXISTS guard_artifact_conversation_origin_pair;
                 DROP TRIGGER IF EXISTS guard_artifact_conversation_origin_pair_insert;
                 DROP INDEX IF EXISTS idx_artifact_export_receipts_artifact;
                 DROP INDEX IF EXISTS idx_artifacts_conversation_origin;
                 DROP TABLE IF EXISTS artifact_export_receipts;",
            )
            .expect("drop v40 artifact export receipts and conversation-origin objects");
        let artifact_indexes: Vec<(String, String)> = connection
            .prepare(
                "SELECT name, sql FROM sqlite_master
                 WHERE type = 'index' AND tbl_name = 'artifacts' AND sql IS NOT NULL
                 ORDER BY name",
            )
            .expect("prepare artifacts index snapshot")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query artifacts indexes")
            .collect::<Result<_, _>>()
            .expect("collect artifacts indexes");
        let artifact_triggers: Vec<(String, String)> = connection
            .prepare(
                "SELECT name, sql FROM sqlite_master
                 WHERE type = 'trigger' AND lower(sql) LIKE '%artifacts%'
                 ORDER BY name",
            )
            .expect("prepare artifacts trigger snapshot")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query artifacts triggers")
            .collect::<Result<_, _>>()
            .expect("collect artifacts triggers");
        for (name, _) in &artifact_triggers {
            let quoted_name = name.replace('"', "\"\"");
            connection
                .execute_batch(&format!("DROP TRIGGER \"{quoted_name}\";"))
                .expect("temporarily remove triggers that reference artifacts");
        }
        let v1_artifacts_sql = schema_definition(SQLITE_V1_DDL, "CREATE TABLE artifacts (", "\n);");
        connection
            .execute_batch(
                "CREATE TABLE artifacts_restore_backup AS SELECT * FROM artifacts;
                 DROP TABLE artifacts;",
            )
            .expect("preserve artifacts fixture rows before replacing the table");
        connection
            .execute_batch(v1_artifacts_sql)
            .expect("create the exact pre-v40 artifacts table shape");
        connection
            .execute_batch(
                "INSERT INTO artifacts (
                     artifact_id, workspace_id, resource_id, task_id, kind,
                     display_name, current_version, library_status, created_at, version
                 )
                 SELECT artifact_id, workspace_id, resource_id, task_id, kind,
                        display_name, current_version, library_status, created_at, version
                 FROM artifacts_restore_backup;
                 DROP TABLE artifacts_restore_backup;",
            )
            .expect("restore artifacts fixture rows into the pre-v40 table");
        for (_, sql) in artifact_indexes {
            connection
                .execute_batch(&sql)
                .expect("restore a pre-v40 artifacts index");
        }
        for (_, sql) in artifact_triggers {
            connection
                .execute_batch(&sql)
                .expect("restore a pre-v40 artifacts trigger");
        }
    }

    if current_version >= 39 {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS context_attachments_no_delete;
                 DROP TRIGGER IF EXISTS context_attachments_immutable;
                 DROP INDEX IF EXISTS idx_context_attachments_receipt;
                 DROP INDEX IF EXISTS idx_context_attachments_resource;
                 DROP INDEX IF EXISTS idx_context_attachments_turn;
                 DROP TABLE IF EXISTS context_attachments;
                 DROP TRIGGER IF EXISTS retrieval_receipts_no_delete;
                 DROP TRIGGER IF EXISTS retrieval_receipts_immutable;
                 DROP INDEX IF EXISTS idx_retrieval_receipts_turn;
                 DROP TABLE IF EXISTS retrieval_receipts;",
            )
            .expect("drop v39 retrieval_receipts and context_attachments objects");
    }

    if current_version >= 38 {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS capability_invocation_dispatch_requires_consumed_approval;",
            )
            .expect("drop v38 capability_invocation_dispatch_requires_consumed_approval trigger");
        connection
            .execute_batch(schema_definition(
                SQLITE_V26_DDL,
                "CREATE TRIGGER capability_invocation_dispatch_requires_consumed_approval",
                "\nEND;",
            ))
            .expect("restore pre-v38 capability_invocation_dispatch_requires_consumed_approval trigger");
    }

    if current_version >= 37 {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS auth_attempt_no_delete;
                 DROP TRIGGER IF EXISTS auth_attempt_identity_immutable;
                 DROP TRIGGER IF EXISTS auth_attempt_version_guard;
                 DROP TRIGGER IF EXISTS auth_attempt_initial_version_guard;
                 DROP INDEX IF EXISTS idx_auth_attempts_cleanup;
                 DROP INDEX IF EXISTS idx_auth_attempts_workspace_state;
                 DROP TABLE IF EXISTS auth_attempts;
                 DROP INDEX IF EXISTS idx_connections_workspace_status;",
            )
            .expect("drop v37 auth_attempts and connections index");
        let connection_indexes: Vec<(String, String)> = connection
            .prepare(
                "SELECT name, sql FROM sqlite_master
                 WHERE type = 'index' AND tbl_name = 'connections' AND sql IS NOT NULL
                 ORDER BY name",
            )
            .expect("prepare connections index snapshot")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query connections indexes")
            .collect::<Result<_, _>>()
            .expect("collect connections indexes");
        let connection_triggers: Vec<(String, String)> = connection
            .prepare(
                "SELECT name, sql FROM sqlite_master
                 WHERE type = 'trigger' AND lower(sql) LIKE '%connections%'
                 ORDER BY name",
            )
            .expect("prepare connections trigger snapshot")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query connections triggers")
            .collect::<Result<_, _>>()
            .expect("collect connections triggers");
        for (name, _) in &connection_triggers {
            let quoted_name = name.replace('"', "\"\"");
            connection
                .execute_batch(&format!("DROP TRIGGER \"{quoted_name}\";"))
                .expect("temporarily remove triggers that reference connections");
        }
        let v1_connections_sql =
            schema_definition(SQLITE_V1_DDL, "CREATE TABLE connections (", "\n);");
        connection
            .execute_batch(
                "CREATE TABLE connections_restore_backup AS SELECT * FROM connections;
                 DROP TABLE connections;",
            )
            .expect("preserve connections fixture rows before replacing the table");
        connection
            .execute_batch(v1_connections_sql)
            .expect("create the exact pre-v37 connections table shape");
        connection
            .execute_batch(
                "INSERT INTO connections (
                     connection_id, workspace_id, external_provider_ref, account_ref,
                     secret_refs_json, status, created_at, updated_at, version
                 )
                 SELECT connection_id, workspace_id, external_provider_ref, account_ref,
                        secret_refs_json, status, created_at, updated_at, version
                 FROM connections_restore_backup;
                 DROP TABLE connections_restore_backup;",
            )
            .expect("restore connections fixture rows into the pre-v37 table");
        for (_, sql) in connection_indexes {
            connection
                .execute_batch(&sql)
                .expect("restore a pre-v37 connections index");
        }
        for (_, sql) in connection_triggers {
            connection
                .execute_batch(&sql)
                .expect("restore a pre-v37 connections trigger");
        }
    }

    if current_version >= 36 {
        connection
            .execute_batch("DROP TABLE IF EXISTS agent_credential_submission_receipts;")
            .expect("drop v36 agent_credential_submission_receipts table");
    }

    if current_version >= 35 {
        connection
            .execute_batch(
                "DROP INDEX IF EXISTS agent_auth_observations_current_scope;
                 DROP TABLE IF EXISTS agent_auth_observations;",
            )
            .expect("drop v35 agent_auth_observations objects");
    }

    if current_version >= 34 {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS task_spec_delegation_policy_snapshot_immutable;
                 DROP TRIGGER IF EXISTS task_spec_delegation_policy_snapshot_guard;",
            )
            .expect("drop v34 task_spec_delegation_policy_snapshot triggers");
        connection
            .execute_batch(schema_definition(
                SQLITE_V28_DDL,
                "CREATE TRIGGER task_spec_delegation_policy_snapshot_guard",
                "\nEND;",
            ))
            .expect("restore v28 task_spec_delegation_policy_snapshot_guard trigger");
    }

    let indexes: Vec<(String, String)> = connection
        .prepare(
            "SELECT name, sql FROM sqlite_master
             WHERE type = 'index' AND tbl_name = 'agent_sessions' AND sql IS NOT NULL
             ORDER BY name",
        )
        .expect("prepare AgentSession index snapshot")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query AgentSession indexes")
        .collect::<Result<_, _>>()
        .expect("collect AgentSession indexes");
    let triggers: Vec<(String, String)> = connection
        .prepare(
            "SELECT name, sql FROM sqlite_master
             WHERE type = 'trigger' AND lower(sql) LIKE '%agent_sessions%'
             ORDER BY name",
        )
        .expect("prepare AgentSession trigger snapshot")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query AgentSession triggers")
        .collect::<Result<_, _>>()
        .expect("collect AgentSession triggers");
    for (name, _) in &triggers {
        let quoted_name = name.replace('"', "\"\"");
        connection
            .execute_batch(&format!("DROP TRIGGER \"{quoted_name}\";"))
            .expect("temporarily remove triggers that reference AgentSession");
    }

    let v32_table_sql = schema_definition(SQLITE_V1_DDL, "CREATE TABLE agent_sessions (", "\n);");
    connection
        .execute_batch(
            "CREATE TABLE agent_sessions_restore_backup AS
               SELECT * FROM agent_sessions;
             DROP TABLE agent_sessions;",
        )
        .expect("preserve AgentSession fixture rows before replacing the table");
    connection
        .execute_batch(v32_table_sql)
        .expect("create the exact baseline AgentSession table shape");
    connection
        .execute_batch(
            "INSERT INTO agent_sessions (
                 agent_session_id, workspace_id, scope_kind, conversation_id,
                 conversation_turn_id, task_id, task_spec_revision, attempt_id,
                 agent_binding_id, endpoint_id, runtime_id, runtime_incarnation_id,
                 configuration_digest, harness_descriptor_digest, status, started_at,
                 last_event_at, closed_at, version
             )
             SELECT agent_session_id, workspace_id, scope_kind, conversation_id,
                    conversation_turn_id, task_id, task_spec_revision, attempt_id,
                    agent_binding_id, endpoint_id, runtime_id, runtime_incarnation_id,
                    configuration_digest, harness_descriptor_digest, status, started_at,
                    last_event_at, closed_at, version
             FROM agent_sessions_restore_backup;
             DROP TABLE agent_sessions_restore_backup;",
        )
        .expect("restore AgentSession fixture rows into the exact v32 table");

    for (name, sql) in indexes {
        if name == "idx_agent_sessions_environment_id" {
            continue;
        }
        connection
            .execute_batch(&sql)
            .expect("restore a v32 AgentSession index");
    }
    for (name, sql) in triggers {
        if name == "agent_session_environment_scope_guard_insert"
            || name == "agent_session_environment_scope_guard_start"
            || name == "agent_session_identity_immutable"
        {
            continue;
        }
        connection
            .execute_batch(&sql)
            .expect("restore a v32 trigger that references AgentSession");
    }
    for (_, sql) in views {
        connection
            .execute_batch(&sql)
            .expect("restore a schema view after replacing AgentSession");
    }
    connection
        .execute_batch(schema_definition(
            SQLITE_V1_DDL,
            "CREATE TRIGGER agent_session_identity_immutable",
            "\nEND;",
        ))
        .expect("restore the immutable identity trigger from the v32 schema");
    // v42 replaced the v9 blanket evidence-admission trigger; restore the
    // exact v32 trigger set for the fingerprint check.
    connection
        .execute_batch("DROP TRIGGER IF EXISTS evidence_assurance_admission_guard;")
        .expect("remove v42 evidence admission trigger");
    connection
        .execute_batch(schema_definition(
            SQLITE_V9_DDL,
            "CREATE TRIGGER evidence_assurance_admission_unavailable",
            "\nEND;",
        ))
        .expect("restore v9 evidence admission trigger");
    connection
        .execute_batch("DROP TRIGGER IF EXISTS verification_run_transition_guard;")
        .expect("remove v42 verification transition guard");
    connection
        .execute_batch(schema_definition(
            SQLITE_V20_DDL,
            "CREATE TRIGGER verification_run_transition_guard",
            "\nEND;",
        ))
        .expect("restore v20 verification transition guard");
    connection
        .execute_batch("DELETE FROM schema_migrations WHERE version >= 33;")
        .expect("remove the v33+ test-fixture migration receipts");
    connection
        .pragma_update(None, "user_version", V32_SCHEMA_VERSION)
        .expect("restore the v32 test-fixture migration boundary");
    connection
        .pragma_update(None, "foreign_keys", true)
        .expect("restore foreign-key enforcement after table replacement");
    verify_migration_record(connection, 32, V32_MIGRATION_NAME, SQLITE_V32_DDL, true)
        .expect("reconstructed fixture matches the exact v32 schema fingerprint");
}

