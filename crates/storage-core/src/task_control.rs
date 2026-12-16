//! Feature 015 task-control records and transactions inputs (T04 storage
//! slice): pause request/confirm and resume for one Task, backed by the
//! `task_control_requests` and `task_resume_packets` tables (sqlite v43).
//!
//! The service layer (quiescence observation, Attempt stops through the
//! O-06 execution-control seam) sits above these transactions; storage
//! only commits the durable transitions and refuses to report PAUSED
//! while any execution lease for the Task is still ACTIVE.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::task_status::{SteeringClass, TaskStatus};
use crate::{EventDraft, StoreError};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskControlKind {
    PauseRequest,
    Resume,
    Steering,
    Cancel,
}

impl TaskControlKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PauseRequest => "PAUSE_REQUEST",
            Self::Resume => "RESUME",
            Self::Steering => "STEERING",
            Self::Cancel => "CANCEL",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskControlRequestStatus {
    Pending,
    Settled,
    Superseded,
}

impl TaskControlRequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Settled => "SETTLED",
            Self::Superseded => "SUPERSEDED",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskControlRequestRecord {
    pub request_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub kind: TaskControlKind,
    pub status: TaskControlRequestStatus,
    pub expected_task_version: u64,
    pub requested_by: Value,
    pub payload_digest: String,
    pub result_ref: Option<Value>,
    pub created_at: String,
    pub settled_at: Option<String>,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResumePacketRecord {
    pub resume_packet_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub prior_status: TaskStatus,
    pub packet_digest: String,
    pub payload: Value,
    pub created_at: String,
    pub version: u64,
}

#[derive(Clone, Debug)]
pub struct RequestPauseCommit {
    pub principal_id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub expected_task_version: u64,
    pub requested_by: Value,
    pub payload_digest: String,
    pub request_payload: Value,
    pub recorded_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug)]
pub struct ConfirmPausedCommit {
    pub principal_id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub expected_task_version: u64,
    pub pause_request_id: String,
    pub packet: ResumePacketRecord,
    pub request_payload: Value,
    pub recorded_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug)]
pub struct ResumeTaskCommit {
    pub principal_id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub expected_task_version: u64,
    pub resume_packet_id: String,
    pub requested_by: Value,
    pub payload_digest: String,
    pub request_payload: Value,
    pub recorded_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug)]
pub struct SteerTaskCommit {
    pub principal_id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub expected_task_version: u64,
    pub classification: SteeringClass,
    /// Bounded steering text (service enforces 1..=16000 chars). Persisted
    /// in the control row result_ref and, for TASK_SPEC_CHANGE, appended to
    /// the new sibling revision objective. Never logged.
    pub message: String,
    /// Required for TASK_SPEC_CHANGE: the base revision the new sibling
    /// revision extends (parent_revisions = [base]). Ignored otherwise.
    pub base_spec_revision: Option<u64>,
    pub requested_by: Value,
    pub payload_digest: String,
    pub request_payload: Value,
    pub recorded_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug)]
pub struct ConfirmCancelledCommit {
    pub principal_id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub expected_task_version: u64,
    /// Original cancel fence request id (steering request or cancel route
    /// idempotency key) recorded in the settled control row result_ref.
    pub cancel_request_id: String,
    pub requested_by: Value,
    pub payload_digest: String,
    pub request_payload: Value,
    pub recorded_at: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CommittedTaskControlRequest {
    pub request: TaskControlRequestRecord,
    pub task_status: TaskStatus,
    pub task_version: u64,
    pub replayed: bool,
}

pub trait TaskControlStore: Send + Sync {
    fn request_task_pause(
        &self,
        commit: RequestPauseCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError>;
    fn confirm_task_paused(
        &self,
        commit: ConfirmPausedCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError>;
    fn resume_task(
        &self,
        commit: ResumeTaskCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError>;
    fn get_task_control_request(
        &self,
        workspace_id: &str,
        request_id: &str,
    ) -> Result<Option<TaskControlRequestRecord>, StoreError>;
    fn get_resume_packet(
        &self,
        workspace_id: &str,
        resume_packet_id: &str,
    ) -> Result<Option<ResumePacketRecord>, StoreError>;
    fn steer_task(
        &self,
        commit: SteerTaskCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError>;
    fn confirm_task_cancelled(
        &self,
        commit: ConfirmCancelledCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError>;
    fn latest_resume_packet(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Option<ResumePacketRecord>, StoreError>;
}