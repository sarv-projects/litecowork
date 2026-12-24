impl CapabilityGrantStore for SqliteApprovalStore {
    fn issue_capability_grant(
        &self,
        mut command: IssueCapabilityGrantCommit,
    ) -> Result<CommittedCapabilityGrant, StoreError> {
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        command.grant.created_at = canonicalize_utc_timestamp(&command.grant.created_at)?;
        if let Some(expires_at) = command.grant.expires_at.as_mut() {
            *expires_at = canonicalize_utc_timestamp(expires_at)?;
        }
        validate_capability_grant_issue(&command)?;
        // The receipt digest binds the caller's unresolved intent. Resolve mutable
        // Resource heads only after exact replay has had a chance to return the
        // original receipt, even if those Resources have since changed or vanished.
        let request_digest = capability_grant_issue_digest(&command)?;
        let workspace_id = command.workspace_id.clone();
        let owner_id = command.actor.owner_principal_id.clone();
        let principal_id = command.actor.principal_id.clone();
        let request_id = command.request_id.clone();
        let replay_digest = request_digest.clone();
        let replay = self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace_id, &owner_id)?;
            let replay = find_capability_grant_issue_replay(
                &tx,
                &principal_id,
                &request_id,
                &replay_digest,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(replay)
        })?;
        if let Some(replay) = replay {
            return Ok(replay);
        }
        command.grant.resource_scope = self.resolve_grant_resource_revisions(
            &command.actor.owner_principal_id,
            &command.workspace_id,
            &command.grant.resource_scope,
        )?;
        validate_capability_grant_issue(&command)?;
        let stored = stored_grant_from_record(&command.grant)?;
        let state_ref =
            put_capability_grant_state(&self.store, &command.workspace_id, &stored, "ACTIVE", 1)?;
        self.run_trust(move |connection| {
            issue_capability_grant_transaction(connection, command, state_ref, request_digest)
        })
    }

    fn issue_attempt_file_write_grant(
        &self,
        mut command: IssueAttemptFileWriteGrantCommit,
    ) -> Result<CommittedCapabilityGrant, StoreError> {
        validate_file_write_scope_request(&command)?;
        let request_digest = attempt_file_write_grant_request_digest(&command)?;
        let request_id = command.request_id.clone();
        let replay_digest = request_digest.clone();
        let replay = self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let replay = find_capability_grant_issue_replay(
                &tx,
                CORE_TRUST_PRINCIPAL_ID,
                &request_id,
                &replay_digest,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(replay)
        })?;
        if let Some(replay) = replay {
            return Ok(replay);
        }

        // Generated event and expiry metadata are not part of the immutable
        // request digest. Canonicalize them only after exact replay has had a
        // chance to return the original committed receipt.
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        command.expires_at = canonicalize_utc_timestamp(&command.expires_at)?;

        // Resolve authority and write the aggregate blob before beginning the
        // durable SQLite transaction. The transaction repeats every authority
        // check and compares the resulting grant with this prepared snapshot.
        let preparation_command = command.clone();
        let prepared = self.run_trust(move |connection| {
            prepare_attempt_file_write_grant(connection, &preparation_command)
                .map(|prepared| prepared.0)
        })?;
        let state_ref = put_capability_grant_state(
            &self.store,
            &command.workspace_id,
            &stored_grant_from_record(&prepared)?,
            "ACTIVE",
            1,
        )?;
        self.run_trust(move |connection| {
            issue_attempt_file_write_grant_transaction(
                connection,
                command,
                prepared,
                state_ref,
                request_digest,
            )
        })
    }

    fn revoke_capability_grant(
        &self,
        mut command: CapabilityGrantRevocationCommit,
    ) -> Result<CommittedCapabilityGrantRevocation, StoreError> {
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        validate_grant_revocation_command(&command)?;
        let request_digest = grant_revocation_request_digest(&command)?;
        let principal = command.actor.principal_id.clone();
        let workspace = command.workspace_id.clone();
        let grant_id = command.capability_grant_id.clone();
        let request_id = command.request_id.clone();
        let actor = command.actor.clone();
        let lookup_digest = request_digest.clone();
        let (prior, current) = self.run_trust(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &actor.owner_principal_id)?;
            let prior = find_grant_revocation_replay(&tx, &principal, &request_id, &lookup_digest)?;
            let current = if prior.is_none() {
                Some(
                    load_capability_grant(&tx, &workspace, &grant_id)?
                        .ok_or(StoreError::NotFound)?,
                )
            } else {
                None
            };
            tx.commit().map_err(map_database_error)?;
            Ok((prior, current))
        })?;
        if let Some(prior) = prior {
            return Ok(prior);
        }
        let current = current.ok_or(StoreError::NotFound)?;
        if current.version != command.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(current.version),
            });
        }
        if current.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "only an active CapabilityGrant can be revoked".into(),
            ));
        }
        let next_version = current
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("CapabilityGrant version overflow".into()))?;
        let state_ref = put_capability_grant_state(
            &self.store,
            &command.workspace_id,
            &current,
            "REVOKED",
            next_version,
        )?;
        self.run_trust(move |connection| {
            revoke_capability_grant_transaction(
                connection,
                command,
                current,
                state_ref,
                request_digest,
            )
        })
    }

    fn get_capability_grant(
        &self,
        workspace_id: &str,
        capability_grant_id: &str,
    ) -> Result<Option<CapabilityGrantRecord>, StoreError> {
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 256
            || workspace_id.chars().any(char::is_control)
            || capability_grant_id.trim().is_empty()
            || capability_grant_id.len() > 256
            || capability_grant_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "CapabilityGrant get query is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let grant_id = capability_grant_id.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let stored = load_capability_grant(&tx, &workspace, &grant_id)?;
            tx.commit().map_err(map_database_error)?;
            stored.map(grant_record_from_stored).transpose()
        })
    }
}

