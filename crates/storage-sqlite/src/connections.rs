//! Connection and AuthAttempt storage for Feature 006 (006-T01/T05).
//!
//! AuthAttempt rows stage opaque SecretRef IDs only. Device codes and token
//! bytes never enter SQLite.

use super::*;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::sync::mpsc;
use storage_core::StoreError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthAttemptPurpose {
    DeviceAuth,
    TokenRefresh,
}

impl AuthAttemptPurpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::DeviceAuth => "DEVICE_AUTH",
            Self::TokenRefresh => "TOKEN_REFRESH",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthAttemptState {
    Pending,
    TokenCustodyPending,
    Succeeded,
    CleanupPending,
    Failed,
    Cancelled,
    Denied,
    Expired,
}

impl AuthAttemptState {
    fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "PENDING" => Ok(Self::Pending),
            "TOKEN_CUSTODY_PENDING" => Ok(Self::TokenCustodyPending),
            "SUCCEEDED" => Ok(Self::Succeeded),
            "CLEANUP_PENDING" => Ok(Self::CleanupPending),
            "FAILED" => Ok(Self::Failed),
            "CANCELLED" => Ok(Self::Cancelled),
            "DENIED" => Ok(Self::Denied),
            "EXPIRED" => Ok(Self::Expired),
            _ => Err(StoreError::CorruptSchema(format!(
                "unknown AuthAttempt state {value}"
            ))),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthAttemptRecord {
    pub auth_attempt_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub provider_ref: String,
    pub purpose: AuthAttemptPurpose,
    pub connection_id: Option<String>,
    pub state: AuthAttemptState,
    pub expires_at: String,
    pub version: u64,
    pub request_id: String,
    pub access_secret_ref_id: Option<String>,
    pub refresh_secret_ref_id: Option<String>,
}

#[derive(Clone)]
pub struct SqliteConnectionStore {
    store: SqliteWorkspaceStore,
}

impl SqliteConnectionStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self { store }
    }

    fn run_connection<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let (reply, receive) = mpsc::channel();
        self.store.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply.send(operation(connection));
                }),
            },
            receive,
        )
    }

    pub fn insert_pending_device_auth(
        &self,
        record: AuthAttemptRecord,
    ) -> Result<AuthAttemptRecord, StoreError> {
        if record.purpose != AuthAttemptPurpose::DeviceAuth
            || record.state != AuthAttemptState::Pending
            || record.connection_id.is_some()
            || record.access_secret_ref_id.is_some()
            || record.refresh_secret_ref_id.is_some()
            || record.version != 1
        {
            return Err(StoreError::Invalid(
                "device-auth AuthAttempt must start PENDING at version 1 without secret refs"
                    .to_owned(),
            ));
        }
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            transaction
                .execute(
                    "INSERT INTO auth_attempts(
                        auth_attempt_id, workspace_id, principal_id, provider_ref, purpose,
                        connection_id, state, expires_at, version, request_id, correlation_json,
                        access_secret_ref_id, refresh_secret_ref_id, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, 'PENDING', ?6, 1, ?7, '{}', NULL, NULL,
                               strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                               strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
                    params![
                        record.auth_attempt_id,
                        record.workspace_id,
                        record.principal_id,
                        record.provider_ref,
                        record.purpose.as_str(),
                        record.expires_at,
                        record.request_id,
                    ],
                )
                .map_err(map_database_error)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    pub fn cancel_device_auth(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
    ) -> Result<AuthAttemptRecord, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let auth_attempt_id = auth_attempt_id.to_owned();
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let current: Option<(i64, String)> = transaction
                .query_row(
                    "SELECT version, state FROM auth_attempts
                     WHERE workspace_id = ?1 AND auth_attempt_id = ?2",
                    params![workspace_id, auth_attempt_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((version, state)) = current else {
                return Err(StoreError::NotFound);
            };
            if version as u64 != expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: Some(version as u64),
                });
            }
            let state = AuthAttemptState::parse(&state)?;
            if !matches!(
                state,
                AuthAttemptState::Pending | AuthAttemptState::TokenCustodyPending
            ) {
                return Err(StoreError::Invalid(
                    "only PENDING or TOKEN_CUSTODY_PENDING AuthAttempts can be cancelled"
                        .to_owned(),
                ));
            }
            let next_version = expected_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("AuthAttempt version overflow".to_owned()))?;
            let updated = transaction
                .execute(
                    "UPDATE auth_attempts
                     SET state = 'CANCELLED', version = ?1,
                         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                         access_secret_ref_id = NULL, refresh_secret_ref_id = NULL
                     WHERE workspace_id = ?2 AND auth_attempt_id = ?3 AND version = ?4",
                    params![
                        next_version as i64,
                        workspace_id,
                        auth_attempt_id,
                        expected_version as i64
                    ],
                )
                .map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: None,
                });
            }
            let record = load_auth_attempt(&transaction, &workspace_id, &auth_attempt_id)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    pub fn count_connections(&self, workspace_id: &str) -> Result<u64, StoreError> {
        let workspace_id = workspace_id.to_owned();
        self.run_connection(move |connection| {
            let count: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM connections WHERE workspace_id = ?1",
                    params![workspace_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            Ok(count as u64)
        })
    }

    /// PENDING → TOKEN_CUSTODY_PENDING with preallocated opaque SecretRef IDs only.
    pub fn stage_token_custody_pending(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
        access_secret_ref_id: &str,
        refresh_secret_ref_id: &str,
    ) -> Result<AuthAttemptRecord, StoreError> {
        validate_opaque_secret_ref_id(access_secret_ref_id)?;
        validate_opaque_secret_ref_id(refresh_secret_ref_id)?;
        if access_secret_ref_id == refresh_secret_ref_id {
            return Err(StoreError::Invalid(
                "access and refresh SecretRef IDs must differ".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let auth_attempt_id = auth_attempt_id.to_owned();
        let access_secret_ref_id = access_secret_ref_id.to_owned();
        let refresh_secret_ref_id = refresh_secret_ref_id.to_owned();
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let current: Option<(i64, String)> = transaction
                .query_row(
                    "SELECT version, state FROM auth_attempts
                     WHERE workspace_id = ?1 AND auth_attempt_id = ?2",
                    params![workspace_id, auth_attempt_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((version, state)) = current else {
                return Err(StoreError::NotFound);
            };
            if version as u64 != expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: Some(version as u64),
                });
            }
            if AuthAttemptState::parse(&state)? != AuthAttemptState::Pending {
                return Err(StoreError::Invalid(
                    "only PENDING AuthAttempts can enter TOKEN_CUSTODY_PENDING".to_owned(),
                ));
            }
            let next_version = expected_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("AuthAttempt version overflow".to_owned()))?;
            let updated = transaction
                .execute(
                    "UPDATE auth_attempts
                     SET state = 'TOKEN_CUSTODY_PENDING', version = ?1,
                         access_secret_ref_id = ?2, refresh_secret_ref_id = ?3,
                         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                     WHERE workspace_id = ?4 AND auth_attempt_id = ?5 AND version = ?6",
                    params![
                        next_version as i64,
                        access_secret_ref_id,
                        refresh_secret_ref_id,
                        workspace_id,
                        auth_attempt_id,
                        expected_version as i64
                    ],
                )
                .map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: None,
                });
            }
            let record = load_auth_attempt(&transaction, &workspace_id, &auth_attempt_id)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    /// One transaction: insert CONNECTED Connection and mark AuthAttempt SUCCEEDED.
    /// Caller must have already written SecretStore bytes at the staged refs.
    pub fn commit_connected_device_auth(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
        connection_id: &str,
        account_ref: Option<&str>,
    ) -> Result<(AuthAttemptRecord, u64), StoreError> {
        let workspace_id = workspace_id.to_owned();
        let auth_attempt_id = auth_attempt_id.to_owned();
        let connection_id = connection_id.to_owned();
        let account_ref = account_ref.map(str::to_owned);
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let current: Option<(i64, String, Option<String>, Option<String>)> = transaction
                .query_row(
                    "SELECT version, state, access_secret_ref_id, refresh_secret_ref_id
                     FROM auth_attempts
                     WHERE workspace_id = ?1 AND auth_attempt_id = ?2",
                    params![workspace_id, auth_attempt_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((version, state, access_ref, refresh_ref)) = current else {
                return Err(StoreError::NotFound);
            };
            if version as u64 != expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: Some(version as u64),
                });
            }
            if AuthAttemptState::parse(&state)? != AuthAttemptState::TokenCustodyPending {
                return Err(StoreError::Invalid(
                    "only TOKEN_CUSTODY_PENDING AuthAttempts can commit CONNECTED".to_owned(),
                ));
            }
            let access_ref = access_ref.ok_or_else(|| {
                StoreError::Invalid("TOKEN_CUSTODY_PENDING missing access SecretRef".to_owned())
            })?;
            let refresh_ref = refresh_ref.ok_or_else(|| {
                StoreError::Invalid("TOKEN_CUSTODY_PENDING missing refresh SecretRef".to_owned())
            })?;
            let secret_refs_json = serde_json::json!([
                {"secret_ref_id": access_ref, "kind": "access"},
                {"secret_ref_id": refresh_ref, "kind": "refresh"}
            ])
            .to_string();
            let now: String = transaction
                .query_row(
                    "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')",
                    [],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            transaction
                .execute(
                    "INSERT INTO connections(
                        connection_id, workspace_id, external_provider_ref, account_ref,
                        secret_refs_json, status, remote_revocation, created_at, updated_at, version
                     ) VALUES (?1, ?2, 'github.app', ?3, ?4, 'CONNECTED', 'NOT_ATTEMPTED', ?5, ?5, 1)",
                    params![
                        connection_id,
                        workspace_id,
                        account_ref,
                        secret_refs_json,
                        now
                    ],
                )
                .map_err(map_database_error)?;
            let next_version = expected_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("AuthAttempt version overflow".to_owned()))?;
            let updated = transaction
                .execute(
                    "UPDATE auth_attempts
                     SET state = 'SUCCEEDED', version = ?1, connection_id = ?2,
                         updated_at = ?3
                     WHERE workspace_id = ?4 AND auth_attempt_id = ?5 AND version = ?6",
                    params![
                        next_version as i64,
                        connection_id,
                        now,
                        workspace_id,
                        auth_attempt_id,
                        expected_version as i64
                    ],
                )
                .map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: None,
                });
            }
            let record = load_auth_attempt(&transaction, &workspace_id, &auth_attempt_id)?;
            transaction.commit().map_err(map_database_error)?;
            Ok((record, 1))
        })
    }

    pub fn connection_status(
        &self,
        workspace_id: &str,
        connection_id: &str,
    ) -> Result<String, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let connection_id = connection_id.to_owned();
        self.run_connection(move |connection| {
            connection
                .query_row(
                    "SELECT status FROM connections
                     WHERE workspace_id = ?1 AND connection_id = ?2",
                    params![workspace_id, connection_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)
        })
    }

    /// Disconnect (local revoke): CAS to `REVOKED`, set `OWNER_ACTION_REQUIRED`, clear
    /// SecretRef IDs from the row, and revoke ACTIVE capability grants whose
    /// `resource_scope_json.connection_id` matches. Returns the projection plus the
    /// SecretRef IDs the caller must delete from the keystore. Exact already-REVOKED
    /// replay with the same version returns the current projection and no secret IDs.
    pub fn disconnect_connection(
        &self,
        workspace_id: &str,
        connection_id: &str,
        expected_version: u64,
    ) -> Result<DisconnectedConnection, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let connection_id = connection_id.to_owned();
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let current: Option<(
                String,
                Option<String>,
                String,
                String,
                String,
                String,
                String,
                i64,
            )> = transaction
                .query_row(
                    "SELECT external_provider_ref, account_ref, secret_refs_json, status,
                            remote_revocation, created_at, updated_at, version
                     FROM connections
                     WHERE workspace_id = ?1 AND connection_id = ?2",
                    params![workspace_id, connection_id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((
                provider_ref,
                account_ref,
                secret_refs_json,
                status,
                remote_revocation,
                created_at,
                updated_at,
                version,
            )) = current
            else {
                return Err(StoreError::NotFound);
            };
            let version = version as u64;
            if version != expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: Some(version),
                });
            }
            if status == "REVOKED" {
                return Ok(DisconnectedConnection {
                    projection: ConnectionProjection {
                        connection_id,
                        workspace_id,
                        external_provider_ref: provider_ref,
                        account_ref,
                        status,
                        remote_revocation,
                        created_at,
                        updated_at,
                        version,
                    },
                    secret_ref_ids: Vec::new(),
                    replayed: true,
                });
            }
            match status.as_str() {
                "CONNECTED" | "DEGRADED" | "REAUTH_REQUIRED" | "DISCONNECTED" | "CONNECTING" => {}
                _ => {
                    return Err(StoreError::Invalid(format!(
                        "Connection status {status} cannot be disconnected"
                    )));
                }
            }
            let secret_ref_ids = parse_connection_secret_ref_ids(&secret_refs_json)?;
            let next_version = version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("Connection version overflow".to_owned()))?;
            let now: String = transaction
                .query_row(
                    "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')",
                    [],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            let updated = transaction
                .execute(
                    "UPDATE connections
                     SET status = 'REVOKED',
                         remote_revocation = 'OWNER_ACTION_REQUIRED',
                         secret_refs_json = '[]',
                         updated_at = ?1,
                         version = ?2
                     WHERE workspace_id = ?3 AND connection_id = ?4 AND version = ?5",
                    params![
                        now,
                        next_version as i64,
                        workspace_id,
                        connection_id,
                        version as i64
                    ],
                )
                .map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: None,
                });
            }
            // Best-effort grant fence: connector grants that bind this Connection in
            // resource_scope lose ACTIVE authority in the same transaction.
            transaction
                .execute(
                    "UPDATE capability_grants
                     SET status = 'REVOKED', version = version + 1
                     WHERE status = 'ACTIVE'
                       AND json_extract(resource_scope_json, '$.connection_id') = ?1
                       AND (
                         json_extract(resource_scope_json, '$.workspace_id') = ?2
                         OR EXISTS (
                           SELECT 1 FROM tasks t
                           WHERE t.task_id = capability_grants.task_id
                             AND t.workspace_id = ?2
                         )
                         OR EXISTS (
                           SELECT 1 FROM conversations c
                           WHERE c.conversation_id = capability_grants.conversation_id
                             AND c.workspace_id = ?2
                         )
                       )",
                    params![connection_id, workspace_id],
                )
                .map_err(map_database_error)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(DisconnectedConnection {
                projection: ConnectionProjection {
                    connection_id,
                    workspace_id,
                    external_provider_ref: provider_ref,
                    account_ref,
                    status: "REVOKED".to_owned(),
                    remote_revocation: "OWNER_ACTION_REQUIRED".to_owned(),
                    created_at,
                    updated_at: now,
                    version: next_version,
                },
                secret_ref_ids,
                replayed: false,
            })
        })
    }

    /// Load an ACTIVE connector read grant for the exact Connection and repository.
    ///
    /// Grants are distinct from CONNECTED status. Matching uses
    /// `resource_scope_json.connection_id` / `repository_owner` / `repository_name`
    /// and requires `github.issues.read` in `allowed_operations_json`. Expired
    /// grants are ignored. Never returns SecretRef IDs.
    pub fn find_active_connector_read_grant(
        &self,
        workspace_id: &str,
        connection_id: &str,
        repository_owner: &str,
        repository_name: &str,
        at: &str,
    ) -> Result<Option<StoredConnectorReadGrant>, StoreError> {
        if workspace_id.trim().is_empty()
            || connection_id.trim().is_empty()
            || repository_owner.trim().is_empty()
            || repository_name.trim().is_empty()
            || at.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "connector read grant lookup identity is invalid".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let connection_id = connection_id.to_owned();
        let repository_owner = repository_owner.to_owned();
        let repository_name = repository_name.to_owned();
        let at = at.to_owned();
        self.run_connection(move |connection| {
            // Confirm the Connection is in this Workspace before consulting grants.
            let owned: bool = connection
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM connections
                         WHERE workspace_id = ?1 AND connection_id = ?2
                     )",
                    params![workspace_id, connection_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !owned {
                return Ok(None);
            }
            let row: Option<(
                String,
                String,
                Option<String>,
                Option<String>,
                String,
                String,
                Option<String>,
            )> = connection
                .query_row(
                    "SELECT capability_grant_id, scope_kind, conversation_id, task_id,
                            capability_ref_json, resource_scope_json, expires_at
                     FROM capability_grants
                     WHERE status = 'ACTIVE'
                       AND scope_kind IN ('CONVERSATION', 'TASK_PLANNING')
                       AND json_extract(resource_scope_json, '$.connection_id') = ?1
                       AND json_extract(resource_scope_json, '$.repository_owner') = ?2
                       AND json_extract(resource_scope_json, '$.repository_name') = ?3
                       AND EXISTS (
                             SELECT 1 FROM json_each(allowed_operations_json)
                             WHERE value = 'github.issues.read'
                       )
                       AND (expires_at IS NULL OR expires_at > ?4)
                     ORDER BY created_at DESC, capability_grant_id DESC
                     LIMIT 1",
                    params![connection_id, repository_owner, repository_name, at],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((
                capability_grant_id,
                scope_kind,
                conversation_id,
                task_id,
                capability_ref_json,
                scope_json,
                expires_at,
            )) = row
            else {
                return Ok(None);
            };
            let scope: serde_json::Value = serde_json::from_str(&scope_json).map_err(|_| {
                StoreError::Integrity("connector grant resource_scope is invalid JSON".into())
            })?;
            let owner = scope
                .get("repository_owner")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let name = scope
                .get("repository_name")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let scoped_connection = scope
                .get("connection_id")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            if scoped_connection != connection_id || owner.is_empty() || name.is_empty() {
                return Err(StoreError::Integrity(
                    "connector grant resource_scope is incomplete".into(),
                ));
            }
            if capability_grant_id.trim().is_empty()
                || capability_ref_json.trim().is_empty()
                || !(scope_kind == "CONVERSATION" || scope_kind == "TASK_PLANNING")
            {
                return Err(StoreError::Integrity(
                    "connector grant scope identity is incomplete".into(),
                ));
            }
            Ok(Some(StoredConnectorReadGrant {
                capability_grant_id,
                scope_kind,
                conversation_id,
                task_id,
                capability_ref_json,
                connection_id: scoped_connection.to_owned(),
                operation_id: "github.issues.read".to_owned(),
                repository_owner: owner.to_owned(),
                repository_name: name.to_owned(),
                expires_at: expires_at.unwrap_or_else(|| "9999-12-31T23:59:59Z".to_owned()),
            }))
        })
    }

    /// Owner-issued ACTIVE connector read grant for golden-read.
    ///
    /// Distinct from CONNECTED status. Requires a CONNECTED Connection in the
    /// Workspace and a Conversation in that Workspace. Never writes SecretRefs.
    /// Idempotent on exact `(request_id, connection, repo, conversation)` via
    /// matching `granted_by_json.request_id` when present.
    pub fn issue_connector_read_grant(
        &self,
        workspace_id: &str,
        owner_principal_id: &str,
        connection_id: &str,
        conversation_id: &str,
        repository_owner: &str,
        repository_name: &str,
        request_id: &str,
        capability_grant_id: &str,
        expires_at: &str,
        created_at: &str,
    ) -> Result<StoredConnectorReadGrant, StoreError> {
        if [
            workspace_id,
            owner_principal_id,
            connection_id,
            conversation_id,
            repository_owner,
            repository_name,
            request_id,
            capability_grant_id,
            expires_at,
            created_at,
        ]
        .iter()
        .any(|value| value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control))
        {
            return Err(StoreError::Invalid(
                "connector read grant issue identity is invalid".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let owner_principal_id = owner_principal_id.to_owned();
        let connection_id = connection_id.to_owned();
        let conversation_id = conversation_id.to_owned();
        let repository_owner = repository_owner.to_owned();
        let repository_name = repository_name.to_owned();
        let request_id = request_id.to_owned();
        let capability_grant_id = capability_grant_id.to_owned();
        let expires_at = expires_at.to_owned();
        let created_at = created_at.to_owned();
        self.run_connection(move |connection| {
            let connected: bool = connection
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM connections
                         WHERE workspace_id = ?1 AND connection_id = ?2 AND status = 'CONNECTED'
                     )",
                    params![workspace_id, connection_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !connected {
                return Err(StoreError::Invalid(
                    "connector read grant requires a CONNECTED Connection".to_owned(),
                ));
            }
            let conversation_ok: bool = connection
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM conversations
                         WHERE workspace_id = ?1 AND conversation_id = ?2
                     )",
                    params![workspace_id, conversation_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !conversation_ok {
                return Err(StoreError::Invalid(
                    "connector read grant requires a Conversation in this Workspace".to_owned(),
                ));
            }
            // Exact request replay: same request_id + connection + repo + conversation.
            if let Some(existing) = connection
                .query_row(
                    "SELECT capability_grant_id, capability_ref_json, resource_scope_json, expires_at
                     FROM capability_grants
                     WHERE status = 'ACTIVE'
                       AND scope_kind = 'CONVERSATION'
                       AND conversation_id = ?1
                       AND json_extract(resource_scope_json, '$.connection_id') = ?2
                       AND json_extract(resource_scope_json, '$.repository_owner') = ?3
                       AND json_extract(resource_scope_json, '$.repository_name') = ?4
                       AND json_extract(granted_by_json, '$.request_id') = ?5
                     LIMIT 1",
                    params![
                        conversation_id,
                        connection_id,
                        repository_owner,
                        repository_name,
                        request_id
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_database_error)?
            {
                return Ok(StoredConnectorReadGrant {
                    capability_grant_id: existing.0,
                    scope_kind: "CONVERSATION".to_owned(),
                    conversation_id: Some(conversation_id),
                    task_id: None,
                    capability_ref_json: existing.1,
                    connection_id,
                    operation_id: "github.issues.read".to_owned(),
                    repository_owner,
                    repository_name,
                    expires_at: existing
                        .3
                        .unwrap_or_else(|| "9999-12-31T23:59:59Z".to_owned()),
                });
            }
            let capability_ref_json = serde_json::json!({
                "kind": "CONNECTOR",
                "connection_id": connection_id,
            })
            .to_string();
            let resource_scope_json = serde_json::json!({
                "connection_id": connection_id,
                "repository_owner": repository_owner,
                "repository_name": repository_name,
            })
            .to_string();
            let granted_by_json = serde_json::json!({
                "kind": "USER",
                "principal_id": owner_principal_id,
                "request_id": request_id,
            })
            .to_string();
            let inserted = connection
                .execute(
                    "INSERT INTO capability_grants(
                        capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                        capability_ref_json, allowed_operations_json, resource_scope_json,
                        secret_refs_json, granted_by_json, expires_at, status, created_at, version
                     ) VALUES (
                        ?1, 'CONVERSATION', ?2, NULL, NULL,
                        ?3, '[\"github.issues.read\"]', ?4,
                        '[]', ?5, ?6, 'ACTIVE', ?7, 1
                     )",
                    params![
                        capability_grant_id,
                        conversation_id,
                        capability_ref_json,
                        resource_scope_json,
                        granted_by_json,
                        expires_at,
                        created_at
                    ],
                )
                .map_err(map_database_error)?;
            if inserted != 1 {
                return Err(StoreError::Integrity(
                    "connector read grant insert did not commit exactly one row".into(),
                ));
            }
            Ok(StoredConnectorReadGrant {
                capability_grant_id,
                scope_kind: "CONVERSATION".to_owned(),
                conversation_id: Some(conversation_id),
                task_id: None,
                capability_ref_json,
                connection_id,
                operation_id: "github.issues.read".to_owned(),
                repository_owner,
                repository_name,
                expires_at,
            })
        })
    }

    /// Issue an ACTIVE attempt-scoped connector write grant.
    ///
    /// Requires a CONNECTED Connection and an existing Attempt in the
    /// Workspace. Idempotent on exact `(request_id, connection, repo, attempt)`.
    pub fn issue_connector_write_grant(
        &self,
        workspace_id: &str,
        owner_principal_id: &str,
        connection_id: &str,
        task_id: &str,
        attempt_id: &str,
        repository_owner: &str,
        repository_name: &str,
        request_id: &str,
        capability_grant_id: &str,
        expires_at: &str,
        created_at: &str,
    ) -> Result<StoredConnectorWriteGrant, StoreError> {
        if [
            workspace_id,
            owner_principal_id,
            connection_id,
            task_id,
            attempt_id,
            repository_owner,
            repository_name,
            request_id,
            capability_grant_id,
            expires_at,
            created_at,
        ]
        .iter()
        .any(|value| value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control))
        {
            return Err(StoreError::Invalid(
                "connector write grant issue identity is invalid".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let owner_principal_id = owner_principal_id.to_owned();
        let connection_id = connection_id.to_owned();
        let task_id = task_id.to_owned();
        let attempt_id = attempt_id.to_owned();
        let repository_owner = repository_owner.to_owned();
        let repository_name = repository_name.to_owned();
        let request_id = request_id.to_owned();
        let capability_grant_id = capability_grant_id.to_owned();
        let expires_at = expires_at.to_owned();
        let created_at = created_at.to_owned();
        self.run_connection(move |connection| {
            let connected: bool = connection
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM connections
                         WHERE workspace_id = ?1 AND connection_id = ?2 AND status = 'CONNECTED'
                     )",
                    params![workspace_id, connection_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !connected {
                return Err(StoreError::Invalid(
                    "connector write grant requires a CONNECTED Connection".to_owned(),
                ));
            }
            let attempt_ok: bool = connection
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM attempts a
                         JOIN tasks t ON t.task_id = a.task_id
                         WHERE t.workspace_id = ?1 AND a.task_id = ?2 AND a.attempt_id = ?3
                     )",
                    params![workspace_id, task_id, attempt_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !attempt_ok {
                return Err(StoreError::Invalid(
                    "connector write grant requires an Attempt in this Workspace".to_owned(),
                ));
            }
            if let Some(existing) = connection
                .query_row(
                    "SELECT capability_grant_id, capability_ref_json, expires_at
                     FROM capability_grants
                     WHERE status = 'ACTIVE'
                       AND scope_kind = 'ATTEMPT_EXECUTION'
                       AND task_id = ?1
                       AND attempt_id = ?2
                       AND json_extract(resource_scope_json, '$.connection_id') = ?3
                       AND json_extract(resource_scope_json, '$.repository_owner') = ?4
                       AND json_extract(resource_scope_json, '$.repository_name') = ?5
                       AND json_extract(granted_by_json, '$.request_id') = ?6
                     LIMIT 1",
                    params![
                        task_id,
                        attempt_id,
                        connection_id,
                        repository_owner,
                        repository_name,
                        request_id
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_database_error)?
            {
                return Ok(StoredConnectorWriteGrant {
                    capability_grant_id: existing.0,
                    task_id: task_id.clone(),
                    attempt_id: attempt_id.clone(),
                    capability_ref_json: existing.1,
                    connection_id: connection_id.clone(),
                    operation_id: "github.issues.comment.create".to_owned(),
                    repository_owner: repository_owner.clone(),
                    repository_name: repository_name.clone(),
                    expires_at: existing
                        .2
                        .unwrap_or_else(|| "9999-12-31T23:59:59Z".to_owned()),
                });
            }
            let capability_ref_json = serde_json::json!({
                "kind": "CONNECTOR",
                "connection_id": connection_id,
            })
            .to_string();
            let resource_scope_json = serde_json::json!({
                "connection_id": connection_id,
                "repository_owner": repository_owner,
                "repository_name": repository_name,
            })
            .to_string();
            let granted_by_json = serde_json::json!({
                "kind": "USER",
                "principal_id": owner_principal_id,
                "request_id": request_id,
            })
            .to_string();
            let inserted = connection
                .execute(
                    "INSERT INTO capability_grants(
                        capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                        capability_ref_json, allowed_operations_json, resource_scope_json,
                        secret_refs_json, granted_by_json, expires_at, status, created_at, version
                     ) VALUES (
                        ?1, 'ATTEMPT_EXECUTION', NULL, ?2, ?3,
                        ?4, '[\"github.issues.comment.create\"]', ?5,
                        '[]', ?6, ?7, 'ACTIVE', ?8, 1
                     )",
                    params![
                        capability_grant_id,
                        task_id,
                        attempt_id,
                        capability_ref_json,
                        resource_scope_json,
                        granted_by_json,
                        expires_at,
                        created_at
                    ],
                )
                .map_err(map_database_error)?;
            if inserted != 1 {
                return Err(StoreError::Integrity(
                    "connector write grant insert did not commit exactly one row".into(),
                ));
            }
            Ok(StoredConnectorWriteGrant {
                capability_grant_id,
                task_id,
                attempt_id,
                capability_ref_json,
                connection_id,
                operation_id: "github.issues.comment.create".to_owned(),
                repository_owner,
                repository_name,
                expires_at,
            })
        })
    }

    /// Load an ACTIVE attempt-scoped connector write grant for the exact
    /// Connection, Task, Attempt and repository. Expired grants are ignored.
    pub fn find_active_connector_write_grant(
        &self,
        workspace_id: &str,
        connection_id: &str,
        task_id: &str,
        attempt_id: &str,
        repository_owner: &str,
        repository_name: &str,
        at: &str,
    ) -> Result<Option<StoredConnectorWriteGrant>, StoreError> {
        if workspace_id.trim().is_empty()
            || connection_id.trim().is_empty()
            || task_id.trim().is_empty()
            || attempt_id.trim().is_empty()
            || repository_owner.trim().is_empty()
            || repository_name.trim().is_empty()
            || at.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "connector write grant lookup identity is invalid".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let connection_id = connection_id.to_owned();
        let task_id = task_id.to_owned();
        let attempt_id = attempt_id.to_owned();
        let repository_owner = repository_owner.to_owned();
        let repository_name = repository_name.to_owned();
        let at = at.to_owned();
        self.run_connection(move |connection| {
            let owned: bool = connection
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM connections
                         WHERE workspace_id = ?1 AND connection_id = ?2
                     )",
                    params![workspace_id, connection_id],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !owned {
                return Ok(None);
            }
            let row: Option<(
                String,
                String,
                String,
                Option<String>,
            )> = connection
                .query_row(
                    "SELECT capability_grant_id, capability_ref_json, resource_scope_json, expires_at
                     FROM capability_grants
                     WHERE status = 'ACTIVE'
                       AND scope_kind = 'ATTEMPT_EXECUTION'
                       AND task_id = ?1
                       AND attempt_id = ?2
                       AND json_extract(resource_scope_json, '$.connection_id') = ?3
                       AND json_extract(resource_scope_json, '$.repository_owner') = ?4
                       AND json_extract(resource_scope_json, '$.repository_name') = ?5
                       AND EXISTS (
                             SELECT 1 FROM json_each(allowed_operations_json)
                             WHERE value = 'github.issues.comment.create'
                       )
                       AND (expires_at IS NULL OR expires_at > ?6)
                     ORDER BY created_at DESC, capability_grant_id DESC
                     LIMIT 1",
                    params![
                        task_id,
                        attempt_id,
                        connection_id,
                        repository_owner,
                        repository_name,
                        at
                    ],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((capability_grant_id, capability_ref_json, scope_json, expires_at)) = row
            else {
                return Ok(None);
            };
            let scope: serde_json::Value = serde_json::from_str(&scope_json).map_err(|_| {
                StoreError::Integrity("connector write grant resource_scope is invalid JSON".into())
            })?;
            let owner = scope
                .get("repository_owner")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let name = scope
                .get("repository_name")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let scoped_connection = scope
                .get("connection_id")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            if scoped_connection != connection_id || owner.is_empty() || name.is_empty() {
                return Err(StoreError::Integrity(
                    "connector write grant resource_scope is incomplete".into(),
                ));
            }
            if capability_grant_id.trim().is_empty() || capability_ref_json.trim().is_empty() {
                return Err(StoreError::Integrity(
                    "connector write grant scope identity is incomplete".into(),
                ));
            }
            Ok(Some(StoredConnectorWriteGrant {
                capability_grant_id,
                task_id: task_id.clone(),
                attempt_id: attempt_id.clone(),
                capability_ref_json,
                connection_id: scoped_connection.to_owned(),
                operation_id: "github.issues.comment.create".to_owned(),
                repository_owner: owner.to_owned(),
                repository_name: name.to_owned(),
                expires_at: expires_at.unwrap_or_else(|| "9999-12-31T23:59:59Z".to_owned()),
            }))
        })
    }

    /// Daemon-private opaque access SecretRef id for CONNECTED Connections.
    ///
    /// Returns only the opaque id (never token bytes). Public Operator projections
    /// must continue to omit SecretRef IDs; this is for ConnectionSecretBroker only.
    pub fn find_connected_access_secret_ref_id(
        &self,
        workspace_id: &str,
        connection_id: &str,
    ) -> Result<Option<String>, StoreError> {
        if workspace_id.trim().is_empty() || connection_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Connection secret-ref lookup identity is invalid".to_owned(),
            ));
        }
        let workspace_id = workspace_id.to_owned();
        let connection_id = connection_id.to_owned();
        self.run_connection(move |connection| {
            let row: Option<(String, String)> = connection
                .query_row(
                    "SELECT status, secret_refs_json
                     FROM connections
                     WHERE workspace_id = ?1 AND connection_id = ?2",
                    params![workspace_id, connection_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((status, secret_refs_json)) = row else {
                return Ok(None);
            };
            if status != "CONNECTED" {
                return Ok(None);
            }
            let refs: Vec<serde_json::Value> =
                serde_json::from_str(&secret_refs_json).unwrap_or_default();
            for entry in refs {
                let kind = entry.get("kind").and_then(|value| value.as_str());
                let secret_ref_id = entry
                    .get("secret_ref_id")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default();
                if kind == Some("access") && !secret_ref_id.is_empty() {
                    return Ok(Some(secret_ref_id.to_owned()));
                }
            }
            Ok(None)
        })
    }

    /// Startup sweep: TOKEN_CUSTODY_PENDING / CLEANUP_PENDING AuthAttempts whose
    /// staged SecretRef IDs are not owned by any CONNECTED Connection. Committed
    /// Connection refs are never returned. Token bytes never appear.
    pub fn list_orphan_staged_secret_cleanup_targets(
        &self,
    ) -> Result<Vec<StagedSecretCleanupTarget>, StoreError> {
        self.run_connection(move |connection| {
            let mut owned = std::collections::HashSet::new();
            {
                let mut stmt = connection
                    .prepare(
                        "SELECT secret_refs_json FROM connections WHERE status = 'CONNECTED'",
                    )
                    .map_err(map_database_error)?;
                let rows = stmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(map_database_error)?;
                for secret_refs_json in rows {
                    let secret_refs_json = secret_refs_json.map_err(map_database_error)?;
                    for id in parse_connection_secret_ref_ids(&secret_refs_json)? {
                        owned.insert(id);
                    }
                }
            }
            let mut stmt = connection
                .prepare(
                    "SELECT workspace_id, auth_attempt_id, version, state,
                            access_secret_ref_id, refresh_secret_ref_id
                     FROM auth_attempts
                     WHERE state IN ('TOKEN_CUSTODY_PENDING', 'CLEANUP_PENDING')
                     ORDER BY workspace_id ASC, auth_attempt_id ASC",
                )
                .map_err(map_database_error)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                })
                .map_err(map_database_error)?;
            let mut targets = Vec::new();
            for row in rows {
                let (workspace_id, auth_attempt_id, version, state, access, refresh) =
                    row.map_err(map_database_error)?;
                let state = AuthAttemptState::parse(&state)?;
                let mut secret_ref_ids = Vec::new();
                for candidate in [access, refresh].into_iter().flatten() {
                    validate_opaque_secret_ref_id(&candidate)?;
                    if !owned.contains(&candidate) {
                        secret_ref_ids.push(candidate);
                    }
                }
                secret_ref_ids.sort();
                secret_ref_ids.dedup();
                // Always terminalize TOKEN_CUSTODY_PENDING / CLEANUP_PENDING on restart.
                // Only unowned SecretRef IDs are returned for keystore remove.
                targets.push(StagedSecretCleanupTarget {
                    workspace_id,
                    auth_attempt_id,
                    version: version as u64,
                    state,
                    secret_ref_ids,
                });
            }
            Ok(targets)
        })
    }

    /// After keystore remove succeeds, mark the orphan AuthAttempt EXPIRED.
    /// Accepts TOKEN_CUSTODY_PENDING or CLEANUP_PENDING only.
    pub fn complete_orphan_staged_secret_cleanup(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
    ) -> Result<AuthAttemptRecord, StoreError> {
        self.transition_orphan_cleanup_state(
            workspace_id,
            auth_attempt_id,
            expected_version,
            AuthAttemptState::Expired,
        )
    }

    /// Keystore remove failed: retain CLEANUP_PENDING for the next restart sweep.
    pub fn mark_auth_attempt_cleanup_pending(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
    ) -> Result<AuthAttemptRecord, StoreError> {
        self.transition_orphan_cleanup_state(
            workspace_id,
            auth_attempt_id,
            expected_version,
            AuthAttemptState::CleanupPending,
        )
    }

    fn transition_orphan_cleanup_state(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
        next_state: AuthAttemptState,
    ) -> Result<AuthAttemptRecord, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let auth_attempt_id = auth_attempt_id.to_owned();
        let next_state_label = match next_state {
            AuthAttemptState::Expired => "EXPIRED",
            AuthAttemptState::CleanupPending => "CLEANUP_PENDING",
            _ => {
                return Err(StoreError::Invalid(
                    "orphan cleanup may only transition to EXPIRED or CLEANUP_PENDING".to_owned(),
                ));
            }
        };
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let current: Option<(i64, String)> = transaction
                .query_row(
                    "SELECT version, state FROM auth_attempts
                     WHERE workspace_id = ?1 AND auth_attempt_id = ?2",
                    params![workspace_id, auth_attempt_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let Some((version, state)) = current else {
                return Err(StoreError::NotFound);
            };
            if version as u64 != expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: Some(version as u64),
                });
            }
            let parsed = AuthAttemptState::parse(&state)?;
            if !matches!(
                parsed,
                AuthAttemptState::TokenCustodyPending | AuthAttemptState::CleanupPending
            ) {
                return Err(StoreError::Invalid(
                    "only TOKEN_CUSTODY_PENDING or CLEANUP_PENDING AuthAttempts can complete orphan cleanup"
                        .to_owned(),
                ));
            }
            // Exact CLEANUP_PENDING replay with same version is a no-op success.
            if parsed == AuthAttemptState::CleanupPending
                && next_state == AuthAttemptState::CleanupPending
            {
                let record = load_auth_attempt(&transaction, &workspace_id, &auth_attempt_id)?;
                transaction.commit().map_err(map_database_error)?;
                return Ok(record);
            }
            let next_version = expected_version
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("AuthAttempt version overflow".to_owned()))?;
            let updated = transaction
                .execute(
                    "UPDATE auth_attempts
                     SET state = ?1, version = ?2,
                         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                     WHERE workspace_id = ?3 AND auth_attempt_id = ?4 AND version = ?5",
                    params![
                        next_state_label,
                        next_version as i64,
                        workspace_id,
                        auth_attempt_id,
                        expected_version as i64
                    ],
                )
                .map_err(map_database_error)?;
            if updated != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: None,
                });
            }
            let record = load_auth_attempt(&transaction, &workspace_id, &auth_attempt_id)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    /// Prior-incarnation PENDING device AuthAttempts become EXPIRED and are never reopened.
    pub fn expire_stale_pending_device_auth_attempts(&self) -> Result<u64, StoreError> {
        self.run_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let updated = transaction
                .execute(
                    "UPDATE auth_attempts
                     SET state = 'EXPIRED',
                         version = version + 1,
                         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                     WHERE purpose = 'DEVICE_AUTH' AND state = 'PENDING'",
                    [],
                )
                .map_err(map_database_error)?;
            transaction.commit().map_err(map_database_error)?;
            Ok(updated as u64)
        })
    }

    /// Owner-safe Connection projection. Never returns SecretRef IDs or token material.
    pub fn get_connection_projection(
        &self,
        workspace_id: &str,
        connection_id: &str,
    ) -> Result<ConnectionProjection, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let connection_id = connection_id.to_owned();
        self.run_connection(move |connection| {
            connection
                .query_row(
                    "SELECT connection_id, workspace_id, external_provider_ref, account_ref,
                            status, remote_revocation, created_at, updated_at, version
                     FROM connections
                     WHERE workspace_id = ?1 AND connection_id = ?2",
                    params![workspace_id, connection_id],
                    |row| {
                        Ok(ConnectionProjection {
                            connection_id: row.get(0)?,
                            workspace_id: row.get(1)?,
                            external_provider_ref: row.get(2)?,
                            account_ref: row.get(3)?,
                            status: row.get(4)?,
                            remote_revocation: row.get(5)?,
                            created_at: row.get(6)?,
                            updated_at: row.get(7)?,
                            version: row.get::<_, i64>(8)? as u64,
                        })
                    },
                )
                .optional()
                .map_err(map_database_error)?
                .ok_or(StoreError::NotFound)
        })
    }

    /// Workspace-scoped Connection page without credentials. Optional status filter.
    pub fn list_connection_projections(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ConnectionProjection>, StoreError> {
        if !(1..=100).contains(&limit) {
            return Err(StoreError::Invalid(
                "Connection page limit must be between 1 and 100".to_owned(),
            ));
        }
        if let Some(status) = status {
            match status {
                "CONNECTING" | "CONNECTED" | "DEGRADED" | "REAUTH_REQUIRED" | "DISCONNECTED"
                | "REVOKED" => {}
                _ => {
                    return Err(StoreError::Invalid(
                        "Connection status filter is invalid".to_owned(),
                    ));
                }
            }
        }
        let workspace_id = workspace_id.to_owned();
        let status = status.map(str::to_owned);
        self.run_connection(move |connection| {
            let mut items = Vec::new();
            if let Some(status) = status.as_deref() {
                let mut statement = connection
                    .prepare(
                        "SELECT connection_id, workspace_id, external_provider_ref, account_ref,
                                status, remote_revocation, created_at, updated_at, version
                         FROM connections
                         WHERE workspace_id = ?1 AND status = ?2
                         ORDER BY created_at DESC, connection_id DESC
                         LIMIT ?3",
                    )
                    .map_err(map_database_error)?;
                let rows = statement
                    .query_map(
                        params![workspace_id, status, limit as i64],
                        map_connection_projection,
                    )
                    .map_err(map_database_error)?;
                for row in rows {
                    items.push(row.map_err(map_database_error)?);
                }
            } else {
                let mut statement = connection
                    .prepare(
                        "SELECT connection_id, workspace_id, external_provider_ref, account_ref,
                                status, remote_revocation, created_at, updated_at, version
                         FROM connections
                         WHERE workspace_id = ?1
                         ORDER BY created_at DESC, connection_id DESC
                         LIMIT ?2",
                    )
                    .map_err(map_database_error)?;
                let rows = statement
                    .query_map(params![workspace_id, limit as i64], map_connection_projection)
                    .map_err(map_database_error)?;
                for row in rows {
                    items.push(row.map_err(map_database_error)?);
                }
            }
            Ok(items)
        })
    }
}

