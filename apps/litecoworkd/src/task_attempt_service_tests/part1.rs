#[test]
fn activate_attempt_execution_session_wrapper_calls_store() {
    let store = RecordingAttemptActivationStore {
        last: Mutex::new(None),
    };
    let activation = ActivateAttemptExecutionSession {
        workspace_id: "ws".to_owned(),
        agent_session_id: "session-1".to_owned(),
        expected_session_version: 1,
        expected_attempt_version: 1,
        occurred_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        host_instance_id: "host-1".to_owned(),
        native_session_ref: Some("native-1".to_owned()),
        session_event: EventDraft {
            event_id: "ev-session".to_owned(),
            workspace_id: "ws".to_owned(),
            entity_type: "AgentSession".to_owned(),
            entity_id: "session-1".to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
            correlation_id: "corr".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "agent.session.started.v1".to_owned(),
            payload: json!({}),
            recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        },
        attempt_status_event: EventDraft {
            event_id: "ev-attempt".to_owned(),
            workspace_id: "ws".to_owned(),
            entity_type: "Attempt".to_owned(),
            entity_id: "attempt-1".to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
            correlation_id: "corr".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "attempt.status.changed.v1".to_owned(),
            payload: json!({}),
            recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        },
    };
    let committed =
        activate_attempt_execution_session(&store, activation.clone()).expect("wrapper");
    assert_eq!(committed.session.status, "ACTIVE");
    assert_eq!(committed.attempt_status, "RUNNING");
    let recorded = store.last.lock().expect("lock").clone().expect("recorded");
    assert_eq!(recorded.agent_session_id, "session-1");
    assert_eq!(recorded.host_instance_id, "host-1");
    assert_eq!(recorded.expected_session_version, 1);
    assert_eq!(recorded.expected_attempt_version, 1);
}

fn sample_attempt_activation() -> ActivateAttemptExecutionSession {
    ActivateAttemptExecutionSession {
        workspace_id: "ws".to_owned(),
        agent_session_id: "session-1".to_owned(),
        expected_session_version: 1,
        expected_attempt_version: 1,
        occurred_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        host_instance_id: "host-1".to_owned(),
        native_session_ref: Some("native-1".to_owned()),
        session_event: EventDraft {
            event_id: "ev-session".to_owned(),
            workspace_id: "ws".to_owned(),
            entity_type: "AgentSession".to_owned(),
            entity_id: "session-1".to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
            correlation_id: "corr".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "agent.session.started.v1".to_owned(),
            payload: json!({}),
            recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        },
        attempt_status_event: EventDraft {
            event_id: "ev-attempt".to_owned(),
            workspace_id: "ws".to_owned(),
            entity_type: "Attempt".to_owned(),
            entity_id: "attempt-1".to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            entity_revision: 2,
            hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
            correlation_id: "corr".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "attempt.status.changed.v1".to_owned(),
            payload: json!({}),
            recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        },
    }
}

fn sample_ensure_commit() -> EnsureCoreBuiltinAttemptActivationCommit {
    EnsureCoreBuiltinAttemptActivationCommit {
        workspace_id: "ws".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "inc".to_owned(),
        request_id: "req-ensure".to_owned(),
        activation_id: "activation-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        capability_ref: core_file_replace_capability_ref(),
        recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
    }
}

fn sample_create_invocation_commit() -> CreateAttemptCapabilityInvocationCommit {
    CreateAttemptCapabilityInvocationCommit {
        workspace_id: "ws".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "inc".to_owned(),
        request_id: "req-create".to_owned(),
        invocation_id: "inv-1".to_owned(),
        capability_grant_id: "grant-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: "attempt-1".to_owned(),
        capability_ref: core_file_replace_capability_ref(),
        operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        request_digest: sample_digest("request"),
        execution_method: "DETERMINISTIC_LOCAL".to_owned(),
        event: CapabilityInvocationEventContext {
            event_id: "ev-inv".to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            origin_runtime_incarnation_id: "inc".to_owned(),
            hlc_timestamp: "2026-12-04T12:00:00.000000000Z".to_owned(),
            correlation_id: "corr".to_owned(),
            causation_id: None,
            recorded_at: "2026-12-04T12:00:00.000000000Z".to_owned(),
        },
    }
}

