-- Version forty-four adds Feature 014 conversation purge storage
-- (014-T06 reconciler). The tombstone (014-T05) seals DELETION_PENDING;
-- these tables record the sealed purge plan and one receipt per target.
-- Receipts carry ids only, never conversation content.

CREATE TABLE conversation_purge_plans (
  plan_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  conversation_id TEXT NOT NULL REFERENCES conversations(conversation_id),
  sealed_at TEXT NOT NULL,
  target_count INTEGER NOT NULL CHECK (target_count >= 0),
  UNIQUE(conversation_id)
);

CREATE TABLE conversation_purge_receipts (
  plan_id TEXT NOT NULL REFERENCES conversation_purge_plans(plan_id),
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  target_kind TEXT NOT NULL CHECK (target_kind IN ('MESSAGE', 'TURN', 'USER_REQUEST', 'RICH_PRESENTATION', 'DEDUP_RECEIPT', 'CHANNEL_THREAD_MAPPING', 'SNAPSHOT_BLOB')),
  target_id TEXT NOT NULL,
  target_ref TEXT,
  state TEXT NOT NULL DEFAULT 'PENDING' CHECK (state IN ('PENDING', 'ACKNOWLEDGED')),
  acknowledged_at TEXT,
  PRIMARY KEY(plan_id, target_kind, target_id)
);

CREATE INDEX idx_conversation_purge_receipts_pending
  ON conversation_purge_receipts(plan_id, state);

CREATE INDEX idx_conversation_history_state_deletion_pending
  ON conversation_history_state(status, workspace_id);