/// Public Connection metadata. SecretRef IDs and token bytes are never included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionProjection {
    pub connection_id: String,
    pub workspace_id: String,
    pub external_provider_ref: String,
    pub account_ref: Option<String>,
    pub status: String,
    pub remote_revocation: String,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

/// Durable connector read grant projection for golden-read admission.
/// Distinct from Connection CONNECTED status; never carries SecretRef IDs.
/// Scope identity fields support Effect-free Invocation create under the
/// grant's Conversation or Task-planning live authority (never invent scope).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredConnectorReadGrant {
    pub capability_grant_id: String,
    pub scope_kind: String,
    pub conversation_id: Option<String>,
    pub task_id: Option<String>,
    pub capability_ref_json: String,
    pub connection_id: String,
    pub operation_id: String,
    pub repository_owner: String,
    pub repository_name: String,
    pub expires_at: String,
}

/// Owner-issued ACTIVE connector write grant for one admitted Attempt.
/// Scope is ATTEMPT_EXECUTION: the Attempt must exist in the Workspace and
/// the Connection must be CONNECTED. Never returns SecretRef IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredConnectorWriteGrant {
    pub capability_grant_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub capability_ref_json: String,
    pub connection_id: String,
    pub operation_id: String,
    pub repository_owner: String,
    pub repository_name: String,
    pub expires_at: String,
}

