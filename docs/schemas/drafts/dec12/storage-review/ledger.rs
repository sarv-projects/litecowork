//! Transaction boundaries for reviewed import manifests and shared-window reservations.
//! All identifiers and limits come from trusted owner services, never raw IPC input.
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior::Immediate};

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Invalid,
    Conflict,
    Capacity,
    Unknown,
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
pub(crate) type Result<T> = std::result::Result<T, Error>;
pub(crate) fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}
pub(crate) fn check(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.len() > 256 || s.chars().any(char::is_control) {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}
pub(crate) fn begin(c: &mut Connection) -> Result<rusqlite::Transaction<'_>> {
    let tx = c.transaction_with_behavior(Immediate)?;
    require(tx.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?)?;
    Ok(tx)
}

pub struct Import<'a> {
    pub workspace: &'a str,
    pub id: &'a str,
    pub digest: &'a str,
}
#[derive(Clone, Copy)]
pub enum Outcome<'a> {
    Imported(&'a str),
    Reused(&'a str),
    Excluded,
    Unsupported,
    Failed,
    Unresolved,
}
#[derive(Debug, PartialEq)]
pub struct Progress {
    pub version: i64,
    pub cursor: i64,
    pub phase: String,
}
pub enum Action {
    Confirm,
    Pause,
    Resume,
    Cancel,
    Publish,
}
impl Import<'_> {
    fn validate(&self) -> Result<()> {
        check(self.workspace)?;
        check(self.id)?;
        if self.digest.len() != 64
            || !self
                .digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    fn state(&self, c: &Connection) -> Result<Progress> {
        c.query_row("SELECT version,cursor,phase FROM draft_import WHERE workspace_id=? AND import_id=? AND manifest_digest=?",params![self.workspace,self.id,self.digest],|r|Ok(Progress{version:r.get(0)?,cursor:r.get(1)?,phase:r.get(2)?})).optional()?.ok_or(Error::Conflict)
    }
    /// The owner supplies the immutable ordered source keys covered by the reviewed digest.
    pub fn preview(&self, c: &mut Connection, keys: &[String]) -> Result<Progress> {
        self.validate()?;
        let t = begin(c)?;
        let n=t.execute("INSERT INTO draft_import VALUES(?,?,?,1,0,'PREVIEW') ON CONFLICT(workspace_id,import_id) DO NOTHING",params![self.workspace,self.id,self.digest])?;
        let state = self.state(&t)?;
        if n == 1 {
            let mut insert = t.prepare("INSERT INTO review_manifest VALUES(?,?,?,?)")?;
            for (i, k) in keys.iter().enumerate() {
                check(k)?;
                insert.execute(params![self.workspace, self.id, i as i64, k])?;
            }
        } else {
            let mut q=t.prepare("SELECT source_key FROM review_manifest WHERE workspace_id=? AND import_id=? ORDER BY ordinal")?;
            let mut rows = q.query(params![self.workspace, self.id])?;
            for k in keys {
                require(rows.next()?.ok_or(Error::Conflict)?.get::<_, String>(0)? == *k)?;
            }
            require(rows.next()?.is_none())?;
        }
        t.commit()?;
        Ok(state)
    }
    pub fn transition(&self, c: &mut Connection, version: i64, a: Action) -> Result<Progress> {
        self.validate()?;
        let t = begin(c)?;
        let s = self.state(&t)?;
        require(s.version == version)?;
        let next = match (s.phase.as_str(), a) {
            ("PREVIEW", Action::Confirm) | ("PAUSED", Action::Resume) => "STAGING",
            ("STAGING", Action::Pause) => "PAUSED",
            ("PREVIEW" | "PAUSED" | "STAGING", Action::Cancel) => "CANCELLED",
            ("STAGING", Action::Publish) => {
                let (total,matched):(i64,i64)=t.query_row("SELECT count(*),count(i.source_key) FROM review_manifest m LEFT JOIN draft_import_item i USING(workspace_id,import_id,source_key) WHERE m.workspace_id=? AND m.import_id=?",params![self.workspace,self.id],|r|Ok((r.get(0)?,r.get(1)?)))?;
                let staged: i64 = t.query_row(
                    "SELECT count(*) FROM draft_import_item WHERE workspace_id=? AND import_id=?",
                    params![self.workspace, self.id],
                    |r| r.get(0),
                )?;
                require(total == matched && matched == s.cursor && staged == total)?;
                "PUBLISHED"
            }
            _ => return Err(Error::Conflict),
        };
        require(t.execute("UPDATE draft_import SET version=version+1,phase=? WHERE workspace_id=? AND import_id=? AND version=?",params![next,self.workspace,self.id,version])?==1)?;
        let out = self.state(&t)?;
        t.commit()?;
        Ok(out)
    }
    pub fn batch(
        &self,
        c: &mut Connection,
        version: i64,
        rows: &[(&str, Outcome<'_>)],
    ) -> Result<Progress> {
        self.validate()?;
        if rows.is_empty() || rows.len() > 1000 {
            return Err(Error::Invalid);
        }
        let t = begin(c)?;
        let s = self.state(&t)?;
        require(s.version == version && s.phase == "STAGING")?;
        {
            let mut stmt=t.prepare("INSERT INTO draft_import_item SELECT workspace_id,import_id,source_key,?,? FROM review_manifest WHERE workspace_id=? AND import_id=? AND ordinal=? AND source_key=?")?;
            for (i, (key, o)) in rows.iter().enumerate() {
                let (label, local) = match *o {
                    Outcome::Imported(v) => ("IMPORTED", Some(v)),
                    Outcome::Reused(v) => ("REUSED", Some(v)),
                    Outcome::Excluded => ("EXCLUDED", None),
                    Outcome::Unsupported => ("UNSUPPORTED", None),
                    Outcome::Failed => ("FAILED", None),
                    Outcome::Unresolved => ("UNRESOLVED", None),
                };
                if let Some(v) = local {
                    check(v)?
                }
                require(
                    stmt.execute(params![
                        label,
                        local,
                        self.workspace,
                        self.id,
                        s.cursor + i as i64,
                        key
                    ])? == 1,
                )?;
            }
        }
        require(t.execute("UPDATE draft_import SET version=version+1,cursor=cursor+? WHERE workspace_id=? AND import_id=? AND version=?",params![rows.len() as i64,self.workspace,self.id,version])?==1)?;
        let out = self.state(&t)?;
        t.commit()?;
        Ok(out)
    }
}

pub struct Limit<'a> {
    pub constraint: &'a str,
    pub window: &'a str,
    pub unit: &'a str,
    pub amount: i64,
    /// Absolute ceiling for this local ledger window, never a provider remaining hint.
    pub ceiling: Option<i64>,
}
#[derive(Debug, PartialEq)]
pub enum Reservation {
    Created,
    Replay,
}
pub fn reserve(
    c: &mut Connection,
    w: &str,
    request: &str,
    limits: &[Limit<'_>],
) -> Result<Reservation> {
    check(w)?;
    check(request)?;
    if limits.is_empty() || limits.len() > 64 {
        return Err(Error::Invalid);
    }
    let mut seen = std::collections::HashSet::new();
    for l in limits {
        check(l.constraint)?;
        check(l.window)?;
        check(l.unit)?;
        if l.amount <= 0 || !seen.insert((l.constraint, l.window)) {
            return Err(Error::Invalid);
        }
    }
    let t = begin(c)?;
    let count: i64 = t.query_row(
        "SELECT count(*) FROM draft_allowance_hold WHERE workspace_id=? AND request_id=?",
        params![w, request],
        |r| r.get(0),
    )?;
    if count != 0 {
        require(count == limits.len() as i64)?;
    }
    for l in limits {
        if count != 0 {
            require(t.query_row("SELECT EXISTS(SELECT 1 FROM draft_allowance_hold WHERE workspace_id=? AND request_id=? AND constraint_id=? AND window_id=? AND unit=? AND amount=?)",params![w,request,l.constraint,l.window,l.unit,l.amount],|r|r.get(0))?)?;
            continue;
        }
        let cap = l.ceiling.ok_or(Error::Unknown)?;
        let (used,mismatch):(i64,i64)=t.query_row("SELECT coalesce(sum(CASE WHEN state='RELEASED' THEN 0 ELSE amount END),0),count(*) FILTER(WHERE unit<>?) FROM draft_allowance_hold WHERE constraint_id=? AND window_id=?",params![l.unit,l.constraint,l.window],|r|Ok((r.get(0)?,r.get(1)?)))?;
        require(mismatch == 0)?;
        if used.checked_add(l.amount).ok_or(Error::Capacity)? > cap {
            return Err(Error::Capacity);
        }
        t.execute(
            "INSERT INTO draft_allowance_hold VALUES(?,?,?,?,?,?,'HELD')",
            params![w, request, l.constraint, l.window, l.unit, l.amount],
        )?;
    }
    t.commit()?;
    Ok(if count == 0 {
        Reservation::Created
    } else {
        Reservation::Replay
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resolution {
    Ambiguous,
    Settled,
    Released,
}
impl Resolution {
    fn label(self) -> &'static str {
        match self {
            Self::Ambiguous => "AMBIGUOUS",
            Self::Settled => "SETTLED",
            Self::Released => "RELEASED",
        }
    }
}
/// Owner-only. Settled conservatively charges the reserved amount. A release
/// requires an authoritative no-consumption decision by the calling service.
pub fn resolve(
    c: &mut Connection,
    w: &str,
    request: &str,
    next: Resolution,
) -> Result<Reservation> {
    check(w)?;
    check(request)?;
    let t = begin(c)?;
    let (count,current,states):(i64,Option<String>,i64)=t.query_row("SELECT count(*),min(state),count(DISTINCT state) FROM draft_allowance_hold WHERE workspace_id=? AND request_id=?",params![w,request],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    require(count > 0 && states == 1)?;
    let current = current.ok_or(Error::Conflict)?;
    if current == next.label() {
        t.commit()?;
        return Ok(Reservation::Replay);
    }
    require(current == "HELD" || (current == "AMBIGUOUS" && next != Resolution::Ambiguous))?;
    let changed = t.execute(
        "UPDATE draft_allowance_hold SET state=? WHERE workspace_id=? AND request_id=? AND state=?",
        params![next.label(), w, request, current],
    )?;
    require(changed as i64 == count)?;
    t.commit()?;
    Ok(Reservation::Created)
}
