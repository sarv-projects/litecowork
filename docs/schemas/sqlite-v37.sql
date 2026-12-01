-- Version thirty-seven rebuilds connections for REVOKED + remote_revocation and
-- adds private auth_attempts for device-auth / token-refresh custody staging.
-- Applied with foreign_keys disabled (see migrate_connection_auth_attempts).
-- Opaque SecretRef IDs only; never device codes, user codes, or token bytes.

CREATE TABLE connections_v37 (
  connection_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  external_provider_ref TEXT NOT NULL,
  account_ref TEXT,
  secret_refs_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL CHECK (status IN (
    'CONNECTING',
    'CONNECTED',
    'DEGRADED',
    'REAUTH_REQUIRED',
    'DISCONNECTED',
    'REVOKED'
  )),
  remote_revocation TEXT NOT NULL DEFAULT 'NOT_ATTEMPTED' CHECK (
    remote_revocation IN ('CONFIRMED', 'OWNER_ACTION_REQUIRED', 'NOT_ATTEMPTED')
  ),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1
);

INSERT INTO connections_v37 (
  connection_id,
  workspace_id,
  external_provider_ref,
  account_ref,
  secret_refs_json,
  status,
  remote_revocation,
  created_at,
  updated_at,
  version
)
SELECT
  connection_id,
  workspace_id,
  external_provider_ref,
  account_ref,
  secret_refs_json,
  status,
  'NOT_ATTEMPTED',
  created_at,
  updated_at,
  version
FROM connections;

DROP TABLE connections;
ALTER TABLE connections_v37 RENAME TO connections;

CREATE INDEX idx_connections_workspace_status
  ON connections(workspace_id, status, connection_id);

CREATE TABLE auth_attempts (
  auth_attempt_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE RESTRICT,
  principal_id TEXT NOT NULL CHECK(length(trim(principal_id)) BETWEEN 1 AND 512),
  provider_ref TEXT NOT NULL CHECK(length(trim(provider_ref)) BETWEEN 1 AND 512),
  purpose TEXT NOT NULL CHECK(purpose IN ('DEVICE_AUTH', 'TOKEN_REFRESH')),
  connection_id TEXT REFERENCES connections(connection_id) ON DELETE RESTRICT,
  state TEXT NOT NULL CHECK(state IN (
    'PENDING',
    'TOKEN_CUSTODY_PENDING',
    'SUCCEEDED',
    'CLEANUP_PENDING',
    'FAILED',
    'CANCELLED',
    'DENIED',
    'EXPIRED'
  )),
  expires_at TEXT NOT NULL CHECK(length(trim(expires_at)) BETWEEN 1 AND 64),
  version INTEGER NOT NULL DEFAULT 1 CHECK(version >= 1),
  request_id TEXT NOT NULL CHECK(length(trim(request_id)) BETWEEN 1 AND 200),
  correlation_json TEXT NOT NULL DEFAULT '{}' CHECK(
    length(correlation_json) BETWEEN 2 AND 4096
    AND json_valid(correlation_json)
  ),
  access_secret_ref_id TEXT CHECK(
    access_secret_ref_id IS NULL
    OR (
      length(access_secret_ref_id) = 71
      AND substr(access_secret_ref_id, 1, 7) = 'secret_'
      AND substr(access_secret_ref_id, 8) NOT GLOB '*[^0-9a-f]*'
    )
  ),
  refresh_secret_ref_id TEXT CHECK(
    refresh_secret_ref_id IS NULL
    OR (
      length(refresh_secret_ref_id) = 71
      AND substr(refresh_secret_ref_id, 1, 7) = 'secret_'
      AND substr(refresh_secret_ref_id, 8) NOT GLOB '*[^0-9a-f]*'
    )
  ),
  created_at TEXT NOT NULL CHECK(length(trim(created_at)) BETWEEN 1 AND 64),
  updated_at TEXT NOT NULL CHECK(length(trim(updated_at)) BETWEEN 1 AND 64),
  UNIQUE(workspace_id, request_id),
  CHECK(
    (state = 'PENDING'
      AND access_secret_ref_id IS NULL
      AND refresh_secret_ref_id IS NULL)
    OR (state = 'TOKEN_CUSTODY_PENDING'
      AND access_secret_ref_id IS NOT NULL
      AND refresh_secret_ref_id IS NOT NULL)
    OR (state = 'CLEANUP_PENDING'
      AND access_secret_ref_id IS NOT NULL
      AND refresh_secret_ref_id IS NOT NULL)
    OR (state IN ('SUCCEEDED', 'FAILED', 'CANCELLED', 'DENIED', 'EXPIRED'))
  ),
  CHECK(
    purpose <> 'TOKEN_REFRESH'
    OR connection_id IS NOT NULL
  )
);

CREATE INDEX idx_auth_attempts_workspace_state
  ON auth_attempts(workspace_id, state, expires_at);

CREATE INDEX idx_auth_attempts_cleanup
  ON auth_attempts(state, updated_at)
  WHERE state IN ('TOKEN_CUSTODY_PENDING', 'CLEANUP_PENDING');

-- Identity, version and delete guards follow the sqlite-v13 Environment pattern:
-- creation pins identity; version fences every mutation; rows are never deleted.
CREATE TRIGGER auth_attempt_initial_version_guard
BEFORE INSERT ON auth_attempts
WHEN NEW.version <> 1
BEGIN
  SELECT RAISE(ABORT, 'AUTH_ATTEMPT_INITIAL_VERSION_INVALID');
END;

CREATE TRIGGER auth_attempt_version_guard
BEFORE UPDATE ON auth_attempts
WHEN NEW.version <> OLD.version + 1
BEGIN
  SELECT RAISE(ABORT, 'AUTH_ATTEMPT_VERSION_INVALID');
END;

CREATE TRIGGER auth_attempt_identity_immutable
BEFORE UPDATE ON auth_attempts
WHEN NEW.auth_attempt_id IS NOT OLD.auth_attempt_id
  OR NEW.workspace_id IS NOT OLD.workspace_id
  OR NEW.principal_id IS NOT OLD.principal_id
  OR NEW.provider_ref IS NOT OLD.provider_ref
  OR NEW.purpose IS NOT OLD.purpose
  OR NEW.request_id IS NOT OLD.request_id
  OR NEW.created_at IS NOT OLD.created_at
BEGIN
  SELECT RAISE(ABORT, 'AUTH_ATTEMPT_IDENTITY_IMMUTABLE');
END;

CREATE TRIGGER auth_attempt_no_delete
BEFORE DELETE ON auth_attempts
BEGIN
  SELECT RAISE(ABORT, 'AUTH_ATTEMPT_DELETE_UNSUPPORTED');
END;
