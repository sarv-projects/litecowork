use super::*;
use crate::task_file_proposal::{CandidateCapture, FileProposalRequest};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use storage_core::{
    AgentSessionRecord, AggregateStateRef, BlobRef, CapabilityGrantRecord,
    CapabilityGrantRevocationCommit, CapabilityGrantScope, CapabilityGrantStatus,
    CommittedAgentSession, CommittedCapabilityGrantRevocation, CommittedConversationActivation,
    CommittedPlanningActivation, ConversationAgentSessionStart, DomainEvent,
    IssueCapabilityGrantCommit, MarkStartingAgentSessionLost,
    MarkStartingConversationAgentSessionLost, TaskPlanningSessionStart,
};

struct RecordingAttemptActivationStore {
    last: Mutex<Option<ActivateAttemptExecutionSession>>,
}

impl AgentSessionStore for RecordingAttemptActivationStore {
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
        Err(StoreError::Invalid("unused".to_owned()))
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
        activation: ActivateAttemptExecutionSession,
    ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
        *self.last.lock().expect("lock") = Some(activation.clone());
        Ok(CommittedAttemptExecutionActivation {
            session: AgentSessionRecord {
                agent_session_id: activation.agent_session_id.clone(),
                workspace_id: activation.workspace_id.clone(),
                scope_kind: "ATTEMPT_EXECUTION".to_owned(),
                conversation_id: None,
                conversation_turn_id: None,
                task_id: Some("task-1".to_owned()),
                task_spec_revision: Some(1),
                attempt_id: Some("attempt-1".to_owned()),
                agent_binding_id: "binding-1".to_owned(),
                endpoint_id: "endpoint-1".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                configuration_digest: None,
                harness_descriptor_digest: None,
                status: "ACTIVE".to_owned(),
                started_at: activation.occurred_at.clone(),
                last_event_at: Some(activation.occurred_at.clone()),
                closed_at: None,
                version: activation.expected_session_version + 1,
            },
            session_event: DomainEvent {
                event_id: activation.session_event.event_id.clone(),
                workspace_id: activation.workspace_id.clone(),
                entity_type: "AgentSession".to_owned(),
                entity_id: activation.agent_session_id.clone(),
                origin_runtime_id: "runtime".to_owned(),
                origin_sequence: 1,
                entity_revision: activation.expected_session_version + 1,
                hlc_timestamp: activation.occurred_at.clone(),
                correlation_id: activation.session_event.correlation_id.clone(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: activation.session_event.payload.clone(),
                aggregate_state_ref: AggregateStateRef {
                    blob: BlobRef {
                        digest: sample_digest("session-state"),
                        size_bytes: 1,
                        media_type: "application/json".to_owned(),
                    },
                    entity_revision: activation.expected_session_version + 1,
                    record_schema_version: 1,
                },
                recorded_at: activation.occurred_at.clone(),
                payload_digest: sample_digest("session-payload"),
            },
            attempt_id: "attempt-1".to_owned(),
            attempt_status: "RUNNING".to_owned(),
            attempt_version: activation.expected_attempt_version + 1,
            attempt_status_event: DomainEvent {
                event_id: activation.attempt_status_event.event_id.clone(),
                workspace_id: activation.workspace_id.clone(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                origin_sequence: 2,
                entity_revision: activation.expected_attempt_version + 1,
                hlc_timestamp: activation.occurred_at.clone(),
                correlation_id: activation.attempt_status_event.correlation_id.clone(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: activation.attempt_status_event.payload.clone(),
                aggregate_state_ref: AggregateStateRef {
                    blob: BlobRef {
                        digest: sample_digest("attempt-state"),
                        size_bytes: 1,
                        media_type: "application/json".to_owned(),
                    },
                    entity_revision: activation.expected_attempt_version + 1,
                    record_schema_version: 1,
                },
                recorded_at: activation.occurred_at.clone(),
                payload_digest: sample_digest("attempt-payload"),
            },
        })
    }

    fn list_starting_task_planning_sessions(
        &self,
        _workspace_id: &str,
        _limit: usize,
    ) -> Result<Vec<AgentSessionRecord>, StoreError> {
        Err(StoreError::Invalid("unused".to_owned()))
    }
}

include!("part1.rs");
include!("part2.rs");
include!("part3.rs");
include!("part4.rs");
include!("part5.rs");
