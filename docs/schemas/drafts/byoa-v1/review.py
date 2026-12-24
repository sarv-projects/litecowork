"""013 development model. No live installation, credentials or subprocess access."""
from dataclasses import asdict, dataclass
import hashlib
import json
import sqlite3

@dataclass(frozen=True)
class Plan:
    workspace: str
    actor: str
    binding: str
    host: str
    profile: str
    scope: str
    kind: str
    package: str
    version: str
    artifact_digest: str
    config_digest: str
    policy_revision: int
    upstream_plan: str
    upstream_hash: str
    expires_ms: int

    def digest(self):
        raw=json.dumps(asdict(self),sort_keys=True,separators=(",",":")).encode()
        return "sha256:"+hashlib.sha256(raw).hexdigest()

DDL = """
CREATE TABLE IF NOT EXISTS review_operation(
 workspace TEXT NOT NULL, binding TEXT NOT NULL, request_id TEXT NOT NULL,
 digest TEXT NOT NULL, phase TEXT NOT NULL, revision INTEGER NOT NULL,
 host TEXT NOT NULL, profile TEXT NOT NULL, scope TEXT NOT NULL,
 PRIMARY KEY(workspace,binding,request_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS live_target ON review_operation(workspace,host,profile,scope)
 WHERE phase IN ('STARTED','UNKNOWN','APPLIED','REPAIR_REQUIRED');
CREATE TABLE IF NOT EXISTS review_event(
 workspace TEXT NOT NULL, binding TEXT NOT NULL, request_id TEXT NOT NULL,
 revision INTEGER NOT NULL, phase TEXT NOT NULL,
 PRIMARY KEY(workspace,binding,request_id,revision)
);
"""
EDGES={
 "PREVIEW":{"APPROVED","DECLINED","EXPIRED"},
 "APPROVED":{"STARTED","DECLINED","EXPIRED"},
 "STARTED":{"UNKNOWN","APPLIED","FAILED"},
 "UNKNOWN":{"APPLIED","FAILED"},
 "APPLIED":{"VERIFIED","REPAIR_REQUIRED"},
 "REPAIR_REQUIRED":{"RESTORED"},
}

def move(db, plan, request_id, expected, phase, *, principal, workspace, binding,
         now_ms, authorized, human=False, upstream_approved=False,
         current_digest=None, receipt_digest=None):
    """Inputs for identity and observations come from trusted fixtures in this model."""
    if not authorized or (principal,workspace,binding)!=(plan.actor,plan.workspace,plan.binding):
        raise PermissionError("DENIED")
    if not request_id or not all(asdict(plan).values()) or plan.scope != "USER":
        raise ValueError("INVALID_PLAN")
    if plan.kind != "skill" or plan.host != "opencode":
        raise ValueError("INVALID_KIND")
    key=(workspace,binding,request_id)
    digest=plan.digest()
    db.execute("BEGIN IMMEDIATE")
    try:
        row=db.execute("SELECT digest,phase,revision FROM review_operation WHERE workspace=? AND binding=? AND request_id=?",key).fetchone()
        if row and row[0]!=digest:
            raise ValueError("KEY_REUSE")
        prior=db.execute("SELECT phase FROM review_event WHERE workspace=? AND binding=? AND request_id=? AND revision=?",(*key,expected+1)).fetchone()
        if prior and prior[0]==phase:
            db.rollback()
            return row[1],False
        if (row[2] if row else 0)!=expected:
            raise ValueError("STALE_REVISION")
        if phase not in (EDGES.get(row[1],set()) if row else {"PREVIEW"}):
            raise ValueError("INVALID_TRANSITION")
        if phase in {"PREVIEW","APPROVED","STARTED"} and now_ms>=plan.expires_ms:
            raise ValueError("EXPIRED")
        if phase in {"APPROVED","STARTED"} and current_digest!=digest:
            raise ValueError("REPLAN")
        if phase=="APPROVED" and not human:
            raise PermissionError("OWNER_REQUIRED")
        if phase=="STARTED" and not upstream_approved:
            raise PermissionError("UPSTREAM_APPROVAL_REQUIRED")
        if phase in {"APPLIED","FAILED","VERIFIED","RESTORED"} and receipt_digest!=digest:
            raise ValueError("RECEIPT_MISMATCH")
        db.execute("INSERT INTO review_operation VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT(workspace,binding,request_id) DO UPDATE SET phase=excluded.phase,revision=excluded.revision",(*key,digest,phase,expected+1,plan.host,plan.profile,plan.scope))
        db.execute("INSERT INTO review_event VALUES (?,?,?,?,?)",(*key,expected+1,phase))
        db.commit()
        return phase,phase=="STARTED"
    except BaseException:
        db.rollback()
        raise
