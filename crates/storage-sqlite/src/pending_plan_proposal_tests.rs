//! P0-06 (005-T10): SQLite v41 `pending_plan_proposals` is the authoritative
//! staged-plan record. Staging replaces only a STAGED row; consumption is
//! compare-and-consume inside the caller's transaction (acceptance), so a
//! replaced/expired/foreign proposal can never commit Steps.

use rusqlite::Connection;

use storage_core::{ConsumePendingPlanProposal, PendingPlanProposalRecord};

const WS: &str = "workspace-plan";
const TASK: &str = "task-plan";
const AT: &str = "2026-12-13T00:00:00Z";

fn migrated_connection() -> Connection {
    let mut connection = Connection::open_in_memory().expect("open in-memory SQLite");
    super::migrate(&mut connection).expect("apply the current SQLite migration chain");
    // Tx-helper tests seed parent rows directly; FK enforcement is already
    // exercised by production store paths. Workspace-match triggers still fire.
    connection
        .execute_batch("PRAGMA foreign_keys=OFF")
        .expect("disable FK for direct seed rows");
    connection
        .execute(
            "INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at,version) VALUES(?1,'Plan WS','owner-plan','LOCAL_ONLY','ACTIVE',?2,?2,1)",
            rusqlite::params![WS, AT],
        )
        .expect("seed workspace");
    connection
        .execute(
            "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES(?1,?2,1,'READY','binding-plan','NORMAL','{}',?3,?3,1)",
            rusqlite::params![TASK, WS, AT],
        )
        .expect("seed task");
    connection
}

fn sample() -> PendingPlanProposalRecord {
    PendingPlanProposalRecord {
        workspace_id: WS.to_owned(),
        task_id: TASK.to_owned(),
        runtime_id: "runtime-plan".to_owned(),
        runtime_incarnation_id: "incarnation-plan".to_owned(),
        agent_session_id: "planner-session".to_owned(),
        task_spec_revision: 1,
        proposal_digest: format!("sha256:{}", "a".repeat(64)),
        steps: vec![storage_core::PlannedStepRecord {
            logical_key: "first".to_owned(),
            title: "First".to_owned(),
            objective: "Write it".to_owned(),
            depends_on_logical_keys: Vec::new(),
            required_capabilities: Vec::new(),
            acceptance_criteria: Vec::new(),
        }],
        observed_at_ms: 1_000,
        expires_at_ms: 1_000_000,
        recorded_at: AT.to_owned(),
    }
}

fn consume(digest: &str) -> ConsumePendingPlanProposal {
    ConsumePendingPlanProposal {
        proposal_digest: digest.to_owned(),
        task_spec_revision: 1,
        agent_session_id: "planner-session".to_owned(),
        runtime_id: "runtime-plan".to_owned(),
        runtime_incarnation_id: "incarnation-plan".to_owned(),
        now_ms: 5_000,
        request_id: "request-accept-1".to_owned(),
    }
}

#[test]
fn v41_creates_pending_plan_proposals_and_backup_excludes_it() {
    let connection = migrated_connection();
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='pending_plan_proposals'",
            [],
            |row| row.get(0),
        )
        .expect("inspect v41 table");
    assert_eq!(count, 1, "v41 must create pending_plan_proposals");
    assert!(
        storage_core::BACKUP_EXCLUDED_TABLES.contains(&"pending_plan_proposals"),
        "incarnation-bound staged proposals are excluded from Workspace backup"
    );
    crate::backup::validate_backup_table_map(&connection)
        .expect("new table has exactly one backup classification");
}

#[test]
fn stage_then_load_current_round_trips_and_hides_expired() {
    let mut connection = migrated_connection();
    let tx = connection.transaction().expect("tx");
    super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &sample()).expect("stage");
    let loaded = super::pending_plan_proposals::load_pending_plan_proposal_tx(&tx, WS, TASK, 5_000)
        .expect("load")
        .expect("present before expiry");
    assert_eq!(loaded, sample());
    let expired =
        super::pending_plan_proposals::load_pending_plan_proposal_tx(&tx, WS, TASK, 2_000_000)
            .expect("load expired");
    assert!(expired.is_none(), "expired proposal projects as absent");
    tx.commit().expect("commit");
}

#[test]
fn consume_commits_exactly_once_and_blocks_reconsume_and_restage() {
    let mut connection = migrated_connection();
    let tx = connection.transaction().expect("tx");
    super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &sample()).expect("stage");
    let consumed = super::pending_plan_proposals::consume_pending_plan_proposal_tx(
        &tx,
        WS,
        TASK,
        &consume(&sample().proposal_digest),
    )
    .expect("consume exact proposal");
    assert_eq!(consumed.proposal_digest, sample().proposal_digest);
    let second = super::pending_plan_proposals::consume_pending_plan_proposal_tx(
        &tx,
        WS,
        TASK,
        &consume(&sample().proposal_digest),
    );
    assert!(
        second.is_err(),
        "consumed proposal cannot be consumed again"
    );
    let restage = super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &sample());
    assert!(restage.is_err(), "consumed proposal row cannot be restaged");
    tx.commit().expect("commit");
}

