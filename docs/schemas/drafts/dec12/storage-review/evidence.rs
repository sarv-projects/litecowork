//! Review-only persistence. Inputs are resolved by trusted owners, not decoded IPC.
use crate::ledger::{begin, check, require, Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;

pub struct Corpus<'a> {
    pub workspace: &'a str,
    pub id: &'a str,
    pub revision: i64,
}
pub struct Inspection<'a> {
    pub cluster: &'a str,
    pub unit: &'a str,
    pub span: &'a str,
    pub analysis: &'a str,
}
impl Corpus<'_> {
    /// One immutable revision per manifest. Each distinct cluster has one pinned unit.
    pub fn create(
        &self,
        c: &mut Connection,
        task: &str,
        manifest: &str,
        units: &[(&str, &str)],
    ) -> Result<()> {
        for v in [self.workspace, self.id, task, manifest] {
            check(v)?
        }
        require(!units.is_empty())?;
        let t = begin(c)?;
        t.execute(
            "INSERT INTO draft_corpus VALUES(?,?,?,?,?,?)",
            params![
                self.workspace,
                self.id,
                task,
                self.revision,
                units.len() as i64,
                manifest
            ],
        )?;
        {
            let mut s =
                t.prepare("INSERT INTO draft_inspection VALUES(?,?,?,?,?,NULL,NULL,'DISCOVERED')")?;
            for (cluster, unit) in units {
                check(cluster)?;
                check(unit)?;
                s.execute(params![
                    self.workspace,
                    self.id,
                    self.revision,
                    cluster,
                    unit
                ])?;
            }
        }
        t.commit()?;
        Ok(())
    }
    /// Exact repeats succeed. A substituted unit or conflicting evidence rolls back the batch.
    pub fn record(&self, c: &mut Connection, batch: &[Inspection<'_>]) -> Result<()> {
        require(!batch.is_empty() && batch.len() <= 1000)?;
        let t = begin(c)?;
        {
            let mut s=t.prepare("UPDATE draft_inspection SET state='INSPECTED',span_ref=?1,analysis_ref=?2 WHERE workspace_id=?3 AND corpus_id=?4 AND revision=?5 AND cluster_id=?6 AND unit_revision=?7 AND (state!='INSPECTED' OR (span_ref=?1 AND analysis_ref=?2))")?;
            for x in batch {
                check(x.span)?;
                check(x.analysis)?;
                require(
                    s.execute(params![
                        x.span,
                        x.analysis,
                        self.workspace,
                        self.id,
                        self.revision,
                        x.cluster,
                        x.unit
                    ])? == 1,
                )?;
            }
        }
        t.commit()?;
        Ok(())
    }
    /// Manifest counts only. The Task owner still verifies strata and evidence validity.
    pub fn coverage(&self, c: &Connection) -> Result<(i64, i64)> {
        c.query_row("SELECT count(*) FILTER(WHERE i.state='INSPECTED'),m.required_count FROM draft_corpus m JOIN draft_inspection i USING(workspace_id,corpus_id,revision) WHERE m.workspace_id=? AND m.corpus_id=? AND m.revision=? GROUP BY m.required_count HAVING count(*)=m.required_count",params![self.workspace,self.id,self.revision],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::Conflict)
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone)]
pub struct Activation {
    pub capability: String,
    pub version: String,
    pub config_digest: String,
    pub grant_ref: String,
}
pub struct Snapshot<'a> {
    pub workspace: &'a str,
    pub id: &'a str,
    pub layer: &'a str,
    pub owner: &'a str,
    pub generation: i64,
    pub digest: &'a str,
    pub posture: &'a str,
}
#[derive(Debug, PartialEq)]
pub enum Claim {
    New,
    Replay,
    Quarantined,
}
impl Snapshot<'_> {
    pub fn save(&self, c: &mut Connection, wanted: &[Activation]) -> Result<()> {
        for v in [self.workspace, self.id, self.owner] {
            check(v)?
        }
        let t = begin(c)?;
        t.execute(
            "INSERT INTO draft_checkpoint VALUES(?,?,?,?,?,?,?,0)",
            params![
                self.workspace,
                self.id,
                self.layer,
                self.owner,
                self.generation,
                self.digest,
                self.posture
            ],
        )?;
        for a in wanted {
            for v in [&a.capability, &a.version, &a.config_digest, &a.grant_ref] {
                check(v)?
            }
            require(
                a.config_digest.len() == 64
                    && a.config_digest
                        .bytes()
                        .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase()),
            )?;
            t.execute(
                "INSERT INTO review_activation VALUES(?,?,?,?,?,?)",
                params![
                    self.workspace,
                    self.id,
                    a.capability,
                    a.version,
                    a.config_digest,
                    a.grant_ref
                ],
            )?;
        }
        t.commit()?;
        Ok(())
    }
    /// The caller supplies fresh, in-scope activations and a locally computed blob digest.
    /// A claim is a fence only. It never grants execution permission.
    pub fn claim(
        &self,
        c: &mut Connection,
        request: &str,
        observed_digest: &str,
        live: &BTreeSet<Activation>,
    ) -> Result<Claim> {
        check(request)?;
        let t = begin(c)?;
        let stored:String=t.query_row("SELECT snapshot_digest FROM draft_checkpoint WHERE workspace_id=? AND checkpoint_id=? AND layer=? AND owner_ref=? AND generation=? AND posture_digest=? AND snapshot_digest=? AND quarantined=0",params![self.workspace,self.id,self.layer,self.owner,self.generation,self.posture,self.digest],|r|r.get(0)).optional()?.ok_or(Error::Conflict)?;
        if stored != observed_digest {
            t.execute("UPDATE draft_checkpoint SET quarantined=1 WHERE workspace_id=? AND checkpoint_id=?",params![self.workspace,self.id])?;
            t.commit()?;
            return Ok(Claim::Quarantined);
        }
        let owner_table = match self.layer {
            "TASK" => ("tasks", "task_id"),
            "CONVERSATION" => ("conversations", "conversation_id"),
            "PROGRAM" => ("draft_program", "invocation_id"),
            _ => return Err(Error::Invalid),
        };
        require(t.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE workspace_id=? AND {}=?)",
                owner_table.0, owner_table.1
            ),
            params![self.workspace, self.owner],
            |r| r.get(0),
        )?)?;
        require(!t.query_row("SELECT EXISTS(SELECT 1 FROM draft_checkpoint WHERE workspace_id=? AND layer=? AND owner_ref=? AND generation>?)",params![self.workspace,self.layer,self.owner,self.generation],|r|r.get::<_,bool>(0))?)?;
        {
            let mut s=t.prepare("SELECT capability,version,config_digest,grant_ref FROM review_activation WHERE workspace_id=? AND checkpoint_id=?")?;
            let rows = s.query_map(params![self.workspace, self.id], |r| {
                Ok(Activation {
                    capability: r.get(0)?,
                    version: r.get(1)?,
                    config_digest: r.get(2)?,
                    grant_ref: r.get(3)?,
                })
            })?;
            for row in rows {
                require(live.contains(&row?))?;
            }
        }
        let n = t.execute(
            "INSERT INTO review_claim VALUES(?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            params![
                self.workspace,
                self.layer,
                self.owner,
                self.generation,
                self.id,
                request
            ],
        )?;
        if n == 0 {
            require(t.query_row("SELECT EXISTS(SELECT 1 FROM review_claim WHERE workspace_id=? AND request_id=? AND checkpoint_id=?)",params![self.workspace,request,self.id],|r|r.get(0))?)?;
        }
        t.commit()?;
        Ok(if n == 0 { Claim::Replay } else { Claim::New })
    }
}

