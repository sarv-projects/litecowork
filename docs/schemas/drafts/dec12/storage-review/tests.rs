use crate::ledger::*;
use rusqlite::Connection;
use std::path::Path;
use std::sync::{Arc, Barrier};
use tempfile::tempdir;
fn open(p: &Path) -> Connection {
    let c = Connection::open(p).unwrap();
    c.execute_batch("PRAGMA foreign_keys=ON;PRAGMA busy_timeout=10000;")
        .unwrap();
    c
}
fn setup(path: &Path) -> Connection {
    let c = open(path);
    c.execute_batch("CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY); INSERT INTO workspaces VALUES('a'),('b');").unwrap();
    c.execute_batch(include_str!("../storage.sql")).unwrap();
    c.execute_batch(include_str!("../guards.sql")).unwrap();
    c.execute_batch(include_str!("manifest.sql")).unwrap();
    c
}
#[test]
fn import_reopen_and_publish() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("data");
    let mut c = setup(&path);
    let keys: Vec<_> = (0..10000).map(|i| format!("key-{i}")).collect();
    let digest = "a".repeat(64);
    let job = Import {
        workspace: "a",
        id: "job",
        digest: &digest,
    };
    let s = job.preview(&mut c, &keys).unwrap();
    assert!(job.preview(&mut c, &keys[..25]).is_err());
    let mut v = job
        .transition(&mut c, s.version, Action::Confirm)
        .unwrap()
        .version;
    assert!(job
        .batch(
            &mut c,
            v,
            &[("key-0", Outcome::Excluded), ("wrong", Outcome::Failed)]
        )
        .is_err());
    assert!(job.transition(&mut c, v, Action::Publish).is_err());
    for (i, chunk) in keys.chunks(1000).enumerate() {
        let rows: Vec<_> = chunk
            .iter()
            .map(|k| (k.as_str(), Outcome::Imported(k.as_str())))
            .collect();
        if i == 4 {
            v = job.transition(&mut c, v, Action::Pause).unwrap().version;
            drop(c);
            c = open(&path);
            assert_eq!(job.preview(&mut c, &keys).unwrap().cursor, 4000);
            assert!(job.batch(&mut c, v, &rows).is_err());
            v = job.transition(&mut c, v, Action::Resume).unwrap().version;
        }
        let old = v;
        v = job.batch(&mut c, v, &rows).unwrap().version;
        assert!(job.batch(&mut c, old, &rows).is_err());
    }
    assert_eq!(
        job.transition(&mut c, v, Action::Publish).unwrap().phase,
        "PUBLISHED"
    );
    assert!(job.transition(&mut c, v + 1, Action::Cancel).is_err());
    assert_eq!(
        c.query_row("SELECT count(*) FROM draft_import_item", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        10000
    );
}
fn limit(id: &str, cap: i64) -> Limit<'_> {
    Limit {
        constraint: id,
        window: "month",
        unit: "tokens",
        amount: 6,
        ceiling: Some(cap),
    }
}
#[test]
fn atomic_multi_limit_and_replay() {
    let dir = tempdir().unwrap();
    let mut c = setup(&dir.path().join("db"));
    assert!(matches!(
        reserve(&mut c, "a", "one", &[limit("pool", 8), limit("cap", 4)]),
        Err(Error::Capacity)
    ));
    assert!(matches!(
        reserve(
            &mut c,
            "a",
            "one",
            &[Limit {
                ceiling: None,
                ..limit("pool", 8)
            }]
        ),
        Err(Error::Unknown)
    ));
    assert_eq!(
        reserve(&mut c, "a", "one", &[limit("pool", 8), limit("cap", 9)]).unwrap(),
        Reservation::Created
    );
    assert_eq!(
        reserve(&mut c, "a", "one", &[limit("cap", 9), limit("pool", 8)]).unwrap(),
        Reservation::Replay
    );
    assert!(reserve(&mut c, "a", "one", &[limit("pool", 8)]).is_err());
    assert!(reserve(
        &mut c,
        "b",
        "new",
        &[Limit {
            unit: "usd",
            ..limit("pool", 100)
        }]
    )
    .is_err());
    resolve(&mut c, "a", "one", Resolution::Ambiguous).unwrap();
    assert!(matches!(
        reserve(&mut c, "b", "two", &[limit("pool", 8)]),
        Err(Error::Capacity)
    ));
    resolve(&mut c, "a", "one", Resolution::Released).unwrap();
    assert_eq!(
        reserve(&mut c, "b", "two", &[limit("pool", 8)]).unwrap(),
        Reservation::Created
    );
}
#[test]
fn concurrent_workspaces() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let c = setup(&path);
    let gate = Arc::new(Barrier::new(2));
    let jobs: Vec<_> = ["a", "b"]
        .into_iter()
        .map(|w| {
            let mut db = open(&path);
            let g = gate.clone();
            std::thread::spawn(move || {
                g.wait();
                match reserve(&mut db, w, "job", &[limit("pool", 8)]) {
                    Ok(Reservation::Created) => 1,
                    Err(Error::Capacity) => 0,
                    other => panic!("{other:?}"),
                }
            })
        })
        .collect();
    assert_eq!(jobs.into_iter().map(|j| j.join().unwrap()).sum::<i32>(), 1);
    assert_eq!(
        c.query_row("SELECT sum(amount) FROM draft_allowance_hold", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        6
    );
}

#[test]
fn settled_stays_charged_after_restart() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("data");
    let mut c = setup(&path);
    reserve(&mut c, "a", "first", &[limit("pool", 8), limit("app", 9)]).unwrap();
    assert!(resolve(&mut c, "b", "first", Resolution::Released).is_err());
    resolve(&mut c, "a", "first", Resolution::Ambiguous).unwrap();
    drop(c);
    let mut c = open(&path);
    resolve(&mut c, "a", "first", Resolution::Settled).unwrap();
    assert_eq!(
        resolve(&mut c, "a", "first", Resolution::Settled).unwrap(),
        Reservation::Replay
    );
    assert!(resolve(&mut c, "a", "first", Resolution::Released).is_err());
    assert!(matches!(
        reserve(&mut c, "b", "later", &[limit("pool", 8)]),
        Err(Error::Capacity)
    ));
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM draft_allowance_hold WHERE state='SETTLED'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}