#[test]
fn activate_then_create_file_write_invocation_runs_in_order() {
    use storage_core::{
        CapabilityInvocationRecord, InvocationStatus,
    };

    struct OrderedDispatchStore {
        ensure: Mutex<Option<EnsureCoreBuiltinAttemptActivationCommit>>,
        create: Mutex<Option<CreateAttemptCapabilityInvocationCommit>>,
    }
    impl CapabilityDispatchStore for OrderedDispatchStore {
        fn admit_capability_dispatch(
            &self,
            _commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            *self.create.lock().expect("lock") = Some(commit.clone());
            Ok(CommittedCapabilityInvocation {
                invocation: CapabilityInvocationRecord {
                    invocation_id: commit.invocation_id.clone(),
                    workspace_id: commit.workspace_id.clone(),
                    scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                    conversation_id: None,
                    task_id: Some(commit.task_id.clone()),
                    attempt_id: Some(commit.attempt_id.clone()),
                    agent_session_id: "session-1".to_owned(),
                    capability_grant_id: commit.capability_grant_id.clone(),
                    activation_id: "activation-1".to_owned(),
                    capability_ref: commit.capability_ref.clone(),
                    operation: commit.operation.clone(),
                    request_digest: commit.request_digest.clone(),
                    execution_method: commit.execution_method.clone(),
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
                    partial_result_refs: json!([]),
                    result_refs: json!([]),
                    effect_id: None,
                    failure: None,
                    created_at: commit.event.recorded_at.clone(),
                    updated_at: commit.event.recorded_at.clone(),
                    completed_at: None,
                    version: 1,
                },
                event: DomainEvent {
                    event_id: commit.event.event_id.clone(),
                    workspace_id: commit.workspace_id.clone(),
                    entity_type: "capability_invocation".to_owned(),
                    entity_id: commit.invocation_id.clone(),
                    origin_runtime_id: commit.runtime_id.clone(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: commit.event.hlc_timestamp.clone(),
                    correlation_id: commit.event.correlation_id.clone(),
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
                    recorded_at: commit.event.recorded_at.clone(),
                    payload_digest: sample_digest("inv-payload"),
                },
                replayed: false,
            })
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            commit: EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            *self.ensure.lock().expect("lock") = Some(commit.clone());
            Ok(CommittedCapabilityActivation {
                activation_id: commit.activation_id,
                workspace_id: commit.workspace_id,
                scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                task_id: commit.task_id,
                attempt_id: commit.attempt_id,
                status: "ACTIVE".to_owned(),
                mode: storage_core::CORE_FILE_REPLACE_ACTIVATION_MODE.to_owned(),
                replayed: false,
            })
        }
        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    let session_store = RecordingAttemptActivationStore {
        last: Mutex::new(None),
    };
    let dispatch_store = OrderedDispatchStore {
        ensure: Mutex::new(None),
        create: Mutex::new(None),
    };
    let (session, activation, invocation) = activate_then_create_file_write_invocation(
        &session_store,
        &dispatch_store,
        sample_attempt_activation(),
        sample_ensure_commit(),
        sample_create_invocation_commit(),
    )
    .expect("orchestrate");
    assert_eq!(session.session.status, "ACTIVE");
    assert_eq!(activation.activation_id, "activation-1");
    assert_eq!(invocation.invocation.invocation_id, "inv-1");
    assert!(session_store.last.lock().expect("lock").is_some());
    assert!(dispatch_store.ensure.lock().expect("lock").is_some());
    assert!(dispatch_store.create.lock().expect("lock").is_some());
}

#[test]
fn activate_then_create_file_write_invocation_stops_before_ensure_when_activate_fails() {
    struct FailingActivationStore;
    impl AgentSessionStore for FailingActivationStore {
        fn start_conversation_agent_session(
            &self,
            _start: storage_core::ConversationAgentSessionStart,
        ) -> Result<storage_core::CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn mark_starting_conversation_agent_session_lost(
            &self,
            _transition: storage_core::MarkStartingConversationAgentSessionLost,
        ) -> Result<storage_core::CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn list_starting_conversation_agent_sessions(
            &self,
            _workspace_id: &str,
            _after_agent_session_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<storage_core::AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn activate_conversation_agent_session(
            &self,
            _activation: storage_core::ActivateConversationAgentSession,
        ) -> Result<storage_core::CommittedConversationActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn start_task_planning_session(
            &self,
            _start: storage_core::TaskPlanningSessionStart,
        ) -> Result<storage_core::CommittedAgentSession, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_agent_session(
            &self,
            _workspace_id: &str,
            _agent_session_id: &str,
        ) -> Result<Option<storage_core::AgentSessionRecord>, StoreError> {
            Ok(None)
        }
        fn mark_starting_task_planning_session_lost(
            &self,
            _transition: storage_core::MarkStartingAgentSessionLost,
        ) -> Result<storage_core::CommittedAgentSession, StoreError> {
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
        ) -> Result<storage_core::CommittedPlanningActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn activate_attempt_execution_session(
            &self,
            _activation: ActivateAttemptExecutionSession,
        ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
            Err(StoreError::Invalid(
                "activation refused for failure injection".to_owned(),
            ))
        }
        fn list_starting_task_planning_sessions(
            &self,
            _workspace_id: &str,
            _limit: usize,
        ) -> Result<Vec<storage_core::AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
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
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            _commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
    }

    let dispatch = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let result = activate_then_create_file_write_invocation(
        &FailingActivationStore,
        &dispatch,
        sample_attempt_activation(),
        sample_ensure_commit(),
        sample_create_invocation_commit(),
    );
    assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
    assert!(!*dispatch.called.lock().expect("lock"));
}

#[cfg(target_os = "linux")]
#[test]
fn activate_create_then_request_poll_and_park_stops_before_park_when_activate_fails() {
    use crate::trust::{ApprovalRequestEnvelope, PolicyEngine};
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};

    struct FailingActivationStore;
    impl AgentSessionStore for FailingActivationStore {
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
            _workspace_id: &str,
            _agent_session_id: &str,
        ) -> Result<Option<AgentSessionRecord>, StoreError> {
            Ok(None)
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
            Err(StoreError::Invalid("activate refused".to_owned()))
        }
        fn list_starting_task_planning_sessions(
            &self,
            _workspace_id: &str,
            _limit: usize,
        ) -> Result<Vec<AgentSessionRecord>, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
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
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            _commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
    }

    struct EmptySessionStore;
    impl AgentSessionStore for EmptySessionStore {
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
            _workspace_id: &str,
            _agent_session_id: &str,
        ) -> Result<Option<AgentSessionRecord>, StoreError> {
            Ok(None)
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

    struct EmptyAttemptStore;
    impl StepAttemptStore for EmptyAttemptStore {}

    struct EmptyGrantStore;
    impl CapabilityGrantStore for EmptyGrantStore {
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
    }

    struct EmptyApprovalStore;
    impl ApprovalStore for EmptyApprovalStore {
        fn request_approval(
            &self,
            _command: storage_core::RequestApprovalCommit,
        ) -> Result<storage_core::CommittedApproval, StoreError> {
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            _approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(None)
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: storage_core::ApprovalPageRequest,
        ) -> Result<storage_core::ApprovalPage, StoreError> {
            Ok(storage_core::ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: storage_core::ResolveApprovalCommit,
        ) -> Result<storage_core::CommittedApproval, StoreError> {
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
            _command: storage_core::TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn append_evidence(
            &self,
            _command: storage_core::AppendEvidenceCommit,
        ) -> Result<storage_core::CommittedEvidence, StoreError> {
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
        ) -> Result<Vec<domain_effects::EvidenceRecord>, StoreError> {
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
    let park = RuntimeLocalFileWriteHandoffPark::new();
    let dispatch = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let effect_store = UntouchedEffectStore {
        called: Mutex::new(false),
    };
    let proposal = sample_request();
    let result = activate_create_then_request_poll_and_park_file_write(
        &park,
        &FailingActivationStore,
        &EmptySessionStore,
        &EmptyAttemptStore,
        &EmptyGrantStore,
        &EmptyApprovalStore,
        &effect_store,
        &dispatch,
        &PolicyEngine::core_v1(),
        sample_attempt_activation(),
        sample_ensure_commit(),
        sample_create_invocation_commit(),
        sample_live_pin_load(),
        &propose_file_replacement_target(&proposal).expect("target"),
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
        &file_write_attempt_scope_digest("workspace-1", "task-1", "attempt-1").expect("scope"),
        OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now"),
        sample_propose_commit(&proposal),
        sample_dispatch_commit(&proposal),
        &confined,
        &ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into()),
        &BoundedBlob::new(b"candidate".to_vec()).expect("blob"),
    );
    assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
    assert!(!*dispatch.called.lock().expect("lock"));
    assert!(!*effect_store.called.lock().expect("lock"));
    assert!(park.pending_approval_ids().expect("ids").is_empty());
}

fn sample_digest(label: &str) -> String {
    let digest = Sha256::digest(label.as_bytes());
    format!(
        "sha256:{}",
        digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    )
}

fn sample_request() -> FileProposalRequest {
    FileProposalRequest {
        admitted_attempt_id: "attempt-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_root_id: "root-1".to_owned(),
        target_relative_path: "docs/readme.md".to_owned(),
        base_revision_digest: sample_digest("base"),
        plan_action_digest: sample_digest("plan"),
        content_resource_id: "resource-1".to_owned(),
        content_revision_id: "revision-1".to_owned(),
        capture: CandidateCapture {
            attempt_id: "attempt-1".to_owned(),
            bytes: b"safe content".to_vec(),
        },
    }
}

struct RecordingGrantStore {
    last: Mutex<Option<IssueAttemptFileWriteGrantCommit>>,
}

impl CapabilityGrantStore for RecordingGrantStore {
    fn issue_capability_grant(
        &self,
        _command: IssueCapabilityGrantCommit,
    ) -> Result<CommittedCapabilityGrant, StoreError> {
        Err(StoreError::Invalid("generic grant unused".to_owned()))
    }

    fn issue_attempt_file_write_grant(
        &self,
        command: IssueAttemptFileWriteGrantCommit,
    ) -> Result<CommittedCapabilityGrant, StoreError> {
        *self.last.lock().expect("lock") = Some(command.clone());
        Ok(CommittedCapabilityGrant {
            grant: CapabilityGrantRecord {
                capability_grant_id: command.capability_grant_id.clone(),
                scope: CapabilityGrantScope::AttemptExecution {
                    task_id: "task-1".to_owned(),
                    attempt_id: command.request.attempt_id.clone(),
                },
                capability_ref: serde_json::json!({
                    "capability_id": "workspace.file.replace"
                }),
                allowed_operations: vec!["workspace.file.replace".to_owned()],
                resource_scope: serde_json::json!({}),
                secret_refs: vec![],
                granted_by: serde_json::json!({"kind":"SYSTEM"}),
                expires_at: Some(command.expires_at.clone()),
                status: CapabilityGrantStatus::Active,
                created_at: command.event.recorded_at.clone(),
                version: 1,
            },
            event: DomainEvent {
                event_id: command.event.event_id.clone(),
                workspace_id: command.workspace_id.clone(),
                entity_type: command.event.entity_type.clone(),
                entity_id: command.event.entity_id.clone(),
                origin_runtime_id: command.event.origin_runtime_id.clone(),
                origin_sequence: 1,
                entity_revision: 1,
                hlc_timestamp: command.event.hlc_timestamp.clone(),
                correlation_id: command.event.correlation_id.clone(),
                causation_id: None,
                schema_version: 1,
                event_type: command.event.event_type.clone(),
                payload: serde_json::json!({}),
                aggregate_state_ref: AggregateStateRef {
                    blob: BlobRef {
                        digest: sample_digest("state"),
                        size_bytes: 1,
                        media_type: "application/json".to_owned(),
                    },
                    entity_revision: 1,
                    record_schema_version: 1,
                },
                recorded_at: command.event.recorded_at.clone(),
                payload_digest: sample_digest("payload"),
            },
            replayed: false,
        })
    }

    fn revoke_capability_grant(
        &self,
        _command: CapabilityGrantRevocationCommit,
    ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
        Err(StoreError::Invalid("revoke unused".to_owned()))
    }
}

struct RecordingDispatchStore {
    last: Mutex<Option<AdmitCapabilityDispatchCommit>>,
}

impl CapabilityDispatchStore for RecordingDispatchStore {
    fn admit_capability_dispatch(
        &self,
        commit: AdmitCapabilityDispatchCommit,
    ) -> Result<CommittedCapabilityDispatch, StoreError> {
        *self.last.lock().expect("lock") = Some(commit);
        Ok(CommittedCapabilityDispatch {
            invocation_id: "inv-1".to_owned(),
            invocation_version: 2,
            effect_id: "effect-1".to_owned(),
            effect_version: 2,
            effect_state: "STARTED".to_owned(),
            dispatch_ordinal: 1,
            approval_use_id: "approval-use-1".to_owned(),
            approval_id: "approval-1".to_owned(),
            events: Vec::new(),
            replayed: false,
        })
    }

    fn create_effect_free_capability_invocation(
        &self,
        _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError> {
        Err(StoreError::Invalid(
            "effect-free create unused in file-write Attempt fixtures".to_owned(),
        ))
    }

    fn create_attempt_capability_invocation(
        &self,
        _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError> {
        Err(StoreError::Invalid(
            "attempt create unused in recording dispatch fixtures".to_owned(),
        ))
    }

    fn ensure_core_builtin_attempt_activation(
        &self,
        _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
    ) -> Result<CommittedCapabilityActivation, StoreError> {
        Err(StoreError::Invalid(
            "activation ensure unused in recording dispatch fixtures".to_owned(),
        ))
    }

    fn admit_effect_free_invocation_dispatch(
        &self,
        _commit: AdmitEffectFreeInvocationDispatchCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError> {
        Err(StoreError::Invalid(
            "effect-free dispatch unused in file-write Attempt fixtures".to_owned(),
        ))
    }
}

#[test]
fn task_attempt_service_proposes_closed_target_and_refuses_uncommitted_filesystem() {
    let request = sample_request();
    let target = propose_file_replacement_target(&request).expect("propose");
    assert_eq!(
        target.get("kind").and_then(Value::as_str),
        Some("FILE_REPLACEMENT")
    );
    assert_eq!(
        require_committed_dispatch_before_filesystem(None),
        Err(TaskAttemptError::DispatchNotCommitted)
    );
    let scope = build_file_write_scope_request(&request, "step-1").expect("scope");
    assert_eq!(scope.attempt_id, "attempt-1");
    assert_eq!(scope.step_id, "step-1");
    assert_eq!(scope.candidate_resource.resource_id, "resource-1");
    assert_eq!(scope.requested_max_bytes, b"safe content".len() as u64);
}

#[test]
fn task_attempt_service_issues_file_write_grant_and_admits_dispatch_before_filesystem() {
    let request = sample_request();
    let grant_store = RecordingGrantStore {
        last: Mutex::new(None),
    };
    let committed_grant = issue_file_write_grant(
        &grant_store,
        &request,
        "step-1",
        &FileWriteGrantIssueIds {
            request_id: "request-grant-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            event_id: "event-grant-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            expires_at: "2099-01-01T00:05:00Z".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        },
    )
    .expect("grant");
    assert_eq!(committed_grant.grant.capability_grant_id, "grant-1");
    let recorded = grant_store.last.lock().expect("lock").clone().expect("command");
    assert_eq!(recorded.request.attempt_id, "attempt-1");
    assert_eq!(recorded.request.step_id, "step-1");
    assert_eq!(
        recorded.request.candidate_resource.revision_id,
        "revision-1"
    );

    let dispatch_store = RecordingDispatchStore {
        last: Mutex::new(None),
    };
    // Minimal commit shell: the recording store accepts any AdmitCapabilityDispatchCommit.
    // Production wiring still builds the full Trust decision + events from owner stores.
    let receipt = admit_file_write_dispatch(
        &dispatch_store,
        AdmitCapabilityDispatchCommit {
            workspace_id: request.workspace_id.clone(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            request_id: "request-dispatch-1".to_owned(),
            invocation_id: "inv-1".to_owned(),
            expected_invocation_version: 1,
            effect_id: "effect-1".to_owned(),
            expected_effect_version: 1,
            approval_id: "approval-1".to_owned(),
            approval_use_id: "approval-use-1".to_owned(),
            trust_decision: storage_core::TrustDispatchDecision {
                decision: "ALLOW".to_owned(),
                reason_code: "CORE_FILE_WRITE".to_owned(),
                policy_id: "deterministic-local".to_owned(),
                policy_revision: 1,
                policy_content_digest: sample_digest("policy"),
                request_digest: sample_digest("request"),
                action_digest: request.plan_action_digest.clone(),
                scope_digest: sample_digest("scope"),
                invocation_id: "inv-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                activation_id: "activation-1".to_owned(),
                effect_id: "effect-1".to_owned(),
            },
            events: storage_core::CapabilityDispatchEvents {
                invocation: storage_core::CapabilityInvocationEventContext {
                    event_id: "event-inv-1".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_runtime_incarnation_id: "inc-1".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
                effect: storage_core::EffectEvidenceEventContext {
                    event_id: "event-effect-1".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_runtime_incarnation_id: "inc-1".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z#1@runtime-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
                approval_use: storage_core::EffectEvidenceEventContext {
                    event_id: "event-approval-use-1".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_runtime_incarnation_id: "inc-1".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z#2@runtime-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            },
        },
    )
    .expect("dispatch");
    assert_eq!(receipt.effect_state, "STARTED");
    require_committed_dispatch_before_filesystem(Some(&receipt)).expect("filesystem gate");
    assert!(dispatch_store.last.lock().expect("lock").is_some());
}

fn sample_admit_command(workspace_id: &str) -> AdmitStepAttempt {
    let digest = format!("sha256:{}", "a".repeat(64));
    AdmitStepAttempt {
        workspace_id: workspace_id.to_owned(),
        owner_principal_id: "owner".to_owned(),
        request_id: "request".to_owned(),
        task_id: "task".to_owned(),
        step_id: "step".to_owned(),
        expected_task_version: 1,
        expected_step_version: 1,
        expected_plan_revision: 1,
        expected_task_spec_revision: 1,
        expected_previous_epoch: 0,
        attempt_id: "attempt".to_owned(),
        lease_id: "lease".to_owned(),
        parent_attempt_id: None,
        delegation_profile_id: None,
        delegation_profile_revision: None,
        capability_grant_ids: vec![],
        failover_class: "SAFE_PORTABLE".to_owned(),
        agent_binding_id: "agent".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        environment_id: "environment".to_owned(),
        agent_session_id: None,
        endpoint_id: None,
        dependency_plan_digest: digest.clone(),
        fencing_token_digest: digest,
        issuer_key_version: 1,
        lease_duration_ms: 1000,
        budget_admission_decision_ref: "budget-decision".to_owned(),
        expected_budget_reservation_ids: vec![],
        events: storage_core::AttemptAdmissionEvents {
            attempt: storage_core::ExecutionEventContext {
                event_id: "attempt-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "correlation".to_owned(),
                causation_id: None,
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            lease: storage_core::ExecutionEventContext {
                event_id: "lease-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "correlation".to_owned(),
                causation_id: None,
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            step: storage_core::ExecutionEventContext {
                event_id: "step-event".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "correlation".to_owned(),
                causation_id: None,
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            task_status: None,
            budget: vec![],
        },
    }
}

#[test]
fn task_attempt_service_admit_step_attempt_fails_closed_on_invalid_command() {
    struct RejectStore;
    impl StepAttemptStore for RejectStore {}
    let result = admit_step_attempt(RejectStore, sample_admit_command(""));
    assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
}

#[test]
fn task_attempt_service_admit_requires_isolation_attestation_before_store() {
    struct PanicStore;
    impl StepAttemptStore for PanicStore {
        fn admit_step_attempt(
            &self,
            _command: AdmitStepAttempt,
        ) -> Result<CommittedStepAttempt, StoreError> {
            panic!("store must not be reached without isolation attestation");
        }
    }
    let request = IsolationAdmissionRequest {
        environment_id: "environment".to_owned(),
        workspace_id: "workspace".to_owned(),
        task_id: "task".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        normalized_policy_digest: format!("sha256:{}", "b".repeat(64)),
        pinned_input_set_digest: format!("sha256:{}", "c".repeat(64)),
        readable_root_set_digest: format!("sha256:{}", "d".repeat(64)),
        writable_root_set_digest: format!("sha256:{}", "e".repeat(64)),
        now_ms: 1_700_000_000_000,
    };
    let result = admit_step_attempt_with_isolation(
        PanicStore,
        None,
        &request,
        sample_admit_command("workspace"),
    );
    assert!(matches!(
        result,
        Err(TaskAttemptError::Isolation(
            IsolationAdmissionError::AttestationMissing
        ))
    ));
}

#[test]
fn task_attempt_service_admit_from_isolation_store_fails_closed_when_missing() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    struct ReachStore(Arc<AtomicBool>);
    impl StepAttemptStore for ReachStore {
        fn admit_step_attempt(
            &self,
            _command: AdmitStepAttempt,
        ) -> Result<CommittedStepAttempt, StoreError> {
            self.0.store(true, Ordering::SeqCst);
            Err(StoreError::Invalid("store must not run".to_owned()))
        }
    }
    let temp = tempfile::tempdir().expect("temp");
    let isolation_store =
        RuntimeLocalIsolationStore::open(temp.path(), "runtime", "incarnation")
            .expect("open isolation store");
    let request = IsolationAdmissionRequest {
        environment_id: "environment".to_owned(),
        workspace_id: "workspace".to_owned(),
        task_id: "task".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        normalized_policy_digest: format!("sha256:{}", "b".repeat(64)),
        pinned_input_set_digest: format!("sha256:{}", "c".repeat(64)),
        readable_root_set_digest: format!("sha256:{}", "d".repeat(64)),
        writable_root_set_digest: format!("sha256:{}", "e".repeat(64)),
        now_ms: 1_700_000_000_000,
    };
    let reached = Arc::new(AtomicBool::new(false));
    let result = admit_step_attempt_from_isolation_store(
        ReachStore(Arc::clone(&reached)),
        &isolation_store,
        &request,
        sample_admit_command("workspace"),
    );
    assert!(matches!(
        result,
        Err(TaskAttemptError::Isolation(
            IsolationAdmissionError::AttestationMissing
        ))
    ));
    assert!(!reached.load(Ordering::SeqCst));
}

#[test]
fn task_attempt_service_admit_from_isolation_store_loads_enforced_attestation() {
    use crate::environment_isolation::{
        IsolationIdentity, PreparedRootDigests, ProviderIsolationFacts, build_attestation,
    };
    use domain_environment::environment::EnforcementStatus;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ReachStore(Arc<AtomicBool>);
    impl StepAttemptStore for ReachStore {
        fn admit_step_attempt(
            &self,
            _command: AdmitStepAttempt,
        ) -> Result<CommittedStepAttempt, StoreError> {
            self.0.store(true, Ordering::SeqCst);
            Err(StoreError::Invalid("isolation gate passed".to_owned()))
        }
    }

    let temp = tempfile::tempdir().expect("temp");
    let isolation_store =
        RuntimeLocalIsolationStore::open(temp.path(), "runtime", "incarnation")
            .expect("open isolation store");
    let policy = format!("sha256:{}", "b".repeat(64));
    let pinned = format!("sha256:{}", "c".repeat(64));
    let readable = format!("sha256:{}", "d".repeat(64));
    let writable = format!("sha256:{}", "e".repeat(64));
    let attestation = build_attestation(
        &IsolationIdentity {
            environment_id: "environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            normalized_policy_digest: policy.clone(),
        },
        &PreparedRootDigests {
            pinned_input_set_digest: pinned.clone(),
            readable_root_set_digest: readable.clone(),
            writable_root_set_digest: writable.clone(),
        },
        ProviderIsolationFacts {
            provider_kind: "local-bubblewrap".to_owned(),
            provider_version: "1".to_owned(),
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0".to_owned(),
            filesystem_enforcement: EnforcementStatus::Enforced,
            process_tree_enforcement: EnforcementStatus::Enforced,
            network_enforcement: EnforcementStatus::Enforced,
            resource_limit_enforcement: EnforcementStatus::Enforced,
        },
        1_700_000_000_000,
        60_000,
    )
    .expect("attestation");
    isolation_store.store(&attestation).expect("persist");
    let request = IsolationAdmissionRequest {
        environment_id: "environment".to_owned(),
        workspace_id: "workspace".to_owned(),
        task_id: "task".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        normalized_policy_digest: policy,
        pinned_input_set_digest: pinned,
        readable_root_set_digest: readable,
        writable_root_set_digest: writable,
        now_ms: 1_700_000_030_000,
    };
    let reached = Arc::new(AtomicBool::new(false));
    let result = admit_step_attempt_from_isolation_store(
        ReachStore(Arc::clone(&reached)),
        &isolation_store,
        &request,
        sample_admit_command("workspace"),
    );
    assert!(
        matches!(result, Err(TaskAttemptError::Storage(detail)) if detail.contains("isolation gate passed"))
    );
    assert!(reached.load(Ordering::SeqCst));
}

