#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use storage_core::{
        CapabilityDispatchEvents, CreateAttemptCapabilityInvocationCommit,
        EnsureCoreBuiltinAttemptActivationCommit, TrustDispatchDecision,
    };

    const AT: &str = "2026-10-20T10:00:00Z";
    const FUTURE: &str = "2099-01-01T00:00:00Z";
    const CAPABILITY_REF: &str = "{\"capability_id\":\"mail.send\",\"identity_kind\":\"PACKAGE_COMPONENT\",\"source\":\"test:litespm\",\"package_version\":\"1.0.0\",\"digest\":\"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}";

    #[derive(Clone)]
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
            _workspace_id: &str,
            _purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version,
                bytes: zeroize::Zeroizing::new(self.0),
            })
        }
    }

    fn state_database(directory: &tempfile::TempDir) -> std::path::PathBuf {
        directory.path().join("state").join("state.sqlite3")
    }

    fn test_store(directory: &tempfile::TempDir) -> SqliteWorkspaceStore {
        let blob_store = Arc::new(FileBlobStore::new(
            directory.path().join("blobs"),
            TestKeys([29_u8; 32]),
        ));
        SqliteWorkspaceStore::open(
            state_database(directory),
            blob_store,
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(1),
            },
        )
        .expect("SQLite store opens")
    }

    /// Verify the shipped v26/v38 dispatch guards before exercising the writer.
    fn assert_dispatch_admission_ddl(connection: &Connection) {
        // The production schema now carries the dispatch admission itself: version
        // twenty-six drops the blanket creation block, allows CREATED to DISPATCHED in
        // the transition guard, and refuses a dispatch that is not bound to a consumed
        // approval for the exact Effect. Version thirty-eight narrows that ApprovalUse
        // guard to Effect-bound rows only so connector READ Invocations may DISPATCH
        // with a null effect_id. Nothing is patched on top of the shipped schema.
        let guard: String = connection
            .query_row(
                "SELECT COALESCE((SELECT sql FROM sqlite_master WHERE type='trigger' AND name='capability_invocation_dispatch_requires_consumed_approval'), '')",
                [],
                |row| row.get(0),
            )
            .expect("read the dispatch approval guard");
        assert!(
            guard.contains("INVOCATION_DISPATCH_REQUIRES_CONSUMED_APPROVAL"),
            "the production schema must refuse a dispatch without a consumed approval"
        );
        assert!(
            guard.contains("NEW.scope_kind = 'ATTEMPT_EXECUTION'"),
            "v38 must still refuse Attempt-execution DISPATCH without a bound Effect"
        );
        let closed: String = connection
            .query_row(
                "SELECT COALESCE((SELECT sql FROM sqlite_master WHERE type='trigger' AND name='capability_invocation_creation_admission_closed'), '')",
                [],
                |row| row.get(0),
            )
            .expect("read the removed creation guard");
        assert!(
            closed.is_empty(),
            "the blanket creation block must be gone in the production schema"
        );
    }

    fn seed_fixture(directory: &tempfile::TempDir) -> Result<(), StoreError> {
        seed_fixture_with_target(directory, None, None)
    }

    fn seed_file_replacement_fixture(
        directory: &tempfile::TempDir,
        target: &Value,
        grant_scope_override: Option<&Value>,
    ) -> Result<(), StoreError> {
        seed_fixture_with_target(directory, Some(target), grant_scope_override)
    }

    fn seed_fixture_with_target(
        directory: &tempfile::TempDir,
        file_replacement_target: Option<&Value>,
        grant_scope_override: Option<&Value>,
    ) -> Result<(), StoreError> {
        let is_file_replacement = file_replacement_target.is_some();
        let capability_ref = if is_file_replacement {
            core_file_replacement_capability_ref()
        } else {
            serde_json::from_str(CAPABILITY_REF).expect("generic capability ref")
        };
        let capability_ref_json = encode(&capability_ref)?;
        let operation = if is_file_replacement {
            storage_core::CORE_FILE_REPLACE_CAPABILITY_ID
        } else {
            "external.message.send"
        };
        let allowed_operations_json = encode(&json!([operation]))?;
        let execution_method = if is_file_replacement {
            "DETERMINISTIC_LOCAL"
        } else {
            "STRUCTURED_API"
        };
        let grant_resource_scope = grant_scope_override.cloned().unwrap_or_else(|| {
            file_replacement_target
                .map(file_replacement_grant_resource_scope)
                .unwrap_or_else(|| json!({"operation_ids": [operation]}))
        });
        let grant_resource_scope_json = encode(&grant_resource_scope)?;
        let granted_by_json = if is_file_replacement {
            encode(&json!({
                "kind": "CORE_TRUST",
                "policy_id": "litecowork.standard",
                "policy_revision": 1,
            }))?
        } else {
            encode(&json!({"principal_id":"owner","kind":"USER"}))?
        };
        let effect_target = file_replacement_target
            .cloned()
            .unwrap_or_else(|| json!("mailbox:user@example.test"));
        let effect_target_json = encode(&effect_target)?;
        let approval_target = file_replacement_target
            .map(file_replacement_approval_target)
            .unwrap_or_else(target_ref);
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("disable fixture foreign keys");
        connection
            .execute_batch("DROP TRIGGER environment_requires_issued_preview;")
            .expect("relax the unrelated Environment preview guard for the fixture");
        connection
            .execute_batch(&format!(
                "INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at,version)
                 VALUES('ws','Workspace','owner','LOCAL_ONLY','ACTIVE','{AT}','{AT}',1);
                 INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime','{{}}','0.1','linux','x86_64','[]','LOCAL','ONLINE','MANUAL','incarnation','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation','runtime','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('binding','runtime','ws','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-1','ws','profile-1','runtime','{{}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-1','ws',1,1,'RUNNING','binding-1','[]','NORMAL','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-1','ws',1,'[]','objective','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('session-1','ws','ATTEMPT_EXECUTION','task-1',1,'attempt-1','binding-1','endpoint-1','runtime','incarnation','ACTIVE','{AT}','{AT}',1);
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                 VALUES('step-1','task-1',1,'key-1','title','objective','[]','[]','[]','RUNNING','attempt-1','{AT}','{AT}',1);
                 INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,created_at,updated_at,version)
                 VALUES('environment-1','runtime','LOCAL','DETERMINISTIC','ATTEMPT','ws','task-1','attempt-1','ATTEMPT_PRIVATE','Local','incarnation','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','{{}}','{{}}','{{}}','EXCLUDED','{AT}','{AT}',1);
                 INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,agent_session_id,runtime_id,runtime_incarnation_id,environment_id,capability_grant_ids_json,execution_lease_id,failover_class,status,started_at,created_at,version)
                 VALUES('attempt-1','task-1','step-1','binding-1','session-1','runtime','incarnation','environment-1','[]','lease-1','SAFE_PORTABLE','RUNNING','{AT}','{AT}',1);
                 INSERT INTO execution_leases(lease_id,task_id,step_id,attempt_id,runtime_id,runtime_incarnation_id,epoch,issuer_key_version,fencing_token_digest,state,acquired_at,renew_by,expires_at,version)
                 VALUES('lease-1','task-1','step-1','attempt-1','runtime','incarnation',7,1,'sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc','ACTIVE','{AT}','{AT}','{FUTURE}',1);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                 VALUES('task-1',1,1,'session-1','attempt-1','[]','{AT}');
                 INSERT INTO capability_grants(capability_grant_id,scope_kind,task_id,attempt_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,expires_at,status,created_at,version)
                 VALUES('grant-1','ATTEMPT_EXECUTION','task-1','attempt-1','{capability_ref_json}','{allowed_operations_json}','{grant_resource_scope_json}','[]','{granted_by_json}','{FUTURE}','ACTIVE','{AT}',1);
                 INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,task_id,attempt_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at,version)
                 VALUES('activation-1','ws','ATTEMPT_EXECUTION','task-1','attempt-1','{capability_ref_json}','runtime','incarnation','MCP','ACTIVE','HEALTHY','{AT}','{AT}',1);"
            ))
            .map_err(|error| {
                StoreError::Database(format!("seed dispatch fixture failed: {error}"))
            })?;
        assert_dispatch_admission_ddl(&connection);
        connection
            .execute_batch(&format!(
                "INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,task_id,attempt_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,execution_method,capability_grant_id,status,partial_result_refs_json,result_refs_json,created_at,updated_at,version)
                 VALUES('inv-1','ws','ATTEMPT_EXECUTION','task-1','attempt-1','session-1','activation-1','{capability_ref_json}','{operation}','sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd','{execution_method}','grant-1','CREATED','[]','[]','{AT}','{AT}',1);
                 INSERT INTO effects(effect_id,task_id,attempt_id,capability_ref_json,operation,target_json,idempotency_key,state,request_digest,capability_invocation_id,execution_method,dispatch_ordinal,created_at,updated_at,version)
                 VALUES('effect-1','task-1','attempt-1','{capability_ref_json}','{operation}','{effect_target_json}',NULL,'PROPOSED','sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd','inv-1','{execution_method}',0,'{AT}','{AT}',1);"
            ))
            .map_err(|error| {
                StoreError::Database(format!("seed invocation and effect failed: {error}"))
            })?;
        seed_approval_for(&connection, approval_target, operation)?;
        Ok(())
    }

    fn scope_digest() -> String {
        digest(
            &canonical_json(&json!({
                "workspace_id": "ws",
                "scope": {
                    "kind": "ATTEMPT_EXECUTION",
                    "task_id": "task-1",
                    "attempt_id": "attempt-1",
                },
            }))
            .expect("canonical scope"),
        )
    }

    fn target_ref() -> Value {
        json!({
            "capability_ref": serde_json::from_str::<Value>(CAPABILITY_REF).expect("capability ref"),
            "target_digest": digest(
                &canonical_json(&json!("mailbox:user@example.test")).expect("canonical target")
            ),
            "execution_method": "STRUCTURED_API",
            "effect_id": "effect-1",
        })
    }

    fn seed_approval_for(
        connection: &Connection,
        target: Value,
        operation: &str,
    ) -> Result<(), StoreError> {
        let scope = scope_digest();
        let action_digest = digest(
            &canonical_json(&json!({
                "task_id": "task-1",
                "attempt_id": "attempt-1",
                "action": operation,
                "target": target,
                "scope_digest": scope,
            }))
            .expect("canonical action"),
        );
        connection
            .execute(
                "INSERT INTO approvals(approval_id,task_id,requested_by_attempt,kind,action_summary,target_ref_json,scope_digest,action_digest,risk,required_assurance,status,requested_at,expires_at,version)
                 VALUES('approval-1','task-1','attempt-1',?1,'Approve operation',?2,?3,?4,'SENSITIVE','APPROVE_SENSITIVE','APPROVED',?5,?6,1)",
                params![
                    operation,
                    encode(&target).expect("encode target"),
                    scope,
                    action_digest,
                    AT,
                    FUTURE
                ],
            )
            .map_err(|error| {
                StoreError::Database(format!("seed approval failed: {error}"))
            })?;
        Ok(())
    }

    fn core_file_replacement_capability_ref() -> Value {
        json!({
            "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
            "identity_kind": "CORE_BUILTIN",
            "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
            "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
            "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
        })
    }

    fn file_replacement_target(include_unknown_field: bool) -> Value {
        let mut target = json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "target_relative_path": "src/main.rs",
            "base_revision_digest": format!("sha256:{}", "a".repeat(64)),
            "content": {
                "workspace_id": "ws",
                "resource_id": "candidate-1",
                "revision_id": "candidate-revision-1"
            },
            "content_digest": format!("sha256:{}", "b".repeat(64)),
            "content_bytes": 18,
            "plan_action_digest": format!("sha256:{}", "c".repeat(64)),
        });
        if include_unknown_field {
            target["unexpected_authority"] = json!(true);
        }
        target
    }

    fn file_replacement_grant_resource_scope(target: &Value) -> Value {
        json!({
            "resource_refs": [target["content"].clone()],
            "operation_ids": [storage_core::CORE_FILE_REPLACE_CAPABILITY_ID],
            "constraints": {
                "workspace_root_id": target["workspace_root_id"],
                "target_relative_path": target["target_relative_path"],
                "base_revision_digest": target["base_revision_digest"],
                "max_bytes": 128,
                "candidate_content_digest": target["content_digest"],
                "candidate_size_bytes": target["content_bytes"],
                "plan_action_digest": target["plan_action_digest"],
            }
        })
    }

    fn file_replacement_approval_target(target: &Value) -> Value {
        json!({
            "capability_ref": core_file_replacement_capability_ref(),
            "target_digest": digest(&canonical_json(target).expect("canonical target")),
            "execution_method": "DETERMINISTIC_LOCAL",
            "effect_id": "effect-1",
        })
    }

    fn file_replacement_commit(request_id: &str, target: &Value) -> AdmitCapabilityDispatchCommit {
        let mut commit = commit(request_id);
        let capability_ref = core_file_replacement_capability_ref();
        let target_digest = digest(&canonical_json(target).expect("canonical target"));
        commit.trust_decision = TrustDispatchDecision {
            decision: "REQUIRE_APPROVAL".to_owned(),
            reason_code: "ApprovalRequired".to_owned(),
            policy_id: "litecowork.standard".to_owned(),
            policy_revision: 1,
            policy_content_digest: format!("sha256:{}", "e".repeat(64)),
            request_digest: format!("sha256:{}", "d".repeat(64)),
            action_digest: digest(
                &canonical_json(&json!({
                    "capability_ref": capability_ref,
                    "operation": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                    "target_digest": target_digest,
                    "execution_method": "DETERMINISTIC_LOCAL",
                    "effect_id": "effect-1",
                }))
                .expect("canonical action"),
            ),
            scope_digest: scope_digest(),
            invocation_id: "inv-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            effect_id: "effect-1".to_owned(),
        };
        commit
    }

    fn trust_decision() -> TrustDispatchDecision {
        let capability_ref = serde_json::from_str::<Value>(CAPABILITY_REF).expect("capability ref");
        let target_digest =
            digest(&canonical_json(&json!("mailbox:user@example.test")).expect("canonical target"));
        TrustDispatchDecision {
            decision: "REQUIRE_APPROVAL".to_owned(),
            reason_code: "ApprovalRequired".to_owned(),
            policy_id: "litecowork.standard".to_owned(),
            policy_revision: 1,
            policy_content_digest: format!("sha256:{}", "e".repeat(64)),
            request_digest: format!("sha256:{}", "d".repeat(64)),
            action_digest: digest(
                &canonical_json(&json!({
                    "capability_ref": capability_ref,
                    "operation": "external.message.send",
                    "target_digest": target_digest,
                    "execution_method": "STRUCTURED_API",
                    "effect_id": "effect-1",
                }))
                .expect("canonical action"),
            ),
            scope_digest: scope_digest(),
            invocation_id: "inv-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            effect_id: "effect-1".to_owned(),
        }
    }

    fn commit(request_id: &str) -> AdmitCapabilityDispatchCommit {
        AdmitCapabilityDispatchCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            request_id: request_id.to_owned(),
            invocation_id: "inv-1".to_owned(),
            expected_invocation_version: 1,
            effect_id: "effect-1".to_owned(),
            expected_effect_version: 1,
            approval_id: "approval-1".to_owned(),
            approval_use_id: format!("{request_id}-use"),
            trust_decision: trust_decision(),
            events: CapabilityDispatchEvents {
                invocation: storage_core::CapabilityInvocationEventContext {
                    event_id: format!("{request_id}-invocation"),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_runtime_incarnation_id: "incarnation".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
                effect: EffectEvidenceEventContext {
                    event_id: format!("{request_id}-effect"),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_runtime_incarnation_id: "incarnation".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
                approval_use: EffectEvidenceEventContext {
                    event_id: format!("{request_id}-approval"),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_runtime_incarnation_id: "incarnation".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            },
        }
    }

    fn count(connection: &Connection, table: &str) -> i64 {
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_direct_dispatch_without_a_consumed_approval_is_refused_by_the_database() {
        let directory = tempfile::tempdir().expect("temporary store");
        let _store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");

        // The version twenty-six guard refuses a dispatch that is not bound to a
        // consumed approval for the exact Effect. A direct status update therefore
        // cannot reach DISPATCHED, even with live session, grant and activation
        // authority, because it never records the ApprovalUse.
        let error = connection
            .execute(
                "UPDATE capability_invocations SET status='DISPATCHED', effect_id='effect-1', version=2 WHERE invocation_id='inv-1'",
                [],
            )
            .expect_err("a direct dispatch without a consumed approval must be refused");
        assert!(
            error
                .to_string()
                .contains("INVOCATION_DISPATCH_REQUIRES_CONSUMED_APPROVAL"),
            "unexpected database rejection: {error}"
        );
        let status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-1'",
                [],
                |row| row.get(0),
            )
            .expect("invocation row");
        assert_eq!(status, "CREATED");
        assert_eq!(count(&connection, "approval_uses"), 0);
    }

    #[test]
    fn admission_commits_dispatch_effect_start_and_single_approval_use() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let committed = dispatch
            .admit_capability_dispatch(commit("request-1"))
            .expect("admission commits");

        assert_eq!(committed.invocation_id, "inv-1");
        assert_eq!(committed.invocation_version, 2);
        assert_eq!(committed.effect_id, "effect-1");
        assert_eq!(committed.effect_version, 2);
        assert_eq!(committed.effect_state, "STARTED");
        assert_eq!(committed.dispatch_ordinal, 1);
        assert!(!committed.replayed);
        assert_eq!(committed.events.len(), 3);

        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        let invocation: (String, String, Option<String>, i64) = connection
            .query_row(
                "SELECT status,execution_method,effect_id,version FROM capability_invocations WHERE invocation_id='inv-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("invocation row");
        assert_eq!(invocation.0, "DISPATCHED");
        assert_eq!(invocation.1, "STRUCTURED_API");
        assert_eq!(invocation.2.as_deref(), Some("effect-1"));
        assert_eq!(invocation.3, 2);

        let effect: (String, i64, i64) = connection
            .query_row(
                "SELECT state,dispatch_ordinal,version FROM effects WHERE effect_id='effect-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("effect row");
        assert_eq!(effect.0, "STARTED");
        assert_eq!(effect.1, 1);
        assert_eq!(effect.2, 2);

        let approval_use: (String, String, Option<String>, String) = connection
            .query_row(
                "SELECT approval_id,effect_id,capability_grant_id,request_digest FROM approval_uses WHERE approval_use_id='request-1-use'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("approval use row");
        assert_eq!(approval_use.0, "approval-1");
        assert_eq!(approval_use.1, "effect-1");
        assert_eq!(approval_use.2, None);
        assert_eq!(approval_use.3, format!("sha256:{}", "d".repeat(64)));

        assert_eq!(count(&connection, "approval_uses"), 1);
        assert_eq!(count(&connection, "domain_events"), 3);
        assert_eq!(count(&connection, "audit_records"), 1);
        assert_eq!(count(&connection, "request_dedup"), 1);
        assert_eq!(count(&connection, "aggregate_snapshots"), 2);
    }

    #[test]
    fn file_replacement_dispatch_revalidates_the_closed_effect_target() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let target = file_replacement_target(true);
        seed_file_replacement_fixture(&directory, &target, None)
            .expect("seed file dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let result =
            dispatch.admit_capability_dispatch(file_replacement_commit("request-1", &target));

        assert!(matches!(
            result,
            Err(StoreError::Invalid(_) | StoreError::Integrity(_))
        ));
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(count(&connection, "domain_events"), 0);
        assert_eq!(count(&connection, "audit_records"), 0);
        assert_eq!(count(&connection, "request_dedup"), 0);
        let invocation_status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-1'",
                [],
                |row| row.get(0),
            )
            .expect("invocation row");
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id='effect-1'",
                [],
                |row| row.get(0),
            )
            .expect("Effect row");
        assert_eq!(invocation_status, "CREATED");
        assert_eq!(effect_state, "PROPOSED");
    }

    #[test]
    fn file_replacement_dispatch_rejects_a_grant_for_another_target_scope() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let target = file_replacement_target(false);
        let mut resource_scope = file_replacement_grant_resource_scope(&target);
        resource_scope["constraints"]["target_relative_path"] = json!("src/other.rs");
        seed_file_replacement_fixture(&directory, &target, Some(&resource_scope))
            .expect("seed file dispatch fixture with mismatched Trust scope");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let result =
            dispatch.admit_capability_dispatch(file_replacement_commit("request-1", &target));

        assert!(matches!(result, Err(StoreError::Invalid(_))));
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(count(&connection, "domain_events"), 0);
        assert_eq!(count(&connection, "audit_records"), 0);
        assert_eq!(count(&connection, "request_dedup"), 0);
        let invocation_status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-1'",
                [],
                |row| row.get(0),
            )
            .expect("invocation row");
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id='effect-1'",
                [],
                |row| row.get(0),
            )
            .expect("Effect row");
        assert_eq!(invocation_status, "CREATED");
        assert_eq!(effect_state, "PROPOSED");
    }

    #[test]
    fn file_replacement_dispatch_commits_exact_scoped_target() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let target = file_replacement_target(false);
        seed_file_replacement_fixture(&directory, &target, None)
            .expect("seed file dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let committed = dispatch
            .admit_capability_dispatch(file_replacement_commit("request-1", &target))
            .expect("exactly scoped file replacement dispatch commits");

        assert_eq!(committed.invocation_id, "inv-1");
        assert_eq!(committed.invocation_version, 2);
        assert_eq!(committed.effect_id, "effect-1");
        assert_eq!(committed.effect_state, "STARTED");
        assert_eq!(committed.dispatch_ordinal, 1);
        assert_eq!(committed.events.len(), 3);
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(count(&connection, "approval_uses"), 1);
        assert_eq!(count(&connection, "domain_events"), 3);
        assert_eq!(count(&connection, "audit_records"), 1);
        assert_eq!(count(&connection, "request_dedup"), 1);
    }

    #[test]
    fn ensure_core_builtin_attempt_activation_reuses_active_row() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let target = file_replacement_target(false);
        seed_file_replacement_fixture(&directory, &target, None)
            .expect("seed file dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());
        let committed = dispatch
            .ensure_core_builtin_attempt_activation(EnsureCoreBuiltinAttemptActivationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-activation-ensure-1".to_owned(),
                activation_id: "activation-should-not-insert".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                capability_ref: core_file_replacement_capability_ref(),
                recorded_at: AT.to_owned(),
            })
            .expect("ensure activation");
        assert!(committed.replayed);
        assert_eq!(committed.activation_id, "activation-1");
        assert_eq!(committed.status, "ACTIVE");
        assert_eq!(committed.scope_kind, "ATTEMPT_EXECUTION");
        let replay = dispatch
            .ensure_core_builtin_attempt_activation(EnsureCoreBuiltinAttemptActivationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-activation-ensure-1".to_owned(),
                activation_id: "activation-should-not-insert".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                capability_ref: core_file_replacement_capability_ref(),
                recorded_at: AT.to_owned(),
            })
            .expect("idempotent ensure");
        assert!(replay.replayed);
        assert_eq!(replay.activation_id, "activation-1");
    }

    #[test]
    fn ensure_core_builtin_attempt_activation_refuses_non_core_identity() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed");
        let dispatch = SqliteCapabilityDispatchStore::new(store);
        let result = dispatch.ensure_core_builtin_attempt_activation(
            EnsureCoreBuiltinAttemptActivationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-activation-bad".to_owned(),
                activation_id: "activation-bad".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                capability_ref: serde_json::from_str(CAPABILITY_REF).expect("generic ref"),
                recorded_at: AT.to_owned(),
            },
        );
        assert!(matches!(result, Err(StoreError::Invalid(_))));
    }

    #[test]
    fn ensure_core_builtin_attempt_activation_inserts_when_missing() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        // Generic seed has Attempt RUNNING but no Core file.replace Activation.
        seed_fixture(&directory).expect("seed");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());
        let committed = dispatch
            .ensure_core_builtin_attempt_activation(EnsureCoreBuiltinAttemptActivationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-activation-insert-1".to_owned(),
                activation_id: "activation-core-1".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                capability_ref: core_file_replacement_capability_ref(),
                recorded_at: AT.to_owned(),
            })
            .expect("insert core activation");
        assert!(!committed.replayed);
        assert_eq!(committed.activation_id, "activation-core-1");
        assert_eq!(
            committed.mode,
            storage_core::CORE_FILE_REPLACE_ACTIVATION_MODE
        );
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        let mode: String = connection
            .query_row(
                "SELECT mode FROM capability_activations WHERE activation_id='activation-core-1'",
                [],
                |row| row.get(0),
            )
            .expect("row");
        assert_eq!(mode, storage_core::CORE_FILE_REPLACE_ACTIVATION_MODE);
    }

    #[test]
    fn attempt_invocation_create_admits_file_replace_under_live_authority() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let target = file_replacement_target(false);
        seed_file_replacement_fixture(&directory, &target, None)
            .expect("seed file dispatch fixture");
        // Fixture already has inv-1; production create mints a distinct Invocation id.
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());
        let committed = dispatch
            .create_attempt_capability_invocation(CreateAttemptCapabilityInvocationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-attempt-create-1".to_owned(),
                invocation_id: "inv-attempt-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-1".to_owned(),
                capability_ref: core_file_replacement_capability_ref(),
                operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                request_digest: format!("sha256:{}", "d".repeat(64)),
                execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                event: storage_core::CapabilityInvocationEventContext {
                    event_id: "event-attempt-create-1".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_runtime_incarnation_id: "incarnation".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr-attempt-create".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("attempt invocation create");

        assert!(!committed.replayed);
        assert_eq!(committed.invocation.invocation_id, "inv-attempt-1");
        assert_eq!(committed.invocation.scope_kind, "ATTEMPT_EXECUTION");
        assert_eq!(
            committed.invocation.attempt_id.as_deref(),
            Some("attempt-1")
        );
        assert_eq!(committed.invocation.status, InvocationStatus::Created);
        assert!(committed.invocation.effect_id.is_none());
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        let row: (String, Option<String>, String) = connection
            .query_row(
                "SELECT scope_kind,attempt_id,status FROM capability_invocations WHERE invocation_id='inv-attempt-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("created row");
        assert_eq!(row.0, "ATTEMPT_EXECUTION");
        assert_eq!(row.1.as_deref(), Some("attempt-1"));
        assert_eq!(row.2, "CREATED");
    }

    #[test]
    fn exact_replay_returns_the_first_admission_and_appends_nothing() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let first = dispatch
            .admit_capability_dispatch(commit("request-1"))
            .expect("first admission");
        let replay = dispatch
            .admit_capability_dispatch(commit("request-1"))
            .expect("replayed admission");

        assert!(!first.replayed);
        assert!(replay.replayed);
        assert_eq!(replay.effect_version, first.effect_version);
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(count(&connection, "approval_uses"), 1);
        assert_eq!(count(&connection, "domain_events"), 3);
        assert_eq!(count(&connection, "request_dedup"), 1);
    }

    #[test]
    fn changed_content_under_the_same_request_id_conflicts() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        dispatch
            .admit_capability_dispatch(commit("request-1"))
            .expect("first admission");
        let mut changed = commit("request-1");
        changed.approval_use_id = "request-1-other-use".to_owned();
        let result = dispatch.admit_capability_dispatch(changed);

        assert!(matches!(result, Err(StoreError::IdempotencyConflict)));
    }

    #[test]
    fn a_second_use_of_the_same_approval_is_rejected() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        // A prior consumption of the same Approval already exists. The unique
        // `approval_id` constraint permits at most one use.
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "INSERT INTO approval_uses(approval_use_id,approval_id,effect_id,capability_grant_id,request_digest,consumed_at)
                 VALUES('prior-use','approval-1','effect-1',NULL,?1,?2)",
                params![format!("sha256:{}", "d".repeat(64)), AT],
            )
            .expect("seed a prior approval use");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let result = dispatch.admit_capability_dispatch(commit("request-1"));

        match result {
            Err(StoreError::Invalid(message)) => {
                assert!(
                    message.contains("APPROVAL_ALREADY_CONSUMED"),
                    "unexpected rejection: {message}"
                );
            }
            other => panic!("expected an approval replay rejection, got {other:?}"),
        }
        assert_eq!(count(&connection, "approval_uses"), 1);
        assert_eq!(count(&connection, "domain_events"), 0);
        let invocation_status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-1'",
                [],
                |row| row.get(0),
            )
            .expect("invocation row");
        assert_eq!(invocation_status, "CREATED");
    }

    #[test]
    fn an_expired_approval_never_starts_the_effect() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "UPDATE approvals SET expires_at='2020-01-01T00:00:00Z' WHERE approval_id='approval-1'",
                [],
            )
            .expect("expire the approval");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let result = dispatch.admit_capability_dispatch(commit("request-1"));

        match result {
            Err(StoreError::Invalid(message)) => {
                assert!(
                    message.contains("CAPABILITY_DISPATCH_APPROVAL_EXPIRED"),
                    "unexpected rejection: {message}"
                );
            }
            other => panic!("expected an expired approval rejection, got {other:?}"),
        }
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(count(&connection, "domain_events"), 0);
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id='effect-1'",
                [],
                |row| row.get(0),
            )
            .expect("effect row");
        assert_eq!(effect_state, "PROPOSED");
    }

    #[test]
    fn an_approval_for_another_action_never_starts_the_effect() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "UPDATE approvals SET action_digest=?1 WHERE approval_id='approval-1'",
                params![format!("sha256:{}", "f".repeat(64))],
            )
            .expect("tamper with the approval binding");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let result = dispatch.admit_capability_dispatch(commit("request-1"));

        assert!(matches!(result, Err(StoreError::Invalid(_))));
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(count(&connection, "domain_events"), 0);
    }

    #[test]
    fn a_revoked_grant_never_starts_the_effect() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "UPDATE capability_grants SET status='REVOKED' WHERE capability_grant_id='grant-1'",
                [],
            )
            .expect("revoke the grant");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());

        let result = dispatch.admit_capability_dispatch(commit("request-1"));

        assert!(matches!(result, Err(StoreError::Invalid(_))));
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(count(&connection, "domain_events"), 0);
    }

    #[test]
    fn a_trust_decision_for_another_request_never_starts_the_effect() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());
        let mut tampered = commit("request-1");
        tampered.trust_decision.request_digest = format!("sha256:{}", "a".repeat(64));

        let result = dispatch.admit_capability_dispatch(tampered);

        assert!(matches!(result, Err(StoreError::Invalid(_))));
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(count(&connection, "domain_events"), 0);
    }

    #[test]
    fn a_denied_trust_decision_never_starts_the_effect() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed dispatch fixture");
        let dispatch = SqliteCapabilityDispatchStore::new(store.clone());
        let mut denied = commit("request-1");
        denied.trust_decision.decision = "DENY".to_owned();

        let result = dispatch.admit_capability_dispatch(denied);

        match result {
            Err(StoreError::Invalid(message)) => {
                assert!(
                    message.contains("CAPABILITY_DISPATCH_TRUST_DECISION_DENIED"),
                    "unexpected rejection: {message}"
                );
            }
            other => panic!("expected a denied trust decision rejection, got {other:?}"),
        }
    }

    #[test]
    fn the_current_schema_admits_creation_but_refuses_dispatch_without_a_consumed_approval() {
        // Version 26 replaced the v15 blanket creation block. Version 38 still refuses
        // Attempt-execution DISPATCH when effect_id is null or when an Effect is bound
        // without a consumed ApprovalUse. Creation through live authority is admitted.
        let directory = tempfile::tempdir().expect("temporary store");
        let _store = test_store(&directory);
        seed_fixture(&directory).expect("the v26 schema admits a live-authority Invocation");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(count(&connection, "capability_invocations"), 1);
        let status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-1'",
                [],
                |row| row.get(0),
            )
            .expect("seeded Invocation status");
        assert_eq!(status, "CREATED");
        assert_eq!(
            count(&connection, "approval_uses"),
            0,
            "the fixture has not consumed an Approval yet"
        );

        let refused = connection.execute(
            "UPDATE capability_invocations SET status='DISPATCHED', version=version+1 WHERE invocation_id='inv-1'",
            [],
        );

        match refused {
            Err(rusqlite::Error::SqliteFailure(_, Some(message))) => assert!(
                message.contains("INVOCATION_DISPATCH_REQUIRES_CONSUMED_APPROVAL"),
                "unexpected rejection: {message}"
            ),
            other => {
                panic!("a dispatch without a consumed Approval must be refused, got {other:?}")
            }
        }
        assert_eq!(
            count(&connection, "approval_uses"),
            0,
            "a refused dispatch must not leave an ApprovalUse behind"
        );
    }

    #[test]
    fn connector_read_conversation_invocation_may_dispatch_without_effect_or_approval_use() {
        // v38: Effect-free CONVERSATION Invocations may reach DISPATCHED without
        // ApprovalUse. Live-authority triggers are relaxed only for this DDL fixture;
        // the production golden-read writer still owns admission and provider fencing.
        let directory = tempfile::tempdir().expect("temporary store");
        let _store = test_store(&directory);
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_dispatch_admission_ddl(&connection);
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("isolate the READ dispatch DDL fixture");
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS capability_invocation_admission_matches_scope;
                 DROP TRIGGER IF EXISTS capability_invocation_first_dispatch_revalidates_owner;
                 INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at,version)
                 VALUES('ws','Workspace','owner','LOCAL_ONLY','ACTIVE','2026-11-29T00:00:00Z','2026-11-29T00:00:00Z',1);
                 INSERT INTO capability_invocations(
                    invocation_id,workspace_id,scope_kind,conversation_id,agent_session_id,
                    activation_id,capability_ref_json,operation,request_digest,execution_method,
                    capability_grant_id,status,partial_result_refs_json,result_refs_json,
                    created_at,updated_at,version
                 ) VALUES(
                    'inv-read-1','ws','CONVERSATION','conv-1','session-1','activation-1',
                    '{\"package_id\":\"pkg\"}','connector.github.issues.read',
                    'sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd',
                    'STRUCTURED_API','grant-1','CREATED','[]','[]',
                    '2026-11-29T00:00:00Z','2026-11-29T00:00:00Z',1
                 );",
            )
            .expect("seed Conversation READ Invocation");

        connection
            .execute(
                "UPDATE capability_invocations
                 SET status='DISPATCHED', version=version+1
                 WHERE invocation_id='inv-read-1' AND effect_id IS NULL",
                [],
            )
            .expect("Conversation READ DISPATCH without Effect must be admitted by v38");

        let status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-read-1'",
                [],
                |row| row.get(0),
            )
            .expect("read Conversation Invocation status");
        assert_eq!(status, "DISPATCHED");
        assert_eq!(
            count(&connection, "approval_uses"),
            0,
            "READ DISPATCH must not invent an ApprovalUse"
        );
    }

    fn seed_task_planning_read_fixture(directory: &tempfile::TempDir) -> Result<(), StoreError> {
        let capability_ref = json!({"package_id":"github","capability_id":"github.issues.read"});
        let capability_ref_json = encode(&capability_ref)?;
        let operation = "github.issues.read";
        let allowed_operations_json = encode(&json!([operation]))?;
        let grant_resource_scope_json = encode(&json!({
            "connection_id": "connection-1",
            "repository_owner": "acme",
            "repository_name": "demo",
        }))?;
        let granted_by_json = encode(&json!({"principal_id":"owner","kind":"USER"}))?;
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
                 VALUES('runtime','{{}}','0.1','linux','x86_64','[]','LOCAL','ONLINE','MANUAL','incarnation','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation','runtime','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('binding','runtime','ws','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-1','ws','profile-1','runtime','{{}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-1','ws',1,1,'RUNNING','binding-1','[]','NORMAL','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-1','ws',1,'[]','objective','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('session-plan-1','ws','TASK_PLANNING','task-1',1,'binding-1','endpoint-1','runtime','incarnation','ACTIVE','{AT}','{AT}',1);
                 INSERT INTO capability_grants(capability_grant_id,scope_kind,task_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,expires_at,status,created_at,version)
                 VALUES('grant-read-1','TASK_PLANNING','task-1','{capability_ref_json}','{allowed_operations_json}','{grant_resource_scope_json}','[]','{granted_by_json}','{FUTURE}','ACTIVE','{AT}',1);
                 INSERT INTO capability_activations(activation_id,workspace_id,scope_kind,task_id,capability_ref_json,runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at,version)
                 VALUES('activation-read-1','ws','TASK_PLANNING','task-1','{capability_ref_json}','runtime','incarnation','MCP','ACTIVE','HEALTHY','{AT}','{AT}',1);
                 INSERT INTO capability_invocations(invocation_id,workspace_id,scope_kind,task_id,agent_session_id,activation_id,capability_ref_json,operation,request_digest,execution_method,capability_grant_id,status,partial_result_refs_json,result_refs_json,created_at,updated_at,version)
                 VALUES('inv-read-plan-1','ws','TASK_PLANNING','task-1','session-plan-1','activation-read-1','{capability_ref_json}','{operation}','sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd','STRUCTURED_API','grant-read-1','CREATED','[]','[]','{AT}','{AT}',1);"
            ))
            .map_err(|error| {
                StoreError::Database(format!("seed task-planning READ fixture failed: {error}"))
            })?;
        Ok(())
    }

    #[test]
    fn effect_free_dispatch_admits_task_planning_read_without_effect() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_task_planning_read_fixture(&directory).expect("seed TASK_PLANNING READ");
        let dispatch = SqliteCapabilityDispatchStore::new(store);
        let commit = AdmitEffectFreeInvocationDispatchCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            request_id: "effect-free-read-1".to_owned(),
            invocation_id: "inv-read-plan-1".to_owned(),
            expected_invocation_version: 1,
            event: storage_core::CapabilityInvocationEventContext {
                event_id: "effect-free-read-1-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_runtime_incarnation_id: "incarnation".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        };

        let first = dispatch
            .admit_effect_free_invocation_dispatch(commit.clone())
            .expect("Effect-free TASK_PLANNING DISPATCH");
        assert_eq!(first.invocation.status, InvocationStatus::Dispatched);
        assert!(first.invocation.effect_id.is_none());
        assert!(!first.replayed);

        let replay = dispatch
            .admit_effect_free_invocation_dispatch(commit)
            .expect("exact Effect-free replay");
        assert!(replay.replayed);
        assert_eq!(replay.invocation.version, first.invocation.version);

        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(count(&connection, "approval_uses"), 0);
        assert_eq!(
            count(&connection, "audit_records"),
            1,
            "Effect-free DISPATCH must write one audit_records row"
        );
        let status: String = connection
            .query_row(
                "SELECT status FROM capability_invocations WHERE invocation_id='inv-read-plan-1'",
                [],
                |row| row.get(0),
            )
            .expect("status");
        assert_eq!(status, "DISPATCHED");
    }

    fn seed_task_planning_authority_without_invocation(
        directory: &tempfile::TempDir,
    ) -> Result<(), StoreError> {
        seed_task_planning_read_fixture(directory)?;
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .execute(
                "DELETE FROM capability_invocations WHERE invocation_id='inv-read-plan-1'",
                [],
            )
            .expect("remove pre-seeded Invocation so CREATE owns INSERT");
        Ok(())
    }

    #[test]
    fn effect_free_create_admits_task_planning_read_under_live_authority() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_task_planning_authority_without_invocation(&directory)
            .expect("seed TASK_PLANNING live authority");
        let dispatch = SqliteCapabilityDispatchStore::new(store);
        let capability_ref = json!({"package_id":"github","capability_id":"github.issues.read"});
        let commit = CreateEffectFreeCapabilityInvocationCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            request_id: "effect-free-create-1".to_owned(),
            invocation_id: "inv-create-plan-1".to_owned(),
            capability_grant_id: "grant-read-1".to_owned(),
            scope_kind: "TASK_PLANNING".to_owned(),
            conversation_id: None,
            task_id: Some("task-1".to_owned()),
            capability_ref: capability_ref.clone(),
            operation: "github.issues.read".to_owned(),
            request_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                .to_owned(),
            execution_method: "STRUCTURED_API".to_owned(),
            event: storage_core::CapabilityInvocationEventContext {
                event_id: "effect-free-create-1-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_runtime_incarnation_id: "incarnation".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        };

        let first = dispatch
            .create_effect_free_capability_invocation(commit.clone())
            .expect("Effect-free TASK_PLANNING CREATE");
        assert_eq!(first.invocation.status, InvocationStatus::Created);
        assert!(first.invocation.effect_id.is_none());
        assert_eq!(first.invocation.agent_session_id, "session-plan-1");
        assert_eq!(first.invocation.activation_id, "activation-read-1");
        assert_eq!(first.event.event_type, "capability.invocation.created.v1");
        assert!(!first.replayed);
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        assert_eq!(
            count(&connection, "audit_records"),
            1,
            "Effect-free CREATE must write one audit_records row"
        );

        let replay = dispatch
            .create_effect_free_capability_invocation(commit)
            .expect("exact Effect-free CREATE replay");
        assert!(replay.replayed);
        assert_eq!(replay.invocation.version, first.invocation.version);
        assert_eq!(replay.invocation.invocation_id, first.invocation.invocation_id);
    }

    #[test]
    fn effect_free_create_refuses_without_live_authority() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_task_planning_authority_without_invocation(&directory)
            .expect("seed TASK_PLANNING authority");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "UPDATE agent_sessions SET status='CLOSED' WHERE agent_session_id='session-plan-1'",
                [],
            )
            .expect("close planning session");
        let dispatch = SqliteCapabilityDispatchStore::new(store);
        let commit = CreateEffectFreeCapabilityInvocationCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            request_id: "effect-free-create-missing-1".to_owned(),
            invocation_id: "inv-create-missing-1".to_owned(),
            capability_grant_id: "grant-read-1".to_owned(),
            scope_kind: "TASK_PLANNING".to_owned(),
            conversation_id: None,
            task_id: Some("task-1".to_owned()),
            capability_ref: json!({"package_id":"github","capability_id":"github.issues.read"}),
            operation: "github.issues.read".to_owned(),
            request_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                .to_owned(),
            execution_method: "STRUCTURED_API".to_owned(),
            event: storage_core::CapabilityInvocationEventContext {
                event_id: "effect-free-create-missing-1-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_runtime_incarnation_id: "incarnation".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        };

        let result = dispatch.create_effect_free_capability_invocation(commit);
        match result {
            Err(StoreError::Invalid(message)) => assert!(
                message.contains("EFFECT_FREE_INVOCATION_CREATE_AUTHORITY_MISSING"),
                "unexpected rejection: {message}"
            ),
            other => panic!("CREATE without live authority must be refused, got {other:?}"),
        }
    }

    #[test]
    fn effect_free_dispatch_refuses_attempt_execution_scope() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        seed_fixture(&directory).expect("seed Attempt-execution Invocation");
        let dispatch = SqliteCapabilityDispatchStore::new(store);
        let commit = AdmitEffectFreeInvocationDispatchCommit {
            workspace_id: "ws".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            request_id: "effect-free-attempt-1".to_owned(),
            invocation_id: "inv-1".to_owned(),
            expected_invocation_version: 1,
            event: storage_core::CapabilityInvocationEventContext {
                event_id: "effect-free-attempt-1-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_runtime_incarnation_id: "incarnation".to_owned(),
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                recorded_at: AT.to_owned(),
            },
        };

        let result = dispatch.admit_effect_free_invocation_dispatch(commit);

        match result {
            Err(StoreError::Invalid(message)) => assert!(
                message.contains("EFFECT_FREE_INVOCATION_DISPATCH_ATTEMPT_SCOPE_REFUSED"),
                "unexpected rejection: {message}"
            ),
            other => panic!("Attempt-execution Effect-free DISPATCH must be refused, got {other:?}"),
        }
    }
}
