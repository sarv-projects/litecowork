//! Pure metadata checks. The caller resolves authorized evidence and supplies time.
use crate::ledger::{check, require, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    Superseded,
    Revoked,
    PurgePending,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scope {
    pub workspace: String,
    pub audience: String,
}
#[derive(Debug, Clone)]
pub struct Memory {
    pub scope: Scope,
    pub id: String,
    pub revision: u64,
    pub valid_from: i64,
    pub expires: i64,
    pub status: Status,
}
impl Memory {
    pub fn transition(&mut self, scope: &Scope, expected: u64, to: Status) -> Result<()> {
        require(&self.scope == scope && expected == self.revision && expected > 0)?;
        require(matches!(
            (self.status, to),
            (Status::Active, Status::Superseded | Status::Revoked)
                | (Status::Superseded, Status::Revoked)
                | (Status::Revoked, Status::PurgePending)
        ))?;
        self.revision = self.revision.checked_add(1).ok_or(Error::Invalid)?;
        self.status = to;
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub struct Suggestion {
    pub scope: Scope,
    pub id: String,
    pub version: u64,
    pub dedupe_key: String,
    pub evidence: Vec<(String, u64)>,
    pub expires: i64,
    pub snoozed_until: Option<i64>,
    pub proposed: bool,
    pub due: Option<i64>,
    pub relevance: u16,
}
#[derive(Debug, PartialEq)]
pub struct Rank {
    pub id: String,
    pub version: u64,
    pub position: usize,
    pub expires: i64,
}
/// Metadata only. The projection retains no evidence text and grants no authority.
pub fn rank(
    scope: &Scope,
    now: i64,
    memory: &[Memory],
    suggestions: &[Suggestion],
    limit: usize,
) -> Result<Vec<Rank>> {
    check(&scope.workspace)?;
    check(&scope.audience)?;
    let mut live = BTreeMap::new();
    for m in memory.iter().filter(|m| m.scope == *scope) {
        check(&m.id)?;
        require(live.insert(&m.id, m).is_none())?;
    }
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    'outer: for s in suggestions.iter().filter(|s| s.scope == *scope) {
        check(&s.id)?;
        check(&s.dedupe_key)?;
        require(seen.insert(&s.id))?;
        if !s.proposed
            || s.version == 0
            || s.expires <= now
            || s.evidence.is_empty()
            || s.snoozed_until.is_some_and(|v| v > now)
        {
            continue;
        }
        let mut end = s.expires;
        let mut fresh = i64::MIN;
        for (id, rev) in &s.evidence {
            let Some(m) = live.get(id) else {
                continue 'outer;
            };
            if *rev == 0
                || m.revision != *rev
                || m.status != Status::Active
                || m.valid_from > now
                || m.expires <= now
            {
                continue 'outer;
            }
            end = end.min(m.expires);
            fresh = fresh.max(m.valid_from);
        }
        candidates.push((s, end, fresh));
    }
    candidates.sort_by_key(|(s, _, fresh)| {
        (
            s.due.is_none(),
            s.due,
            std::cmp::Reverse(*fresh),
            std::cmp::Reverse(s.relevance),
            s.id.as_str(),
        )
    });
    let mut keys = BTreeSet::new();
    Ok(candidates
        .into_iter()
        .filter(|(s, _, _)| keys.insert(&s.dedupe_key))
        .take(limit)
        .enumerate()
        .map(|(i, (s, end, _))| Rank {
            id: s.id.clone(),
            version: s.version,
            position: i + 1,
            expires: end,
        })
        .collect())
}
