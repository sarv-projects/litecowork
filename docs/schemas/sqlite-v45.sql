-- Version forty-five adds Feature 014 conversation search storage
-- (014-T04). Only HMAC term tokens are stored, never plaintext terms or
-- message text; snippets are read from committed message rows at query time.

CREATE TABLE conversation_search_terms (
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  conversation_id TEXT NOT NULL REFERENCES conversations(conversation_id),
  message_id TEXT NOT NULL DEFAULT '',
  token_key_version INTEGER NOT NULL CHECK (token_key_version >= 1),
  term_token TEXT NOT NULL,
  PRIMARY KEY(workspace_id, conversation_id, message_id, term_token)
);

CREATE INDEX idx_conversation_search_terms_token
  ON conversation_search_terms(workspace_id, token_key_version, term_token);

CREATE INDEX idx_conversation_search_terms_message
  ON conversation_search_terms(message_id);

CREATE INDEX idx_conversation_search_terms_conversation_message
  ON conversation_search_terms(conversation_id, message_id);

CREATE TABLE conversation_search_index_state (
  workspace_id TEXT PRIMARY KEY REFERENCES workspaces(workspace_id),
  state TEXT NOT NULL CHECK (state IN ('BUILDING', 'READY')),
  updated_at TEXT NOT NULL
);