/// Result of a local disconnect/revoke transaction. SecretRef IDs are returned only
/// to the ConnectionService for keystore cleanup and must never enter Operator bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisconnectedConnection {
    pub projection: ConnectionProjection,
    pub secret_ref_ids: Vec<String>,
    pub replayed: bool,
}

/// Startup cleanup target for staged SecretRefs that no CONNECTED Connection owns.
/// Token bytes never appear here — only opaque SecretRef IDs and AuthAttempt identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedSecretCleanupTarget {
    pub workspace_id: String,
    pub auth_attempt_id: String,
    pub version: u64,
    pub state: AuthAttemptState,
    pub secret_ref_ids: Vec<String>,
}

fn parse_connection_secret_ref_ids(secret_refs_json: &str) -> Result<Vec<String>, StoreError> {
    let value: serde_json::Value = serde_json::from_str(secret_refs_json).map_err(|_| {
        StoreError::CorruptSchema("connections.secret_refs_json is not valid JSON".to_owned())
    })?;
    let Some(entries) = value.as_array() else {
        return Err(StoreError::CorruptSchema(
            "connections.secret_refs_json must be a JSON array".to_owned(),
        ));
    };
    let mut ids = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry
            .get("secret_ref_id")
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                StoreError::CorruptSchema(
                    "connections.secret_refs_json entry missing secret_ref_id".to_owned(),
                )
            })?;
        validate_opaque_secret_ref_id(id)?;
        ids.push(id.to_owned());
    }
    Ok(ids)
}

