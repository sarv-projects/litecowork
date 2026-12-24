#[cfg(test)]
mod environment_control_lease_binding_tests {
    use super::*;

    const NOW: &str = "2026-10-17T12:00:00.000000000Z";

    fn binding_fixture(
        attempt_status: &str,
        task_status: &str,
        provider_expires_at: &str,
    ) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE tasks(task_id TEXT, workspace_id TEXT, status TEXT);
             CREATE TABLE environments(environment_id TEXT, owner_workspace_id TEXT,
               owner_task_id TEXT, sharing_scope TEXT, owner_attempt_id TEXT, status TEXT);
             CREATE TABLE runtimes(runtime_id TEXT, current_incarnation_id TEXT, availability TEXT);
             CREATE TABLE runtime_incarnations(runtime_id TEXT, runtime_incarnation_id TEXT,
               recovery_state TEXT);
             CREATE TABLE attempts(attempt_id TEXT, task_id TEXT, agent_session_id TEXT,
               agent_binding_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT,
               environment_id TEXT, status TEXT);
             CREATE TABLE agent_sessions(agent_session_id TEXT, workspace_id TEXT, scope_kind TEXT,
               task_id TEXT, attempt_id TEXT, agent_binding_id TEXT, runtime_id TEXT,
               runtime_incarnation_id TEXT, status TEXT);
             CREATE TABLE runtime_workspace_bindings(runtime_id TEXT, workspace_id TEXT,
               status TEXT, revoked_at TEXT, roles_json TEXT);
             CREATE TABLE environment_provider_bindings(environment_id TEXT, runtime_id TEXT,
               runtime_incarnation_id TEXT, expires_at TEXT);
             INSERT INTO tasks VALUES('task-1','workspace-1','RUNNING');
             INSERT INTO environments VALUES('environment-1','workspace-1','task-1',
               'TASK_SHARED',NULL,'READY');
             INSERT INTO runtimes VALUES('runtime-1','incarnation-1','ONLINE');
             INSERT INTO runtime_incarnations VALUES('runtime-1','incarnation-1','READY');
             INSERT INTO attempts VALUES('attempt-1','task-1','session-1','binding-1',
               'runtime-1','incarnation-1','environment-1','RUNNING');
             INSERT INTO agent_sessions VALUES('session-1','workspace-1','ATTEMPT_EXECUTION',
               'task-1','attempt-1','binding-1','runtime-1','incarnation-1','ACTIVE');
             INSERT INTO runtime_workspace_bindings VALUES('runtime-1','workspace-1',
               'ACTIVE',NULL,'[\"EXECUTOR\"]');
             INSERT INTO environment_provider_bindings VALUES('environment-1','runtime-1',
               'incarnation-1','2030-01-01T00:00:00.000000000Z');",
            )
            .unwrap();
        connection
            .execute("UPDATE attempts SET status=?1", params![attempt_status])
            .unwrap();
        connection
            .execute("UPDATE tasks SET status=?1", params![task_status])
            .unwrap();
        connection
            .execute(
                "UPDATE environment_provider_bindings SET expires_at=?1",
                params![provider_expires_at],
            )
            .unwrap();
        connection
    }

    fn validate(connection: &Connection) -> Result<(), StoreError> {
        validate_current_attempt_binding(
            connection,
            "workspace-1",
            "environment-1",
            "task-1",
            "attempt-1",
            "session-1",
            "runtime-1",
            "incarnation-1",
            NOW,
        )
    }

    #[test]
    fn accepts_only_running_attempt_and_task_with_current_live_provider_binding() {
        let current = binding_fixture("RUNNING", "RUNNING", "2026-10-18T12:00:00.000000000Z");
        assert!(validate(&current).is_ok());

        let preparing = binding_fixture("PREPARING", "RUNNING", "2026-10-18T12:00:00.000000000Z");
        assert!(
            matches!(validate(&preparing), Err(StoreError::Invalid(message)) if message == "CONTROL_LEASE_ATTEMPT_NOT_CURRENT")
        );

        let waiting = binding_fixture("RUNNING", "WAITING_USER", "2026-10-18T12:00:00.000000000Z");
        assert!(
            matches!(validate(&waiting), Err(StoreError::Invalid(message)) if message == "CONTROL_LEASE_ATTEMPT_NOT_CURRENT")
        );

        let expired_provider =
            binding_fixture("RUNNING", "RUNNING", "2026-10-16T12:00:00.000000000Z");
        assert!(
            matches!(validate(&expired_provider), Err(StoreError::Invalid(message)) if message == "CONTROL_LEASE_ATTEMPT_NOT_CURRENT")
        );
    }

    #[derive(Clone)]
    struct ControlLeaseTestKeys;

    impl WorkspaceBlobKeyProvider for ControlLeaseTestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: zeroize::Zeroizing::new([37_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown test key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn transaction_fixture() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE workspaces(workspace_id TEXT, owner_principal_id TEXT, status TEXT);
                 CREATE TABLE tasks(task_id TEXT, workspace_id TEXT, status TEXT);
                 CREATE TABLE environments(environment_id TEXT, owner_workspace_id TEXT,
                   owner_task_id TEXT, sharing_scope TEXT, owner_attempt_id TEXT, status TEXT);
                 CREATE TABLE runtimes(runtime_id TEXT, current_incarnation_id TEXT, availability TEXT);
                 CREATE TABLE runtime_incarnations(runtime_id TEXT, runtime_incarnation_id TEXT,
                   recovery_state TEXT);
                 CREATE TABLE attempts(attempt_id TEXT, task_id TEXT, agent_session_id TEXT,
                   agent_binding_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT,
                   environment_id TEXT, status TEXT);
                 CREATE TABLE agent_sessions(agent_session_id TEXT, workspace_id TEXT, scope_kind TEXT,
                   task_id TEXT, attempt_id TEXT, agent_binding_id TEXT, runtime_id TEXT,
                   runtime_incarnation_id TEXT, status TEXT);
                 CREATE TABLE runtime_workspace_bindings(runtime_id TEXT, workspace_id TEXT,
                   status TEXT, revoked_at TEXT, roles_json TEXT);
                 CREATE TABLE environment_provider_bindings(environment_id TEXT, runtime_id TEXT,
                   runtime_incarnation_id TEXT, expires_at TEXT);
                 CREATE TABLE capability_invocations(attempt_id TEXT, status TEXT);
                 CREATE TABLE environment_control_leases(
                   control_lease_id TEXT PRIMARY KEY, environment_id TEXT, task_id TEXT,
                   attempt_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT,
                   owner_kind TEXT, owner_ref_json TEXT, epoch INTEGER, issuer_key_version INTEGER,
                   fencing_token_digest TEXT, state TEXT, acquired_at TEXT, expires_at TEXT,
                   version INTEGER);
                 CREATE TABLE request_dedup(principal_id TEXT, request_id TEXT, request_digest TEXT,
                   response_json TEXT, response_digest TEXT, created_at TEXT, expires_at TEXT,
                   PRIMARY KEY(principal_id,request_id));
                 CREATE TABLE workspace_origin_sequences(workspace_id TEXT, origin_runtime_id TEXT,
                   last_sequence INTEGER, PRIMARY KEY(workspace_id,origin_runtime_id));
                 CREATE TABLE domain_events(event_id TEXT PRIMARY KEY,workspace_id TEXT,entity_type TEXT,
                   entity_id TEXT,origin_runtime_id TEXT,origin_sequence INTEGER,entity_revision INTEGER,
                   hlc_timestamp TEXT,correlation_id TEXT,causation_id TEXT,schema_version INTEGER,
                   type TEXT,payload_json TEXT,aggregate_state_ref_json TEXT,recorded_at TEXT,
                   payload_digest TEXT);
                 INSERT INTO workspaces VALUES('workspace-1','owner-1','ACTIVE');
                 INSERT INTO tasks VALUES('task-1','workspace-1','RUNNING');
                 INSERT INTO environments VALUES('environment-1','workspace-1','task-1',
                   'TASK_SHARED',NULL,'READY');
                 INSERT INTO runtimes VALUES('runtime-1','incarnation-1','ONLINE');
                 INSERT INTO runtime_incarnations VALUES('runtime-1','incarnation-1','READY');
                 INSERT INTO attempts VALUES('attempt-1','task-1','session-1','binding-1',
                   'runtime-1','incarnation-1','environment-1','RUNNING');
                 INSERT INTO agent_sessions VALUES('session-1','workspace-1','ATTEMPT_EXECUTION',
                   'task-1','attempt-1','binding-1','runtime-1','incarnation-1','ACTIVE');
                 INSERT INTO runtime_workspace_bindings VALUES('runtime-1','workspace-1',
                   'ACTIVE',NULL,'[\"EXECUTOR\"]');
                 INSERT INTO environment_provider_bindings VALUES('environment-1','runtime-1',
                   'incarnation-1','2030-01-01T00:00:00.000000000Z');",
            )
            .unwrap();
        connection
    }

    fn identity(request_id: &str, body: Value) -> EnvironmentRequestIdentity {
        let body = canonical_json(&body).unwrap();
        EnvironmentRequestIdentity::new(
            storage_core::PrincipalId::new("owner-1").unwrap(),
            request_id,
            body.clone(),
            digest(&body),
        )
        .unwrap()
    }

    fn lease_event(event_id: &str, revision: u64, at: &str, payload: Value) -> EventDraft {
        EventDraft {
            event_id: event_id.to_owned(),
            workspace_id: "workspace-1".to_owned(),
            entity_type: "EnvironmentControlLease".to_owned(),
            entity_id: "control-lease-1".to_owned(),
            origin_runtime_id: "runtime-1".to_owned(),
            entity_revision: revision,
            hlc_timestamp: at.to_owned(),
            correlation_id: format!("corr-{event_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "environment.control.lease.changed.v1".to_owned(),
            payload,
            recorded_at: at.to_owned(),
        }
    }

    #[test]
    fn acquire_takeover_release_commit_events_and_exact_receipts_atomically() {
        let mut connection = transaction_fixture();
        let directory = tempfile::tempdir().unwrap();
        let blobs = FileBlobStore::new(directory.path().join("blobs"), ControlLeaseTestKeys);
        let raw_fence_credential = "never-persist-this-fence";
        let fence_digest = digest(raw_fence_credential.as_bytes());
        let acquired_at = NOW;
        let expires_at = "2026-10-17T13:00:00.000000000Z";
        let acquire_body = json!({
            "workspace_id":"workspace-1",
            "control_lease_id":"control-lease-1",
            "environment_id":"environment-1",
            "task_id":"task-1",
            "attempt_id":"attempt-1",
            "agent_session_id":"session-1",
            "runtime_id":"runtime-1",
            "runtime_incarnation_id":"incarnation-1",
            "acquired_at":acquired_at,
            "expires_at":expires_at,
        });
        let acquire_event = lease_event(
            "event-lease-acquire",
            1,
            acquired_at,
            json!({
                "control_lease_id":"control-lease-1",
                "environment_id":"environment-1",
                "task_id":"task-1",
                "attempt_id":"attempt-1",
                "owner_kind":"AGENT",
                "owner_ref":"session-1",
                "epoch":"1",
                "to":"ACTIVE",
                "aggregate_version":1,
                "runtime_id":"runtime-1",
                "runtime_incarnation_id":"incarnation-1",
            }),
        );
        let acquire = EnvironmentControlLeaseAcquire {
            workspace_id: "workspace-1".to_owned(),
            control_lease_id: "control-lease-1".to_owned(),
            environment_id: "environment-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            issuer_key_version: 1,
            fencing_token_digest: fence_digest.clone(),
            acquired_at: acquired_at.to_owned(),
            expires_at: expires_at.to_owned(),
            identity: identity("acquire-1", acquire_body.clone()),
            event: acquire_event,
        };

        let acquired = acquire_control_lease(&mut connection, &blobs, acquire.clone()).unwrap();
        assert!(!acquired.replayed);
        assert_eq!(acquired.lease.epoch, 1);
        assert!(acquired.lease.agent_session_id == "session-1");
        let replayed = acquire_control_lease(&mut connection, &blobs, acquire).unwrap();
        assert!(replayed.replayed);
        assert_eq!(replayed.lease, acquired.lease);

        let takeover_at = "2026-10-17T12:10:00.000000000Z";
        let takeover_body = json!({
            "workspace_id":"workspace-1",
            "control_lease_id":"control-lease-1",
            "environment_id":"environment-1",
            "task_id":"task-1",
            "attempt_id":"attempt-1",
            "agent_session_id":"session-1",
            "runtime_id":"runtime-1",
            "runtime_incarnation_id":"incarnation-1",
            "expected_version":1,
            "expected_epoch":1,
        });
        let takeover = EnvironmentControlLeaseTakeover {
            workspace_id: "workspace-1".to_owned(),
            control_lease_id: "control-lease-1".to_owned(),
            environment_id: "environment-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            expected_version: 1,
            expected_epoch: 1,
            issuer_key_version: 1,
            fencing_token_digest: digest(b"new-fence-credential"),
            at: takeover_at.to_owned(),
            identity: identity("takeover-1", takeover_body),
            event: lease_event(
                "event-lease-takeover",
                2,
                takeover_at,
                json!({
                    "control_lease_id":"control-lease-1",
                    "environment_id":"environment-1",
                    "task_id":"task-1",
                    "attempt_id":"attempt-1",
                    "owner_kind":"HUMAN",
                    "owner_ref":{"principal_id":"owner-1","kind":"USER"},
                    "epoch":"2",
                    "to":"ACTIVE",
                    "aggregate_version":2,
                    "runtime_id":"runtime-1",
                    "runtime_incarnation_id":"incarnation-1",
                    "from_owner_kind":"AGENT",
                    "to_owner_kind":"HUMAN",
                    "from":"ACTIVE",
                }),
            ),
        };
        let human = takeover_control_lease(&mut connection, &blobs, takeover.clone()).unwrap();
        assert!(matches!(
            human.lease.owner,
            EnvironmentControlOwner::Human { .. }
        ));
        assert_eq!(human.lease.epoch, 2);
        assert_eq!(human.lease.version, 2);
        assert_eq!(human.lease.agent_session_id, "session-1");

        let mut stale_takeover = takeover.clone();
        stale_takeover.identity = identity(
            "takeover-stale-version",
            json!({
                "workspace_id":"workspace-1",
                "control_lease_id":"control-lease-1",
                "environment_id":"environment-1",
                "task_id":"task-1",
                "attempt_id":"attempt-1",
                "agent_session_id":"session-1",
                "runtime_id":"runtime-1",
                "runtime_incarnation_id":"incarnation-1",
                "expected_version":1,
                "expected_epoch":1,
            }),
        );
        stale_takeover.event = lease_event(
            "event-lease-stale-takeover",
            2,
            takeover_at,
            json!({
                "control_lease_id":"control-lease-1",
                "environment_id":"environment-1",
                "task_id":"task-1",
                "attempt_id":"attempt-1",
                "owner_kind":"HUMAN",
                "owner_ref":{"principal_id":"owner-1","kind":"USER"},
                "epoch":"2",
                "to":"ACTIVE",
                "aggregate_version":2,
                "runtime_id":"runtime-1",
                "runtime_incarnation_id":"incarnation-1",
                "from_owner_kind":"AGENT",
                "to_owner_kind":"HUMAN",
                "from":"ACTIVE",
            }),
        );
        assert!(matches!(
            takeover_control_lease(&mut connection, &blobs, stale_takeover),
            Err(StoreError::Conflict {
                expected: Some(1),
                actual: Some(2)
            })
        ));
        assert_eq!(
            load_control_lease(&connection, "control-lease-1").unwrap(),
            human.lease
        );

        let replayed_takeover = takeover_control_lease(&mut connection, &blobs, takeover).unwrap();
        assert!(replayed_takeover.replayed);
        assert_eq!(replayed_takeover.lease, human.lease);

        let released_at = "2026-10-17T12:20:00.000000000Z";
        let release_body = json!({
            "workspace_id":"workspace-1",
            "control_lease_id":"control-lease-1",
            "environment_id":"environment-1",
            "task_id":"task-1",
            "attempt_id":"attempt-1",
            "agent_session_id":"session-1",
            "runtime_id":"runtime-1",
            "runtime_incarnation_id":"incarnation-1",
            "expected_version":2,
            "expected_epoch":2,
            "end_state":"RELEASED",
        });
        let released = end_control_lease(
            &mut connection,
            &blobs,
            EnvironmentControlLeaseEnd {
                workspace_id: "workspace-1".to_owned(),
                control_lease_id: "control-lease-1".to_owned(),
                environment_id: "environment-1".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                agent_session_id: "session-1".to_owned(),
                runtime_id: "runtime-1".to_owned(),
                runtime_incarnation_id: "incarnation-1".to_owned(),
                expected_version: 2,
                expected_epoch: 2,
                end_state: EnvironmentControlLeaseEndState::Released,
                at: released_at.to_owned(),
                identity: identity("release-1", release_body),
                event: lease_event(
                    "event-lease-release",
                    3,
                    released_at,
                    json!({
                        "control_lease_id":"control-lease-1",
                        "environment_id":"environment-1",
                        "task_id":"task-1",
                        "attempt_id":"attempt-1",
                        "owner_kind":"HUMAN",
                        "owner_ref":{"principal_id":"owner-1","kind":"USER"},
                        "epoch":"2",
                        "to":"RELEASED",
                        "aggregate_version":3,
                        "runtime_id":"runtime-1",
                        "runtime_incarnation_id":"incarnation-1",
                        "from_owner_kind":"HUMAN",
                        "to_owner_kind":"HUMAN",
                        "from":"ACTIVE",
                    }),
                ),
            },
        )
        .unwrap();
        assert_eq!(released.lease.state, EnvironmentControlLeaseState::Released);

        let event_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
            .unwrap();
        let receipt_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM request_dedup", [], |row| row.get(0))
            .unwrap();
        let event_json: String = connection
            .query_row(
                "SELECT group_concat(payload_json, ' ') FROM domain_events",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let receipts_json: String = connection
            .query_row(
                "SELECT group_concat(response_json, ' ') FROM request_dedup",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!((event_count, receipt_count), (3, 3));
        assert!(!event_json.contains(raw_fence_credential));
        assert!(!receipts_json.contains(raw_fence_credential));
        assert!(receipts_json.contains("session-1"));
    }
}
