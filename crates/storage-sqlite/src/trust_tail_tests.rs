
#[cfg(test)]
mod attempt_file_write_grant_tests {
    use super::*;
    use storage_core::{
        FileWriteScopeRequest, IssueAttemptFileWriteGrantCommit, PinnedResourceRef,
    };

    const BASE: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CONTENT: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ACTION: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn fixture() -> Connection {
        let connection = Connection::open_in_memory().expect("open file grant fixture");
        connection.execute_batch(
            "CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY, owner_principal_id TEXT, status TEXT);
             CREATE TABLE conversations(conversation_id TEXT PRIMARY KEY, workspace_id TEXT);
             CREATE TABLE tasks(task_id TEXT PRIMARY KEY, workspace_id TEXT, current_plan_revision INTEGER, status TEXT);
             CREATE TABLE plan_revisions(task_id TEXT, revision INTEGER, steps_json TEXT, PRIMARY KEY(task_id, revision));
             CREATE TABLE steps(step_id TEXT PRIMARY KEY, task_id TEXT, plan_revision INTEGER, required_capabilities_json TEXT, status TEXT, current_attempt_id TEXT);
             CREATE TABLE attempts(attempt_id TEXT PRIMARY KEY, task_id TEXT, step_id TEXT, plan_revision INTEGER, agent_session_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT, execution_lease_id TEXT, status TEXT);
             CREATE TABLE agent_sessions(agent_session_id TEXT PRIMARY KEY, workspace_id TEXT, scope_kind TEXT, task_id TEXT, attempt_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT, status TEXT);
             CREATE TABLE runtimes(runtime_id TEXT PRIMARY KEY, availability TEXT, current_incarnation_id TEXT);
             CREATE TABLE runtime_workspace_bindings(runtime_workspace_binding_id TEXT PRIMARY KEY, runtime_id TEXT, workspace_id TEXT, status TEXT, revoked_at TEXT, roles_json TEXT);
             CREATE TABLE runtime_incarnations(runtime_id TEXT, runtime_incarnation_id TEXT, recovery_state TEXT, PRIMARY KEY(runtime_id,runtime_incarnation_id));
             CREATE TABLE execution_leases(lease_id TEXT PRIMARY KEY, task_id TEXT, step_id TEXT, attempt_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT, fencing_token_digest TEXT, state TEXT, expires_at TEXT);
             CREATE TABLE workspace_roots(workspace_id TEXT, workspace_root_id TEXT, status TEXT, PRIMARY KEY(workspace_id,workspace_root_id));
             CREATE TABLE resources(resource_id TEXT PRIMARY KEY, workspace_id TEXT, current_revision_id TEXT, context_document_json TEXT, provenance_json TEXT);
             CREATE TABLE resource_revisions(resource_revision_id TEXT PRIMARY KEY, resource_id TEXT, content_digest TEXT, size_bytes INTEGER);
             CREATE TABLE resource_locations(location_id TEXT PRIMARY KEY, resource_id TEXT, runtime_id TEXT, environment_id TEXT, connection_id TEXT, provider_ref TEXT, availability TEXT);
             CREATE TABLE capability_grants(capability_grant_id TEXT PRIMARY KEY, scope_kind TEXT, conversation_id TEXT, task_id TEXT, attempt_id TEXT, capability_ref_json TEXT, allowed_operations_json TEXT, resource_scope_json TEXT, secret_refs_json TEXT, granted_by_json TEXT, expires_at TEXT, status TEXT, created_at TEXT, version INTEGER);
             CREATE TABLE workspace_origin_sequences(workspace_id TEXT, origin_runtime_id TEXT, last_sequence INTEGER, PRIMARY KEY(workspace_id,origin_runtime_id));
             CREATE TABLE domain_events(event_id TEXT PRIMARY KEY, workspace_id TEXT, entity_type TEXT, entity_id TEXT, origin_runtime_id TEXT, origin_sequence INTEGER, entity_revision INTEGER, hlc_timestamp TEXT, correlation_id TEXT, causation_id TEXT, schema_version INTEGER, type TEXT, payload_json TEXT, aggregate_state_ref_json TEXT, recorded_at TEXT, payload_digest TEXT);
             CREATE TABLE aggregate_snapshots(workspace_id TEXT, entity_type TEXT, entity_id TEXT, through_revision INTEGER, projection_schema_version INTEGER, state_digest TEXT, blob_ref_json TEXT, created_at TEXT, PRIMARY KEY(workspace_id,entity_type,entity_id,through_revision));
             CREATE TABLE audit_records(audit_record_id TEXT PRIMARY KEY, workspace_id TEXT, principal_json TEXT, action TEXT, resource_ref_json TEXT, decision TEXT, reason_code TEXT, correlation_id TEXT, occurred_at TEXT, payload_digest TEXT);
             CREATE TABLE request_dedup(principal_id TEXT, request_id TEXT, request_digest TEXT, response_json TEXT, response_digest TEXT, created_at TEXT, expires_at TEXT, PRIMARY KEY(principal_id,request_id));
             INSERT INTO workspaces VALUES('ws-1','owner-1','ACTIVE');
             INSERT INTO tasks VALUES('task-1','ws-1',1,'RUNNING');
             INSERT INTO plan_revisions VALUES('task-1',1,'[]');
             INSERT INTO steps VALUES('step-1','task-1',1,'[{\"semantic_requirement\":\"workspace.file.replace\",\"operation_ids\":[\"workspace.file.replace\"],\"resource_scope\":{\"resource_refs\":[],\"operation_ids\":[\"workspace.file.replace\"],\"constraints\":{\"workspace_root_id\":\"root-1\",\"target_relative_path\":\"src/main.rs\",\"base_revision_digest\":\"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"max_bytes\":1048576}}}]','RUNNING','attempt-1');
             INSERT INTO attempts VALUES('attempt-1','task-1','step-1',1,'session-1','runtime-1','inc-1','lease-1','RUNNING');
             INSERT INTO agent_sessions VALUES('session-1','ws-1','ATTEMPT_EXECUTION','task-1','attempt-1','runtime-1','inc-1','ACTIVE');
             INSERT INTO runtimes VALUES('runtime-1','ONLINE','inc-1');
             INSERT INTO runtime_workspace_bindings VALUES('rwb-1','runtime-1','ws-1','ACTIVE',NULL,'[\"EXECUTOR\"]');
             INSERT INTO runtime_incarnations VALUES('runtime-1','inc-1','READY');
             INSERT INTO execution_leases VALUES('lease-1','task-1','step-1','attempt-1','runtime-1','inc-1','sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd','ACTIVE','2099-01-01T00:00:00.000000000Z');
             INSERT INTO workspace_roots VALUES('ws-1','root-1','ACTIVE');
             INSERT INTO resources VALUES('resource-1','ws-1','revision-1',NULL,'{\"source_inputs\":[],\"transformations\":[],\"tool_reports\":[],\"created_by_attempt\":\"attempt-1\"}');
             INSERT INTO resource_revisions VALUES('revision-1','resource-1','sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',16);
             INSERT INTO resource_locations VALUES('location-1','resource-1',NULL,NULL,NULL,'litecowork.encrypted_blob','AVAILABLE');",
        ).expect("seed an active accepted Attempt and exact managed candidate");
        connection
    }

