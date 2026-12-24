#[test]
fn handoff_park_persists_across_restart_and_clears_on_take() {
    let dir = tempfile::tempdir().expect("tempdir");
    let proposal = sample_request();
    let propose = sample_propose_commit(&proposal);
    let admit = sample_dispatch_commit(&proposal);
    let (mut pending, target, scope_digest) = sample_approved_file_write_approval(&proposal);
    pending.status = "PENDING".to_owned();
    pending.resolved_at = None;
    pending.version = 1;
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"persisted candidate bytes".to_vec()).expect("blob");

    {
        let park_before =
            RuntimeLocalFileWriteHandoffPark::open_in_dir(dir.path().to_path_buf())
                .expect("open park before restart");
        park_pending_file_write_handoff(
            &park_before,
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
        .expect("park pending on disk");
    }

    // Simulate process restart by opening a fresh instance on the same directory.
    let park_after = RuntimeLocalFileWriteHandoffPark::open_in_dir(dir.path().to_path_buf())
        .expect("open park after restart");
    let ids = park_after.pending_approval_ids().expect("pending ids");
    assert_eq!(ids, vec![pending.approval_id.clone()]);

    let restored = park_after
        .get(&pending.approval_id)
        .expect("get after restart")
        .expect("restored handoff");
    assert_eq!(restored.owner_principal_id, "owner-1");
    assert_eq!(restored.workspace_id, proposal.workspace_id);
    assert_eq!(restored.task_id, "task-1");
    assert_eq!(restored.attempt_id, proposal.admitted_attempt_id);
    assert_eq!(restored.approval_id, pending.approval_id);
    assert_eq!(restored.effect_target, target);
    assert_eq!(restored.scope_digest, scope_digest);
    assert_eq!(restored.propose.request_id, propose.request_id);
    assert_eq!(restored.admit.approval_id, pending.approval_id);
    assert_eq!(restored.base, base);
    assert_eq!(restored.new_content_bytes, b"persisted candidate bytes");

    // Taking the handoff removes it both in memory and on disk.
    let taken = park_after
        .take(&pending.approval_id)
        .expect("take after restart")
        .expect("taken handoff");
    assert_eq!(taken.approval_id, pending.approval_id);
    assert!(
        park_after
            .get(&pending.approval_id)
            .expect("get after take")
            .is_none()
    );
    drop(park_after);

    let park_final = RuntimeLocalFileWriteHandoffPark::open_in_dir(dir.path().to_path_buf())
        .expect("reopen park after take");
    assert!(park_final.pending_approval_ids().expect("ids").is_empty());
    assert!(
        park_final
            .get(&pending.approval_id)
            .expect("get after final reopen")
            .is_none()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn request_then_poll_returns_none_while_approval_pending() {
    use crate::trust::{
        ApprovalRequestEnvelope, AuthorizationScope, PolicyEngine, PrincipalId, PrincipalKind,
        StoredEvaluationContext, bind_core_file_replace_authorization,
    };
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use std::collections::HashMap;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct MemoryApprovalStore {
        rows: Mutex<HashMap<String, ApprovalRecord>>,
    }
    impl ApprovalStore for MemoryApprovalStore {
        fn request_approval(
            &self,
            command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            let approval = command.approval.clone();
            self.rows
                .lock()
                .expect("lock")
                .insert(approval.approval_id.clone(), approval.clone());
            Ok(CommittedApproval {
                approval,
                event: DomainEvent {
                    event_id: command.event.event_id,
                    workspace_id: command.event.workspace_id,
                    entity_type: command.event.entity_type,
                    entity_id: command.event.entity_id,
                    origin_runtime_id: command.event.origin_runtime_id,
                    origin_sequence: 1,
                    entity_revision: command.event.entity_revision,
                    hlc_timestamp: command.event.hlc_timestamp,
                    correlation_id: command.event.correlation_id,
                    causation_id: command.event.causation_id,
                    schema_version: command.event.schema_version,
                    event_type: command.event.event_type,
                    payload: command.event.payload,
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("approval-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: command.event.recorded_at,
                    payload_digest: sample_digest("approval-payload"),
                },
                replayed: false,
            })
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(self.rows.lock().expect("lock").get(approval_id).cloned())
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

    let mut proposal = sample_request();
    proposal.target_relative_path = "answer.txt".to_owned();
    let target = propose_file_replacement_target(&proposal).expect("target");
    let mut evaluation = StoredEvaluationContext::test_valid();
    evaluation.scope = AuthorizationScope::AttemptExecution {
        task_id: "task-1".into(),
        attempt_id: "attempt-1".into(),
    };
    evaluation.grant_scope = evaluation.scope.clone();
    evaluation.task_spec_revision = Some(1);
    evaluation.task_spec_revision_digest = Some(format!(
        "sha256:{}",
        hex::encode(Sha256::digest(b"task spec revision"))
    ));
    evaluation.lease_epoch = Some(1);
    evaluation.principal.kind = PrincipalKind::Agent;
    evaluation.principal.principal_id = PrincipalId::from("agent-1");
    evaluation.workspace_owner.kind = PrincipalKind::User;
    let auth_request = bind_core_file_replace_authorization(&mut evaluation, &target, "effect-1");
    let scope_digest = file_write_attempt_scope_digest(
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
    )
    .expect("scope");
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let approval_store = MemoryApprovalStore {
        rows: Mutex::new(HashMap::new()),
    };
    let effect_store = UntouchedEffectStore {
        called: Mutex::new(false),
    };
    let dispatch_store = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let (pending, progress) = request_then_poll_approved_file_write_handoff(
        &approval_store,
        &effect_store,
        &dispatch_store,
        &PolicyEngine::core_v1(),
        &auth_request,
        &evaluation,
        ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: Some("corr-1".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        },
        "principal-1",
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&proposal),
        sample_dispatch_commit(&proposal),
        &confined,
        &base,
        &content,
    )
    .expect("request+poll");
    assert_eq!(pending.status, "PENDING");
    assert!(progress.is_none());
    assert!(!*effect_store.called.lock().expect("lock"));
    assert!(!*dispatch_store.called.lock().expect("lock"));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn request_then_poll_from_live_stores_leaves_pending_without_filesystem() {
    use crate::trust::{ApprovalRequestEnvelope, PolicyEngine};
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use std::collections::HashMap;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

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

    struct MemoryApprovalStore {
        rows: Mutex<HashMap<String, ApprovalRecord>>,
    }
    impl ApprovalStore for MemoryApprovalStore {
        fn request_approval(
            &self,
            command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            let approval = command.approval.clone();
            self.rows
                .lock()
                .expect("lock")
                .insert(approval.approval_id.clone(), approval.clone());
            Ok(CommittedApproval {
                approval,
                event: DomainEvent {
                    event_id: command.event.event_id,
                    workspace_id: command.event.workspace_id,
                    entity_type: command.event.entity_type,
                    entity_id: command.event.entity_id,
                    origin_runtime_id: command.event.origin_runtime_id,
                    origin_sequence: 1,
                    entity_revision: command.event.entity_revision,
                    hlc_timestamp: command.event.hlc_timestamp,
                    correlation_id: command.event.correlation_id,
                    causation_id: command.event.causation_id,
                    schema_version: command.event.schema_version,
                    event_type: command.event.event_type,
                    payload: command.event.payload,
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("approval-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: command.event.recorded_at,
                    payload_digest: sample_digest("approval-payload"),
                },
                replayed: false,
            })
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(self.rows.lock().expect("lock").get(approval_id).cloned())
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

    let mut proposal = sample_request();
    proposal.workspace_id = "workspace-1".to_owned();
    proposal.target_relative_path = "answer.txt".to_owned();
    let target = propose_file_replacement_target(&proposal).expect("target");
    let scope_digest = file_write_attempt_scope_digest(
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
    )
    .expect("scope");
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let approval_store = MemoryApprovalStore {
        rows: Mutex::new(HashMap::new()),
    };
    let effect_store = UntouchedEffectStore {
        called: Mutex::new(false),
    };
    let dispatch_store = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let (pending, progress) = request_then_poll_approved_file_write_from_live_stores(
        &sessions,
        &attempts,
        &grants,
        &approval_store,
        &effect_store,
        &dispatch_store,
        &PolicyEngine::core_v1(),
        &sample_live_pin_load(),
        &target,
        "effect-1",
        ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: Some("corr-1".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        },
        "owner-1",
        &scope_digest,
        now,
        sample_propose_commit(&proposal),
        sample_dispatch_commit(&proposal),
        &confined,
        &base,
        &content,
    )
    .expect("live stores request+poll");
    assert_eq!(pending.status, "PENDING");
    assert!(progress.is_none());
    assert!(!*effect_store.called.lock().expect("lock"));
    assert!(!*dispatch_store.called.lock().expect("lock"));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );

    let park = RuntimeLocalFileWriteHandoffPark::new();
    park_pending_file_write_handoff(
        &park,
        "owner-1",
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
        &target,
        &scope_digest,
        &sample_propose_commit(&proposal),
        &sample_dispatch_commit(&proposal),
        &base,
        &content,
        &pending,
        &progress,
    )
    .expect("park pending live handoff");
    assert!(park.get(&pending.approval_id).expect("get").is_some());

    let park2 = RuntimeLocalFileWriteHandoffPark::new();
    let (pending2, progress2) = request_poll_and_park_approved_file_write_from_live_stores(
        &park2,
        &sessions,
        &attempts,
        &grants,
        &MemoryApprovalStore {
            rows: Mutex::new(HashMap::new()),
        },
        &effect_store,
        &dispatch_store,
        &PolicyEngine::core_v1(),
        &sample_live_pin_load(),
        &target,
        "effect-1",
        ApprovalRequestEnvelope {
            approval_id: "approval-2".to_owned(),
            request_id: "approval-request-2".to_owned(),
            event_id: "approval-event-2".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-2".to_owned(),
            causation_id: Some("corr-2".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        },
        "owner-1",
        &scope_digest,
        now,
        sample_propose_commit(&proposal),
        sample_dispatch_commit(&proposal),
        &confined,
        &base,
        &content,
    )
    .expect("request+poll+park");
    assert_eq!(pending2.status, "PENDING");
    assert!(progress2.is_none());
    assert_eq!(pending2.approval_id, "approval-2");
    assert!(park2.get("approval-2").expect("get").is_some());
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn request_then_poll_completes_after_store_approves() {
    use crate::trust::{
        ApprovalRequestEnvelope, AuthorizationScope, PolicyEngine, PrincipalId, PrincipalKind,
        StoredEvaluationContext, bind_core_file_replace_authorization,
    };
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use std::collections::HashMap;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct MemoryApprovalStore {
        rows: Mutex<HashMap<String, ApprovalRecord>>,
    }
    impl MemoryApprovalStore {
        fn approve(&self, approval_id: &str) {
            let mut rows = self.rows.lock().expect("lock");
            let row = rows.get_mut(approval_id).expect("row");
            row.status = "APPROVED".to_owned();
            row.resolved_at = Some("2026-11-29T00:01:00Z".to_owned());
            row.version = 2;
        }
    }
    impl ApprovalStore for MemoryApprovalStore {
        fn request_approval(
            &self,
            command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            let approval = command.approval.clone();
            self.rows
                .lock()
                .expect("lock")
                .insert(approval.approval_id.clone(), approval.clone());
            Ok(CommittedApproval {
                approval,
                event: DomainEvent {
                    event_id: command.event.event_id,
                    workspace_id: command.event.workspace_id,
                    entity_type: command.event.entity_type,
                    entity_id: command.event.entity_id,
                    origin_runtime_id: command.event.origin_runtime_id,
                    origin_sequence: 1,
                    entity_revision: command.event.entity_revision,
                    hlc_timestamp: command.event.hlc_timestamp,
                    correlation_id: command.event.correlation_id,
                    causation_id: command.event.causation_id,
                    schema_version: command.event.schema_version,
                    event_type: command.event.event_type,
                    payload: command.event.payload,
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("approval-state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: command.event.recorded_at,
                    payload_digest: sample_digest("approval-payload"),
                },
                replayed: false,
            })
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(self.rows.lock().expect("lock").get(approval_id).cloned())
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
                    event_id: "event-waiter-propose".to_owned(),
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

    let mut proposal = sample_request();
    proposal.target_relative_path = "answer.txt".to_owned();
    let target = propose_file_replacement_target(&proposal).expect("target");
    let mut evaluation = StoredEvaluationContext::test_valid();
    evaluation.scope = AuthorizationScope::AttemptExecution {
        task_id: "task-1".into(),
        attempt_id: "attempt-1".into(),
    };
    evaluation.grant_scope = evaluation.scope.clone();
    evaluation.task_spec_revision = Some(1);
    evaluation.task_spec_revision_digest = Some(format!(
        "sha256:{}",
        hex::encode(Sha256::digest(b"task spec revision"))
    ));
    evaluation.lease_epoch = Some(1);
    evaluation.principal.kind = PrincipalKind::Agent;
    evaluation.principal.principal_id = PrincipalId::from("agent-1");
    evaluation.workspace_owner.kind = PrincipalKind::User;
    let auth_request = bind_core_file_replace_authorization(&mut evaluation, &target, "effect-1");
    let scope_digest = file_write_attempt_scope_digest(
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
    )
    .expect("scope");
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let approval_store = MemoryApprovalStore {
        rows: Mutex::new(HashMap::new()),
    };
    let effect_store = RecordingProposeStore {
        last: Mutex::new(None),
    };
    let dispatch_store = RecordingDispatchStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"waiter replacement".to_vec()).expect("blob");
    let envelope = ApprovalRequestEnvelope {
        approval_id: "approval-1".to_owned(),
        request_id: "approval-request-1".to_owned(),
        event_id: "approval-event-1".to_owned(),
        hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
        correlation_id: "corr-1".to_owned(),
        causation_id: Some("corr-1".to_owned()),
        requested_at: "2026-11-29T00:00:00Z".to_owned(),
    };
    let (pending, first) = request_then_poll_approved_file_write_handoff(
        &approval_store,
        &effect_store,
        &dispatch_store,
        &PolicyEngine::core_v1(),
        &auth_request,
        &evaluation,
        envelope,
        "principal-1",
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&proposal),
        sample_dispatch_commit(&proposal),
        &confined,
        &base,
        &content,
    )
    .expect("request+poll pending");
    assert_eq!(pending.status, "PENDING");
    assert!(first.is_none());

    approval_store.approve("approval-1");
    let completed = poll_approved_file_write_handoff(
        &approval_store,
        &effect_store,
        &dispatch_store,
        "principal-1",
        &proposal.workspace_id,
        "task-1",
        &proposal.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&proposal),
        sample_dispatch_commit(&proposal),
        &confined,
        &base,
        &content,
    )
    .expect("poll after approve")
    .expect("completed");
    assert_eq!(completed.0.status, "APPROVED");
    assert_eq!(completed.2.effect_state, "STARTED");
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"waiter replacement"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn propose_then_execute_refuses_filesystem_when_propose_fails() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, CommittedEvidence, TransitionEffectCommit,
    };

    struct FailingProposeStore;
    impl EffectEvidenceStore for FailingProposeStore {
        fn propose_effect(
            &self,
            _command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid(
                "propose refused for failure injection".to_owned(),
            ))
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
            Err(StoreError::Invalid("must not be called".to_owned()))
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
    let dispatch = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let result = propose_then_execute_approved_file_write(
        &FailingProposeStore,
        &dispatch,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    );
    assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
    assert!(!*dispatch.called.lock().expect("lock"));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