impl SecretLeaseStore for SqliteApprovalStore {
    fn issue_secret_lease(
        &self,
        mut command: IssueSecretLeaseCommit,
    ) -> Result<CommittedSecretLease, StoreError> {
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        command.lease.issued_at = canonicalize_utc_timestamp(&command.lease.issued_at)?;
        command.lease.expires_at = canonicalize_utc_timestamp(&command.lease.expires_at)?;
        validate_secret_lease_issue(&command)?;
        let replay = self.run_trust({
            let command = command.clone();
            move |connection| {
                let tx = connection.transaction().map_err(map_database_error)?;
                authorize_owner(
                    &tx,
                    &command.workspace_id,
                    &command.actor.owner_principal_id,
                )?;
                let replay = find_secret_lease_replay(
                    &tx,
                    &command.actor.principal_id,
                    &command.request_id,
                    &secret_lease_issue_digest(&command)?,
                )?;
                tx.commit().map_err(map_database_error)?;
                Ok(replay)
            }
        })?;
        if let Some(replay) = replay {
            return Ok(replay);
        }
        let state_ref = put_secret_lease_state(&self.store, &command.workspace_id, &command.lease)?;
        self.run_trust(move |connection| {
            issue_secret_lease_transaction(connection, command, state_ref)
        })
    }

    fn revoke_secret_lease(
        &self,
        mut command: RevokeSecretLeaseCommit,
    ) -> Result<CommittedSecretLease, StoreError> {
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        validate_secret_lease_revoke(&command)?;
        let replay = self.run_trust({
            let command = command.clone();
            move |connection| {
                let tx = connection.transaction().map_err(map_database_error)?;
                authorize_owner(
                    &tx,
                    &command.workspace_id,
                    &command.actor.owner_principal_id,
                )?;
                let replay = find_secret_lease_replay(
                    &tx,
                    &command.actor.principal_id,
                    &command.request_id,
                    &secret_lease_revoke_digest(&command)?,
                )?;
                tx.commit().map_err(map_database_error)?;
                Ok(replay)
            }
        })?;
        if let Some(replay) = replay {
            return Ok(replay);
        }
        let current = self
            .get_secret_lease_for_owner(
                &command.actor.owner_principal_id,
                &command.workspace_id,
                &command.secret_lease_id,
            )?
            .ok_or(StoreError::NotFound)?;
        let mut next = current;
        next.status = "REVOKED".into();
        next.version = command
            .expected_version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("SecretLease version exhausted".into()))?;
        let state_ref = put_secret_lease_state(&self.store, &command.workspace_id, &next)?;
        self.run_trust(move |connection| {
            revoke_secret_lease_transaction(connection, command, next, state_ref)
        })
    }
}

