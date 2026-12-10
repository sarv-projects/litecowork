-- Version thirty-nine (Feature 003): Immutable retrieval_receipts and
-- context_attachments tables. Additive only.
--
-- Design decisions implemented:
-- - A-69 (nullable provenance): context_attachments.root_id is NULL for
--   uploaded Resources; context_attachments.retrieval_receipt_id is NULL for
--   explicit @-references (FK to retrieval_receipts when non-null).
-- - A-65 (co-atomic Turn admission): turn_id is NOT NULL and references
--   conversation_turns(conversation_id, turn_id) within the same Workspace.

CREATE TABLE retrieval_receipts (
  retrieval_receipt_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  conversation_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  query_digest TEXT NOT NULL CHECK (
    length(query_digest) = 71
    AND substr(query_digest, 1, 7) = 'sha256:'
    AND substr(query_digest, 8) NOT GLOB '*[^0-9a-f]*'
  ),
  provider_id TEXT NOT NULL CHECK (length(trim(provider_id)) > 0),
  cited_revisions_json TEXT NOT NULL DEFAULT '[]' CHECK (
    json_valid(cited_revisions_json)
    AND json_type(cited_revisions_json) = 'array'
  ),
  outcome TEXT NOT NULL CHECK (
    outcome IN ('GROUNDED', 'INSUFFICIENT_EVIDENCE', 'PROVIDER_UNAVAILABLE')
  ),
  created_at TEXT NOT NULL,
  idempotency_key TEXT NOT NULL CHECK (length(trim(idempotency_key)) > 0),
  UNIQUE(workspace_id, idempotency_key),
  UNIQUE(workspace_id, retrieval_receipt_id),
  FOREIGN KEY(workspace_id, conversation_id)
    REFERENCES conversations(workspace_id, conversation_id),
  FOREIGN KEY(conversation_id, turn_id)
    REFERENCES conversation_turns(conversation_id, turn_id)
);

CREATE INDEX idx_retrieval_receipts_turn
  ON retrieval_receipts(workspace_id, conversation_id, turn_id, created_at);

CREATE TRIGGER retrieval_receipts_immutable
BEFORE UPDATE ON retrieval_receipts
BEGIN
  SELECT RAISE(ABORT, 'RETRIEVAL_RECEIPT_IMMUTABLE');
END;

CREATE TRIGGER retrieval_receipts_no_delete
BEFORE DELETE ON retrieval_receipts
BEGIN
  SELECT RAISE(ABORT, 'RETRIEVAL_RECEIPT_NO_DELETE');
END;

CREATE TABLE context_attachments (
  context_attachment_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  conversation_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  resource_id TEXT NOT NULL,
  resource_revision_id TEXT NOT NULL,
  content_digest TEXT NOT NULL CHECK (
    length(content_digest) = 71
    AND substr(content_digest, 1, 7) = 'sha256:'
    AND substr(content_digest, 8) NOT GLOB '*[^0-9a-f]*'
  ),
  root_id TEXT,
  retrieval_receipt_id TEXT REFERENCES retrieval_receipts(retrieval_receipt_id),
  created_at TEXT NOT NULL,
  idempotency_key TEXT NOT NULL CHECK (length(trim(idempotency_key)) > 0),
  UNIQUE(workspace_id, idempotency_key),
  FOREIGN KEY(workspace_id, conversation_id)
    REFERENCES conversations(workspace_id, conversation_id),
  FOREIGN KEY(conversation_id, turn_id)
    REFERENCES conversation_turns(conversation_id, turn_id),
  FOREIGN KEY(workspace_id, resource_id)
    REFERENCES resources(workspace_id, resource_id),
  FOREIGN KEY(resource_id, resource_revision_id)
    REFERENCES resource_revisions(resource_id, resource_revision_id),
  FOREIGN KEY(workspace_id, root_id)
    REFERENCES workspace_roots(workspace_id, workspace_root_id),
  FOREIGN KEY(workspace_id, retrieval_receipt_id)
    REFERENCES retrieval_receipts(workspace_id, retrieval_receipt_id)
);

CREATE INDEX idx_context_attachments_turn
  ON context_attachments(workspace_id, conversation_id, turn_id, created_at);

CREATE INDEX idx_context_attachments_resource
  ON context_attachments(workspace_id, resource_id, resource_revision_id);

CREATE INDEX idx_context_attachments_receipt
  ON context_attachments(workspace_id, retrieval_receipt_id)
  WHERE retrieval_receipt_id IS NOT NULL;

CREATE TRIGGER context_attachments_immutable
BEFORE UPDATE ON context_attachments
BEGIN
  SELECT RAISE(ABORT, 'CONTEXT_ATTACHMENT_IMMUTABLE');
END;

CREATE TRIGGER context_attachments_no_delete
BEFORE DELETE ON context_attachments
BEGIN
  SELECT RAISE(ABORT, 'CONTEXT_ATTACHMENT_NO_DELETE');
END;
