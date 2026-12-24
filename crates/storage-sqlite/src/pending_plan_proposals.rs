//! SQLite v41 pending plan proposals (Feature 005 T10; P0-06).
//!
//! The tx helpers are the production logic: `stage_*` upserts only a STAGED
//! row, `load_*` projects the current unexpired STAGED row, and `consume_*`
//! is the compare-and-consume evaluated inside the plan-acceptance
//! transaction so reviewed Steps can never be replaced between review and
//! Accept. The wrapper store runs stage/load on the single writer connection.

use super::*;
use storage_core::{
    ConsumePendingPlanProposal, PendingPlanProposalRecord, PendingPlanProposalStore,
};

type PendingPlanRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
    i64,
    i64,
    String,
);

fn row_to_record(row: PendingPlanRow) -> Result<PendingPlanProposalRecord, StoreError> {
    let steps: Vec<storage_core::PlannedStepRecord> = serde_json::from_str(&row.7)
        .map_err(|_| StoreError::Integrity("pending plan proposal steps are unreadable".into()))?;
    Ok(PendingPlanProposalRecord {
        workspace_id: row.0,
        task_id: row.1,
        runtime_id: row.2,
        runtime_incarnation_id: row.3,
        agent_session_id: row.4,
        task_spec_revision: u64::try_from(row.5)
            .map_err(|_| StoreError::Integrity("pending plan proposal revision invalid".into()))?,
        proposal_digest: row.6,
        steps,
        observed_at_ms: row.8,
        expires_at_ms: row.9,
        recorded_at: row.10,
    })
}

fn load_row(
    tx: &Transaction<'_>,
    workspace_id: &str,
    task_id: &str,
) -> Result<Option<(PendingPlanRow, String)>, StoreError> {
    tx.query_row(
        "SELECT workspace_id,task_id,runtime_id,runtime_incarnation_id,agent_session_id,task_spec_revision,proposal_digest,steps_json,observed_at_ms,expires_at_ms,recorded_at,status FROM pending_plan_proposals WHERE workspace_id=?1 AND task_id=?2",
        params![workspace_id, task_id],
        |row| {
            Ok((
                (
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                ),
                row.get::<_, String>(11)?,
            ))
        },
    )
    .optional()
    .map_err(map_database_error)
}

