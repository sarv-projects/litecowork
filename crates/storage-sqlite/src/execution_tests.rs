#[cfg(test)]
mod delegation_admission_tests {
    use super::*;

    #[test]
    fn parent_and_profile_pin_must_be_absent_or_complete() {
        assert!(validate_parent_profile_tuple(None, None, None).is_ok());
        assert!(validate_parent_profile_tuple(Some("parent"), Some("profile"), Some(1)).is_ok());
        assert!(validate_parent_profile_tuple(Some("parent"), None, None).is_err());
        assert!(validate_parent_profile_tuple(None, Some("profile"), Some(1)).is_err());
        assert!(validate_parent_profile_tuple(Some("parent"), Some("profile"), None).is_err());
    }
}

#[cfg(test)]
mod lead_attempt_admission_tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use storage_core::CapabilityDispatchStore;

    const AT: &str = "2026-11-29T12:00:00.000000000Z";
    const FENCE: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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
                return Err(StoreError::Blob("unknown key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn state_database(directory: &tempfile::TempDir) -> std::path::PathBuf {
        directory.path().join("state").join("state.sqlite3")
    }

    fn test_store(directory: &tempfile::TempDir) -> SqliteWorkspaceStore {
        SqliteWorkspaceStore::open(
            state_database(directory),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([41_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(1),
            },
        )
        .expect("SQLite store opens")
    }

    fn event(id: &str) -> storage_core::ExecutionEventContext {
        storage_core::ExecutionEventContext {
            event_id: id.to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            hlc_timestamp: AT.to_owned(),
            correlation_id: "correlation-admit".to_owned(),
            causation_id: None,
            recorded_at: AT.to_owned(),
        }
    }

    fn seed_ready_task(directory: &tempfile::TempDir) -> String {
        let planned = json!([{
            "logical_key": "work",
            "title": "Work",
            "objective": "Do work",
            "depends_on_logical_keys": [],
            "required_capabilities": [],
            "acceptance_criteria": [],
        }]);
        let plan_digest = digest(&canonical_json(&planned).expect("plan digest"));
        let planned_json = serde_json::to_string(&planned).expect("encode planned steps");
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("disable fixture foreign keys");
        connection
            .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
            .expect("relax Environment preview guard");
        connection
            .execute_batch(&format!(
                "INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at,version)
                 VALUES('ws','Workspace','owner','LOCAL_ONLY','ACTIVE','{AT}','{AT}',1);
                 INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation','runtime','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-1','runtime','ws','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-1','ws','profile-1','runtime','{{}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-1','ws',1,1,'READY','binding-1','[]','NORMAL','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-1','ws',1,'[]','objective','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('planner-session','ws','TASK_PLANNING','task-1',1,NULL,'binding-1','endpoint-1','runtime','incarnation','CLOSED','{AT}','{AT}',1);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                 VALUES('task-1',1,1,'planner-session',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                 VALUES('step-1','task-1',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);
                 INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,created_at,updated_at,version)
                 VALUES('environment-1','runtime','LOCAL','DETERMINISTIC','TASK_RETAINED','ws','task-1',NULL,'TASK_SHARED','Local','incarnation','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','{{}}','{{}}','{{}}','EXCLUDED','{AT}','{AT}',1);"
            ))
            .expect("seed ready Task fixture");
        plan_digest
    }

    #[test]
    fn lead_attempt_admission_commits_attempt_lease_and_replays() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store);
        let command = AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "admit-request-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-1".to_owned(),
            lease_id: "lease-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-1".to_owned(),
            agent_session_id: None,
            endpoint_id: None,
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            lease_duration_ms: 60_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event("attempt-event"),
                lease: event("lease-event"),
                step: event("step-event"),
                task_status: Some(event("task-event")),
                budget: vec![],
            },
        };
        let committed = attempt_store
            .admit_step_attempt(command.clone())
            .expect("lead Attempt admission commits");
        assert!(!committed.replayed);
        assert_eq!(committed.attempt.attempt_id, "attempt-1");
        assert_eq!(
            committed.attempt.status,
            storage_core::AttemptState::Preparing
        );
        assert_eq!(
            committed.lease.state,
            storage_core::ExecutionLeaseState::Active
        );
        assert_eq!(committed.step.status, "RUNNING");
        assert_eq!(committed.task.status, "RUNNING");
        assert_eq!(committed.lease.epoch, 1);
        assert!(
            committed
                .events
                .iter()
                .any(|event| event.event_type == "attempt.created.v1")
        );
        assert!(
            committed
                .events
                .iter()
                .any(|event| event.event_type == "lease.acquired.v1")
        );

        let replayed = attempt_store
            .admit_step_attempt(command)
            .expect("exact admit replay");
        assert!(replayed.replayed);
        assert_eq!(replayed.attempt.attempt_id, committed.attempt.attempt_id);
        assert_eq!(replayed.lease.lease_id, committed.lease.lease_id);

        let listed = attempt_store
            .list_step_attempts("ws", "task-1", 50)
            .expect("list committed Attempts");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].attempt_id, "attempt-1");
        assert_eq!(listed[0].step_id, "step-1");
        assert_eq!(listed[0].status, storage_core::AttemptState::Preparing);

        assert!(matches!(
            attempt_store.list_step_attempts("ws", "task-missing", 50),
            Err(StoreError::NotFound)
        ));

        let loaded = attempt_store
            .get_step_attempt("ws", "task-1", "attempt-1")
            .expect("get committed Attempt");
        assert_eq!(
            loaded.as_ref().map(|row| row.attempt_id.as_str()),
            Some("attempt-1")
        );
        assert_eq!(
            attempt_store
                .get_step_attempt("ws", "task-1", "attempt-missing")
                .expect("missing Attempt is None"),
            None
        );
        assert!(matches!(
            attempt_store.get_step_attempt("ws", "task-missing", "attempt-1"),
            Err(StoreError::NotFound)
        ));

        let lease = attempt_store
            .get_execution_lease("ws", "task-1", "lease-1")
            .expect("get committed ExecutionLease");
        assert_eq!(
            lease.as_ref().map(|row| row.lease_id.as_str()),
            Some("lease-1")
        );
        assert_eq!(
            attempt_store
                .get_execution_lease("ws", "task-1", "lease-missing")
                .expect("missing lease is None"),
            None
        );
        assert!(matches!(
            attempt_store.get_execution_lease("ws", "task-missing", "lease-1"),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn lead_attempt_admission_commits_attempt_private_environment_and_starting_session() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute("DELETE FROM environments WHERE environment_id = 'environment-1'", [])
            .expect("remove seeded TASK_SHARED Environment");
        drop(connection);
        let attempt_store = SqliteStepAttemptStore::new(store);
        let command = AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "admit-session-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-session-1".to_owned(),
            lease_id: "lease-session-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-attempt-1".to_owned(),
            agent_session_id: Some("session-attempt-1".to_owned()),
            endpoint_id: Some("endpoint-1".to_owned()),
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            lease_duration_ms: 60_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event("attempt-session-event"),
                lease: event("lease-session-event"),
                step: event("step-session-event"),
                task_status: Some(event("task-session-event")),
                budget: vec![],
            },
        };
        let committed = attempt_store
            .admit_step_attempt(command)
            .expect("lead Attempt with STARTING session commits");
        assert_eq!(
            committed.attempt.agent_session_id.as_deref(),
            Some("session-attempt-1")
        );
        assert_eq!(committed.attempt.environment_id, "environment-attempt-1");
        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let (scope, status, environment_id, attempt_id): (String, String, String, String) =
            connection
                .query_row(
                    "SELECT scope_kind, status, environment_id, attempt_id
                     FROM agent_sessions WHERE agent_session_id = 'session-attempt-1'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .expect("STARTING AgentSession row");
        assert_eq!(scope, "ATTEMPT_EXECUTION");
        assert_eq!(status, "STARTING");
        assert_eq!(environment_id, "environment-attempt-1");
        assert_eq!(attempt_id, "attempt-session-1");
        let (lifetime, sharing, owner_attempt): (String, String, String) = connection
            .query_row(
                "SELECT lifetime, sharing_scope, owner_attempt_id
                 FROM environments WHERE environment_id = 'environment-attempt-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("ATTEMPT_PRIVATE Environment row");
        assert_eq!(lifetime, "ATTEMPT");
        assert_eq!(sharing, "ATTEMPT_PRIVATE");
        assert_eq!(owner_attempt, "attempt-session-1");
    }

    #[test]
    fn lead_attempt_admission_reuses_preprepared_attempt_private_environment() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys for pre-prepared Environment");
        connection
            .execute_batch(&format!(
                "INSERT INTO environments(
                    environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                    owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                    status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                    resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                    isolation_json,created_at,updated_at,version
                 ) VALUES (
                    'environment-prepped-1','runtime','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','ws',
                    'task-1','attempt-prepped-1','ATTEMPT_PRIVATE','attempt-attempt-prepped-1-environment',
                    'incarnation','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',
                    '{{\"cpu_millis\":1000,\"memory_bytes\":268435456,\"storage_bytes\":67108864,\"max_processes\":32,\"max_lifetime_seconds\":300}}',
                    '{{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}}',
                    '{{\"max_wall_time_ms\":300000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":0,\"max_concurrency\":1}}',
                    'EXCLUDED',
                    '{{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"NAMESPACE\",\"network\":\"NONE\",\"write_scope\":{{\"workspace_id\":\"ws\",\"resource_ids\":[]}}}}',
                    '{AT}','{AT}',1
                 );"
            ))
            .expect("seed pre-prepared ATTEMPT_PRIVATE Environment");
        drop(connection);
        let attempt_store = SqliteStepAttemptStore::new(store);
        let command = AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "admit-prepped-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-prepped-1".to_owned(),
            lease_id: "lease-prepped-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-prepped-1".to_owned(),
            agent_session_id: Some("session-prepped-1".to_owned()),
            endpoint_id: Some("endpoint-1".to_owned()),
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            lease_duration_ms: 60_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event("attempt-prepped-event"),
                lease: event("lease-prepped-event"),
                step: event("step-prepped-event"),
                task_status: Some(event("task-prepped-event")),
                budget: vec![],
            },
        };
        let committed = attempt_store
            .admit_step_attempt(command)
            .expect("lead Attempt reuses pre-prepared ATTEMPT_PRIVATE Environment");
        assert_eq!(committed.attempt.environment_id, "environment-prepped-1");
        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let version: i64 = connection
            .query_row(
                "SELECT version FROM environments WHERE environment_id = 'environment-prepped-1'",
                [],
                |row| row.get(0),
            )
            .expect("reused Environment row");
        assert_eq!(version, 1, "pre-prepared Environment must not be rewritten");
        let session_status: String = connection
            .query_row(
                "SELECT status FROM agent_sessions WHERE agent_session_id = 'session-prepped-1'",
                [],
                |row| row.get(0),
            )
            .expect("STARTING session");
        assert_eq!(session_status, "STARTING");
    }

    const FUTURE: &str = "2099-12-31T00:00:00.000000000Z";
    const HOST_ID: &str = "host-attempt-1";

    fn seed_attempt_execution_host_readiness(directory: &tempfile::TempDir) {
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys");
        connection
            .execute_batch(&format!(
                "INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at)
                 VALUES('profile-1','test-provider','Profile','{AT}');
                 INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,capabilities_json)
                 VALUES('endpoint-1','profile-1','ACP','PROCESS_ADAPTER','[]');
                 INSERT INTO agent_endpoint_bindings(endpoint_id,runtime_id,runtime_incarnation_id,endpoint_ref,observed_at,expires_at)
                 VALUES('endpoint-1','runtime','incarnation','local://endpoint-1','{AT}',NULL);
                 INSERT INTO agent_host_instances(
                    host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,
                    hosting_mode,state,ownership,started_at,last_used_at
                 ) VALUES (
                    '{HOST_ID}','runtime','incarnation','profile-1','endpoint-1',
                    'LOCAL_PER_SESSION','READY','LITECOWORK','{AT}','{AT}'
                 );
                 -- Empty {{}} policy makes json_extract(mode) NULL and fails host-ready EXISTS.
                 UPDATE agent_bindings
                    SET endpoint_selection_policy_json =
                        '{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}'
                  WHERE agent_binding_id='binding-1';"
            ))
            .expect("seed Attempt-execution host readiness");
    }

    fn seed_attempt_grant_and_activation(directory: &tempfile::TempDir, attempt_id: &str) {
        let capability_ref = serde_json::json!({
            "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
            "identity_kind": "CORE_BUILTIN",
            "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
            "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
            "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
        });
        let capability_ref_json =
            serde_json::to_string(&capability_ref).expect("encode capability ref");
        let operation = storage_core::CORE_FILE_REPLACE_CAPABILITY_ID;
        let allowed = serde_json::to_string(&serde_json::json!([operation])).expect("ops");
        let resource_scope = serde_json::to_string(&serde_json::json!({
            "resource_refs": [],
            "operation_ids": [operation],
            "constraints": {}
        }))
        .expect("scope");
        let granted_by = serde_json::to_string(&serde_json::json!({
            "kind": "CORE_TRUST",
            "policy_id": "litecowork.standard",
            "policy_revision": 1,
        }))
        .expect("granted_by");
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys");
        connection
            .execute_batch(&format!(
                "INSERT INTO capability_grants(
                    capability_grant_id,scope_kind,task_id,attempt_id,capability_ref_json,
                    allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,
                    expires_at,status,created_at,version
                 ) VALUES (
                    'grant-1','ATTEMPT_EXECUTION','task-1','{attempt_id}','{capability_ref_json}',
                    '{allowed}','{resource_scope}','[]','{granted_by}',
                    '{FUTURE}','ACTIVE','{AT}',1
                 );
                 INSERT INTO capability_activations(
                    activation_id,workspace_id,scope_kind,task_id,attempt_id,capability_ref_json,
                    runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at,version
                 ) VALUES (
                    'activation-1','ws','ATTEMPT_EXECUTION','task-1','{attempt_id}','{capability_ref_json}',
                    'runtime','incarnation','{mode}','ACTIVE','HEALTHY','{AT}','{AT}',1
                 );",
                mode = storage_core::CORE_FILE_REPLACE_ACTIVATION_MODE
            ))
            .expect("seed Attempt grant and activation");
    }

    fn session_bound_admit_command(plan_digest: String, request_id: &str) -> AdmitStepAttempt {
        AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: request_id.to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-session-1".to_owned(),
            lease_id: "lease-session-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-attempt-1".to_owned(),
            agent_session_id: Some("session-attempt-1".to_owned()),
            endpoint_id: Some("endpoint-1".to_owned()),
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            // Keep the lease live against wall-clock `now` for Invocation create.
            lease_duration_ms: 31_536_000_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event(&format!("{request_id}-attempt")),
                lease: event(&format!("{request_id}-lease")),
                step: event(&format!("{request_id}-step")),
                task_status: Some(event(&format!("{request_id}-task"))),
                budget: vec![],
            },
        }
    }

    fn clear_shared_environment(directory: &tempfile::TempDir) {
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .execute(
                "DELETE FROM environments WHERE environment_id = 'environment-1'",
                [],
            )
            .expect("remove seeded TASK_SHARED Environment");
    }

    fn activate_attempt_execution(
        store: &SqliteWorkspaceStore,
        environment_id: &str,
    ) -> storage_core::CommittedAttemptExecutionActivation {
        let activation = storage_core::ActivateAttemptExecutionSession {
            workspace_id: "ws".to_owned(),
            agent_session_id: "session-attempt-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: AT.to_owned(),
            host_instance_id: HOST_ID.to_owned(),
            native_session_ref: Some("native-attempt-1".to_owned()),
            session_event: storage_core::EventDraft {
                event_id: "event-session-started-1".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-activate".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({
                    "agent_session_id": "session-attempt-1",
                    "scope": {
                        "kind": "ATTEMPT_EXECUTION",
                        "task_id": "task-1",
                        "attempt_id": "attempt-session-1",
                    },
                    "environment_id": environment_id,
                    "agent_binding_id": "binding-1",
                    "endpoint_id": "endpoint-1",
                    "runtime_id": "runtime",
                    "runtime_incarnation_id": "incarnation",
                    "task_spec_revision": 1,
                    "session_state": "ACTIVE",
                    "reported_at": AT,
                }),
                recorded_at: AT.to_owned(),
            },
            attempt_status_event: storage_core::EventDraft {
                event_id: "event-attempt-running-1".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-session-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-activate".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: json!({
                    "attempt_id": "attempt-session-1",
                    "from": "PREPARING",
                    "to": "RUNNING",
                    "reason_code": "SESSION_READY",
                    "aggregate_version": 2,
                }),
                recorded_at: AT.to_owned(),
            },
        };
        storage_core::AgentSessionStore::activate_attempt_execution_session(store, activation)
            .expect("Attempt-execution activation commits")
    }

    #[test]
    fn attempt_execution_activation_commits_session_active_and_attempt_running() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        seed_attempt_execution_host_readiness(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(plan_digest, "admit-activate-1"))
            .expect("session-bound admit");

        let activated = activate_attempt_execution(&store, "environment-attempt-1");
        assert_eq!(activated.session.status, "ACTIVE");
        assert_eq!(activated.session.version, 2);
        assert_eq!(activated.attempt_id, "attempt-session-1");
        assert_eq!(activated.attempt_status, "RUNNING");
        assert_eq!(activated.attempt_version, 2);
        assert_eq!(
            activated.session_event.event_type,
            "agent.session.started.v1"
        );
        assert_eq!(
            activated.attempt_status_event.event_type,
            "attempt.status.changed.v1"
        );

        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let session_status: String = connection
            .query_row(
                "SELECT status FROM agent_sessions WHERE agent_session_id='session-attempt-1'",
                [],
                |row| row.get(0),
            )
            .expect("session row");
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id='attempt-session-1'",
                [],
                |row| row.get(0),
            )
            .expect("attempt row");
        let host_state: String = connection
            .query_row(
                "SELECT state FROM agent_host_instances WHERE host_instance_id=?1",
                [HOST_ID],
                |row| row.get(0),
            )
            .expect("host row");
        let binding_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM agent_session_host_bindings WHERE agent_session_id='session-attempt-1'",
                [],
                |row| row.get(0),
            )
            .expect("host binding count");
        assert_eq!(session_status, "ACTIVE");
        assert_eq!(attempt_status, "RUNNING");
        assert_eq!(host_state, "BUSY");
        assert_eq!(binding_count, 1);
    }

    #[test]
    fn attempt_execution_activation_refuses_expired_or_inactive_lease() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        seed_attempt_execution_host_readiness(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(plan_digest, "admit-activate-expired"))
            .expect("session-bound admit");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "UPDATE execution_leases SET expires_at='2020-01-01T00:00:00.000000000Z'
                 WHERE lease_id='lease-session-1'",
                [],
            )
            .expect("expire lease");
        drop(connection);

        let activation = storage_core::ActivateAttemptExecutionSession {
            workspace_id: "ws".to_owned(),
            agent_session_id: "session-attempt-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: AT.to_owned(),
            host_instance_id: HOST_ID.to_owned(),
            native_session_ref: None,
            session_event: storage_core::EventDraft {
                event_id: "event-session-started-expired".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-expired".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({
                    "agent_session_id": "session-attempt-1",
                    "scope": {
                        "kind": "ATTEMPT_EXECUTION",
                        "task_id": "task-1",
                        "attempt_id": "attempt-session-1",
                    },
                    "environment_id": "environment-attempt-1",
                    "agent_binding_id": "binding-1",
                    "endpoint_id": "endpoint-1",
                    "runtime_id": "runtime",
                    "runtime_incarnation_id": "incarnation",
                    "task_spec_revision": 1,
                    "session_state": "ACTIVE",
                    "reported_at": AT,
                }),
                recorded_at: AT.to_owned(),
            },
            attempt_status_event: storage_core::EventDraft {
                event_id: "event-attempt-running-expired".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-session-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-expired".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: json!({
                    "attempt_id": "attempt-session-1",
                    "from": "PREPARING",
                    "to": "RUNNING",
                    "reason_code": "SESSION_READY",
                    "aggregate_version": 2,
                }),
                recorded_at: AT.to_owned(),
            },
        };
        let result =
            storage_core::AgentSessionStore::activate_attempt_execution_session(&store, activation);
        assert!(matches!(result, Err(StoreError::Invalid(_))));

        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let session_status: String = connection
            .query_row(
                "SELECT status FROM agent_sessions WHERE agent_session_id='session-attempt-1'",
                [],
                |row| row.get(0),
            )
            .expect("session row");
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id='attempt-session-1'",
                [],
                |row| row.get(0),
            )
            .expect("attempt row");
        assert_eq!(session_status, "STARTING");
        assert_eq!(attempt_status, "PREPARING");
    }

    #[test]
    fn attempt_invocation_create_refuses_while_session_starting() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(plan_digest, "admit-create-starting"))
            .expect("session-bound admit leaves STARTING");
        seed_attempt_grant_and_activation(&directory, "attempt-session-1");
        let dispatch = crate::SqliteCapabilityDispatchStore::new(store);
        let result = dispatch.create_attempt_capability_invocation(
            storage_core::CreateAttemptCapabilityInvocationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-create-while-starting".to_owned(),
                invocation_id: "inv-while-starting".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-session-1".to_owned(),
                capability_ref: json!({
                    "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                    "identity_kind": "CORE_BUILTIN",
                    "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
                    "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                    "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
                }),
                operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                request_digest: format!("sha256:{}", "d".repeat(64)),
                execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                event: storage_core::CapabilityInvocationEventContext {
                    event_id: "event-create-while-starting".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_runtime_incarnation_id: "incarnation".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr-create-starting".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            },
        );
        assert!(matches!(result, Err(StoreError::Invalid(message)) if message.contains(
            "ATTEMPT_INVOCATION_CREATE_AUTHORITY_UNAVAILABLE"
        )));
    }

    #[test]
    fn attempt_execution_activation_then_create_attempt_capability_invocation_succeeds() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        seed_attempt_execution_host_readiness(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(
                plan_digest,
                "admit-activate-then-create",
            ))
            .expect("session-bound admit");
        let activated = activate_attempt_execution(&store, "environment-attempt-1");
        assert_eq!(activated.session.status, "ACTIVE");
        assert_eq!(activated.attempt_status, "RUNNING");
        seed_attempt_grant_and_activation(&directory, "attempt-session-1");

        let dispatch = crate::SqliteCapabilityDispatchStore::new(store);
        let committed = dispatch
            .create_attempt_capability_invocation(
                storage_core::CreateAttemptCapabilityInvocationCommit {
                    workspace_id: "ws".to_owned(),
                    runtime_id: "runtime".to_owned(),
                    runtime_incarnation_id: "incarnation".to_owned(),
                    request_id: "request-create-after-activate".to_owned(),
                    invocation_id: "inv-after-activate".to_owned(),
                    capability_grant_id: "grant-1".to_owned(),
                    task_id: "task-1".to_owned(),
                    attempt_id: "attempt-session-1".to_owned(),
                    capability_ref: json!({
                        "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                        "identity_kind": "CORE_BUILTIN",
                        "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
                        "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                        "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
                    }),
                    operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                    request_digest: format!("sha256:{}", "d".repeat(64)),
                    execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                    event: storage_core::CapabilityInvocationEventContext {
                        event_id: "event-create-after-activate".to_owned(),
                        origin_runtime_id: "runtime".to_owned(),
                        origin_runtime_incarnation_id: "incarnation".to_owned(),
                        hlc_timestamp: AT.to_owned(),
                        correlation_id: "corr-create-after".to_owned(),
                        causation_id: None,
                        recorded_at: AT.to_owned(),
                    },
                },
            )
            .expect("Invocation create after activation");
        assert!(!committed.replayed);
        assert_eq!(committed.invocation.invocation_id, "inv-after-activate");
        assert_eq!(
            committed.invocation.agent_session_id,
            "session-attempt-1"
        );
        assert_eq!(committed.invocation.status, storage_core::InvocationStatus::Created);
    }
}