fn map_connection_projection(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConnectionProjection> {
    Ok(ConnectionProjection {
        connection_id: row.get(0)?,
        workspace_id: row.get(1)?,
        external_provider_ref: row.get(2)?,
        account_ref: row.get(3)?,
        status: row.get(4)?,
        remote_revocation: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        version: row.get::<_, i64>(8)? as u64,
    })
}

fn validate_opaque_secret_ref_id(value: &str) -> Result<(), StoreError> {
    if value.len() != 71
        || !value.starts_with("secret_")
        || !value[7..].chars().all(|ch| matches!(ch, '0'..='9' | 'a'..='f'))
    {
        return Err(StoreError::Invalid(
            "SecretRef id must be secret_ plus 64 lowercase hex digits".to_owned(),
        ));
    }
    Ok(())
}

fn load_auth_attempt(
    connection: &rusqlite::Connection,
    workspace_id: &str,
    auth_attempt_id: &str,
) -> Result<AuthAttemptRecord, StoreError> {
    connection
        .query_row(
            "SELECT auth_attempt_id, workspace_id, principal_id, provider_ref, purpose,
                    connection_id, state, expires_at, version, request_id,
                    access_secret_ref_id, refresh_secret_ref_id
             FROM auth_attempts
             WHERE workspace_id = ?1 AND auth_attempt_id = ?2",
            params![workspace_id, auth_attempt_id],
            |row| {
                let purpose: String = row.get(4)?;
                let purpose = match purpose.as_str() {
                    "DEVICE_AUTH" => AuthAttemptPurpose::DeviceAuth,
                    "TOKEN_REFRESH" => AuthAttemptPurpose::TokenRefresh,
                    other => {
                        return Err(rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("unknown AuthAttempt purpose {other}"),
                            )),
                        ));
                    }
                };
                let state: String = row.get(6)?;
                let parsed = AuthAttemptState::parse(&state).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            error.to_string(),
                        )),
                    )
                })?;
                Ok(AuthAttemptRecord {
                    auth_attempt_id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    principal_id: row.get(2)?,
                    provider_ref: row.get(3)?,
                    purpose,
                    connection_id: row.get(5)?,
                    state: parsed,
                    expires_at: row.get(7)?,
                    version: row.get::<_, i64>(8)? as u64,
                    request_id: row.get(9)?,
                    access_secret_ref_id: row.get(10)?,
                    refresh_secret_ref_id: row.get(11)?,
                })
            },
        )
        .map_err(map_database_error)
}

