#[cfg(test)]
mod connection_store_tests {
    use super::*;
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use std::sync::Arc;
    use std::time::Duration;

    struct TestKeys([u8; 32]);

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: zeroize::Zeroizing::new(self.0),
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

    #[test]
    fn auth_attempt_cancel_leaves_no_connection_and_is_version_fenced() {
        let directory = tempfile::tempdir().expect("temporary storage directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict temp directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([41_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(5),
            },
        )
        .expect("SQLite store opens");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-auth-1".to_owned(),
                name: "Auth workspace".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-workspace-auth-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-auth".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace created");

        let connections = SqliteConnectionStore::new(store);
        let pending = AuthAttemptRecord {
            auth_attempt_id: "auth_attempt_cancel_1".to_owned(),
            workspace_id: "workspace-auth-1".to_owned(),
            principal_id: "principal-1".to_owned(),
            provider_ref: "github.app".to_owned(),
            purpose: AuthAttemptPurpose::DeviceAuth,
            connection_id: None,
            state: AuthAttemptState::Pending,
            expires_at: "2099-01-01T00:00:00Z".to_owned(),
            version: 1,
            request_id: "request-cancel-1".to_owned(),
            access_secret_ref_id: None,
            refresh_secret_ref_id: None,
        };
        connections
            .insert_pending_device_auth(pending)
            .expect("insert pending");
        let cancelled = connections
            .cancel_device_auth("workspace-auth-1", "auth_attempt_cancel_1", 1)
            .expect("cancel");
        assert_eq!(cancelled.state, AuthAttemptState::Cancelled);
        assert_eq!(cancelled.version, 2);
        assert!(cancelled.connection_id.is_none());
        assert!(matches!(
            connections.cancel_device_auth("workspace-auth-1", "auth_attempt_cancel_1", 1),
            Err(StoreError::Conflict { .. })
        ));
        assert_eq!(
            connections
                .count_connections("workspace-auth-1")
                .expect("count"),
            0
        );
    }

    #[test]
    fn v37_upgrade_preserves_seeded_connection_and_adds_auth_attempts() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut connection = Connection::open(directory.path().join("migration.sqlite3"))
            .expect("open test database");
        connection
            .pragma_update(None, "foreign_keys", true)
            .expect("enable FK");
        assert!(
            crate::migrate_with_failpoint(
                &mut connection,
                Some(crate::Failpoint::DuringV37Migration)
            )
            .is_err()
        );
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read version after injected v37 failure");
        assert_eq!(version, crate::V36_SCHEMA_VERSION);

        connection
            .execute(
                "INSERT INTO workspaces(
                    workspace_id, name, owner_principal_id, replication_policy,
                    status, created_at, updated_at, version
                 ) VALUES (
                    'workspace-conn-v37', 'Connection upgrade', 'owner',
                    'LOCAL_ONLY', 'ACTIVE', '2026-11-29T00:00:00Z',
                    '2026-11-29T00:00:00Z', 1
                 )",
                [],
            )
            .expect("seed workspace at v36");
        connection
            .execute(
                "INSERT INTO connections(
                    connection_id, workspace_id, external_provider_ref, account_ref,
                    secret_refs_json, status, created_at, updated_at, version
                 ) VALUES (
                    'connection-seed-1', 'workspace-conn-v37', 'github.app',
                    'account-seed', '[]', 'CONNECTED',
                    '2026-11-29T00:00:00Z', '2026-11-29T00:00:00Z', 3
                 )",
                [],
            )
            .expect("seed pre-v37 connection");

        crate::migrate(&mut connection).expect("complete v37 migration");
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read post-v37 version");
        assert_eq!(version, crate::SCHEMA_VERSION);

        let preserved: (String, String, String, i64) = connection
            .query_row(
                "SELECT status, remote_revocation, account_ref, version
                 FROM connections WHERE connection_id = 'connection-seed-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("read preserved connection");
        assert_eq!(preserved.0, "CONNECTED");
        assert_eq!(preserved.1, "NOT_ATTEMPTED");
        assert_eq!(preserved.2, "account-seed");
        assert_eq!(preserved.3, 3);

        let auth_attempts: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'auth_attempts'",
                [],
                |row| row.get(0),
            )
            .expect("auth_attempts table present");
        assert_eq!(auth_attempts, 1);
        let revoked_allowed: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('connections')
                 WHERE name = 'remote_revocation'",
                [],
                |row| row.get(0),
            )
            .expect("remote_revocation column");
        assert_eq!(revoked_allowed, 1);
    }

    fn open_connection_fixture(workspace_id: &str) -> SqliteConnectionStore {
        let directory = tempfile::tempdir().expect("temporary storage directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict temp directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([42_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(5),
            },
        )
        .expect("SQLite store opens");
        // Keep the tempdir alive for the store lifetime by leaking — tests are short-lived.
        std::mem::forget(directory);
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.to_owned(),
                name: "Connection fixture".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: format!("event-{workspace_id}"),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-conn".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace created");
        SqliteConnectionStore::new(store)
    }

    #[test]
    fn auth_attempt_token_custody_then_connected_commit_is_version_fenced() {
        let connections = open_connection_fixture("workspace-auth-commit");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_commit_1".to_owned(),
                workspace_id: "workspace-auth-commit".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-commit-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "a".repeat(64));
        let refresh = format!("secret_{}", "b".repeat(64));
        let staged = connections
            .stage_token_custody_pending(
                "workspace-auth-commit",
                "auth_attempt_commit_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage custody");
        assert_eq!(staged.state, AuthAttemptState::TokenCustodyPending);
        assert_eq!(staged.version, 2);
        assert_eq!(staged.access_secret_ref_id.as_deref(), Some(access.as_str()));
        assert_eq!(
            staged.refresh_secret_ref_id.as_deref(),
            Some(refresh.as_str())
        );
        let (succeeded, connection_version) = connections
            .commit_connected_device_auth(
                "workspace-auth-commit",
                "auth_attempt_commit_1",
                2,
                "connection-commit-1",
                Some("github-user:42"),
            )
            .expect("commit connected");
        assert_eq!(succeeded.state, AuthAttemptState::Succeeded);
        assert_eq!(succeeded.version, 3);
        assert_eq!(
            succeeded.connection_id.as_deref(),
            Some("connection-commit-1")
        );
        assert_eq!(connection_version, 1);
        assert_eq!(
            connections
                .connection_status("workspace-auth-commit", "connection-commit-1")
                .expect("status"),
            "CONNECTED"
        );
        assert_eq!(
            connections
                .count_connections("workspace-auth-commit")
                .expect("count"),
            1
        );
        assert!(matches!(
            connections.commit_connected_device_auth(
                "workspace-auth-commit",
                "auth_attempt_commit_1",
                2,
                "connection-commit-2",
                None,
            ),
            Err(StoreError::Conflict { .. })
        ));
        let listed = connections
            .list_connection_projections("workspace-auth-commit", Some("CONNECTED"), 10)
            .expect("list projections");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].connection_id, "connection-commit-1");
        assert_eq!(listed[0].external_provider_ref, "github.app");
        assert_eq!(listed[0].status, "CONNECTED");
        assert_eq!(listed[0].remote_revocation, "NOT_ATTEMPTED");
        assert_eq!(listed[0].version, 1);
        let got = connections
            .get_connection_projection("workspace-auth-commit", "connection-commit-1")
            .expect("get projection");
        assert_eq!(got, listed[0]);
        assert!(
            connections
                .list_connection_projections("workspace-auth-commit", Some("REVOKED"), 10)
                .expect("empty status filter")
                .is_empty()
        );
    }

    #[test]
    fn disconnect_connection_commits_revoked_and_returns_secret_refs_once() {
        let connections = open_connection_fixture("workspace-disconnect");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_disconnect_1".to_owned(),
                workspace_id: "workspace-disconnect".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-disconnect-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "c".repeat(64));
        let refresh = format!("secret_{}", "d".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-disconnect",
                "auth_attempt_disconnect_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-disconnect",
                "auth_attempt_disconnect_1",
                2,
                "connection-disconnect-1",
                Some("github-user:99"),
            )
            .expect("commit");

        let disconnected = connections
            .disconnect_connection("workspace-disconnect", "connection-disconnect-1", 1)
            .expect("disconnect");
        assert!(!disconnected.replayed);
        assert_eq!(disconnected.projection.status, "REVOKED");
        assert_eq!(
            disconnected.projection.remote_revocation,
            "OWNER_ACTION_REQUIRED"
        );
        assert_eq!(disconnected.projection.version, 2);
        assert_eq!(
            disconnected.secret_ref_ids,
            vec![access.clone(), refresh.clone()]
        );
        assert!(matches!(
            connections.disconnect_connection(
                "workspace-disconnect",
                "connection-disconnect-1",
                1
            ),
            Err(StoreError::Conflict { .. })
        ));
        let replay = connections
            .disconnect_connection("workspace-disconnect", "connection-disconnect-1", 2)
            .expect("exact revoked replay");
        assert!(replay.replayed);
        assert!(replay.secret_ref_ids.is_empty());
        assert_eq!(replay.projection.status, "REVOKED");
        assert_eq!(replay.projection.version, 2);
    }

    #[test]
    fn issue_connector_read_grant_commits_and_replays_for_connected_conversation() {
        let connections = open_connection_fixture("workspace-grant-issue");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_issue_1".to_owned(),
                workspace_id: "workspace-grant-issue".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-issue-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "a".repeat(64));
        let refresh = format!("secret_{}", "b".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-grant-issue",
                "auth_attempt_issue_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-grant-issue",
                "auth_attempt_issue_1",
                2,
                "connection-issue-1",
                Some("github-user:9"),
            )
            .expect("commit");
        connections
            .run_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO conversations(conversation_id, workspace_id, created_at, version)
                         VALUES ('conversation-issue-1', 'workspace-grant-issue', '2026-11-30T00:00:00Z', 1)",
                        [],
                    )
                    .map_err(map_database_error)?;
                Ok(())
            })
            .expect("seed conversation");

        let issued = connections
            .issue_connector_read_grant(
                "workspace-grant-issue",
                "principal-1",
                "connection-issue-1",
                "conversation-issue-1",
                "octo",
                "world",
                "idem-grant-1",
                "grant-issue-1",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("issue grant");
        assert_eq!(issued.capability_grant_id, "grant-issue-1");
        assert_eq!(issued.connection_id, "connection-issue-1");
        assert_eq!(issued.repository_owner, "octo");
        assert_eq!(issued.repository_name, "world");
        assert_eq!(issued.conversation_id.as_deref(), Some("conversation-issue-1"));

        let found = connections
            .find_active_connector_read_grant(
                "workspace-grant-issue",
                "connection-issue-1",
                "octo",
                "world",
                "2026-11-30T12:00:00Z",
            )
            .expect("lookup");
        assert_eq!(found.as_ref().map(|g| g.capability_grant_id.as_str()), Some("grant-issue-1"));

        let replayed = connections
            .issue_connector_read_grant(
                "workspace-grant-issue",
                "principal-1",
                "connection-issue-1",
                "conversation-issue-1",
                "octo",
                "world",
                "idem-grant-1",
                "grant-issue-should-not-create",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("replay grant");
        assert_eq!(replayed.capability_grant_id, "grant-issue-1");

        assert!(matches!(
            connections.issue_connector_read_grant(
                "workspace-grant-issue",
                "principal-1",
                "connection-missing",
                "conversation-issue-1",
                "octo",
                "world",
                "idem-grant-2",
                "grant-issue-2",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            ),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
        fn issue_connector_write_grant_scopes_to_attempt_and_replays() {
        let connections = open_connection_fixture("workspace-grant-write");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_write_1".to_owned(),
                workspace_id: "workspace-grant-write".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-write-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "a".repeat(64));
        let refresh = format!("secret_{}", "b".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-grant-write",
                "auth_attempt_write_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-grant-write",
                "auth_attempt_write_1",
                2,
                "connection-write-1",
                Some("github-user:9"),
            )
            .expect("commit");

        connections
            .run_connection(|connection| {
                let tx = connection.transaction().map_err(map_database_error)?;
                                    tx.execute("INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES ('runtime-local','{}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL',NULL,'{}','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 0");
                tx.execute("INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES ('incarnation-local','runtime-local','2026-11-30T00:00:00Z','0.1',0,'READY','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 1");
                tx.execute("UPDATE runtimes SET current_incarnation_id='incarnation-local' WHERE runtime_id='runtime-local'", []).map_err(map_database_error).expect("seed stmt 1b");
                tx.execute("INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES ('profile-write-1','OPENCODE','OpenCode','2026-11-30T00:00:00Z')", []).map_err(map_database_error).expect("seed stmt 2");
                tx.execute("INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,protocol_version,capabilities_json) VALUES ('endpoint-write-1','profile-write-1','ACP','PROCESS_ADAPTER','1','{}')", []).map_err(map_database_error).expect("seed stmt 3");
                tx.execute("INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES ('binding-write-1','workspace-grant-write','profile-write-1','runtime-local','{}','{}',1,1,'2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 4");
                tx.execute("INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES ('task-write-1','workspace-grant-write',1,1,'RUNNING','binding-write-1','NORMAL','{}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 6");
                tx.execute(
                    "INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                    rusqlite::params![
                        "task-write-1",
                        "workspace-grant-write",
                        1,
                        "[]",
                        "Write a haiku file.",
                        "[]",
                        "[]",
                        "[]",
                        "[]",
                        "[]",
                        "[]",
                        "{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}",
                        "[]",
                        "\"AUTO\"",
                        "{}",
                        "2026-11-30T00:00:00Z",
                        serde_json::json!({"source":"WORKSPACE_DEFAULT","workspace_settings_revision":1,"coworker_id":null,"coworker_revision":null,"strategy":"NATIVE_DEFAULT","native_child_model_policy":"AGENT_DEFAULT","worker_profiles":[],"resolved_at":"2026-11-30T00:00:00Z"}).to_string(),
                    ],
                )
                .map_err(map_database_error).expect("seed spec");
                tx.execute("INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version) VALUES ('planner-write-1','workspace-grant-write','TASK_PLANNING','task-write-1',1,NULL,'binding-write-1','endpoint-write-1','runtime-local','incarnation-local','CLOSED','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',3)", []).map_err(map_database_error).expect("seed planner session");
                tx.execute("INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-write-1',1,1,'planner-write-1',NULL,'[{\"logical_key\":\"write\",\"title\":\"Write\",\"objective\":\"Do work\",\"depends_on_logical_keys\":[],\"required_capabilities\":[],\"acceptance_criteria\":[]}]','2026-11-30T00:00:00Z')", []).map_err(map_database_error).expect("seed plan revision");
                tx.execute("INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-write-1','task-write-1',1,'write','Write','Do work','[]','[]','[]','RUNNING','attempt-write-1','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2)", []).map_err(map_database_error).expect("seed stmt 7");
                tx.execute("INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES ('rwb-write-1','runtime-local','workspace-grant-write','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed rwb");
                tx.execute("INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at,version) VALUES ('environment-write-1','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','workspace-grant-write','task-write-1','attempt-write-1','ATTEMPT_PRIVATE','attempt-write-1-environment','incarnation-local','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]','{}','{}','{}','EXCLUDED','{}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 5");
                tx.execute("INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,capability_grant_ids_json,failover_class,status,created_at,version) VALUES ('attempt-write-1','task-write-1','step-write-1','binding-write-1','runtime-local','incarnation-local','environment-write-1','[]','SAFE_PORTABLE','RUNNING','2026-11-30T00:00:00Z',2)", []).map_err(map_database_error).expect("seed stmt 8");
                tx.commit().map_err(map_database_error)?;
                Ok(())
            })
            .expect("seed task+attempt");

        let issued = connections
            .issue_connector_write_grant(
                "workspace-grant-write",
                "principal-1",
                "connection-write-1",
                "task-write-1",
                "attempt-write-1",
                "octo",
                "world",
                "idem-write-grant-1",
                "grant-write-1",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("issue write grant");
        assert_eq!(issued.capability_grant_id, "grant-write-1");
        assert_eq!(issued.attempt_id, "attempt-write-1");
        assert_eq!(issued.operation_id, "github.issues.comment.create");

        let found = connections
            .find_active_connector_write_grant(
                "workspace-grant-write",
                "connection-write-1",
                "task-write-1",
                "attempt-write-1",
                "octo",
                "world",
                "2026-11-30T12:00:00Z",
            )
            .expect("lookup");
        assert_eq!(
            found.as_ref().map(|g| g.capability_grant_id.as_str()),
            Some("grant-write-1")
        );

        let wrong_attempt = connections
            .find_active_connector_write_grant(
                "workspace-grant-write",
                "connection-write-1",
                "task-write-1",
                "attempt-other",
                "octo",
                "world",
                "2026-11-30T12:00:00Z",
            )
            .expect("lookup other attempt");
        assert!(wrong_attempt.is_none());

        let replayed = connections
            .issue_connector_write_grant(
                "workspace-grant-write",
                "principal-1",
                "connection-write-1",
                "task-write-1",
                "attempt-write-1",
                "octo",
                "world",
                "idem-write-grant-1",
                "grant-write-should-not-create",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("replay write grant");
        assert_eq!(replayed.capability_grant_id, "grant-write-1");
    }

    #[test]
    fn find_active_connector_read_grant_matches_exact_repo_and_ignores_expired() {
        let connections = open_connection_fixture("workspace-grant-read");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_grant_1".to_owned(),
                workspace_id: "workspace-grant-read".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-grant-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "e".repeat(64));
        let refresh = format!("secret_{}", "f".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-grant-read",
                "auth_attempt_grant_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-grant-read",
                "auth_attempt_grant_1",
                2,
                "connection-grant-1",
                Some("github-user:1"),
            )
            .expect("commit");

        connections
            .run_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO conversations(conversation_id, workspace_id, created_at, version)
                         VALUES ('conversation-grant-1', 'workspace-grant-read', '2026-11-29T00:00:00Z', 1)",
                        [],
                    )
                    .map_err(map_database_error)?;
                connection
                    .execute(
                        "INSERT INTO capability_grants(
                            capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                            capability_ref_json, allowed_operations_json, resource_scope_json,
                            secret_refs_json, granted_by_json, expires_at, status, created_at, version
                         ) VALUES (
                            'grant-read-1', 'CONVERSATION', 'conversation-grant-1', NULL, NULL,
                            '{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-grant-1\"}',
                            '[\"github.issues.read\"]',
                            '{\"connection_id\":\"connection-grant-1\",\"repository_owner\":\"octo\",\"repository_name\":\"hello\"}',
                            '[]', '{\"kind\":\"USER\",\"principal_id\":\"principal-1\"}',
                            '2099-01-01T00:00:00Z', 'ACTIVE', '2026-11-29T00:00:00Z', 1
                         )",
                        [],
                    )
                    .map_err(map_database_error)?;
                connection
                    .execute(
                        "INSERT INTO capability_grants(
                            capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                            capability_ref_json, allowed_operations_json, resource_scope_json,
                            secret_refs_json, granted_by_json, expires_at, status, created_at, version
                         ) VALUES (
                            'grant-read-expired', 'CONVERSATION', 'conversation-grant-1', NULL, NULL,
                            '{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-grant-1\"}',
                            '[\"github.issues.read\"]',
                            '{\"connection_id\":\"connection-grant-1\",\"repository_owner\":\"octo\",\"repository_name\":\"other\"}',
                            '[]', '{\"kind\":\"USER\",\"principal_id\":\"principal-1\"}',
                            '2020-01-01T00:00:00Z', 'ACTIVE', '2026-11-29T00:00:00Z', 1
                         )",
                        [],
                    )
                    .map_err(map_database_error)?;
                Ok(())
            })
            .expect("seed grants");

        let found = connections
            .find_active_connector_read_grant(
                "workspace-grant-read",
                "connection-grant-1",
                "octo",
                "hello",
                "2026-11-29T12:00:00Z",
            )
            .expect("lookup");
        assert_eq!(
            found,
            Some(StoredConnectorReadGrant {
                capability_grant_id: "grant-read-1".into(),
                scope_kind: "CONVERSATION".into(),
                conversation_id: Some("conversation-grant-1".into()),
                task_id: None,
                capability_ref_json:
                    "{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-grant-1\"}".into(),
                connection_id: "connection-grant-1".into(),
                operation_id: "github.issues.read".into(),
                repository_owner: "octo".into(),
                repository_name: "hello".into(),
                expires_at: "2099-01-01T00:00:00Z".into(),
            })
        );
        assert!(connections
            .find_active_connector_read_grant(
                "workspace-grant-read",
                "connection-grant-1",
                "octo",
                "other",
                "2026-11-29T12:00:00Z",
            )
            .expect("expired lookup")
            .is_none());
        assert!(connections
            .find_active_connector_read_grant(
                "workspace-other",
                "connection-grant-1",
                "octo",
                "hello",
                "2026-11-29T12:00:00Z",
            )
            .expect("foreign workspace")
            .is_none());

        let access_ref = connections
            .find_connected_access_secret_ref_id("workspace-grant-read", "connection-grant-1")
            .expect("access secret lookup");
        assert_eq!(access_ref.as_deref(), Some(access.as_str()));
        assert!(connections
            .find_connected_access_secret_ref_id("workspace-other", "connection-grant-1")
            .expect("foreign workspace secret")
            .is_none());
    }

    #[test]
    fn orphan_staged_secret_cleanup_targets_exclude_connected_refs_and_expire_pending() {
        let connections = open_connection_fixture("workspace-cleanup");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_orphan_1".to_owned(),
                workspace_id: "workspace-cleanup".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-orphan-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert orphan pending");
        let orphan_access = format!("secret_{}", "a".repeat(64));
        let orphan_refresh = format!("secret_{}", "b".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-cleanup",
                "auth_attempt_orphan_1",
                1,
                &orphan_access,
                &orphan_refresh,
            )
            .expect("stage orphan");

        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_committed_1".to_owned(),
                workspace_id: "workspace-cleanup".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-committed-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert committed pending");
        let owned_access = format!("secret_{}", "c".repeat(64));
        let owned_refresh = format!("secret_{}", "d".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-cleanup",
                "auth_attempt_committed_1",
                1,
                &owned_access,
                &owned_refresh,
            )
            .expect("stage committed");
        connections
            .commit_connected_device_auth(
                "workspace-cleanup",
                "auth_attempt_committed_1",
                2,
                "connection-cleanup-1",
                Some("acct-cleanup"),
            )
            .expect("commit connected");

        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_stale_pending".to_owned(),
                workspace_id: "workspace-cleanup".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-stale-pending".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert stale pending");

        let targets = connections
            .list_orphan_staged_secret_cleanup_targets()
            .expect("list orphans");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].auth_attempt_id, "auth_attempt_orphan_1");
        assert_eq!(
            targets[0].secret_ref_ids,
            vec![orphan_access.clone(), orphan_refresh.clone()]
        );
        assert!(!targets[0]
            .secret_ref_ids
            .iter()
            .any(|id| id == &owned_access || id == &owned_refresh));

        let completed = connections
            .complete_orphan_staged_secret_cleanup(
                "workspace-cleanup",
                "auth_attempt_orphan_1",
                targets[0].version,
            )
            .expect("complete orphan");
        assert_eq!(completed.state, AuthAttemptState::Expired);
        assert!(connections
            .list_orphan_staged_secret_cleanup_targets()
            .expect("empty after complete")
            .is_empty());

        let expired = connections
            .expire_stale_pending_device_auth_attempts()
            .expect("expire pending");
        assert_eq!(expired, 1);
        assert_eq!(
            connections
                .run_connection(|connection| {
                    connection
                        .query_row(
                            "SELECT state FROM auth_attempts
                             WHERE auth_attempt_id = 'auth_attempt_stale_pending'",
                            [],
                            |row| row.get::<_, String>(0),
                        )
                        .map_err(map_database_error)
                })
                .expect("stale state"),
            "EXPIRED"
        );
        assert_eq!(
            connections
                .connection_status("workspace-cleanup", "connection-cleanup-1")
                .expect("connected survives"),
            "CONNECTED"
        );
    }
}