impl SqliteApprovalStore {
    fn resolve_grant_resource_revisions(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        resource_scope: &Value,
    ) -> Result<Value, StoreError> {
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let mut scope = resource_scope.clone();
        let refs = scope
            .get("resource_refs")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| {
                StoreError::Invalid("CapabilityGrant resource refs are invalid".into())
            })?;
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;
            let mut resolved = Vec::with_capacity(refs.len());
            for reference in refs {
                let object = reference.as_object().ok_or_else(|| {
                    StoreError::Invalid("CapabilityGrant ResourceRef is invalid".into())
                })?;
                let ref_workspace = object
                    .get("workspace_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| StoreError::Invalid("ResourceRef Workspace is missing".into()))?;
                let resource_id = object
                    .get("resource_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| StoreError::Invalid("ResourceRef ID is missing".into()))?;
                if ref_workspace != workspace {
                    return Err(StoreError::Invalid(
                        "CapabilityGrant ResourceRef is outside the selected Workspace".into(),
                    ));
                }
                let requested_revision = object.get("revision_id").and_then(Value::as_str);
                let revision = if let Some(revision) = requested_revision {
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM resource_revisions rr JOIN resources r ON r.resource_id=rr.resource_id WHERE r.workspace_id=?1 AND r.resource_id=?2 AND rr.resource_revision_id=?3)",
                        params![workspace, resource_id, revision],
                        |row| row.get(0),
                    ).map_err(map_database_error)?;
                    if !exists {
                        return Err(StoreError::NotFound);
                    }
                    revision.to_owned()
                } else {
                    tx.query_row(
                        "SELECT current_revision_id FROM resources WHERE workspace_id=?1 AND resource_id=?2",
                        params![workspace, resource_id],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()
                    .map_err(map_database_error)?
                    .flatten()
                    .ok_or(StoreError::NotFound)?
                };
                let resolved_ref = json!({
                    "workspace_id": ref_workspace,
                    "resource_id": resource_id,
                    "revision_id": revision,
                });
                if object.keys().any(|key| !["workspace_id", "resource_id", "revision_id"].contains(&key.as_str())) {
                    return Err(StoreError::Invalid("ResourceRef has unknown fields".into()));
                }
                // Keep the shape canonical and exact for the durable grant.
                resolved.push(resolved_ref);
            }
            tx.commit().map_err(map_database_error)?;
            Ok(resolved)
        })
        .map(|resolved| {
            scope["resource_refs"] = Value::Array(resolved);
            scope
        })
    }

    fn get_secret_lease_for_owner(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        secret_lease_id: &str,
    ) -> Result<Option<SecretLeaseRecord>, StoreError> {
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let lease_id = secret_lease_id.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;
            let record = load_secret_lease(&tx, &workspace, &lease_id)?;
            tx.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct StoredCapabilityGrant {
    capability_grant_id: String,
    scope_kind: String,
    conversation_id: Option<String>,
    task_id: Option<String>,
    attempt_id: Option<String>,
    capability_ref: Value,
    allowed_operations: Vec<String>,
    resource_scope: Value,
    secret_refs: Vec<SecretRef>,
    granted_by: Value,
    expires_at: Option<String>,
    status: String,
    created_at: String,
    version: u64,
}

fn stored_grant_from_record(
    grant: &CapabilityGrantRecord,
) -> Result<StoredCapabilityGrant, StoreError> {
    let (scope_kind, conversation_id, task_id, attempt_id) = match &grant.scope {
        CapabilityGrantScope::Conversation { conversation_id } => (
            "CONVERSATION".to_owned(),
            Some(conversation_id.clone()),
            None,
            None,
        ),
        CapabilityGrantScope::TaskPlanning { task_id } => (
            "TASK_PLANNING".to_owned(),
            None,
            Some(task_id.clone()),
            None,
        ),
        CapabilityGrantScope::AttemptExecution {
            task_id,
            attempt_id,
        } => (
            "ATTEMPT_EXECUTION".to_owned(),
            None,
            Some(task_id.clone()),
            Some(attempt_id.clone()),
        ),
    };
    let stored = StoredCapabilityGrant {
        capability_grant_id: grant.capability_grant_id.clone(),
        scope_kind,
        conversation_id,
        task_id,
        attempt_id,
        capability_ref: grant.capability_ref.clone(),
        allowed_operations: grant.allowed_operations.clone(),
        resource_scope: grant.resource_scope.clone(),
        secret_refs: grant.secret_refs.clone(),
        granted_by: grant.granted_by.clone(),
        expires_at: grant.expires_at.clone(),
        status: match grant.status {
            CapabilityGrantStatus::Active => "ACTIVE".into(),
            CapabilityGrantStatus::Revoked => "REVOKED".into(),
            CapabilityGrantStatus::Expired => "EXPIRED".into(),
        },
        created_at: grant.created_at.clone(),
        version: grant.version,
    };
    stored.scope()?;
    Ok(stored)
}

fn grant_record_from_stored(
    grant: StoredCapabilityGrant,
) -> Result<CapabilityGrantRecord, StoreError> {
    let scope = match grant.scope_kind.as_str() {
        "CONVERSATION" => CapabilityGrantScope::Conversation {
            conversation_id: grant.conversation_id.ok_or_else(|| {
                StoreError::Integrity("CapabilityGrant conversation scope is missing".into())
            })?,
        },
        "TASK_PLANNING" => CapabilityGrantScope::TaskPlanning {
            task_id: grant.task_id.ok_or_else(|| {
                StoreError::Integrity("CapabilityGrant Task scope is missing".into())
            })?,
        },
        "ATTEMPT_EXECUTION" => CapabilityGrantScope::AttemptExecution {
            task_id: grant.task_id.ok_or_else(|| {
                StoreError::Integrity("CapabilityGrant Attempt Task is missing".into())
            })?,
            attempt_id: grant.attempt_id.ok_or_else(|| {
                StoreError::Integrity("CapabilityGrant Attempt is missing".into())
            })?,
        },
        _ => {
            return Err(StoreError::Integrity(
                "CapabilityGrant scope is invalid".into(),
            ));
        }
    };
    let status = match grant.status.as_str() {
        "ACTIVE" => CapabilityGrantStatus::Active,
        "REVOKED" => CapabilityGrantStatus::Revoked,
        "EXPIRED" => CapabilityGrantStatus::Expired,
        _ => {
            return Err(StoreError::Integrity(
                "CapabilityGrant status is invalid".into(),
            ));
        }
    };
    Ok(CapabilityGrantRecord {
        capability_grant_id: grant.capability_grant_id,
        scope,
        capability_ref: grant.capability_ref,
        allowed_operations: grant.allowed_operations,
        resource_scope: grant.resource_scope,
        secret_refs: grant.secret_refs,
        granted_by: grant.granted_by,
        expires_at: grant.expires_at,
        status,
        created_at: grant.created_at,
        version: grant.version,
    })
}

impl StoredCapabilityGrant {
    fn scope(&self) -> Result<Value, StoreError> {
        match self.scope_kind.as_str() {
            "CONVERSATION"
                if self.conversation_id.is_some()
                    && self.task_id.is_none()
                    && self.attempt_id.is_none() =>
            {
                Ok(json!({"kind":"CONVERSATION","conversation_id":self.conversation_id}))
            }
            "TASK_PLANNING"
                if self.conversation_id.is_none()
                    && self.task_id.is_some()
                    && self.attempt_id.is_none() =>
            {
                Ok(json!({"kind":"TASK_PLANNING","task_id":self.task_id}))
            }
            "ATTEMPT_EXECUTION"
                if self.conversation_id.is_none()
                    && self.task_id.is_some()
                    && self.attempt_id.is_some() =>
            {
                Ok(
                    json!({"kind":"ATTEMPT_EXECUTION","task_id":self.task_id,"attempt_id":self.attempt_id}),
                )
            }
            _ => Err(StoreError::Integrity(
                "CapabilityGrant scope row is malformed".into(),
            )),
        }
    }

    fn scope_digest(&self) -> Result<String, StoreError> {
        let secret_refs = self
            .secret_refs
            .iter()
            .map(|secret_ref| {
                json!({
                    "secret_ref_id": secret_ref.secret_ref_id,
                    "placement": secret_ref.placement,
                })
            })
            .collect::<Vec<_>>();
        Ok(digest(&canonical_json(&json!({
            "scope": self.scope()?,
            "capability_ref": self.capability_ref,
            "allowed_operations": self.allowed_operations,
            "resource_scope": self.resource_scope,
            "secret_refs": secret_refs,
        }))?))
    }

    fn event_payload(&self) -> Result<Value, StoreError> {
        let mut payload = json!({
            "capability_grant_id": self.capability_grant_id,
            "scope": self.scope()?,
            "capability_ref": self.capability_ref,
            "scope_digest": self.scope_digest()?,
        });
        if let Some(expires_at) = &self.expires_at {
            payload["expires_at"] = json!(expires_at);
        }
        Ok(payload)
    }

    fn redacted_snapshot(&self, status: &str, version: u64) -> Result<Value, StoreError> {
        Ok(json!({
            "capability_grant_id": self.capability_grant_id,
            "scope": self.scope()?,
            "capability_ref": self.capability_ref,
            "allowed_operations": self.allowed_operations,
            "resource_scope": self.resource_scope,
            "secret_refs": self.secret_refs.iter().map(|secret_ref| json!({
                "secret_ref_id": secret_ref.secret_ref_id,
                "placement": secret_ref.placement,
            })).collect::<Vec<_>>(),
            "granted_by": self.granted_by,
            "expires_at": self.expires_at,
            "status": status,
            "created_at": self.created_at,
            "version": version,
        }))
    }
}

fn load_capability_grant(
    connection: &Connection,
    workspace_id: &str,
    capability_grant_id: &str,
) -> Result<Option<StoredCapabilityGrant>, StoreError> {
    let row = connection
        .query_row(
            "SELECT g.capability_grant_id,g.scope_kind,g.conversation_id,g.task_id,g.attempt_id,
                g.capability_ref_json,g.allowed_operations_json,g.resource_scope_json,
                g.secret_refs_json,g.granted_by_json,g.expires_at,g.status,g.created_at,g.version
         FROM capability_grants g
         LEFT JOIN conversations c ON c.conversation_id=g.conversation_id
         LEFT JOIN tasks t ON t.task_id=g.task_id
         WHERE g.capability_grant_id=?1
           AND ((g.scope_kind='CONVERSATION' AND c.workspace_id=?2)
             OR (g.scope_kind IN ('TASK_PLANNING','ATTEMPT_EXECUTION') AND t.workspace_id=?2))",
            params![capability_grant_id, workspace_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, String>(12)?,
                    row.get::<_, i64>(13)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        id,
        scope_kind,
        conversation_id,
        task_id,
        attempt_id,
        capability_ref,
        operations,
        resource_scope,
        secret_refs,
        granted_by,
        expires_at,
        status,
        created_at,
        version,
    )) = row
    else {
        return Ok(None);
    };
    let grant = StoredCapabilityGrant {
        capability_grant_id: id,
        scope_kind,
        conversation_id,
        task_id,
        attempt_id,
        capability_ref: serde_json::from_str(&capability_ref).map_err(|_| {
            StoreError::Integrity("CapabilityGrant capability ref is invalid JSON".into())
        })?,
        allowed_operations: serde_json::from_str(&operations).map_err(|_| {
            StoreError::Integrity("CapabilityGrant operations are invalid JSON".into())
        })?,
        resource_scope: serde_json::from_str(&resource_scope).map_err(|_| {
            StoreError::Integrity("CapabilityGrant resource scope is invalid JSON".into())
        })?,
        secret_refs: serde_json::from_str(&secret_refs).map_err(|_| {
            StoreError::Integrity("CapabilityGrant SecretRefs are invalid JSON".into())
        })?,
        granted_by: serde_json::from_str(&granted_by).map_err(|_| {
            StoreError::Integrity("CapabilityGrant principal is invalid JSON".into())
        })?,
        expires_at: expires_at
            .as_deref()
            .map(|value| stored_timestamp(value, "CapabilityGrant expires_at"))
            .transpose()?,
        status,
        created_at: stored_timestamp(&created_at, "CapabilityGrant created_at")?,
        version: from_sql_i64(version, "CapabilityGrant version")?,
    };
    grant.scope()?;
    if !matches!(grant.status.as_str(), "ACTIVE" | "REVOKED" | "EXPIRED")
        || !capability_ref_matches_contract(&grant.capability_ref)
        || grant.allowed_operations.is_empty()
        || grant.allowed_operations.len() > 128
        || grant.allowed_operations.iter().any(|value| {
            value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control)
        })
        || !resource_scope_matches_contract(&grant.resource_scope, None)
        || !capability_grant_issuer_matches_contract(&grant)
    {
        return Err(StoreError::Integrity(
            "CapabilityGrant row violates its record contract".into(),
        ));
    }
    Ok(Some(grant))
}