/// Stage or replace the STAGED proposal for one Task. The Task must exist in
/// the proposal Workspace; a CONSUMED row is immutable evidence and conflicts.
pub(crate) fn stage_pending_plan_proposal_tx(
    tx: &Transaction<'_>,
    proposal: &PendingPlanProposalRecord,
) -> Result<(), StoreError> {
    proposal.validate()?;
    let task_workspace: Option<String> = tx
        .query_row(
            "SELECT workspace_id FROM tasks WHERE task_id=?1",
            params![proposal.task_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match task_workspace {
        Some(owner) if owner == proposal.workspace_id => {}
        _ => {
            return Err(StoreError::Invalid(
                "pending plan proposal Task is not owned by the proposal Workspace".to_owned(),
            ));
        }
    }
    if let Some((_, status)) = load_row(tx, &proposal.workspace_id, &proposal.task_id)? {
        if status == "CONSUMED" {
            return Err(StoreError::Invalid(
                "PENDING_PLAN_PROPOSAL_CONSUMED: consumed proposals are immutable".to_owned(),
            ));
        }
    }
    let steps_json = serde_json::to_string(&proposal.steps)
        .map_err(|_| StoreError::Integrity("pending plan proposal steps serialization".into()))?;
    tx.execute(
        "INSERT INTO pending_plan_proposals(workspace_id,task_id,runtime_id,runtime_incarnation_id,agent_session_id,task_spec_revision,proposal_digest,steps_json,observed_at_ms,expires_at_ms,status,consumed_request_id,consumed_plan_revision,recorded_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'STAGED',NULL,NULL,?11) ON CONFLICT(workspace_id,task_id) DO UPDATE SET runtime_id=excluded.runtime_id,runtime_incarnation_id=excluded.runtime_incarnation_id,agent_session_id=excluded.agent_session_id,task_spec_revision=excluded.task_spec_revision,proposal_digest=excluded.proposal_digest,steps_json=excluded.steps_json,observed_at_ms=excluded.observed_at_ms,expires_at_ms=excluded.expires_at_ms,recorded_at=excluded.recorded_at WHERE pending_plan_proposals.status='STAGED'",
        params![
            proposal.workspace_id,
            proposal.task_id,
            proposal.runtime_id,
            proposal.runtime_incarnation_id,
            proposal.agent_session_id,
            i64::try_from(proposal.task_spec_revision)
                .map_err(|_| StoreError::Invalid("task_spec_revision out of range".into()))?,
            proposal.proposal_digest,
            steps_json,
            proposal.observed_at_ms,
            proposal.expires_at_ms,
            proposal.recorded_at,
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

/// Staged record regardless of status/expiry (replay fallback; see trait).
pub(crate) fn load_pending_plan_proposal_any_tx(
    tx: &Transaction<'_>,
    workspace_id: &str,
    task_id: &str,
) -> Result<Option<PendingPlanProposalRecord>, StoreError> {
    let Some((row, _status)) = load_row(tx, workspace_id, task_id)? else {
        return Ok(None);
    };
    let record = row_to_record(row)?;
    record.validate()?;
    Ok(Some(record))
}

/// Distinguishes an active staged proposal from absence and expiry (P1-02).
#[derive(Debug, Clone, PartialEq)]
pub enum PendingPlanProposalLookup {
    Present(PendingPlanProposalRecord),
    Absent,
    Expired,
}

/// Inspect the STAGED proposal for a Task, distinguishing absence, expiry,
/// and unreadable/corrupt rows (returned as `StoreError::Integrity`/`Invalid`).
pub(crate) fn inspect_pending_plan_proposal_tx(
    tx: &Transaction<'_>,
    workspace_id: &str,
    task_id: &str,
    now_ms: i64,
) -> Result<PendingPlanProposalLookup, StoreError> {
    let Some((row, status)) = load_row(tx, workspace_id, task_id)? else {
        return Ok(PendingPlanProposalLookup::Absent);
    };
    if status != "STAGED" {
        return Ok(PendingPlanProposalLookup::Absent);
    }
    let record = row_to_record(row)?;
    record.validate()?;
    if !record.is_current_at(now_ms) {
        return Ok(PendingPlanProposalLookup::Expired);
    }
    Ok(PendingPlanProposalLookup::Present(record))
}

/// Current STAGED, unexpired proposal. Missing/expired/consumed project as
/// `None` (same honesty rule as the former JSON store); unreadable rows fail.
pub(crate) fn load_pending_plan_proposal_tx(
    tx: &Transaction<'_>,
    workspace_id: &str,
    task_id: &str,
    now_ms: i64,
) -> Result<Option<PendingPlanProposalRecord>, StoreError> {
    match inspect_pending_plan_proposal_tx(tx, workspace_id, task_id, now_ms)? {
        PendingPlanProposalLookup::Present(record) => Ok(Some(record)),
        PendingPlanProposalLookup::Absent | PendingPlanProposalLookup::Expired => Ok(None),
    }
}

/// Compare-and-consume inside the caller's (acceptance) transaction. Any
/// digest/session/spec/incarnation/expiry mismatch — or an already-consumed
/// row — conflicts and leaves the row untouched for the legitimate owner.
pub(crate) fn consume_pending_plan_proposal_tx(
    tx: &Transaction<'_>,
    workspace_id: &str,
    task_id: &str,
    consume: &ConsumePendingPlanProposal,
) -> Result<PendingPlanProposalRecord, StoreError> {
    let conflict = |actual: &str| {
        StoreError::Invalid(format!(
            "PENDING_PLAN_PROPOSAL_CONFLICT: expected STAGED current proposal, found {actual}"
        ))
    };
    let Some((row, status)) = load_row(tx, workspace_id, task_id)? else {
        return Err(StoreError::NotFound);
    };
    if status != "STAGED" {
        return Err(conflict(&status));
    }
    let record = row_to_record(row)?;
    if !record.is_current_at(consume.now_ms) {
        return Err(conflict("EXPIRED"));
    }
    if record.proposal_digest != consume.proposal_digest
        || record.task_spec_revision != consume.task_spec_revision
        || record.agent_session_id != consume.agent_session_id
        || record.runtime_id != consume.runtime_id
        || record.runtime_incarnation_id != consume.runtime_incarnation_id
    {
        return Err(conflict("MISMATCH"));
    }
    let updated = tx.execute(
        "UPDATE pending_plan_proposals SET status='CONSUMED',consumed_request_id=?3 WHERE workspace_id=?1 AND task_id=?2 AND status='STAGED'",
        params![workspace_id, task_id, consume.request_id],
    )
    .map_err(map_database_error)?;
    if updated != 1 {
        return Err(conflict("CONSUMED"));
    }
    Ok(record)
}

#[derive(Clone)]
pub struct SqlitePendingPlanProposalStore {
    store: SqliteWorkspaceStore,
}

impl SqlitePendingPlanProposalStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self { store }
    }

    pub fn inspect_pending_plan_proposal(
        &self,
        workspace_id: &str,
        task_id: &str,
        now_ms: i64,
    ) -> Result<PendingPlanProposalLookup, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let loaded = inspect_pending_plan_proposal_tx(&tx, &workspace_id, &task_id, now_ms)?;
            tx.commit().map_err(map_database_error)?;
            Ok(loaded)
        })
    }

    pub(crate) fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let (send, recv) = mpsc::channel();
        self.store.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = send.send(f(connection));
                }),
            },
            recv,
        )
    }
}

impl PendingPlanProposalStore for SqlitePendingPlanProposalStore {
    fn stage_pending_plan_proposal(
        &self,
        proposal: &PendingPlanProposalRecord,
    ) -> Result<(), StoreError> {
        let proposal = proposal.clone();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            stage_pending_plan_proposal_tx(&tx, &proposal)?;
            tx.commit().map_err(map_database_error)
        })
    }

    fn get_staged_plan_proposal_record(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Option<PendingPlanProposalRecord>, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let loaded = load_pending_plan_proposal_any_tx(&tx, &workspace_id, &task_id)?;
            tx.commit().map_err(map_database_error)?;
            Ok(loaded)
        })
    }

    fn get_pending_plan_proposal(
        &self,
        workspace_id: &str,
        task_id: &str,
        now_ms: i64,
    ) -> Result<Option<PendingPlanProposalRecord>, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let loaded = load_pending_plan_proposal_tx(&tx, &workspace_id, &task_id, now_ms)?;
            tx.commit().map_err(map_database_error)?;
            Ok(loaded)
        })
    }
}