pub struct Report<'a> {
    pub workspace: &'a str,
    pub artifact: &'a str,
    pub version: i64,
    pub digest: &'a str,
    pub engine: &'a str,
    pub profile: &'a str,
    pub reference: &'a str,
}
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Pass,
    Fail,
    Incomplete,
}
impl Report<'_> {
    pub fn record(
        &self,
        c: &mut Connection,
        required: &[&str],
        checks: &[(&str, &str, &str)],
    ) -> Result<Verdict> {
        for v in [
            self.workspace,
            self.artifact,
            self.engine,
            self.profile,
            self.reference,
            self.digest,
        ] {
            check(v)?
        }
        require(
            self.digest.len() == 64
                && self
                    .digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        )?;
        let expected: BTreeSet<_> = required.iter().copied().collect();
        require(
            !expected.is_empty()
                && expected.len() == required.len()
                && checks.len() == required.len()
                && expected == checks.iter().map(|x| x.0).collect(),
        )?;
        let t = begin(c)?;
        require(t.query_row("SELECT EXISTS(SELECT 1 FROM artifacts a JOIN artifact_versions v USING(artifact_id) WHERE a.workspace_id=? AND a.artifact_id=? AND a.current_version=? AND v.version=a.current_version AND v.content_digest=('sha256:' || ?))",params![self.workspace,self.artifact,self.version,self.digest],|r|r.get(0))?)?;
        t.execute(
            "INSERT INTO draft_format_report VALUES(?,?,?,?,?,?)",
            params![
                self.workspace,
                self.artifact,
                self.version,
                self.engine,
                self.profile,
                self.reference
            ],
        )?;
        let mut verdict = Verdict::Pass;
        for (id, outcome, evidence) in checks {
            check(id)?;
            check(evidence)?;
            t.execute(
                "INSERT INTO review_format_check VALUES(?,?,?,?,?,?,?,?)",
                params![
                    self.workspace,
                    self.artifact,
                    self.version,
                    self.engine,
                    self.profile,
                    id,
                    outcome,
                    evidence
                ],
            )?;
            if *outcome == "FAIL" {
                verdict = Verdict::Fail
            } else if *outcome == "UNAVAILABLE" && verdict != Verdict::Fail {
                verdict = Verdict::Incomplete
            }
        }
        t.commit()?;
        Ok(verdict)
    }
}