fn capability_grant_issuer_matches_contract(grant: &StoredCapabilityGrant) -> bool {
    let user_issued = grant.granted_by.get("kind").and_then(Value::as_str) == Some("USER")
        && grant
            .granted_by
            .get("principal_id")
            .and_then(Value::as_str)
            .is_some_and(|principal| !principal.trim().is_empty());
    let core_trust_issued = grant.granted_by
        == json!({
            "kind": "CORE_TRUST",
            "policy_id": "litecowork.standard",
            "policy_revision": 1,
        })
        && grant.scope_kind == "ATTEMPT_EXECUTION"
        && grant
            .task_id
            .as_deref()
            .is_some_and(|task_id| !task_id.is_empty())
        && grant
            .attempt_id
            .as_deref()
            .is_some_and(|attempt_id| !attempt_id.is_empty())
        && grant
            .capability_ref
            .get("identity_kind")
            .and_then(Value::as_str)
            == Some("CORE_BUILTIN")
        && grant
            .capability_ref
            .get("capability_id")
            .and_then(Value::as_str)
            == Some(CORE_FILE_REPLACE_CAPABILITY_ID)
        && grant.allowed_operations == ["workspace.file.replace"]
        && grant.secret_refs.is_empty();
    user_issued || core_trust_issued
}