#[test]
fn consume_rejects_digest_spec_session_and_incarnation_mismatch() {
    let mut connection = migrated_connection();
    for case in 0..4 {
        let tx = connection.transaction().expect("tx");
        let _ = tx.execute("DELETE FROM pending_plan_proposals", []);
        super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &sample())
            .expect("stage");
        let mut attempt = consume(&sample().proposal_digest);
        match case {
            0 => attempt.proposal_digest = format!("sha256:{}", "b".repeat(64)),
            1 => attempt.task_spec_revision = 2,
            2 => attempt.agent_session_id = "other-session".to_owned(),
            _ => attempt.runtime_incarnation_id = "other-incarnation".to_owned(),
        }
        assert!(
            super::pending_plan_proposals::consume_pending_plan_proposal_tx(
                &tx, WS, TASK, &attempt
            )
            .is_err(),
            "case {case} must conflict"
        );
        // Failed consume leaves the row STAGED for the legitimate owner.
        let still =
            super::pending_plan_proposals::load_pending_plan_proposal_tx(&tx, WS, TASK, 5_000)
                .expect("load after failed consume")
                .expect("still staged");
        assert_eq!(still.agent_session_id, "planner-session");
        tx.rollback().expect("rollback");
    }
}

#[test]
fn stage_rejects_invalid_digest_empty_steps_and_wrong_workspace_task() {
    let mut connection = migrated_connection();
    let tx = connection.transaction().expect("tx");
    let mut bad_digest = sample();
    bad_digest.proposal_digest = "sha256:short".to_owned();
    assert!(
        super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &bad_digest).is_err()
    );
    let mut empty_steps = sample();
    empty_steps.steps.clear();
    assert!(
        super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &empty_steps).is_err()
    );
    let mut wrong_owner = sample();
    wrong_owner.workspace_id = "workspace-other".to_owned();
    assert!(
        super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &wrong_owner).is_err(),
        "proposal workspace must own the Task"
    );
    tx.rollback().expect("rollback");
}

#[test]
fn p1_02_inspect_distinguishes_present_absent_expired_and_corrupt() {
    use super::pending_plan_proposals::{PendingPlanProposalLookup, inspect_pending_plan_proposal_tx};
    let mut conn = migrated_connection();

    // Absent when no proposal staged
    let tx = conn.transaction().expect("tx");
    assert_eq!(
        inspect_pending_plan_proposal_tx(&tx, WS, TASK, 1_500).expect("absent"),
        PendingPlanProposalLookup::Absent
    );
    tx.commit().expect("commit");

    // Present when staged and unexpired; Expired once past expires_at_ms
    let tx = conn.transaction().expect("tx");
    let staged = sample();
    super::pending_plan_proposals::stage_pending_plan_proposal_tx(&tx, &staged).expect("stage");
    match inspect_pending_plan_proposal_tx(&tx, WS, TASK, 1_500).expect("present") {
        PendingPlanProposalLookup::Present(record) => {
            assert_eq!(record.proposal_digest, staged.proposal_digest);
        }
        other => panic!("expected Present, got {other:?}"),
    }
    assert_eq!(
        inspect_pending_plan_proposal_tx(&tx, WS, TASK, staged.expires_at_ms + 1)
            .expect("expired"),
        PendingPlanProposalLookup::Expired
    );
    tx.commit().expect("commit");

    // Corrupt JSON payload surfaces StoreError::Integrity rather than Absent
    // (drop immutability trigger on the test DB to simulate on-disk corruption)
    let triggers: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'pending_plan_proposals'")
            .expect("list triggers");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("query triggers")
            .map(|r| r.expect("trigger name"))
            .collect()
    };
    for trigger in triggers {
        conn.execute(&format!("DROP TRIGGER \"{trigger}\""), [])
            .expect("drop trigger");
    }
    conn.execute(
        "UPDATE pending_plan_proposals SET steps_json = '{not-json' WHERE workspace_id = ?1 AND task_id = ?2",
        rusqlite::params![WS, TASK],
    )
    .expect("corrupt row");
    let tx = conn.transaction().expect("tx");
    let err = inspect_pending_plan_proposal_tx(&tx, WS, TASK, 1_500)
        .expect_err("corrupt payload must fail");
    assert!(
        matches!(err, storage_core::StoreError::Integrity(_) | storage_core::StoreError::Invalid(_)),
        "expected Integrity/Invalid error, got {err:?}"
    );
    tx.rollback().expect("rollback");
}
