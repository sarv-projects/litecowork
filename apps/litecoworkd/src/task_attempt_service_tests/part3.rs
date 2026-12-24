#[cfg(target_os = "linux")]
#[test]
fn runtime_resume_after_approved_runs_propose_admit_replace() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct FixedApprovalStore(ApprovalRecord);
    impl ApprovalStore for FixedApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            if approval_id == self.0.approval_id {
                Ok(Some(self.0.clone()))
            } else {
                Ok(None)
            }
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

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
                    event_id: "event-handoff-propose-1".to_owned(),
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
    let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let effect_store = RecordingProposeStore {
        last: Mutex::new(None),
    };
    let dispatch_store = RecordingDispatchStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"handoff replacement".to_vec()).expect("blob");
    let progress = poll_approved_file_write_handoff(
        &FixedApprovalStore(approval.clone()),
        &effect_store,
        &dispatch_store,
        "owner-1",
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    )
    .expect("resume")
    .expect("completed");
    assert_eq!(progress.0.approval_id, approval.approval_id);
    assert_eq!(progress.2.effect_state, "STARTED");
    assert_eq!(progress.3.bytes_written, b"handoff replacement".len() as u32);
    assert!(effect_store.last.lock().expect("lock").is_some());
    assert!(dispatch_store.last.lock().expect("lock").is_some());
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"handoff replacement"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn runtime_resume_refuses_mismatched_or_expired_approval() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct FixedApprovalStore(ApprovalRecord);
    impl ApprovalStore for FixedApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            if approval_id == self.0.approval_id {
                Ok(Some(self.0.clone()))
            } else {
                Ok(None)
            }
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    struct UntouchedEffectStore {
        called: Mutex<bool>,
    }
    impl EffectEvidenceStore for UntouchedEffectStore {
        fn propose_effect(
            &self,
            _command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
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

    struct UntouchedDispatchStore {
        called: Mutex<bool>,
    }
    impl CapabilityDispatchStore for UntouchedDispatchStore {
        fn admit_capability_dispatch(
            &self,
            _commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            _commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: EnsureCoreBuiltinAttemptActivationCommit,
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
    let (mut approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    approval.action_digest = "sha256:deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
        .to_owned();
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let effect_store = UntouchedEffectStore {
        called: Mutex::new(false),
    };
    let dispatch_store = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let result = poll_approved_file_write_handoff(
        &FixedApprovalStore(approval),
        &effect_store,
        &dispatch_store,
        "owner-1",
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    );
    assert_eq!(
        result.err(),
        Some(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::BindingMismatch
        ))
    );
    assert!(!*effect_store.called.lock().expect("lock"));
    assert!(!*dispatch_store.called.lock().expect("lock"));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn runtime_resume_leaves_bytes_unchanged_when_dispatch_refused() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct FixedApprovalStore(ApprovalRecord);
    impl ApprovalStore for FixedApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            if approval_id == self.0.approval_id {
                Ok(Some(self.0.clone()))
            } else {
                Ok(None)
            }
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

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
                    event_id: "event-handoff-propose-refuse".to_owned(),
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
            _commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: EnsureCoreBuiltinAttemptActivationCommit,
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
    let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let effect_store = RecordingProposeStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let result = poll_approved_file_write_handoff(
        &FixedApprovalStore(approval),
        &effect_store,
        &FailingDispatchStore,
        "owner-1",
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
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

fn sample_live_file_write_session() -> AgentSessionRecord {
    AgentSessionRecord {
        agent_session_id: "session-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        scope_kind: "ATTEMPT_EXECUTION".to_owned(),
        conversation_id: None,
        conversation_turn_id: None,
        task_id: Some("task-1".to_owned()),
        task_spec_revision: Some(1),
        attempt_id: Some("attempt-1".to_owned()),
        agent_binding_id: "binding-1".to_owned(),
        endpoint_id: "endpoint-1".to_owned(),
        runtime_id: "runtime-1".to_owned(),
        runtime_incarnation_id: "inc-1".to_owned(),
        configuration_digest: None,
        harness_descriptor_digest: None,
        status: "ACTIVE".to_owned(),
        started_at: "2026-11-29T00:00:00Z".to_owned(),
        last_event_at: None,
        closed_at: None,
        version: 2,
    }
}

fn sample_live_file_write_attempt() -> AttemptRecord {
    AttemptRecord {
        attempt_id: "attempt-1".to_owned(),
        task_id: "task-1".to_owned(),
        step_id: "step-1".to_owned(),
        parent_attempt_id: None,
        agent_binding_id: "binding-1".to_owned(),
        delegation_profile_id: None,
        delegation_profile_revision: None,
        agent_session_id: Some("session-1".to_owned()),
        runtime_id: "runtime-1".to_owned(),
        runtime_incarnation_id: "inc-1".to_owned(),
        environment_id: "environment-1".to_owned(),
        capability_grant_ids: vec!["grant-1".to_owned()],
        execution_lease_id: Some("lease-1".to_owned()),
        failover_class: "NONE".to_owned(),
        checkpoint_ref: None,
        status: AttemptState::Running,
        failure: None,
        started_at: Some("2026-11-29T00:00:00Z".to_owned()),
        settled_at: None,
        created_at: "2026-11-29T00:00:00Z".to_owned(),
        version: 2,
    }
}

fn sample_live_file_write_lease() -> ExecutionLeaseRecord {
    ExecutionLeaseRecord {
        lease_id: "lease-1".to_owned(),
        task_id: "task-1".to_owned(),
        step_id: "step-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        runtime_id: "runtime-1".to_owned(),
        runtime_incarnation_id: "inc-1".to_owned(),
        epoch: 3,
        issuer_key_version: 1,
        fencing_token_digest: sample_digest("fence"),
        state: ExecutionLeaseState::Active,
        checkpoint_ref: None,
        acquired_at: "2026-11-29T00:00:00Z".to_owned(),
        renew_by: "2026-11-29T01:00:00Z".to_owned(),
        expires_at: "2026-11-29T02:00:00Z".to_owned(),
        version: 1,
    }
}

fn sample_live_file_write_grant() -> CapabilityGrantRecord {
    CapabilityGrantRecord {
        capability_grant_id: "grant-1".to_owned(),
        scope: CapabilityGrantScope::AttemptExecution {
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
        },
        capability_ref: core_file_replace_capability_ref(),
        allowed_operations: vec![CORE_FILE_REPLACE_CAPABILITY_ID.to_owned()],
        resource_scope: json!({
            "workspace_root_id": "root-1",
            "relative_path": "answer.txt",
        }),
        secret_refs: Vec::new(),
        granted_by: json!({"principal_id": "owner-1", "kind": "USER"}),
        expires_at: Some("2099-01-01T00:00:00Z".to_owned()),
        status: CapabilityGrantStatus::Active,
        created_at: "2026-11-29T00:00:00Z".to_owned(),
        version: 1,
    }
}

#[test]
fn attempt_file_write_evaluation_pins_from_live_records_accepts_matched_pins() {
    let pins = attempt_file_write_evaluation_pins_from_live_records(
        "owner-1",
        "agent-1",
        &sample_live_file_write_session(),
        &sample_live_file_write_attempt(),
        &sample_live_file_write_lease(),
        &sample_live_file_write_grant(),
        "invocation-1",
        "activation-1",
        &sample_digest("workspace policy"),
        &sample_digest("capability manifest"),
        &sample_digest("activation manifest"),
        &sample_digest("input"),
        &sample_digest("task spec revision"),
    )
    .expect("matched pins");
    assert_eq!(pins.attempt_id, "attempt-1");
    assert_eq!(pins.lease_epoch, 3);
    assert_eq!(pins.session_active, true);
    assert_eq!(pins.grant_active, true);
    assert_eq!(pins.activation_active, true);
    crate::trust::stored_evaluation_context_for_attempt_file_write(&pins)
        .expect("context from live pins");
}

#[test]
fn attempt_file_write_evaluation_pins_from_live_records_refuses_inactive_or_mismatched() {
    let mut session = sample_live_file_write_session();
    session.status = "STARTING".to_owned();
    assert!(attempt_file_write_evaluation_pins_from_live_records(
        "owner-1",
        "agent-1",
        &session,
        &sample_live_file_write_attempt(),
        &sample_live_file_write_lease(),
        &sample_live_file_write_grant(),
        "invocation-1",
        "activation-1",
        &sample_digest("workspace policy"),
        &sample_digest("capability manifest"),
        &sample_digest("activation manifest"),
        &sample_digest("input"),
        &sample_digest("task spec revision"),
    )
    .is_err());

    let mut lease = sample_live_file_write_lease();
    lease.state = ExecutionLeaseState::Expired;
    assert!(attempt_file_write_evaluation_pins_from_live_records(
        "owner-1",
        "agent-1",
        &sample_live_file_write_session(),
        &sample_live_file_write_attempt(),
        &lease,
        &sample_live_file_write_grant(),
        "invocation-1",
        "activation-1",
        &sample_digest("workspace policy"),
        &sample_digest("capability manifest"),
        &sample_digest("activation manifest"),
        &sample_digest("input"),
        &sample_digest("task spec revision"),
    )
    .is_err());

    let mut grant = sample_live_file_write_grant();
    grant.allowed_operations.clear();
    assert!(attempt_file_write_evaluation_pins_from_live_records(
        "owner-1",
        "agent-1",
        &sample_live_file_write_session(),
        &sample_live_file_write_attempt(),
        &sample_live_file_write_lease(),
        &grant,
        "invocation-1",
        "activation-1",
        &sample_digest("workspace policy"),
        &sample_digest("capability manifest"),
        &sample_digest("activation manifest"),
        &sample_digest("input"),
        &sample_digest("task spec revision"),
    )
    .is_err());
}

fn sample_live_pin_load() -> AttemptFileWriteLivePinLoad {
    AttemptFileWriteLivePinLoad {
        workspace_id: "workspace-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        agent_session_id: "session-1".to_owned(),
        capability_grant_id: "grant-1".to_owned(),
        invocation_id: "invocation-1".to_owned(),
        activation_id: "activation-1".to_owned(),
        workspace_owner_principal_id: "owner-1".to_owned(),
        agent_principal_id: "agent-1".to_owned(),
        workspace_policy_digest: sample_digest("workspace policy"),
        capability_manifest_digest: sample_digest("capability manifest"),
        activation_manifest_digest: sample_digest("activation manifest"),
        input_digest: sample_digest("input"),
        task_spec_revision_digest: sample_digest("task spec revision"),
    }
}

#[test]
fn load_attempt_file_write_evaluation_pins_from_store_ports() {
    use std::collections::HashMap;

    struct MemorySessionStore {
        rows: HashMap<(String, String), AgentSessionRecord>,
    }
    impl AgentSessionStore for MemorySessionStore {
        fn start_conversation_agent_session(
            &self,
            _start: ConversationAgentSessionStart,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn mark_starting_conversation_agent_session_lost(
            &self,
            _transition: MarkStartingConversationAgentSessionLost,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn list_starting_conversation_agent_sessions(
            &self,
            _workspace_id: &str,
            _after_agent_session_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn activate_conversation_agent_session(
            &self,
            _activation: storage_core::ActivateConversationAgentSession,
        ) -> Result<CommittedConversationActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn start_task_planning_session(
            &self,
            _start: TaskPlanningSessionStart,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_agent_session(
            &self,
            workspace_id: &str,
            agent_session_id: &str,
        ) -> Result<Option<AgentSessionRecord>, StoreError> {
            Ok(self
                .rows
                .get(&(workspace_id.to_owned(), agent_session_id.to_owned()))
                .cloned())
        }
        fn mark_starting_task_planning_session_lost(
            &self,
            _transition: MarkStartingAgentSessionLost,
        ) -> Result<CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn settle_task_planning_session(
            &self,
            _transition: storage_core::SettleTaskPlanningSession,
        ) -> Result<storage_core::CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn activate_task_planning_session(
            &self,
            _activation: storage_core::ActivateTaskPlanningSession,
        ) -> Result<CommittedPlanningActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn activate_attempt_execution_session(
            &self,
            _activation: ActivateAttemptExecutionSession,
        ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn list_starting_task_planning_sessions(
            &self,
            _workspace_id: &str,
            _limit: usize,
        ) -> Result<Vec<AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    struct MemoryAttemptStore {
        attempts: HashMap<(String, String, String), AttemptRecord>,
        leases: HashMap<(String, String, String), ExecutionLeaseRecord>,
    }
    impl StepAttemptStore for MemoryAttemptStore {
        fn get_step_attempt(
            &self,
            workspace_id: &str,
            task_id: &str,
            attempt_id: &str,
        ) -> Result<Option<AttemptRecord>, StoreError> {
            Ok(self
                .attempts
                .get(&(
                    workspace_id.to_owned(),
                    task_id.to_owned(),
                    attempt_id.to_owned(),
                ))
                .cloned())
        }
        fn get_execution_lease(
            &self,
            workspace_id: &str,
            task_id: &str,
            lease_id: &str,
        ) -> Result<Option<ExecutionLeaseRecord>, StoreError> {
            Ok(self
                .leases
                .get(&(
                    workspace_id.to_owned(),
                    task_id.to_owned(),
                    lease_id.to_owned(),
                ))
                .cloned())
        }
    }

    struct MemoryGrantStore {
        rows: HashMap<(String, String), CapabilityGrantRecord>,
    }
    impl CapabilityGrantStore for MemoryGrantStore {
        fn issue_capability_grant(
            &self,
            _command: IssueCapabilityGrantCommit,
        ) -> Result<CommittedCapabilityGrant, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn issue_attempt_file_write_grant(
            &self,
            _command: IssueAttemptFileWriteGrantCommit,
        ) -> Result<CommittedCapabilityGrant, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn revoke_capability_grant(
            &self,
            _command: CapabilityGrantRevocationCommit,
        ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_capability_grant(
            &self,
            workspace_id: &str,
            capability_grant_id: &str,
        ) -> Result<Option<CapabilityGrantRecord>, StoreError> {
            Ok(self
                .rows
                .get(&(workspace_id.to_owned(), capability_grant_id.to_owned()))
                .cloned())
        }
    }

    let session = sample_live_file_write_session();
    let attempt = sample_live_file_write_attempt();
    let lease = sample_live_file_write_lease();
    let grant = sample_live_file_write_grant();
    let sessions = MemorySessionStore {
        rows: HashMap::from([(
            (session.workspace_id.clone(), session.agent_session_id.clone()),
            session,
        )]),
    };
    let attempts = MemoryAttemptStore {
        attempts: HashMap::from([(
            (
                "workspace-1".to_owned(),
                attempt.task_id.clone(),
                attempt.attempt_id.clone(),
            ),
            attempt,
        )]),
        leases: HashMap::from([(
            (
                "workspace-1".to_owned(),
                lease.task_id.clone(),
                lease.lease_id.clone(),
            ),
            lease,
        )]),
    };
    let grants = MemoryGrantStore {
        rows: HashMap::from([(
            ("workspace-1".to_owned(), grant.capability_grant_id.clone()),
            grant,
        )]),
    };

    let pins = load_attempt_file_write_evaluation_pins(
        &sessions,
        &attempts,
        &grants,
        &sample_live_pin_load(),
    )
    .expect("store ports fill pins");
    assert_eq!(pins.attempt_id, "attempt-1");
    assert_eq!(pins.capability_grant_id, "grant-1");
    assert_eq!(pins.lease_epoch, 3);
    crate::trust::stored_evaluation_context_for_attempt_file_write(&pins)
        .expect("context from loaded pins");

    let mut missing = sample_live_pin_load();
    missing.agent_session_id = "session-missing".to_owned();
    assert!(
        load_attempt_file_write_evaluation_pins(&sessions, &attempts, &grants, &missing)
            .is_err()
    );

    let effect_target = json!({
        "kind": "FILE_REPLACEMENT",
        "workspace_root_id": "root-1",
        "relative_path": "answer.txt",
        "base_revision_digest": sample_digest("base"),
        "content_resource_id": "resource-1",
        "content_revision_id": "revision-1",
    });
    let (evaluation, request) = bind_attempt_file_write_authorization_from_stores(
        &sessions,
        &attempts,
        &grants,
        &sample_live_pin_load(),
        &effect_target,
        "effect-1",
    )
    .expect("store ports bind authorization");
    assert_eq!(request.operation.0.as_str(), CORE_FILE_REPLACE_CAPABILITY_ID);
    assert_eq!(
        evaluation.scope,
        crate::trust::AuthorizationScope::AttemptExecution {
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
        }
    );
    assert_eq!(evaluation.capability_grant_id.0.as_str(), "grant-1");
    assert_eq!(
        evaluation.effect_id.as_ref().map(|id| id.0.as_str()),
        Some("effect-1")
    );
    assert!(
        bind_attempt_file_write_authorization_from_stores(
            &sessions,
            &attempts,
            &grants,
            &missing,
            &effect_target,
            "effect-1",
        )
        .is_err()
    );
}

#[test]
fn attempt_file_write_live_pin_load_with_invocation_binds_ids() {
    use storage_core::{CapabilityInvocationRecord, InvocationStatus};

    let load = attempt_file_write_live_pin_load_with_invocation(
        AttemptFileWriteLivePinLoad {
            activation_id: String::new(),
            invocation_id: String::new(),
            ..sample_live_pin_load()
        },
        &CommittedCapabilityActivation {
            activation_id: "activation-live".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            scope_kind: "ATTEMPT_EXECUTION".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            status: "ACTIVE".to_owned(),
            mode: "CORE_DETERMINISTIC_LOCAL".to_owned(),
            replayed: false,
        },
        &CommittedCapabilityInvocation {
            invocation: CapabilityInvocationRecord {
                invocation_id: "invocation-live".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                conversation_id: None,
                task_id: Some("task-1".to_owned()),
                attempt_id: Some("attempt-1".to_owned()),
                agent_session_id: "session-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                activation_id: "activation-live".to_owned(),
                capability_ref: core_file_replace_capability_ref(),
                operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                request_digest: sample_digest("request"),
                execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                action_batch_id: None,
                action_batch_ordinal: None,
                action_batch_operation_count: None,
                action_batch_digest: None,
                idempotency_key: None,
                status: InvocationStatus::Created,
                provider_task_status: None,
                provider_task_created_at: None,
                provider_task_expires_at: None,
                provider_task_ttl_ms: None,
                provider_poll_after_ms: None,
                provider_updated_at: None,
                partial_result_refs: json!({}),
                result_refs: json!({}),
                effect_id: None,
                failure: None,
                created_at: "2026-11-29T00:00:00Z".to_owned(),
                updated_at: "2026-11-29T00:00:00Z".to_owned(),
                completed_at: None,
                version: 1,
            },
            event: DomainEvent {
                event_id: "ev-inv".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                entity_type: "CapabilityInvocation".to_owned(),
                entity_id: "invocation-live".to_owned(),
                origin_runtime_id: "runtime-1".to_owned(),
                origin_sequence: 1,
                entity_revision: 1,
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "capability.invocation.created.v1".to_owned(),
                payload: json!({}),
                aggregate_state_ref: AggregateStateRef {
                    blob: BlobRef {
                        digest: sample_digest("inv-state"),
                        size_bytes: 1,
                        media_type: "application/json".to_owned(),
                    },
                    entity_revision: 1,
                    record_schema_version: 1,
                },
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                payload_digest: sample_digest("inv-payload"),
            },
            replayed: false,
        },
    )
    .expect("bind");
    assert_eq!(load.activation_id, "activation-live");
    assert_eq!(load.invocation_id, "invocation-live");
    assert_eq!(load.capability_grant_id, "grant-1");

    let mismatched = attempt_file_write_live_pin_load_with_invocation(
        sample_live_pin_load(),
        &CommittedCapabilityActivation {
            activation_id: "activation-live".to_owned(),
            workspace_id: "workspace-other".to_owned(),
            scope_kind: "ATTEMPT_EXECUTION".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            status: "ACTIVE".to_owned(),
            mode: "CORE_DETERMINISTIC_LOCAL".to_owned(),
            replayed: false,
        },
        &CommittedCapabilityInvocation {
            invocation: CapabilityInvocationRecord {
                invocation_id: "invocation-live".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                conversation_id: None,
                task_id: Some("task-1".to_owned()),
                attempt_id: Some("attempt-1".to_owned()),
                agent_session_id: "session-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                activation_id: "activation-live".to_owned(),
                capability_ref: core_file_replace_capability_ref(),
                operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                request_digest: sample_digest("request"),
                execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                action_batch_id: None,
                action_batch_ordinal: None,
                action_batch_operation_count: None,
                action_batch_digest: None,
                idempotency_key: None,
                status: InvocationStatus::Created,
                provider_task_status: None,
                provider_task_created_at: None,
                provider_task_expires_at: None,
                provider_task_ttl_ms: None,
                provider_poll_after_ms: None,
                provider_updated_at: None,
                partial_result_refs: json!({}),
                result_refs: json!({}),
                effect_id: None,
                failure: None,
                created_at: "2026-11-29T00:00:00Z".to_owned(),
                updated_at: "2026-11-29T00:00:00Z".to_owned(),
                completed_at: None,
                version: 1,
            },
            event: DomainEvent {
                event_id: "ev-inv".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                entity_type: "CapabilityInvocation".to_owned(),
                entity_id: "invocation-live".to_owned(),
                origin_runtime_id: "runtime-1".to_owned(),
                origin_sequence: 1,
                entity_revision: 1,
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "capability.invocation.created.v1".to_owned(),
                payload: json!({}),
                aggregate_state_ref: AggregateStateRef {
                    blob: BlobRef {
                        digest: sample_digest("inv-state"),
                        size_bytes: 1,
                        media_type: "application/json".to_owned(),
                    },
                    entity_revision: 1,
                    record_schema_version: 1,
                },
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                payload_digest: sample_digest("inv-payload"),
            },
            replayed: false,
        },
    );
    assert!(mismatched.is_err());
}

#[test]
fn park_pending_file_write_handoff_stores_only_while_pending() {
    let park = RuntimeLocalFileWriteHandoffPark::new();
    let proposal = sample_request();
    let propose = sample_propose_commit(&proposal);
    let admit = sample_dispatch_commit(&proposal);
    let (mut pending, target, scope_digest) = sample_approved_file_write_approval(&proposal);
    pending.status = "PENDING".to_owned();
    pending.resolved_at = None;
    pending.version = 1;
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"candidate".to_vec()).expect("blob");

    park_pending_file_write_handoff(
        &park,
        "owner-1",
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
        &target,
        &scope_digest,
        &propose,
        &admit,
        &base,
        &content,
        &pending,
        &None,
    )
    .expect("park pending");
    let parked = park
        .get(&pending.approval_id)
        .expect("get")
        .expect("parked row");
    assert_eq!(parked.approval_id, "approval-1");
    assert_eq!(parked.admit.approval_id, "approval-1");
    assert_eq!(parked.new_content_bytes, b"candidate");

    pending.status = "APPROVED".to_owned();
    assert!(
        park_pending_file_write_handoff(
            &park,
            "owner-1",
            &proposal.workspace_id,
            "task-1",
            &proposal.admitted_attempt_id,
            &target,
            &scope_digest,
            &propose,
            &admit,
            &base,
            &content,
            &pending,
            &None,
        )
        .is_err()
    );
}