fn capability_ref_matches_contract(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let text = |key: &str, maximum: usize| {
        object
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| {
                !value.trim().is_empty()
                    && value.len() <= maximum
                    && !value.chars().any(char::is_control)
            })
    };
    if !text("capability_id", 256)
        || !text("source", 1024)
        || !object
            .get("digest")
            .and_then(Value::as_str)
            .is_some_and(valid_sha256)
    {
        return false;
    }
    match object.get("identity_kind").and_then(Value::as_str) {
        Some("PACKAGE_COMPONENT") => {
            object.len() >= 5
                && object.len() <= 6
                && object.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "capability_id"
                            | "identity_kind"
                            | "source"
                            | "package_version"
                            | "digest"
                            | "component"
                    )
                })
                && text("package_version", 256)
                && object
                    .get("component")
                    .is_none_or(|_| text("component", 1024))
        }
        Some("MCP_SKILL") => {
            object.len() == 5
                && object.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "capability_id" | "identity_kind" | "source" | "digest" | "component"
                    )
                })
                && text("component", 2048)
        }
        Some("CORE_BUILTIN") => {
            object.len() == 5
                && object.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "capability_id" | "identity_kind" | "source" | "digest" | "component"
                    )
                })
                && object.get("capability_id").and_then(Value::as_str)
                    == Some(CORE_FILE_REPLACE_CAPABILITY_ID)
                && object.get("source").and_then(Value::as_str)
                    == Some(CORE_FILE_REPLACE_CAPABILITY_SOURCE)
                && object.get("component").and_then(Value::as_str)
                    == Some(CORE_FILE_REPLACE_CAPABILITY_ID)
                && object.get("digest").and_then(Value::as_str)
                    == Some(CORE_FILE_REPLACE_CAPABILITY_DIGEST)
        }
        _ => false,
    }
}

