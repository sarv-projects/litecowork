//! Review-only automatic memory. Scope.audience is the authenticated Coworker ID.
use crate::ledger::{begin, check, require, Error, Result};
use crate::ranking::{rank, Memory, Rank, Scope, Suggestion};
use rusqlite::{params, Connection, OptionalExtension};

pub struct Approved<'a> {
    pub id: &'a str,
    pub candidate: &'a str,
    pub policy: &'a str,
    pub document: &'a str,
    pub document_revision: i64,
    pub digest: &'a str,
    pub class: &'a str,
    pub certainty: &'a str,
    pub valid_from: i64,
    pub expires: Option<i64>,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Reference {
    pub scope: Scope,
    pub id: String,
    pub version: u64,
    pub document: String,
    pub document_revision: i64,
    pub digest: String,
    pub policy: String,
}
/// Owner resolves the precise revision and checks the current disclosure grant.
/// Implementations must respect the byte limit before allocating content.
pub trait ContextOwner {
    fn allowed(&self, r: &Reference) -> bool;
    fn read_bounded(&self, r: &Reference, max_bytes: usize) -> Option<String>;
}
fn db_version(n: u64) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Invalid)
}
fn validate(scope: &Scope) -> Result<()> {
    check(&scope.workspace)?;
    check(&scope.audience)
}
/// Caller has verified the candidate, consent and policy snapshot. Replacements
/// insert the new record and supersede its predecessor in one write transaction.
pub fn commit(
    c: &mut Connection,
    s: &Scope,
    a: &Approved<'_>,
    replace: Option<(&str, u64)>,
) -> Result<()> {
    validate(s)?;
    for v in [a.id, a.candidate, a.policy, a.document] {
        check(v)?
    }
    let t = begin(c)?;
    t.execute(
        "INSERT INTO review_memory VALUES(?,?,?,?,?,?,?,?,?,?,?,?,'ACTIVE',1,NULL)",
        params![
            s.workspace,
            s.audience,
            a.id,
            a.candidate,
            a.policy,
            a.document,
            a.document_revision,
            a.digest,
            a.class,
            a.certainty,
            a.valid_from,
            a.expires.unwrap_or(i64::MAX)
        ],
    )?;
    if let Some((prior, rev)) = replace {
        require(prior != a.id)?;
        require(t.execute("UPDATE review_memory SET status='SUPERSEDED',successor=?,version=version+1 WHERE workspace_id=? AND coworker_id=? AND memory_id=? AND version=? AND status='ACTIVE'",params![a.id,s.workspace,s.audience,prior,db_version(rev)?])?==1)?;
    }
    t.commit()?;
    Ok(())
}
pub enum Remove {
    Revoke,
    QueuePurge,
}
pub fn remove(
    c: &mut Connection,
    s: &Scope,
    id: &str,
    expected: u64,
    action: Remove,
) -> Result<()> {
    validate(s)?;
    check(id)?;
    let status = match action {
        Remove::Revoke => "REVOKED",
        Remove::QueuePurge => "PURGE_PENDING",
    };
    let t = begin(c)?;
    require(t.execute("UPDATE review_memory SET status=?,version=version+1 WHERE workspace_id=? AND coworker_id=? AND memory_id=? AND version=?",params![status,s.workspace,s.audience,id,db_version(expected)?])?==1)?;
    t.commit()?;
    Ok(())
}
fn lookup(
    c: &Connection,
    s: &Scope,
    id: &str,
    version: u64,
    now: i64,
) -> Result<Option<(Reference, Memory)>> {
    let row=c.query_row("SELECT document_id,document_revision,source_digest,policy_ref,valid_from,expires FROM review_memory WHERE workspace_id=? AND coworker_id=? AND memory_id=? AND version=? AND status='ACTIVE' AND valid_from<=? AND expires>?",params![s.workspace,s.audience,id,db_version(version)?,now,now],|r|{
 let reference=Reference{scope:s.clone(),id:id.to_owned(),version,document:r.get(0)?,document_revision:r.get(1)?,digest:r.get(2)?,policy:r.get(3)?};
 let m=Memory{scope:s.clone(),id:id.to_owned(),revision:version,valid_from:r.get(4)?,expires:r.get(5)?,status:crate::ranking::Status::Active};
 Ok((reference,m))
 }).optional()?;
    Ok(row)
}
/// Must run outside an earlier transaction so the final check can see a concurrent revoke.
pub fn fetch(
    c: &Connection,
    s: &Scope,
    id: &str,
    version: u64,
    clock: impl Fn() -> i64,
    owner: &impl ContextOwner,
    max_bytes: usize,
) -> Result<String> {
    validate(s)?;
    check(id)?;
    require(c.is_autocommit() && (1..=65536).contains(&max_bytes))?;
    let (r, _) = lookup(c, s, id, version, clock())?.ok_or(Error::Unknown)?;
    require(owner.allowed(&r))?;
    let text = owner.read_bounded(&r, max_bytes).ok_or(Error::Unknown)?;
    require(text.len() <= max_bytes && owner.allowed(&r))?;
    require(lookup(c, s, id, version, clock())?.is_some_and(|(current, _)| current == r))?;
    Ok(text)
}
/// Evaluate only references supplied by the current suggestion projection.
/// Different versions of a single ID may occur on different cards.
pub fn ranked(
    c: &Connection,
    s: &Scope,
    now: i64,
    owner: &impl ContextOwner,
    items: &[Suggestion],
    limit: usize,
) -> Result<Vec<Rank>> {
    validate(s)?;
    require(c.is_autocommit() && items.len() <= 256 && limit <= 100)?;
    // Do not hold a SQLite read snapshot across the owner callback.
    let mut found = std::collections::BTreeMap::new();
    for card in items.iter().filter(|x| x.scope == *s) {
        require(card.evidence.len() <= 32)?;
        for (id, rev) in &card.evidence {
            check(id)?;
            if found.contains_key(id) {
                continue;
            }
            if let Some((r, _)) = lookup(c, s, id, *rev, now)? {
                if owner.allowed(&r) {
                    found.insert(id.clone(), r);
                }
            }
        }
    }
    // Confirm every approved revision together in a fresh scoped snapshot.
    let t = c.unchecked_transaction()?;
    let mut current = Vec::new();
    for r in found.into_values() {
        if let Some((latest, m)) = lookup(&t, s, &r.id, r.version, now)? {
            if latest == r {
                current.push(m);
            }
        }
    }
    let out = rank(s, now, &current, items, limit)?;
    t.commit()?;
    Ok(out)
}