    fn command() -> IssueAttemptFileWriteGrantCommit {
        let created = OffsetDateTime::now_utc();
        let created_at = created.format(&Rfc3339).expect("format event timestamp");
        let expires_at = (created + Duration::seconds(FILE_WRITE_GRANT_TTL_SECONDS))
            .format(&Rfc3339)
            .expect("format grant expiry");
        IssueAttemptFileWriteGrantCommit {
            workspace_id: "ws-1".into(),
            request_id: "file-write-1".into(),
            request: FileWriteScopeRequest {
                attempt_id: "attempt-1".into(),
                step_id: "step-1".into(),
                workspace_root_id: "root-1".into(),
                target_relative_path: "src/main.rs".into(),
                base_revision_digest: BASE.into(),
                requested_max_bytes: 1024 * 1024,
                candidate_resource: PinnedResourceRef {
                    workspace_id: "ws-1".into(),
                    resource_id: "resource-1".into(),
                    revision_id: "revision-1".into(),
                },
            },
            capability_grant_id: "grant-file-write-1".into(),
            expires_at,
            event: EventDraft {
                event_id: "event-file-write-1".into(),
                workspace_id: "ws-1".into(),
                entity_type: "capability_grant".into(),
                entity_id: "grant-file-write-1".into(),
                origin_runtime_id: "runtime-1".into(),
                entity_revision: 1,
                hlc_timestamp: format!("{created_at}#0@runtime-1"),
                correlation_id: "corr-file-write-1".into(),
                causation_id: None,
                schema_version: 1,
                event_type: "capability.grant.created.v1".into(),
                payload: Value::Null,
                recorded_at: created_at,
            },
        }
    }