fn resource_scope_matches_contract(value: &Value, workspace_id: Option<&str>) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.len() != 3
        || !object.contains_key("resource_refs")
        || !object.contains_key("operation_ids")
        || !object.contains_key("constraints")
    {
        return false;
    }
    let Some(refs) = object.get("resource_refs").and_then(Value::as_array) else {
        return false;
    };
    if refs.len() > 256
        || refs.iter().any(|reference| {
            let Some(reference) = reference.as_object() else {
                return true;
            };
            if !(2..=3).contains(&reference.len())
                || !reference.keys().all(|key| {
                    matches!(key.as_str(), "workspace_id" | "resource_id" | "revision_id")
                })
            {
                return true;
            }
            let Some(reference_workspace) = reference.get("workspace_id").and_then(Value::as_str)
            else {
                return true;
            };
            let valid_ref_text = |key: &str| {
                reference
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|text| {
                        !text.trim().is_empty()
                            && text.len() <= 512
                            && !text.chars().any(char::is_control)
                    })
            };
            !valid_ref_text("workspace_id")
                || !valid_ref_text("resource_id")
                || (reference.contains_key("revision_id") && !valid_ref_text("revision_id"))
                || workspace_id.is_some_and(|expected| reference_workspace != expected)
        })
    {
        return false;
    }
    let Some(operations) = object.get("operation_ids").and_then(Value::as_array) else {
        return false;
    };
    if operations.is_empty()
        || operations.len() > 128
        || operations.iter().any(|operation| {
            !operation.as_str().is_some_and(|value| {
                !value.trim().is_empty()
                    && value.len() <= 256
                    && !value.chars().any(char::is_control)
            })
        })
        || !object.get("constraints").is_some_and(Value::is_object)
    {
        return false;
    }
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= MAX_APPROVAL_TEXT_BYTES)
}

