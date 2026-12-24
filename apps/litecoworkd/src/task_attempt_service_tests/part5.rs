#[cfg(target_os = "linux")]
#[test]
fn propose_then_execute_refuses_filesystem_when_dispatch_fails() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, CommittedEvidence, TransitionEffectCommit,
    };

    struct RecordingProposeStore {
        last: Mutex<Option<ProposeEffectCommit>>,
    }
    impl EffectEvidenceStore for RecordingProposeStore {
        fn propose_effect(
            &self,
            command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            let effect = command.effect.clone();
            *self.last.lock().expect("lock") = Some(command);
            Ok(CommittedEffect {
                effect,
                event: DomainEvent {
                    event_id: "event-propose-1".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    entity_type: "effect".to_owned(),
                    entity_id: "effect-1".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "effect.proposed.v1".to_owned(),
                    payload: json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    payload_digest: sample_digest("payload"),
                },
                replayed: false,
            })
        }
        fn transition_effect(
            &self,
            _command: TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn append_evidence(
            &self,
            _command: AppendEvidenceCommit,
        ) -> Result<CommittedEvidence, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_effect(
            &self,
            _workspace_id: &str,
            _effect_id: &str,
        ) -> Result<Option<EffectRecord>, StoreError> {
            Ok(None)
        }
        fn list_effects(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EffectRecord>, StoreError> {
            Ok(Vec::new())
        }
        fn list_evidence(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EvidenceRecord>, StoreError> {
            Ok(Vec::new())
        }
    }

    struct FailingDispatchStore;
    impl CapabilityDispatchStore for FailingDispatchStore {
        fn admit_capability_dispatch(
            &self,
            _commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            Err(StoreError::Invalid(
                "dispatch admission refused for failure injection".to_owned(),
            ))
        }
        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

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
    let request = sample_request();
    let effect_store = RecordingProposeStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let result = propose_then_execute_approved_file_write(
        &effect_store,
        &FailingDispatchStore,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    );
    assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
    assert!(effect_store.last.lock().expect("lock").is_some());
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn propose_then_execute_replaces_only_after_started_receipt() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, CommittedEvidence, TransitionEffectCommit,
    };

    struct RecordingProposeStore {
        last: Mutex<Option<ProposeEffectCommit>>,
    }
    impl EffectEvidenceStore for RecordingProposeStore {
        fn propose_effect(
            &self,
            command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            let effect = command.effect.clone();
            *self.last.lock().expect("lock") = Some(command);
            Ok(CommittedEffect {
                effect,
                event: DomainEvent {
                    event_id: "event-propose-1".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    entity_type: "effect".to_owned(),
                    entity_id: "effect-1".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "effect.proposed.v1".to_owned(),
                    payload: json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    payload_digest: sample_digest("payload"),
                },
                replayed: false,
            })
        }
        fn transition_effect(
            &self,
            _command: TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn append_evidence(
            &self,
            _command: AppendEvidenceCommit,
        ) -> Result<CommittedEvidence, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_effect(
            &self,
            _workspace_id: &str,
            _effect_id: &str,
        ) -> Result<Option<EffectRecord>, StoreError> {
            Ok(None)
        }
        fn list_effects(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EffectRecord>, StoreError> {
            Ok(Vec::new())
        }
        fn list_evidence(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EvidenceRecord>, StoreError> {
            Ok(Vec::new())
        }
    }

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
    let request = sample_request();
    let effect_store = RecordingProposeStore {
        last: Mutex::new(None),
    };
    let dispatch_store = RecordingDispatchStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
    let (proposed, receipt, outcome) = propose_then_execute_approved_file_write(
        &effect_store,
        &dispatch_store,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    )
    .expect("propose+dispatch+replace");
    assert_eq!(proposed.effect.effect_id, "effect-1");
    assert_eq!(receipt.effect_state, "STARTED");
    assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
    assert!(effect_store.last.lock().expect("lock").is_some());
    let admitted = dispatch_store.last.lock().expect("lock").clone().expect("admit");
    assert_eq!(admitted.trust_decision.decision, "REQUIRE_APPROVAL");
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"approved replacement"
    );
}

#[test]
fn ensure_task_shared_environment_ready_refuses_invalid_identity() {
    use std::{sync::Arc, time::Duration};
    use storage_core::BlobPurpose;
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    struct Keys;
    impl WorkspaceBlobKeyProvider for Keys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([3_u8; 32]),
            })
        }
        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown".into()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    let directory = tempfile::tempdir().expect("fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), Keys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: Duration::from_secs(1),
        },
    )
    .expect("store");
    let error = ensure_task_shared_environment_ready(
        &store,
        TaskEnvironmentPrepRequest {
            workspace_id: "".into(),
            task_id: "task-1".into(),
            runtime_id: "runtime-1".into(),
            runtime_incarnation_id: "inc-1".into(),
            principal_id: "owner".into(),
            environment_id: "environment-1".into(),
            request_id: "req-1".into(),
            recorded_at: "2026-10-09T12:00:00.000000000Z".into(),
            provider_observed_at: "2026-10-09T08:00:00.000000000Z".into(),
            provider_locator_ref: "locator".into(),
        },
    )
    .expect_err("empty workspace must refuse");
    assert!(matches!(error, TaskAttemptError::EnvironmentPrep(_)));
}