    fn state_ref() -> AggregateStateRef {
        AggregateStateRef {
            blob: BlobRef {
                digest: ACTION.into(),
                size_bytes: 1,
                media_type: "application/vnd.litecow.capability-grant+json".into(),
            },
            entity_revision: 1,
            record_schema_version: 1,
        }
    }

    #[test]
    fn exact_scope_request_creates_one_durable_core_file_grant_and_replays() {
        let mut connection = fixture();
        let mut issue = command();
        let (prepared, digest) = prepare_attempt_file_write_grant(&connection, &issue).unwrap();
        assert_eq!(prepared.allowed_operations, ["workspace.file.replace"]);
        assert_eq!(
            prepared.resource_scope["resource_refs"][0]["revision_id"],
            "revision-1"
        );
        assert_eq!(
            prepared.resource_scope["constraints"]["base_revision_digest"],
            BASE
        );
        assert_eq!(
            prepared.resource_scope["constraints"]["candidate_content_digest"],
            CONTENT
        );
        let committed = issue_attempt_file_write_grant_transaction(
            &mut connection,
            issue.clone(),
            prepared,
            state_ref(),
            digest.clone(),
        )
        .unwrap();
        assert!(!committed.replayed);
        assert_eq!(
            committed.grant.scope,
            CapabilityGrantScope::AttemptExecution {
                task_id: "task-1".into(),
                attempt_id: "attempt-1".into()
            }
        );
        assert_eq!(committed.event.event_type, "capability.grant.created.v1");
        let persisted = load_capability_grant(&connection, "ws-1", "grant-file-write-1")
            .unwrap()
            .expect("Core Trust grant reloads after persistence");
        assert_eq!(persisted.attempt_id.as_deref(), Some("attempt-1"));
        assert_eq!(persisted.granted_by["kind"], "CORE_TRUST");
        connection
            .execute(
                "UPDATE execution_leases SET state='RELEASED' WHERE lease_id='lease-1'",
                [],
            )
            .unwrap();
        issue.capability_grant_id = "regenerated-grant-id".into();
        issue.event.event_id = "regenerated-event-id".into();
        issue.event.entity_id = "regenerated-grant-id".into();
        issue.event.recorded_at = "2000-01-01T00:00:00Z".into();
        issue.expires_at = "2000-01-01T00:05:00Z".into();
        let replay = issue_attempt_file_write_grant_transaction(
            &mut connection,
            issue.clone(),
            committed.grant.clone(),
            state_ref(),
            digest.clone(),
        )
        .unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.grant, committed.grant);
        assert_eq!(replay.event, committed.event);
        let mut changed_payload = issue;
        changed_payload.request.target_relative_path = "src/other.rs".into();
        let changed_digest = attempt_file_write_grant_request_digest(&changed_payload).unwrap();
        assert!(matches!(
            issue_attempt_file_write_grant_transaction(
                &mut connection,
                changed_payload,
                committed.grant.clone(),
                state_ref(),
                changed_digest,
            ),
            Err(StoreError::IdempotencyConflict)
        ));
        let grants: i64 = connection
            .query_row("SELECT COUNT(*) FROM capability_grants", [], |row| {
                row.get(0)
            })
            .unwrap();
        let events: i64 = connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!((grants, events), (1, 1));
    }

    fn assert_refused_without_grant(
        connection: &Connection,
        command: &IssueAttemptFileWriteGrantCommit,
    ) {
        assert!(matches!(
            prepare_attempt_file_write_grant(connection, command),
            Err(StoreError::Invalid(_))
        ));
        let grants: i64 = connection
            .query_row("SELECT COUNT(*) FROM capability_grants", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(grants, 0);
    }

    #[test]
    fn request_cannot_broaden_or_change_the_accepted_file_scope() {
        let invalid_mutations: [Box<dyn Fn(&mut IssueAttemptFileWriteGrantCommit)>; 7] = [
            Box::new(|value| value.request.target_relative_path = "src/other.rs".into()),
            Box::new(|value| {
                value.request.base_revision_digest =
                    "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into()
            }),
            Box::new(|value| value.request.requested_max_bytes += 1),
            Box::new(|value| value.request.workspace_root_id = "root-other".into()),
            Box::new(|value| value.request.step_id = "step-other".into()),
            Box::new(|value| value.request.attempt_id = "attempt-other".into()),
            Box::new(|value| {
                value.request.candidate_resource.revision_id = "revision-other".into()
            }),
        ];
        for mutate in invalid_mutations {
            let connection = fixture();
            let mut issue = command();
            mutate(&mut issue);
            assert_refused_without_grant(&connection, &issue);
        }

        let connection = fixture();
        let too_large_candidate = command();
        connection
            .execute(
                "UPDATE resource_revisions SET size_bytes=1048577 WHERE resource_revision_id='revision-1'",
                [],
            )
            .unwrap();
        assert_refused_without_grant(&connection, &too_large_candidate);

        let connection = fixture();
        let mut escaped_path = command();
        escaped_path.request.target_relative_path = "../escape.rs".into();
        assert_refused_without_grant(&connection, &escaped_path);
    }

    #[test]
    fn grant_issue_rechecks_attempt_session_runtime_lease_root_and_managed_candidate() {
        let invalidations = [
            "UPDATE workspaces SET status='DISABLED' WHERE workspace_id='ws-1'",
            "UPDATE tasks SET current_plan_revision=2 WHERE task_id='task-1'",
            "UPDATE tasks SET status='STOPPED' WHERE task_id='task-1'",
            "UPDATE attempts SET status='FAILED' WHERE attempt_id='attempt-1'",
            "UPDATE steps SET status='FAILED' WHERE step_id='step-1'",
            "UPDATE steps SET current_attempt_id='attempt-other' WHERE step_id='step-1'",
            "UPDATE agent_sessions SET status='STOPPED' WHERE agent_session_id='session-1'",
            "UPDATE runtimes SET availability='OFFLINE' WHERE runtime_id='runtime-1'",
            "UPDATE runtimes SET current_incarnation_id='inc-other' WHERE runtime_id='runtime-1'",
            "UPDATE runtime_incarnations SET recovery_state='DEGRADED' WHERE runtime_id='runtime-1'",
            "UPDATE execution_leases SET state='RELEASED' WHERE lease_id='lease-1'",
            "UPDATE workspace_roots SET status='REVOKED' WHERE workspace_root_id='root-1'",
            "UPDATE resource_locations SET availability='UNAVAILABLE' WHERE location_id='location-1'",
            "UPDATE resources SET provenance_json=json_set(provenance_json,'$.created_by_attempt','attempt-other') WHERE resource_id='resource-1'",
            "UPDATE resources SET provenance_json=json_remove(provenance_json,'$.created_by_attempt') WHERE resource_id='resource-1'",
        ];
        for invalidation in invalidations {
            let connection = fixture();
            connection.execute(invalidation, []).unwrap();
            assert_refused_without_grant(&connection, &command());
        }
    }

    #[test]
    fn grant_expiry_cannot_outlive_the_current_lease() {
        let connection = fixture();
        let issue = command();
        let lease_expiry = (OffsetDateTime::now_utc() + Duration::seconds(60))
            .format(&Rfc3339)
            .unwrap();
        connection
            .execute(
                "UPDATE execution_leases SET expires_at=?1 WHERE lease_id='lease-1'",
                [&lease_expiry],
            )
            .unwrap();
        assert_refused_without_grant(&connection, &issue);
    }
}