#[cfg(test)]
mod connection_store_tests {
    use super::*;
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use std::sync::Arc;
    use std::time::Duration;

    struct TestKeys([u8; 32]);

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: zeroize::Zeroizing::new(self.0),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown test key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    #[test]
    fn auth_attempt_cancel_leaves_no_connection_and_is_version_fenced() {
        let directory = tempfile::tempdir().expect("temporary storage directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict temp directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([41_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(5),
            },
        )
        .expect("SQLite store opens");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-auth-1".to_owned(),
                name: "Auth workspace".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-workspace-auth-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-auth".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace created");

        let connections = SqliteConnectionStore::new(store);
        let pending = AuthAttemptRecord {
            auth_attempt_id: "auth_attempt_cancel_1".to_owned(),
            workspace_id: "workspace-auth-1".to_owned(),
            principal_id: "principal-1".to_owned(),
            provider_ref: "github.app".to_owned(),
            purpose: AuthAttemptPurpose::DeviceAuth,
            connection_id: None,
            state: AuthAttemptState::Pending,
            expires_at: "2099-01-01T00:00:00Z".to_owned(),
            version: 1,
            request_id: "request-cancel-1".to_owned(),
            access_secret_ref_id: None,
            refresh_secret_ref_id: None,
        };
        connections
            .insert_pending_device_auth(pending)
            .expect("insert pending");
        let cancelled = connections
            .cancel_device_auth("workspace-auth-1", "auth_attempt_cancel_1", 1)
            .expect("cancel");
        assert_eq!(cancelled.state, AuthAttemptState::Cancelled);
        assert_eq!(cancelled.version, 2);
        assert!(cancelled.connection_id.is_none());
        assert!(matches!(
            connections.cancel_device_auth("workspace-auth-1", "auth_attempt_cancel_1", 1),
            Err(StoreError::Conflict { .. })
        ));
        assert_eq!(
            connections
                .count_connections("workspace-auth-1")
                .expect("count"),
            0
        );
    }

    #[test]
    fn v37_upgrade_preserves_seeded_connection_and_adds_auth_attempts() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut connection = Connection::open(directory.path().join("migration.sqlite3"))
            .expect("open test database");
        connection
            .pragma_update(None, "foreign_keys", true)
            .expect("enable FK");
        assert!(
            crate::migrate_with_failpoint(
                &mut connection,
                Some(crate::Failpoint::DuringV37Migration)
            )
            .is_err()
        );
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read version after injected v37 failure");
        assert_eq!(version, crate::V36_SCHEMA_VERSION);

        connection
            .execute(
                "INSERT INTO workspaces(
                    workspace_id, name, owner_principal_id, replication_policy,
                    status, created_at, updated_at, version
                 ) VALUES (
                    'workspace-conn-v37', 'Connection upgrade', 'owner',
                    'LOCAL_ONLY', 'ACTIVE', '2026-11-29T00:00:00Z',
                    '2026-11-29T00:00:00Z', 1
                 )",
                [],
            )
            .expect("seed workspace at v36");
        connection
            .execute(
                "INSERT INTO connections(
                    connection_id, workspace_id, external_provider_ref, account_ref,
                    secret_refs_json, status, created_at, updated_at, version
                 ) VALUES (
                    'connection-seed-1', 'workspace-conn-v37', 'github.app',
                    'account-seed', '[]', 'CONNECTED',
                    '2026-11-29T00:00:00Z', '2026-11-29T00:00:00Z', 3
                 )",
                [],
            )
            .expect("seed pre-v37 connection");

        crate::migrate(&mut connection).expect("complete v37 migration");
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read post-v37 version");
        assert_eq!(version, crate::SCHEMA_VERSION);

        let preserved: (String, String, String, i64) = connection
            .query_row(
                "SELECT status, remote_revocation, account_ref, version
                 FROM connections WHERE connection_id = 'connection-seed-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("read preserved connection");
        assert_eq!(preserved.0, "CONNECTED");
        assert_eq!(preserved.1, "NOT_ATTEMPTED");
        assert_eq!(preserved.2, "account-seed");
        assert_eq!(preserved.3, 3);

        let auth_attempts: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'auth_attempts'",
                [],
                |row| row.get(0),
            )
            .expect("auth_attempts table present");
        assert_eq!(auth_attempts, 1);
        let revoked_allowed: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('connections')
                 WHERE name = 'remote_revocation'",
                [],
                |row| row.get(0),
            )
            .expect("remote_revocation column");
        assert_eq!(revoked_allowed, 1);
    }

    fn open_connection_fixture(workspace_id: &str) -> SqliteConnectionStore {
        let directory = tempfile::tempdir().expect("temporary storage directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict temp directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([42_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(5),
            },
        )
        .expect("SQLite store opens");
        // Keep the tempdir alive for the store lifetime by leaking — tests are short-lived.
        std::mem::forget(directory);
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.to_owned(),
                name: "Connection fixture".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: format!("event-{workspace_id}"),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-conn".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace created");
        SqliteConnectionStore::new(store)
    }

    #[test]
    fn auth_attempt_token_custody_then_connected_commit_is_version_fenced() {
        let connections = open_connection_fixture("workspace-auth-commit");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_commit_1".to_owned(),
                workspace_id: "workspace-auth-commit".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-commit-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "a".repeat(64));
        let refresh = format!("secret_{}", "b".repeat(64));
        let staged = connections
            .stage_token_custody_pending(
                "workspace-auth-commit",
                "auth_attempt_commit_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage custody");
        assert_eq!(staged.state, AuthAttemptState::TokenCustodyPending);
        assert_eq!(staged.version, 2);
        assert_eq!(staged.access_secret_ref_id.as_deref(), Some(access.as_str()));
        assert_eq!(
            staged.refresh_secret_ref_id.as_deref(),
            Some(refresh.as_str())
        );
        let (succeeded, connection_version) = connections
            .commit_connected_device_auth(
                "workspace-auth-commit",
                "auth_attempt_commit_1",
                2,
                "connection-commit-1",
                Some("github-user:42"),
            )
            .expect("commit connected");
        assert_eq!(succeeded.state, AuthAttemptState::Succeeded);
        assert_eq!(succeeded.version, 3);
        assert_eq!(
            succeeded.connection_id.as_deref(),
            Some("connection-commit-1")
        );
        assert_eq!(connection_version, 1);
        assert_eq!(
            connections
                .connection_status("workspace-auth-commit", "connection-commit-1")
                .expect("status"),
            "CONNECTED"
        );
        assert_eq!(
            connections
                .count_connections("workspace-auth-commit")
                .expect("count"),
            1
        );
        assert!(matches!(
            connections.commit_connected_device_auth(
                "workspace-auth-commit",
                "auth_attempt_commit_1",
                2,
                "connection-commit-2",
                None,
            ),
            Err(StoreError::Conflict { .. })
        ));
        let listed = connections
            .list_connection_projections("workspace-auth-commit", Some("CONNECTED"), 10)
            .expect("list projections");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].connection_id, "connection-commit-1");
        assert_eq!(listed[0].external_provider_ref, "github.app");
        assert_eq!(listed[0].status, "CONNECTED");
        assert_eq!(listed[0].remote_revocation, "NOT_ATTEMPTED");
        assert_eq!(listed[0].version, 1);
        let got = connections
            .get_connection_projection("workspace-auth-commit", "connection-commit-1")
            .expect("get projection");
        assert_eq!(got, listed[0]);
        assert!(
            connections
                .list_connection_projections("workspace-auth-commit", Some("REVOKED"), 10)
                .expect("empty status filter")
                .is_empty()
        );
    }

    #[test]
    fn disconnect_connection_commits_revoked_and_returns_secret_refs_once() {
        let connections = open_connection_fixture("workspace-disconnect");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_disconnect_1".to_owned(),
                workspace_id: "workspace-disconnect".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-disconnect-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "c".repeat(64));
        let refresh = format!("secret_{}", "d".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-disconnect",
                "auth_attempt_disconnect_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-disconnect",
                "auth_attempt_disconnect_1",
                2,
                "connection-disconnect-1",
                Some("github-user:99"),
            )
            .expect("commit");

        let disconnected = connections
            .disconnect_connection("workspace-disconnect", "connection-disconnect-1", 1)
            .expect("disconnect");
        assert!(!disconnected.replayed);
        assert_eq!(disconnected.projection.status, "REVOKED");
        assert_eq!(
            disconnected.projection.remote_revocation,
            "OWNER_ACTION_REQUIRED"
        );
        assert_eq!(disconnected.projection.version, 2);
        assert_eq!(
            disconnected.secret_ref_ids,
            vec![access.clone(), refresh.clone()]
        );
        assert!(matches!(
            connections.disconnect_connection(
                "workspace-disconnect",
                "connection-disconnect-1",
                1
            ),
            Err(StoreError::Conflict { .. })
        ));
        let replay = connections
            .disconnect_connection("workspace-disconnect", "connection-disconnect-1", 2)
            .expect("exact revoked replay");
        assert!(replay.replayed);
        assert!(replay.secret_ref_ids.is_empty());
        assert_eq!(replay.projection.status, "REVOKED");
        assert_eq!(replay.projection.version, 2);
    }

    #[test]
    fn issue_connector_read_grant_commits_and_replays_for_connected_conversation() {
        let connections = open_connection_fixture("workspace-grant-issue");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_issue_1".to_owned(),
                workspace_id: "workspace-grant-issue".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-issue-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "a".repeat(64));
        let refresh = format!("secret_{}", "b".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-grant-issue",
                "auth_attempt_issue_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-grant-issue",
                "auth_attempt_issue_1",
                2,
                "connection-issue-1",
                Some("github-user:9"),
            )
            .expect("commit");
        connections
            .run_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO conversations(conversation_id, workspace_id, created_at, version)
                         VALUES ('conversation-issue-1', 'workspace-grant-issue', '2026-11-30T00:00:00Z', 1)",
                        [],
                    )
                    .map_err(map_database_error)?;
                Ok(())
            })
            .expect("seed conversation");

        let issued = connections
            .issue_connector_read_grant(
                "workspace-grant-issue",
                "principal-1",
                "connection-issue-1",
                "conversation-issue-1",
                "octo",
                "world",
                "idem-grant-1",
                "grant-issue-1",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("issue grant");
        assert_eq!(issued.capability_grant_id, "grant-issue-1");
        assert_eq!(issued.connection_id, "connection-issue-1");
        assert_eq!(issued.repository_owner, "octo");
        assert_eq!(issued.repository_name, "world");
        assert_eq!(issued.conversation_id.as_deref(), Some("conversation-issue-1"));

        let found = connections
            .find_active_connector_read_grant(
                "workspace-grant-issue",
                "connection-issue-1",
                "octo",
                "world",
                "2026-11-30T12:00:00Z",
            )
            .expect("lookup");
        assert_eq!(found.as_ref().map(|g| g.capability_grant_id.as_str()), Some("grant-issue-1"));

        let replayed = connections
            .issue_connector_read_grant(
                "workspace-grant-issue",
                "principal-1",
                "connection-issue-1",
                "conversation-issue-1",
                "octo",
                "world",
                "idem-grant-1",
                "grant-issue-should-not-create",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("replay grant");
        assert_eq!(replayed.capability_grant_id, "grant-issue-1");

        assert!(matches!(
            connections.issue_connector_read_grant(
                "workspace-grant-issue",
                "principal-1",
                "connection-missing",
                "conversation-issue-1",
                "octo",
                "world",
                "idem-grant-2",
                "grant-issue-2",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            ),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
        fn issue_connector_write_grant_scopes_to_attempt_and_replays() {
        let connections = open_connection_fixture("workspace-grant-write");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_write_1".to_owned(),
                workspace_id: "workspace-grant-write".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-write-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "a".repeat(64));
        let refresh = format!("secret_{}", "b".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-grant-write",
                "auth_attempt_write_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-grant-write",
                "auth_attempt_write_1",
                2,
                "connection-write-1",
                Some("github-user:9"),
            )
            .expect("commit");

        connections
            .run_connection(|connection| {
                let tx = connection.transaction().map_err(map_database_error)?;
                                    tx.execute("INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES ('runtime-local','{}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL',NULL,'{}','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 0");
                tx.execute("INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES ('incarnation-local','runtime-local','2026-11-30T00:00:00Z','0.1',0,'READY','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 1");
                tx.execute("UPDATE runtimes SET current_incarnation_id='incarnation-local' WHERE runtime_id='runtime-local'", []).map_err(map_database_error).expect("seed stmt 1b");
                tx.execute("INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES ('profile-write-1','OPENCODE','OpenCode','2026-11-30T00:00:00Z')", []).map_err(map_database_error).expect("seed stmt 2");
                tx.execute("INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,protocol_version,capabilities_json) VALUES ('endpoint-write-1','profile-write-1','ACP','PROCESS_ADAPTER','1','{}')", []).map_err(map_database_error).expect("seed stmt 3");
                tx.execute("INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES ('binding-write-1','workspace-grant-write','profile-write-1','runtime-local','{}','{}',1,1,'2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 4");
                tx.execute("INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES ('task-write-1','workspace-grant-write',1,1,'RUNNING','binding-write-1','NORMAL','{}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 6");
                tx.execute(
                    "INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                    rusqlite::params![
                        "task-write-1",
                        "workspace-grant-write",
                        1,
                        "[]",
                        "Write a haiku file.",
                        "[]",
                        "[]",
                        "[]",
                        "[]",
                        "[]",
                        "[]",
                        "{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}",
                        "[]",
                        "\"AUTO\"",
                        "{}",
                        "2026-11-30T00:00:00Z",
                        serde_json::json!({"source":"WORKSPACE_DEFAULT","workspace_settings_revision":1,"coworker_id":null,"coworker_revision":null,"strategy":"NATIVE_DEFAULT","native_child_model_policy":"AGENT_DEFAULT","worker_profiles":[],"resolved_at":"2026-11-30T00:00:00Z"}).to_string(),
                    ],
                )
                .map_err(map_database_error).expect("seed spec");
                tx.execute("INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version) VALUES ('planner-write-1','workspace-grant-write','TASK_PLANNING','task-write-1',1,NULL,'binding-write-1','endpoint-write-1','runtime-local','incarnation-local','CLOSED','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',3)", []).map_err(map_database_error).expect("seed planner session");
                tx.execute("INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-write-1',1,1,'planner-write-1',NULL,'[{\"logical_key\":\"write\",\"title\":\"Write\",\"objective\":\"Do work\",\"depends_on_logical_keys\":[],\"required_capabilities\":[],\"acceptance_criteria\":[]}]','2026-11-30T00:00:00Z')", []).map_err(map_database_error).expect("seed plan revision");
                tx.execute("INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-write-1','task-write-1',1,'write','Write','Do work','[]','[]','[]','RUNNING','attempt-write-1','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2)", []).map_err(map_database_error).expect("seed stmt 7");
                tx.execute("INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES ('rwb-write-1','runtime-local','workspace-grant-write','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed rwb");
                tx.execute("INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at,version) VALUES ('environment-write-1','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','workspace-grant-write','task-write-1','attempt-write-1','ATTEMPT_PRIVATE','attempt-write-1-environment','incarnation-local','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]','{}','{}','{}','EXCLUDED','{}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1)", []).map_err(map_database_error).expect("seed stmt 5");
                tx.execute("INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,capability_grant_ids_json,failover_class,status,created_at,version) VALUES ('attempt-write-1','task-write-1','step-write-1','binding-write-1','runtime-local','incarnation-local','environment-write-1','[]','SAFE_PORTABLE','RUNNING','2026-11-30T00:00:00Z',2)", []).map_err(map_database_error).expect("seed stmt 8");
                tx.commit().map_err(map_database_error)?;
                Ok(())
            })
            .expect("seed task+attempt");

        let issued = connections
            .issue_connector_write_grant(
                "workspace-grant-write",
                "principal-1",
                "connection-write-1",
                "task-write-1",
                "attempt-write-1",
                "octo",
                "world",
                "idem-write-grant-1",
                "grant-write-1",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("issue write grant");
        assert_eq!(issued.capability_grant_id, "grant-write-1");
        assert_eq!(issued.attempt_id, "attempt-write-1");
        assert_eq!(issued.operation_id, "github.issues.comment.create");

        let found = connections
            .find_active_connector_write_grant(
                "workspace-grant-write",
                "connection-write-1",
                "task-write-1",
                "attempt-write-1",
                "octo",
                "world",
                "2026-11-30T12:00:00Z",
            )
            .expect("lookup");
        assert_eq!(
            found.as_ref().map(|g| g.capability_grant_id.as_str()),
            Some("grant-write-1")
        );

        let wrong_attempt = connections
            .find_active_connector_write_grant(
                "workspace-grant-write",
                "connection-write-1",
                "task-write-1",
                "attempt-other",
                "octo",
                "world",
                "2026-11-30T12:00:00Z",
            )
            .expect("lookup other attempt");
        assert!(wrong_attempt.is_none());

        let replayed = connections
            .issue_connector_write_grant(
                "workspace-grant-write",
                "principal-1",
                "connection-write-1",
                "task-write-1",
                "attempt-write-1",
                "octo",
                "world",
                "idem-write-grant-1",
                "grant-write-should-not-create",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("replay write grant");
        assert_eq!(replayed.capability_grant_id, "grant-write-1");
    }

    #[test]
    fn find_active_connector_read_grant_matches_exact_repo_and_ignores_expired() {
        let connections = open_connection_fixture("workspace-grant-read");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_grant_1".to_owned(),
                workspace_id: "workspace-grant-read".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-grant-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert pending");
        let access = format!("secret_{}", "e".repeat(64));
        let refresh = format!("secret_{}", "f".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-grant-read",
                "auth_attempt_grant_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                "workspace-grant-read",
                "auth_attempt_grant_1",
                2,
                "connection-grant-1",
                Some("github-user:1"),
            )
            .expect("commit");

        connections
            .run_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO conversations(conversation_id, workspace_id, created_at, version)
                         VALUES ('conversation-grant-1', 'workspace-grant-read', '2026-11-29T00:00:00Z', 1)",
                        [],
                    )
                    .map_err(map_database_error)?;
                connection
                    .execute(
                        "INSERT INTO capability_grants(
                            capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                            capability_ref_json, allowed_operations_json, resource_scope_json,
                            secret_refs_json, granted_by_json, expires_at, status, created_at, version
                         ) VALUES (
                            'grant-read-1', 'CONVERSATION', 'conversation-grant-1', NULL, NULL,
                            '{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-grant-1\"}',
                            '[\"github.issues.read\"]',
                            '{\"connection_id\":\"connection-grant-1\",\"repository_owner\":\"octo\",\"repository_name\":\"hello\"}',
                            '[]', '{\"kind\":\"USER\",\"principal_id\":\"principal-1\"}',
                            '2099-01-01T00:00:00Z', 'ACTIVE', '2026-11-29T00:00:00Z', 1
                         )",
                        [],
                    )
                    .map_err(map_database_error)?;
                connection
                    .execute(
                        "INSERT INTO capability_grants(
                            capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                            capability_ref_json, allowed_operations_json, resource_scope_json,
                            secret_refs_json, granted_by_json, expires_at, status, created_at, version
                         ) VALUES (
                            'grant-read-expired', 'CONVERSATION', 'conversation-grant-1', NULL, NULL,
                            '{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-grant-1\"}',
                            '[\"github.issues.read\"]',
                            '{\"connection_id\":\"connection-grant-1\",\"repository_owner\":\"octo\",\"repository_name\":\"other\"}',
                            '[]', '{\"kind\":\"USER\",\"principal_id\":\"principal-1\"}',
                            '2020-01-01T00:00:00Z', 'ACTIVE', '2026-11-29T00:00:00Z', 1
                         )",
                        [],
                    )
                    .map_err(map_database_error)?;
                Ok(())
            })
            .expect("seed grants");

        let found = connections
            .find_active_connector_read_grant(
                "workspace-grant-read",
                "connection-grant-1",
                "octo",
                "hello",
                "2026-11-29T12:00:00Z",
            )
            .expect("lookup");
        assert_eq!(
            found,
            Some(StoredConnectorReadGrant {
                capability_grant_id: "grant-read-1".into(),
                scope_kind: "CONVERSATION".into(),
                conversation_id: Some("conversation-grant-1".into()),
                task_id: None,
                capability_ref_json:
                    "{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-grant-1\"}".into(),
                connection_id: "connection-grant-1".into(),
                operation_id: "github.issues.read".into(),
                repository_owner: "octo".into(),
                repository_name: "hello".into(),
                expires_at: "2099-01-01T00:00:00Z".into(),
            })
        );
        assert!(connections
            .find_active_connector_read_grant(
                "workspace-grant-read",
                "connection-grant-1",
                "octo",
                "other",
                "2026-11-29T12:00:00Z",
            )
            .expect("expired lookup")
            .is_none());
        assert!(connections
            .find_active_connector_read_grant(
                "workspace-other",
                "connection-grant-1",
                "octo",
                "hello",
                "2026-11-29T12:00:00Z",
            )
            .expect("foreign workspace")
            .is_none());

        let access_ref = connections
            .find_connected_access_secret_ref_id("workspace-grant-read", "connection-grant-1")
            .expect("access secret lookup");
        assert_eq!(access_ref.as_deref(), Some(access.as_str()));
        assert!(connections
            .find_connected_access_secret_ref_id("workspace-other", "connection-grant-1")
            .expect("foreign workspace secret")
            .is_none());
    }

    #[test]
    fn orphan_staged_secret_cleanup_targets_exclude_connected_refs_and_expire_pending() {
        let connections = open_connection_fixture("workspace-cleanup");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_orphan_1".to_owned(),
                workspace_id: "workspace-cleanup".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-orphan-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert orphan pending");
        let orphan_access = format!("secret_{}", "a".repeat(64));
        let orphan_refresh = format!("secret_{}", "b".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-cleanup",
                "auth_attempt_orphan_1",
                1,
                &orphan_access,
                &orphan_refresh,
            )
            .expect("stage orphan");

        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_committed_1".to_owned(),
                workspace_id: "workspace-cleanup".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-committed-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert committed pending");
        let owned_access = format!("secret_{}", "c".repeat(64));
        let owned_refresh = format!("secret_{}", "d".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-cleanup",
                "auth_attempt_committed_1",
                1,
                &owned_access,
                &owned_refresh,
            )
            .expect("stage committed");
        connections
            .commit_connected_device_auth(
                "workspace-cleanup",
                "auth_attempt_committed_1",
                2,
                "connection-cleanup-1",
                Some("acct-cleanup"),
            )
            .expect("commit connected");

        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_stale_pending".to_owned(),
                workspace_id: "workspace-cleanup".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-stale-pending".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("insert stale pending");

        let targets = connections
            .list_orphan_staged_secret_cleanup_targets()
            .expect("list orphans");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].auth_attempt_id, "auth_attempt_orphan_1");
        assert_eq!(
            targets[0].secret_ref_ids,
            vec![orphan_access.clone(), orphan_refresh.clone()]
        );
        assert!(!targets[0]
            .secret_ref_ids
            .iter()
            .any(|id| id == &owned_access || id == &owned_refresh));

        let completed = connections
            .complete_orphan_staged_secret_cleanup(
                "workspace-cleanup",
                "auth_attempt_orphan_1",
                targets[0].version,
            )
            .expect("complete orphan");
        assert_eq!(completed.state, AuthAttemptState::Expired);
        assert!(connections
            .list_orphan_staged_secret_cleanup_targets()
            .expect("empty after complete")
            .is_empty());

        let expired = connections
            .expire_stale_pending_device_auth_attempts()
            .expect("expire pending");
        assert_eq!(expired, 1);
        assert_eq!(
            connections
                .run_connection(|connection| {
                    connection
                        .query_row(
                            "SELECT state FROM auth_attempts
                             WHERE auth_attempt_id = 'auth_attempt_stale_pending'",
                            [],
                            |row| row.get::<_, String>(0),
                        )
                        .map_err(map_database_error)
                })
                .expect("stale state"),
            "EXPIRED"
        );
        assert_eq!(
            connections
                .connection_status("workspace-cleanup", "connection-cleanup-1")
                .expect("connected survives"),
            "CONNECTED"
        );
    }
}
