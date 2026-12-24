impl SqliteConnectionStore {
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