#[test]
fn begin_held_scope_preparation_refuses_invalid_environment_before_journal() {
    use crate::environment_isolation::RuntimeLocalPreparationJournal;
    use std::{sync::Arc, time::Duration};
    use storage_core::BlobPurpose;
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    struct Keys;
    impl WorkspaceBlobKeyProvider for Keys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([5_u8; 32]),
            })
        }
        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown".into()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    let directory = tempfile::tempdir().expect("fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), Keys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: Duration::from_secs(1),
        },
    )
    .expect("store");
    let journal =
        RuntimeLocalPreparationJournal::open(directory.path(), "runtime-1").expect("journal");
    let error = begin_held_scope_preparation(
        &store,
        &journal,
        HeldScopePreparationRequest {
            environment: TaskEnvironmentPrepRequest {
                workspace_id: "".into(),
                task_id: "task-1".into(),
                runtime_id: "runtime-1".into(),
                runtime_incarnation_id: "inc-1".into(),
                principal_id: "owner".into(),
                environment_id: "environment-1".into(),
                request_id: "req-1".into(),
                recorded_at: "2026-10-09T12:00:00.000000000Z".into(),
                provider_observed_at: "2026-10-09T08:00:00.000000000Z".into(),
                provider_locator_ref: "locator".into(),
            },
            attempt_id: "attempt-1".into(),
            step_id: "step-1".into(),
            provider_scope_id: "0123456789abcdef0123456789abcdef".into(),
            admission_idempotency_key: "admit-1".into(),
            request_digest: format!("sha256:{}", "1".repeat(64)),
            normalized_policy_digest: format!("sha256:{}", "2".repeat(64)),
            pinned_input_set_digest: format!("sha256:{}", "3".repeat(64)),
            readable_root_set_digest: format!("sha256:{}", "4".repeat(64)),
            writable_root_set_digest: format!("sha256:{}", "5".repeat(64)),
        },
    )
    .expect_err("invalid Environment must refuse before journal");
    assert!(matches!(error, TaskAttemptError::EnvironmentPrep(_)));
    assert!(
        journal
            .load("attempt-1")
            .expect("load")
            .is_none(),
        "failed prep must not write a journal row"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn prepare_attempt_isolation_attestation_is_visible_to_admit_lookup() {
    use crate::environment_isolation::{HeldScopeObservation, RuntimeLocalIsolationStore};
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use linux_process_scope::{ProcessScopeIdentity, ScopeError};
    use rusqlite::Connection;
    use std::sync::Mutex;
    use std::{sync::Arc, time::Duration};
    use storage_core::BlobPurpose;
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    struct Keys;
    impl WorkspaceBlobKeyProvider for Keys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([7_u8; 32]),
            })
        }
        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown".into()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    struct FakeHeldScope {
        unit_name: String,
        identity: Mutex<ProcessScopeIdentity>,
    }
    impl HeldScopeIdentitySource for FakeHeldScope {
        fn unit_name(&self) -> &str {
            &self.unit_name
        }
        fn capture_process_scope_identity(&self) -> Result<ProcessScopeIdentity, ScopeError> {
            Ok(self.identity.lock().expect("lock").clone())
        }
        fn recheck_process_scope_identity(
            &self,
            expected: &ProcessScopeIdentity,
        ) -> Result<(), ScopeError> {
            if &*self.identity.lock().expect("lock") == expected {
                Ok(())
            } else {
                Err(ScopeError::Unsupported("identity changed".into()))
            }
        }
    }

    const AT: &str = "2026-10-09T12:00:00.000000000Z";
    const PROVIDER_OBSERVED_AT: &str = "2026-10-09T08:00:00.000000000Z";
    let directory = tempfile::tempdir().expect("fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restrict");
    }
    let store = SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        Arc::new(FileBlobStore::new(directory.path().join("blobs"), Keys)),
        SqliteConfig {
            writer_queue_capacity: 4,
            busy_timeout: Duration::from_secs(2),
        },
    )
    .expect("store");
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: "workspace-prep".into(),
            name: "Prep".into(),
            owner_principal_id: "owner-local".into(),
            event: domain_workspace::EventContext {
                event_id: "event-prep".into(),
                origin_runtime_id: "runtime-prep".into(),
                hlc_timestamp: AT.into(),
                correlation_id: "corr-prep".into(),
                causation_id: None,
                recorded_at: AT.into(),
            },
        })
        .expect("workspace");
    let connection = Connection::open(directory.path().join("state.sqlite3")).unwrap();
    connection
        .pragma_update(None, "foreign_keys", false)
        .expect("relax fk");
    connection
        .execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
             VALUES('runtime-prep','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','inc-prep','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
             VALUES('inc-prep','runtime-prep','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
             VALUES('rwb-prep','runtime-prep','workspace-prep','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
             VALUES('binding-prep','workspace-prep','profile-prep','runtime-prep','{{}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
             VALUES('task-prep','workspace-prep',1,1,'READY','binding-prep','[]','NORMAL','{{\"principal_id\":\"owner-local\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
             VALUES('task-prep','workspace-prep',1,'[]','Prep','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner-local\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');"
        ))
        .expect("seed");
    drop(connection);

    let journal =
        RuntimeLocalPreparationJournal::open(directory.path(), "runtime-prep").expect("journal");
    let isolation_store =
        RuntimeLocalIsolationStore::open(directory.path(), "runtime-prep", "inc-prep")
            .expect("isolation");
    let provider_scope_id = "0123456789abcdef0123456789abcdef";
    let scope = FakeHeldScope {
        unit_name: format!("litecowork-attempt-{provider_scope_id}.scope"),
        identity: Mutex::new(ProcessScopeIdentity {
            leader_pid: 4242,
            leader_start_time_ticks: 9001,
            process_scope_digest: format!("sha256:{}", "c".repeat(64)),
        }),
    };
    let digest = |label: &str| format!("sha256:{}", label.repeat(64));
    let prepared = prepare_attempt_isolation_attestation(
        &store,
        &journal,
        &isolation_store,
        &scope,
        AttemptIsolationAttestationRequest {
            preparation: HeldScopePreparationRequest {
                environment: TaskEnvironmentPrepRequest {
                    workspace_id: "workspace-prep".into(),
                    task_id: "task-prep".into(),
                    runtime_id: "runtime-prep".into(),
                    runtime_incarnation_id: "inc-prep".into(),
                    principal_id: "owner-local".into(),
                    environment_id: "environment-prep-iso".into(),
                    request_id: "req-iso-1".into(),
                    recorded_at: AT.into(),
                    provider_observed_at: PROVIDER_OBSERVED_AT.into(),
                    provider_locator_ref: "runtime-local:prep-iso".into(),
                },
                attempt_id: "attempt-iso-1".into(),
                step_id: "step-1".into(),
                provider_scope_id: provider_scope_id.into(),
                admission_idempotency_key: "admit-iso-1".into(),
                request_digest: digest("1"),
                normalized_policy_digest: digest("2"),
                pinned_input_set_digest: digest("3"),
                readable_root_set_digest: digest("4"),
                writable_root_set_digest: digest("5"),
            },
            observation: HeldScopeObservation {
                operating_system: "linux".into(),
                operating_system_build: "6.8.0-test".into(),
                filesystem_roots_enforced: true,
                process_tree_identity_rechecked: false,
                network_namespace_denied: true,
                resource_limits_matched: true,
            },
            observed_at_ms: 1_000,
            ttl_ms: 60_000,
        },
    )
    .expect("prep→held→attestation");
    assert_eq!(
        prepared
            .preparation
            .environment
            .environment
            .identity()
            .environment_id
            .as_str(),
        "environment-prep-iso"
    );
    assert!(prepared.attestation.process_tree_enforcement.is_enforced());
    let looked_up = isolation_store
        .find_current_for_task("workspace-prep", "task-prep", 1_000)
        .expect("lookup")
        .expect("attestation present");
    assert_eq!(looked_up, prepared.attestation);
}
