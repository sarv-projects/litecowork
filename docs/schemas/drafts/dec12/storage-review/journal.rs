//! Journal only. No code execution or tool dispatch occurs here.
use crate::ledger::{begin, check, require, Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

pub struct Journal<'a> {
    pub workspace: &'a str,
    pub invocation: &'a str,
}
#[derive(Debug, PartialEq)]
pub enum Decision {
    First,
    Reconcile,
    Recorded(String),
}
#[derive(Debug, PartialEq)]
pub struct Event {
    pub seq: i64,
    pub key: String,
    pub state: String,
}
#[derive(Debug, Clone, Copy)]
pub enum Change<'a> {
    Start,
    Uncertain,
    Receipt(&'a str),
}
impl Journal<'_> {
    fn append(&self, t: &Transaction<'_>, key: &str, state: &str) -> Result<()> {
        let seq:i64=t.query_row("UPDATE draft_program SET journal_seq=journal_seq+1 WHERE workspace_id=? AND invocation_id=? RETURNING journal_seq",params![self.workspace,self.invocation],|r|r.get(0))?;
        t.execute(
            "INSERT INTO review_call_event VALUES(?,?,?,?,?)",
            params![self.workspace, self.invocation, seq, key, state],
        )?;
        Ok(())
    }
    /// Stable key = program step, loop ordinal and branch. Digest covers operation and arguments.
    /// The caller resolves authority before every use, including receipt reads.
    pub fn apply(
        &self,
        c: &mut Connection,
        key: &str,
        digest: &str,
        change: Change<'_>,
    ) -> Result<Decision> {
        for v in [self.workspace, self.invocation, key] {
            check(v)?
        }
        if let Change::Receipt(r) = change {
            check(r)?
        }
        let t = begin(c)?;
        let status:String=t.query_row("SELECT status FROM capability_invocations WHERE workspace_id=? AND invocation_id=?",params![self.workspace,self.invocation],|r|r.get(0)).optional()?.ok_or(Error::Conflict)?;
        let old:Option<(String,String,Option<String>)>=t.query_row("SELECT args_digest,state,receipt_ref FROM review_call WHERE workspace_id=? AND invocation_id=? AND call_key=?",params![self.workspace,self.invocation,key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let result = if let Some((prior, state, receipt)) = old {
            require(prior == digest)?;
            if let Some(r) = receipt {
                if let Change::Receipt(next) = change {
                    require(next == r)?;
                }
                Decision::Recorded(r)
            } else {
                match change {
                    Change::Start => Decision::Reconcile,
                    Change::Uncertain => {
                        if state == "PENDING" {
                            t.execute("UPDATE review_call SET state='AMBIGUOUS' WHERE workspace_id=? AND invocation_id=? AND call_key=?",params![self.workspace,self.invocation,key])?;
                            self.append(&t, key, "AMBIGUOUS")?;
                        }
                        Decision::Reconcile
                    }
                    Change::Receipt(r) => {
                        t.execute("UPDATE review_call SET state='COMMITTED',receipt_ref=? WHERE workspace_id=? AND invocation_id=? AND call_key=?",params![r,self.workspace,self.invocation,key])?;
                        self.append(&t, key, "COMMITTED")?;
                        Decision::Recorded(r.into())
                    }
                }
            }
        } else {
            require(matches!(change, Change::Start) && status == "DISPATCHED")?;
            t.execute(
                "INSERT INTO review_call VALUES(?,?,?,?,'PENDING',NULL)",
                params![self.workspace, self.invocation, key, digest],
            )?;
            self.append(&t, key, "PENDING")?;
            Decision::First
        };
        t.commit()?;
        Ok(result)
    }
    pub fn replay(&self, c: &Connection, after: i64, limit: i64) -> Result<Vec<Event>> {
        require(after >= 0 && (1..=256).contains(&limit))?;
        let tx = c.unchecked_transaction()?;
        let end: i64 = tx
            .query_row(
                "SELECT journal_seq FROM draft_program WHERE workspace_id=? AND invocation_id=?",
                params![self.workspace, self.invocation],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Conflict)?;
        require(after <= end)?;
        let mut stmt=tx.prepare("SELECT seq,call_key,state FROM review_call_event WHERE workspace_id=? AND invocation_id=? AND seq>? ORDER BY seq LIMIT ?")?;
        let rows = stmt.query_map(
            params![self.workspace, self.invocation, after, limit],
            |r| {
                Ok(Event {
                    seq: r.get(0)?,
                    key: r.get(1)?,
                    state: r.get(2)?,
                })
            },
        )?;
        let mut out = Vec::new();
        for row in rows {
            let event = row?;
            require(after.checked_add(out.len() as i64 + 1) == Some(event.seq))?;
            out.push(event);
        }
        require(out.len() as i64 == (end - after).min(limit))?;
        drop(stmt);
        tx.commit()?;
        Ok(out)
    }
}
