-- Version forty (007-T01): Artifact Conversation origin columns and export
-- receipt table. Additive only. Local destination paths never appear here.
--
-- Wiring note: SCHEMA_VERSION remains 38 until Feature 003 lands reserved
-- sqlite-v39.sql; this file is the allocated immutable DDL for 007 and must not
-- be applied out of order. ConversationOrigin create stays refuse-closed until
-- user_version >= 40. artifact.exported.v1 / export command promotion remains
-- blocked on A-81 owner review (T06).

ALTER TABLE artifacts ADD COLUMN source_conversation_id TEXT;
ALTER TABLE artifacts ADD COLUMN source_message_id TEXT;

-- Both origin columns are set together or left NULL (create transaction fence).
-- SQLite CHECK added via trigger because ADD COLUMN CHECK is limited on older
-- rows; the create path also enforces the pair invariant in Rust.

CREATE TRIGGER guard_artifact_conversation_origin_pair_insert
BEFORE INSERT ON artifacts
WHEN (
  (NEW.source_conversation_id IS NULL) <> (NEW.source_message_id IS NULL)
)
BEGIN
  SELECT RAISE(ABORT, 'ARTIFACT_CONVERSATION_ORIGIN_PAIR_REQUIRED');
END;

CREATE TRIGGER guard_artifact_conversation_origin_pair
BEFORE UPDATE OF source_conversation_id, source_message_id ON artifacts
WHEN (
  (NEW.source_conversation_id IS NULL) <> (NEW.source_message_id IS NULL)
)
BEGIN
  SELECT RAISE(ABORT, 'ARTIFACT_CONVERSATION_ORIGIN_PAIR_REQUIRED');
END;

CREATE INDEX idx_artifacts_conversation_origin
  ON artifacts(workspace_id, source_conversation_id, source_message_id)
  WHERE source_conversation_id IS NOT NULL;

CREATE TABLE artifact_export_receipts (
  export_receipt_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  artifact_id TEXT NOT NULL,
  artifact_version INTEGER NOT NULL CHECK (artifact_version >= 1),
  export_format TEXT NOT NULL,
  transformer_version TEXT NOT NULL,
  destination_class TEXT NOT NULL CHECK (
    destination_class IN ('LOCAL_OWNER_SELECTED_FILE')
  ),
  exported_digest TEXT NOT NULL CHECK (
    length(exported_digest) = 71
    AND substr(exported_digest, 1, 7) = 'sha256:'
    AND substr(exported_digest, 8) NOT GLOB '*[^0-9a-f]*'
  ),
  actor_principal_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  -- Idempotency is principal-scoped via request_dedup; receipt row is the durable
  -- export identity. No local filesystem path column is permitted.
  FOREIGN KEY(artifact_id, artifact_version)
    REFERENCES artifact_versions(artifact_id, version)
);

CREATE INDEX idx_artifact_export_receipts_artifact
  ON artifact_export_receipts(workspace_id, artifact_id, artifact_version, created_at);

CREATE TRIGGER artifact_export_receipts_workspace_match
BEFORE INSERT ON artifact_export_receipts
WHEN NOT EXISTS (
  SELECT 1 FROM artifacts
  WHERE artifact_id = NEW.artifact_id AND workspace_id = NEW.workspace_id
)
BEGIN
  SELECT RAISE(ABORT, 'ARTIFACT_EXPORT_RECEIPT_WORKSPACE_MISMATCH');
END;

CREATE TRIGGER artifact_export_receipts_immutable
BEFORE UPDATE ON artifact_export_receipts
BEGIN
  SELECT RAISE(ABORT, 'ARTIFACT_EXPORT_RECEIPT_IMMUTABLE');
END;

CREATE TRIGGER artifact_export_receipts_no_delete
BEFORE DELETE ON artifact_export_receipts
BEGIN
  SELECT RAISE(ABORT, 'ARTIFACT_EXPORT_RECEIPT_NO_DELETE');
END;