/// Confirms that every declared ResourceRef resolves inside the authorized Workspace.
/// A revision pin must belong to that same Resource; revoked/pending/deleted
/// ContextDocuments cannot be newly granted. All misses are intentionally nondisclosing.
fn validate_grant_resource_refs(
    connection: &Connection,
    workspace_id: &str,
    resource_scope: &Value,
) -> Result<(), StoreError> {
    let references = resource_scope
        .get("resource_refs")
        .and_then(Value::as_array)
        .ok_or_else(|| StoreError::Invalid("CapabilityGrant ResourceRefs are invalid".into()))?;
    for reference in references {
        let resource_workspace = reference
            .get("workspace_id")
            .and_then(Value::as_str)
            .ok_or_else(|| StoreError::Invalid("CapabilityGrant ResourceRef is invalid".into()))?;
        let resource_id = reference
            .get("resource_id")
            .and_then(Value::as_str)
            .ok_or_else(|| StoreError::Invalid("CapabilityGrant ResourceRef is invalid".into()))?;
        let revision_id = reference.get("revision_id").and_then(Value::as_str);
        if resource_workspace != workspace_id {
            return Err(StoreError::NotFound);
        }
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM resources r
                     WHERE r.workspace_id = ?1
                       AND r.resource_id = ?2
                       AND (r.context_document_json IS NULL
                            OR json_extract(r.context_document_json, '$.status') = 'ACTIVE')
                       AND (?3 IS NULL OR EXISTS(
                            SELECT 1 FROM resource_revisions rr
                             WHERE rr.resource_id = r.resource_id
                               AND rr.resource_revision_id = ?3
                       ))
                 )",
                params![workspace_id, resource_id, revision_id],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if !exists {
            return Err(StoreError::NotFound);
        }
    }
    Ok(())
}

