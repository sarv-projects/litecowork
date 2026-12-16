-- Version forty-one (005-T10 / P0-06): authoritative pending plan proposals.
-- Replaces the Runtime-local JSON proposal file: the staged proposal lives in
-- the same SQLite database as PlanRevision acceptance, so Accept can
-- compare-and-consume it inside the acceptance IMMEDIATE transaction.
-- Additive only. One row per (workspace, task); STAGED -> CONSUMED exactly
-- once. Rows are Runtime-incarnation-bound and excluded from Workspace
-- backup (see storage-core BACKUP_EXCLUDED_TABLES).

CREATE TABLE pending_plan_proposals (
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  runtime_id TEXT NOT NULL,
  runtime_incarnation_id TEXT NOT NULL,
  agent_session_id TEXT NOT NULL,
  task_spec_revision INTEGER NOT NULL CHECK (task_spec_revision >= 1),
  proposal_digest TEXT NOT NULL CHECK (
    length(proposal_digest) = 71
    AND substr(proposal_digest, 1, 7) = 'sha256:'
    AND substr(proposal_digest, 8) NOT GLOB '*[^0-9a-f]*'
  ),
  steps_json TEXT NOT NULL,
  observed_at_ms INTEGER NOT NULL,
  expires_at_ms INTEGER NOT NULL CHECK (expires_at_ms > observed_at_ms),
  status TEXT NOT NULL CHECK (status IN ('STAGED', 'CONSUMED')),
  consumed_request_id TEXT,
  consumed_plan_revision INTEGER,
  recorded_at TEXT NOT NULL,
  PRIMARY KEY (workspace_id, task_id)
);

CREATE INDEX idx_pending_plan_proposals_expiry
  ON pending_plan_proposals(expires_at_ms) WHERE status = 'STAGED';

-- The Task must belong to the proposal Workspace (defense in depth behind
-- the Rust transaction checks).
CREATE TRIGGER pending_plan_proposals_workspace_match
BEFORE INSERT ON pending_plan_proposals
WHEN NOT EXISTS (
  SELECT 1 FROM tasks
  WHERE task_id = NEW.task_id AND workspace_id = NEW.workspace_id
)
BEGIN
  SELECT RAISE(ABORT, 'PENDING_PLAN_PROPOSAL_WORKSPACE_MISMATCH');
END;

-- Consumed rows are immutable evidence: the only legal UPDATE is the
-- one-way STAGED -> CONSUMED transition stamped by acceptance.
CREATE TRIGGER pending_plan_proposals_consume_only
BEFORE UPDATE ON pending_plan_proposals
WHEN NOT (
  OLD.status = 'STAGED' AND NEW.status = 'CONSUMED'
  AND NEW.workspace_id = OLD.workspace_id
  AND NEW.task_id = OLD.task_id
  AND NEW.runtime_id = OLD.runtime_id
  AND NEW.runtime_incarnation_id = OLD.runtime_incarnation_id
  AND NEW.agent_session_id = OLD.agent_session_id
  AND NEW.task_spec_revision = OLD.task_spec_revision
  AND NEW.proposal_digest = OLD.proposal_digest
  AND NEW.steps_json = OLD.steps_json
  AND NEW.observed_at_ms = OLD.observed_at_ms
  AND NEW.expires_at_ms = OLD.expires_at_ms
  AND NEW.recorded_at = OLD.recorded_at
)
BEGIN
  SELECT RAISE(ABORT, 'PENDING_PLAN_PROPOSAL_IMMUTABLE');
END;

CREATE TRIGGER pending_plan_proposals_no_delete
BEFORE DELETE ON pending_plan_proposals
BEGIN
  SELECT RAISE(ABORT, 'PENDING_PLAN_PROPOSAL_NO_DELETE');
END;
