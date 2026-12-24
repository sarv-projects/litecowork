use crate::evidence::*;
use rusqlite::Connection;
use std::collections::BTreeSet;
use tempfile::tempdir;
const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
fn open(path: &std::path::Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=10000;")
        .unwrap();
    db
}
fn setup(path: &std::path::Path) -> Connection {
    let c = open(path);
    c.execute_batch(
        "CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY);
 INSERT INTO workspaces VALUES('a'),('b');
 CREATE TABLE tasks(task_id TEXT PRIMARY KEY,workspace_id TEXT);
 INSERT INTO tasks VALUES('t','a');
 CREATE TABLE conversations(conversation_id TEXT PRIMARY KEY,workspace_id TEXT);
 INSERT INTO conversations VALUES('c','a');
 CREATE TABLE capability_invocations(invocation_id TEXT PRIMARY KEY,workspace_id TEXT);
 INSERT INTO capability_invocations VALUES('i','a');
 CREATE TABLE artifacts(artifact_id TEXT PRIMARY KEY,workspace_id TEXT,current_version INTEGER);
 INSERT INTO artifacts VALUES('doc','a',1);
 CREATE TABLE artifact_versions(artifact_id TEXT,version INTEGER,content_digest TEXT);",
    )
    .unwrap();
    c.execute(
        "INSERT INTO artifact_versions VALUES('doc',1,?)",
        [format!("sha256:{DIGEST}")],
    )
    .unwrap();
    for ddl in [
        include_str!("../storage.sql"),
        include_str!("../guards.sql"),
        include_str!("evidence.sql"),
    ] {
        c.execute_batch(ddl).unwrap();
    }
    c
}
fn inspect<'a>(cluster: &'a str, unit: &'a str) -> Inspection<'a> {
    Inspection {
        cluster,
        unit,
        span: "span",
        analysis: "proof",
    }
}
#[test]
fn manifest_coverage_reopen() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    let job = Corpus {
        workspace: "a",
        id: "research",
        revision: 1,
    };
    let keys: Vec<_> = (0..500).map(|i| format!("source-{i}")).collect();
    let units: Vec<_> = keys.iter().map(|k| (k.as_str(), "r1")).collect();
    assert!(job
        .create(&mut c, "t", "manifest", &[("dup", "r1"), ("dup", "r2")])
        .is_err());
    job.create(&mut c, "t", "manifest", &units).unwrap();
    let rows: Vec<_> = keys.iter().map(|s| inspect(s, "r1")).collect();
    job.record(&mut c, &rows[..499]).unwrap();
    job.record(&mut c, &rows[..1]).unwrap();
    assert!(job
        .record(
            &mut c,
            &[inspect(&keys[499], "r1"), inspect("substitute", "r1")]
        )
        .is_err());
    assert!(job
        .record(&mut c, &[inspect(&keys[499], "changed")])
        .is_err());
    drop(c);
    let mut c = open(&path);
    assert_eq!(job.coverage(&c).unwrap(), (499, 500));
    job.record(&mut c, &rows[499..]).unwrap();
    assert_eq!(job.coverage(&c).unwrap(), (500, 500));
    assert!(Corpus {
        workspace: "b",
        ..job
    }
    .coverage(&c)
    .is_err());
}
fn snapshot() -> Snapshot<'static> {
    Snapshot {
        workspace: "a",
        id: "snap",
        layer: "TASK",
        owner: "t",
        generation: 1,
        digest: DIGEST,
        posture: DIGEST,
    }
}
fn grant() -> Activation {
    Activation {
        capability: "office".into(),
        version: "1".into(),
        config_digest: DIGEST.into(),
        grant_ref: "g1".into(),
    }
}
#[test]
fn activation_revalidation_and_replay() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    let s = snapshot();
    s.save(&mut c, &[grant()]).unwrap();
    drop(c);
    let mut c = open(&path);
    for bad in [
        BTreeSet::new(),
        BTreeSet::from([Activation {
            version: "2".into(),
            ..grant()
        }]),
        BTreeSet::from([Activation {
            grant_ref: "other".into(),
            ..grant()
        }]),
    ] {
        assert!(s.claim(&mut c, "first", DIGEST, &bad).is_err());
    }
    let ok = BTreeSet::from([grant()]);
    assert!(Snapshot {
        posture: "changed",
        ..snapshot()
    }
    .claim(&mut c, "first", DIGEST, &ok)
    .is_err());
    assert_eq!(s.claim(&mut c, "first", DIGEST, &ok).unwrap(), Claim::New);
    assert_eq!(
        s.claim(&mut c, "first", DIGEST, &ok).unwrap(),
        Claim::Replay
    );
    assert!(s.claim(&mut c, "second", DIGEST, &ok).is_err());
    assert!(s.claim(&mut c, "first", DIGEST, &BTreeSet::new()).is_err());
}
#[test]
fn stale_generation_and_quarantine() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    let empty = BTreeSet::new();
    let s = snapshot();
    s.save(&mut c, &[]).unwrap();
    let newer = Snapshot {
        id: "next",
        generation: 2,
        ..snapshot()
    };
    newer.save(&mut c, &[]).unwrap();
    assert!(s.claim(&mut c, "stale", DIGEST, &empty).is_err());
    assert_eq!(
        newer
            .claim(&mut c, "request", &"b".repeat(64), &empty)
            .unwrap(),
        Claim::Quarantined
    );
    drop(c);
    let mut c = open(&path);
    assert!(newer.claim(&mut c, "request", DIGEST, &empty).is_err());
    assert!(Snapshot {
        workspace: "b",
        ..snapshot()
    }
    .save(&mut c, &[])
    .is_err());
}
#[test]
fn one_winner() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    snapshot().save(&mut c, &[]).unwrap();
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let threads: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|key| {
            let mut db = open(&path);
            let g = gate.clone();
            std::thread::spawn(move || {
                g.wait();
                match snapshot().claim(&mut db, key, DIGEST, &BTreeSet::new()) {
                    Ok(Claim::New) => 1,
                    Err(crate::ledger::Error::Conflict) => 0,
                    other => panic!("{other:?}"),
                }
            })
        })
        .collect();
    assert_eq!(
        threads.into_iter().map(|t| t.join().unwrap()).sum::<i32>(),
        1
    );
}
fn report() -> Report<'static> {
    Report {
        workspace: "a",
        artifact: "doc",
        version: 1,
        digest: DIGEST,
        engine: "office",
        profile: "slides",
        reference: "report",
    }
}
#[test]
fn check_complete_profile_and_head() {
    let dir = tempdir().unwrap();
    let mut c = setup(&dir.path().join("db"));
    let r = report();
    let profile = ["render", "fit"];
    let pass = ("render", "PASS", "receipt");
    assert!(r.record(&mut c, &profile, &[pass]).is_err());
    assert!(r.record(&mut c, &profile, &[pass, pass]).is_err());
    assert!(r
        .record(&mut c, &profile, &[pass, ("fit", "INVALID", "x")])
        .is_err());
    let ok = [pass, ("fit", "PASS", "ref")];
    assert!(Report {
        digest: &"b".repeat(64),
        ..report()
    }
    .record(&mut c, &profile, &ok)
    .is_err());
    assert_eq!(r.record(&mut c, &profile, &ok).unwrap(), Verdict::Pass);
    assert!(r.record(&mut c, &profile, &ok).is_err());
    c.execute("UPDATE artifacts SET current_version=2", [])
        .unwrap();
    assert!(Report {
        profile: "new",
        ..report()
    }
    .record(&mut c, &profile, &ok)
    .is_err());
}
#[test]
fn unavailable_cannot_pass() {
    let dir = tempdir().unwrap();
    let mut c = setup(&dir.path().join("db"));
    for (label, want) in [
        ("FAIL", Verdict::Fail),
        ("UNAVAILABLE", Verdict::Incomplete),
    ] {
        let r = Report {
            engine: label,
            ..report()
        };
        assert_eq!(
            r.record(&mut c, &["page"], &[("page", label, "proof")])
                .unwrap(),
            want
        );
    }
}