fn put_capability_grant_state(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    grant: &StoredCapabilityGrant,
    status: &str,
    version: u64,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(&grant.redacted_snapshot(status, version)?)?;
    let blob = store.inner.blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        "application/vnd.litecow.capability-grant+json",
    )?;
    if blob.digest != digest(&bytes)
        || blob.size_bytes != bytes.len() as u64
        || store
            .inner
            .blobs
            .get(workspace_id, BlobPurpose::AggregateState, &blob)?
            != bytes
    {
        return Err(StoreError::Integrity(
            "CapabilityGrant aggregate-state blob failed verification".into(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: version,
        record_schema_version: 1,
    })
}

fn valid_workspace_relative_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.contains('\\')
        && !value.contains(':')
        && !value.chars().any(char::is_control)
        && value
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

fn validate_file_write_grant_issue(
    command: &IssueAttemptFileWriteGrantCommit,
) -> Result<(), StoreError> {
    validate_file_write_scope_request(command)?;
    let event = &command.event;
    let now = OffsetDateTime::now_utc();
    let created = OffsetDateTime::parse(&event.recorded_at, &Rfc3339)
        .map_err(|_| StoreError::Invalid("file-write grant timestamp is invalid".into()))?;
    let expires = OffsetDateTime::parse(&command.expires_at, &Rfc3339)
        .map_err(|_| StoreError::Invalid("file-write grant expiry is invalid".into()))?;
    if command.capability_grant_id.trim().is_empty()
        || command.capability_grant_id.len() > MAX_APPROVAL_ID_BYTES
        || event.workspace_id != command.workspace_id
        || event.entity_type != "capability_grant"
        || event.entity_id != command.capability_grant_id
        || event.event_type != "capability.grant.created.v1"
        || event.schema_version != 1
        || event.entity_revision != 1
        || event.event_id.trim().is_empty()
        || event.origin_runtime_id.trim().is_empty()
        || event.hlc_timestamp.trim().is_empty()
        || event.correlation_id.trim().is_empty()
        || event.recorded_at.is_empty()
        || expires <= created
        || expires <= now
        || expires - created > Duration::seconds(FILE_WRITE_GRANT_TTL_SECONDS)
        || created > now + Duration::seconds(60)
        || [
            command.capability_grant_id.as_str(),
            event.event_id.as_str(),
            event.origin_runtime_id.as_str(),
            event.hlc_timestamp.as_str(),
            event.correlation_id.as_str(),
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "file-write grant request is malformed or exceeds its bounds".into(),
        ));
    }
    Ok(())
}

fn validate_file_write_scope_request(
    command: &IssueAttemptFileWriteGrantCommit,
) -> Result<(), StoreError> {
    let request = &command.request;
    if command.workspace_id.trim().is_empty()
        || command.workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || command.request_id.trim().is_empty()
        || command.request_id.len() > MAX_REQUEST_ID_BYTES
        || request.attempt_id.trim().is_empty()
        || request.attempt_id.len() > MAX_APPROVAL_ID_BYTES
        || request.step_id.trim().is_empty()
        || request.step_id.len() > MAX_APPROVAL_ID_BYTES
        || request.workspace_root_id.trim().is_empty()
        || request.workspace_root_id.len() > MAX_APPROVAL_ID_BYTES
        || !valid_workspace_relative_path(&request.target_relative_path)
        || !valid_sha256(&request.base_revision_digest)
        || request.requested_max_bytes == 0
        || request.requested_max_bytes > MAX_FILE_WRITE_BYTES
        || request.candidate_resource.workspace_id != command.workspace_id
        || request.candidate_resource.resource_id.trim().is_empty()
        || request.candidate_resource.revision_id.trim().is_empty()
        || [
            command.workspace_id.as_str(),
            command.request_id.as_str(),
            request.attempt_id.as_str(),
            request.step_id.as_str(),
            request.workspace_root_id.as_str(),
            request.target_relative_path.as_str(),
            request.candidate_resource.resource_id.as_str(),
            request.candidate_resource.revision_id.as_str(),
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(
            "file-write scope request is malformed or exceeds its bounds".into(),
        ));
    }
    Ok(())
}

fn attempt_file_write_grant_request_digest(
    command: &IssueAttemptFileWriteGrantCommit,
) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "workspace_id": command.workspace_id,
        "request": command.request,
    }))?))
}

