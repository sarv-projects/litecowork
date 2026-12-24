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
}
include!("connections_parts/part02.rs");

include!("connections_parts/part01.rs");
