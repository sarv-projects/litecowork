use crate::memory::*;
use crate::ranking::{Scope, Suggestion};
use rusqlite::Connection;
use std::path::Path;
use tempfile::tempdir;
const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
fn open(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
        .unwrap();
    db
}
fn setup(path: &Path) -> Connection {
    let db = open(path);
    db.execute_batch("CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY); INSERT INTO workspaces VALUES('w'),('other');").unwrap();
    db.execute_batch(include_str!("memory.sql")).unwrap();
    db
}
fn scope() -> Scope {
    Scope {
        workspace: "w".into(),
        audience: "alice".into(),
    }
}
fn record(id: &str) -> Approved<'_> {
    Approved {
        id,
        candidate: id,
        policy: "policy1",
        document: "doc",
        document_revision: 7,
        digest: HASH,
        class: "FACT",
        certainty: "CONFIRMED",
        valid_from: 10,
        expires: Some(50),
    }
}
fn card(id: &str) -> Suggestion {
    Suggestion {
        scope: scope(),
        id: id.into(),
        version: 1,
        dedupe_key: id.into(),
        evidence: vec![(id.into(), 1)],
        expires: 90,
        snoozed_until: None,
        proposed: true,
        due: None,
        relevance: 1,
    }
}
struct Owner(bool);
impl ContextOwner for Owner {
    fn allowed(&self, r: &Reference) -> bool {
        self.0
            && r.scope == scope()
            && r.document == "doc"
            && r.document_revision == 7
            && r.digest == HASH
            && r.policy == "policy1"
    }
    fn read_bounded(&self, _: &Reference, _: usize) -> Option<String> {
        Some("review only".into())
    }
}
#[test]
fn restart_revoke_and_purge_fence() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    let s = scope();
    commit(&mut c, &s, &record("m"), None).unwrap();
    drop(c);
    let mut c = open(&path);
    assert_eq!(
        fetch(&c, &s, "m", 1, || 20, &Owner(true), 20).unwrap(),
        "review only"
    );
    assert_eq!(
        ranked(&c, &s, 20, &Owner(true), &[card("m")], 5).unwrap()[0].expires,
        50
    );
    assert!(remove(&mut c, &s, "m", 1, Remove::QueuePurge).is_err());
    remove(&mut c, &s, "m", 1, Remove::Revoke).unwrap();
    drop(c);
    let mut c = open(&path);
    assert!(fetch(&c, &s, "m", 2, || 20, &Owner(true), 20).is_err());
    let mut active = card("m");
    active.evidence[0].1 = 2;
    assert!(ranked(&c, &s, 20, &Owner(true), &[active], 5)
        .unwrap()
        .is_empty());
    remove(&mut c, &s, "m", 2, Remove::QueuePurge).unwrap();
    assert!(commit(&mut c, &s, &record("m"), None).is_err());
    assert_eq!(
        c.query_row("SELECT count(*) FROM review_memory_change", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
}
#[test]
fn failed_supersession_leaves_no_orphan() {
    let mut c = setup(Path::new(":memory:"));
    let s = scope();
    commit(&mut c, &s, &record("before"), None).unwrap();
    assert!(commit(&mut c, &s, &record("after"), Some(("before", 2))).is_err());
    commit(&mut c, &s, &record("after"), Some(("before", 1))).unwrap();
    assert!(fetch(&c, &s, "before", 1, || 20, &Owner(true), 20).is_err());
    let cards = [card("before"), card("after")];
    let hits = ranked(&c, &s, 20, &Owner(true), &cards, 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "after");
    assert!(ranked(&c, &s, 20, &Owner(false), &cards, 5)
        .unwrap()
        .is_empty());
}
#[test]
fn deny_wrong_scope_revision_grant_and_size() {
    let mut c = setup(Path::new(":memory:"));
    let s = scope();
    commit(&mut c, &s, &record("m"), None).unwrap();
    for other in [
        Scope {
            workspace: "other".into(),
            ..scope()
        },
        Scope {
            audience: "bob".into(),
            ..scope()
        },
    ] {
        assert!(remove(&mut c, &other, "m", 1, Remove::Revoke).is_err());
        assert!(fetch(&c, &other, "m", 1, || 20, &Owner(true), 20).is_err());
    }
    for (rev, t, grant, n) in [
        (1, 9, true, 20),
        (1, 50, true, 20),
        (1, 20, false, 20),
        (1, 20, true, 2),
        (u64::MAX, 20, true, 20),
        (2, 20, true, 20),
    ] {
        assert!(fetch(&c, &s, "m", rev, || t, &Owner(grant), n).is_err());
    }
}
struct Revoker<'a>(&'a Path);
impl ContextOwner for Revoker<'_> {
    fn allowed(&self, _: &Reference) -> bool {
        true
    }
    fn read_bounded(&self, r: &Reference, _: usize) -> Option<String> {
        let mut other = open(self.0);
        remove(&mut other, &r.scope, &r.id, r.version, Remove::Revoke).unwrap();
        Some("must be withheld".into())
    }
}
#[test]
fn revocation_during_content_read() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    commit(&mut c, &scope(), &record("m"), None).unwrap();
    assert!(fetch(&c, &scope(), "m", 1, || 20, &Revoker(&path), 64).is_err());
}
#[test]
fn failed_change_event_rolls_back() {
    let mut c = setup(Path::new(":memory:"));
    commit(&mut c, &scope(), &record("m"), None).unwrap();
    c.execute_batch("CREATE TRIGGER fault BEFORE INSERT ON review_memory_change BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(remove(&mut c, &scope(), "m", 1, Remove::Revoke).is_err());
    assert!(fetch(&c, &scope(), "m", 1, || 20, &Owner(true), 20).is_ok());
}

struct RankRevoker<'a>(&'a Path, std::cell::Cell<bool>);
impl ContextOwner for RankRevoker<'_> {
    fn allowed(&self, r: &Reference) -> bool {
        if !self.1.replace(true) {
            let mut db = open(self.0);
            remove(&mut db, &r.scope, &r.id, r.version, Remove::Revoke).unwrap();
        }
        true
    }
    fn read_bounded(&self, _: &Reference, _: usize) -> Option<String> {
        panic!("ranking must not fetch content")
    }
}
#[test]
fn rank_rechecks_after_grant_callback() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    let mut c = setup(&path);
    c.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    commit(&mut c, &scope(), &record("m"), None).unwrap();
    let owner = RankRevoker(&path, std::cell::Cell::new(false));
    let ranks = ranked(&c, &scope(), 20, &owner, &[card("m")], 3).unwrap();
    assert!(owner.1.get());
    assert!(ranks.is_empty(), "revoked record still ranked");
}
