use crate::{journal::*, ranking::*};
use rusqlite::Connection;
use std::path::Path;
use tempfile::tempdir;
fn scope() -> Scope {
    Scope {
        workspace: "w".into(),
        audience: "user".into(),
    }
}
fn fact() -> Memory {
    Memory {
        scope: scope(),
        id: "f".into(),
        revision: 1,
        valid_from: 10,
        expires: 50,
        status: Status::Active,
    }
}
fn suggestion(id: &str) -> Suggestion {
    Suggestion {
        scope: scope(),
        id: id.into(),
        version: 1,
        dedupe_key: id.into(),
        evidence: vec![("f".into(), 1)],
        expires: 90,
        snoozed_until: None,
        proposed: true,
        due: None,
        relevance: 4,
    }
}
#[test]
fn scope_expiry_and_snooze() {
    let mut foreign = fact();
    foreign.scope.audience = "other".into();
    let mut s = suggestion("s");
    s.snoozed_until = Some(20);
    for time in [9, 19, 50, 51] {
        assert!(rank(&scope(), time, &[fact()], &[s.clone()], 9)
            .unwrap()
            .is_empty())
    }
    assert!(rank(&scope(), 20, &[foreign], &[s.clone()], 9)
        .unwrap()
        .is_empty());
    assert_eq!(
        rank(&scope(), 20, &[fact()], &[s.clone()], 9).unwrap()[0].expires,
        50
    );
    s.evidence.push(("gone".into(), 1));
    assert!(rank(&scope(), 20, &[fact()], &[s], 9).unwrap().is_empty());
}
#[test]
fn revision_and_revocation() {
    let mut m = fact();
    assert!(m.transition(&scope(), 2, Status::Revoked).is_err());
    let mut other = scope();
    other.workspace = "b".into();
    assert!(m.transition(&other, 1, Status::Superseded).is_err());
    m.transition(&scope(), 1, Status::Superseded).unwrap();
    m.transition(&scope(), 2, Status::Revoked).unwrap();
    let mut s = suggestion("s");
    s.evidence[0].1 = 3;
    assert!(rank(&scope(), 20, &[m.clone()], &[s], 1)
        .unwrap()
        .is_empty());
    m.transition(&scope(), 3, Status::PurgePending).unwrap();
    assert!(m.transition(&scope(), 4, Status::Active).is_err());
}
#[test]
fn deterministic_order_and_dedup() {
    let mut a = suggestion("a");
    a.relevance = 100;
    let b = suggestion("b");
    let mut d = suggestion("d");
    d.due = Some(21);
    d.dedupe_key = "a".into();
    let mut input = [a, b, d];
    let first = rank(&scope(), 20, &[fact()], &input, 2).unwrap();
    input.reverse();
    assert_eq!(first, rank(&scope(), 20, &[fact()], &input, 2).unwrap());
    assert_eq!((first[0].id.as_str(), first[1].id.as_str()), ("d", "b"));
}
const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
fn open(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=10000;")
        .unwrap();
    db
}
fn setup(path: &Path) -> Connection {
    let db = open(path);
    db.execute_batch(
        "CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY);
 INSERT INTO workspaces VALUES('w'),('other');
 CREATE TABLE capability_invocations(invocation_id TEXT PRIMARY KEY,workspace_id TEXT,status TEXT);
 INSERT INTO capability_invocations VALUES('i','w','DISPATCHED');",
    )
    .unwrap();
    for sql in [
        include_str!("../storage.sql"),
        include_str!("../guards.sql"),
        include_str!("journal.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    db.execute(
        "INSERT INTO draft_program VALUES('w','i',?,'vm1',0)",
        [HASH],
    )
    .unwrap();
    db
}
fn journal() -> Journal<'static> {
    Journal {
        workspace: "w",
        invocation: "i",
    }
}
#[test]
fn restart_and_reconcile() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("data");
    let mut db = setup(&path);
    let j = journal();
    assert_eq!(
        j.apply(&mut db, "call", HASH, Change::Start).unwrap(),
        Decision::First
    );
    drop(db);
    let mut db = open(&path);
    assert_eq!(
        j.apply(&mut db, "call", HASH, Change::Start).unwrap(),
        Decision::Reconcile
    );
    for _ in 0..2 {
        assert_eq!(
            j.apply(&mut db, "call", HASH, Change::Uncertain).unwrap(),
            Decision::Reconcile
        );
    }
    assert!(j
        .apply(&mut db, "call", &"b".repeat(64), Change::Start)
        .is_err());
    j.apply(&mut db, "call", HASH, Change::Receipt("r"))
        .unwrap();
    drop(db);
    let mut db = open(&path);
    assert_eq!(
        j.apply(&mut db, "call", HASH, Change::Start).unwrap(),
        Decision::Recorded("r".into())
    );
    assert!(j
        .apply(&mut db, "call", HASH, Change::Receipt("different"))
        .is_err());
    assert_eq!(j.replay(&db, 0, 2).unwrap().len(), 2);
    assert_eq!(j.replay(&db, 2, 10).unwrap()[0].state, "COMMITTED");
    assert!(j.replay(&db, 3, 10).unwrap().is_empty());
}
#[test]
fn cancellation_fences_new_calls() {
    let tmp = tempdir().unwrap();
    let mut db = setup(&tmp.path().join("data"));
    let j = journal();
    j.apply(&mut db, "a", HASH, Change::Start).unwrap();
    db.execute_batch("UPDATE capability_invocations SET status='CANCEL_REQUESTED'")
        .unwrap();
    assert!(j.apply(&mut db, "b", HASH, Change::Start).is_err());
    j.apply(&mut db, "a", HASH, Change::Receipt("late"))
        .unwrap();
    assert_eq!(j.replay(&db, 0, 5).unwrap().len(), 2);
    let other = Journal {
        workspace: "other",
        invocation: "i",
    };
    assert!(other.apply(&mut db, "a", HASH, Change::Start).is_err());
    assert!(other.replay(&db, 0, 4).is_err());
}
#[test]
fn event_failure_rolls_back_cursor_and_intent() {
    let tmp = tempdir().unwrap();
    let mut db = setup(&tmp.path().join("data"));
    let j = journal();
    db.execute_batch("CREATE TRIGGER fail_event BEFORE INSERT ON review_call_event BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
    assert!(j.apply(&mut db, "call", HASH, Change::Start).is_err());
    db.execute_batch("DROP TRIGGER fail_event").unwrap();
    assert_eq!(
        j.apply(&mut db, "call", HASH, Change::Start).unwrap(),
        Decision::First
    );
    assert_eq!(j.replay(&db, 0, 1).unwrap()[0].seq, 1);
    assert!(j.replay(&db, 2, 1).is_err());
    db.execute_batch("UPDATE draft_program SET journal_seq=2")
        .unwrap();
    assert!(j.replay(&db, 1, 10).is_err());
}
#[test]
fn one_intent_across_connections() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("data");
    let db = setup(&path);
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let mut c = open(&path);
            let g = gate.clone();
            std::thread::spawn(move || {
                g.wait();
                journal()
                    .apply(&mut c, "same", HASH, Change::Start)
                    .unwrap()
            })
        })
        .collect();
    let decisions: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(decisions.contains(&Decision::First) && decisions.contains(&Decision::Reconcile));
    assert_eq!(journal().replay(&db, 0, 2).unwrap().len(), 1);
}
