//! Authoritative pending Task plan proposals (Feature 005 T10; P0-06).
//!
//! A qualified planning turn stages exactly one proposal per Task here
//! instead of a Runtime-local JSON file. Owner Accept revalidates the
//! canonical payload+digest, Task/spec revision, producer session, Runtime
//! incarnation and expiry, then consumes the row **inside** the plan
//! acceptance transaction — replacement or expiry between review and Accept
//! can therefore never commit stale Steps. The proposal digest is computed
//! by the producer over its canonical record (daemon `PendingPlanProposal`);
//! storage treats it as an opaque `sha256:<64hex>` identity and binds the
//! exact staged Steps to it.

use serde::{Deserialize, Serialize};

use crate::{PlannedStepRecord, StoreError, is_sha256_digest};

pub const MAX_PENDING_PLAN_STEPS: usize = 100;

/// One staged plan proposal awaiting owner Accept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingPlanProposalRecord {
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub agent_session_id: String,
    pub task_spec_revision: u64,
    pub proposal_digest: String,
    pub steps: Vec<PlannedStepRecord>,
    pub observed_at_ms: i64,
    pub expires_at_ms: i64,
    pub recorded_at: String,
}

impl PendingPlanProposalRecord {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.workspace_id.trim().is_empty()
            || self.task_id.trim().is_empty()
            || self.runtime_id.trim().is_empty()
            || self.runtime_incarnation_id.trim().is_empty()
            || self.agent_session_id.trim().is_empty()
            || self.task_spec_revision == 0
            || !is_sha256_digest(&self.proposal_digest)
            || self.steps.is_empty()
            || self.steps.len() > MAX_PENDING_PLAN_STEPS
            || self.expires_at_ms <= self.observed_at_ms
            || self.recorded_at.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "pending plan proposal record is invalid".to_owned(),
            ));
        }
        for step in &self.steps {
            if step.logical_key.trim().is_empty()
                || step.logical_key.chars().count() > 128
                || step.title.trim().is_empty()
                || step.title.chars().count() > 512
                || step.objective.trim().is_empty()
                || step.objective.chars().count() > 16_384
                || step
                    .depends_on_logical_keys
                    .iter()
                    .any(|key| key.trim().is_empty() || key.chars().count() > 128)
            {
                return Err(StoreError::Invalid(
                    "pending plan proposal step is invalid".to_owned(),
                ));
            }
        }
        Ok(())
    }

    pub fn is_current_at(&self, now_ms: i64) -> bool {
        now_ms >= self.observed_at_ms && now_ms < self.expires_at_ms
    }
}

/// Compare-and-consume request evaluated inside the acceptance transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumePendingPlanProposal {
    pub proposal_digest: String,
    pub task_spec_revision: u64,
    pub agent_session_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub now_ms: i64,
    pub request_id: String,
}

pub trait PendingPlanProposalStore: Send + Sync {
    /// Stage (or replace a still-STAGED) proposal. A CONSUMED row conflicts:
    /// consumed proposals are immutable acceptance evidence.
    fn stage_pending_plan_proposal(
        &self,
        proposal: &PendingPlanProposalRecord,
    ) -> Result<(), StoreError>;

    /// Current STAGED, unexpired proposal; `None` when missing, expired or
    /// already consumed. Never invents a proposal.
    fn get_pending_plan_proposal(
        &self,
        workspace_id: &str,
        task_id: &str,
        now_ms: i64,
    ) -> Result<Option<PendingPlanProposalRecord>, StoreError>;

    /// The staged record regardless of status/expiry (`None` only when no
    /// row exists). Operator replay fallback only: an exact idempotent
    /// retry after consumption must reach the acceptance transaction's
    /// receipt check, which resolves before any consume/admission check.
    /// A non-replay request still conflicts inside that transaction.
    fn get_staged_plan_proposal_record(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Option<PendingPlanProposalRecord>, StoreError>;
}
