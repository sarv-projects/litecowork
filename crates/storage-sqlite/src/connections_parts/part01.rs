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

include!("../connections_tests.rs");
