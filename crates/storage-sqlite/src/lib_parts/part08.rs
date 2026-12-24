fn validate_workspace_root_revalidation_commit(
    commit: &WorkspaceRootRevalidationCommit,
) -> Result<(), StoreError> {
    let has_locator = commit.locator_binding.is_some();
    let has_identity = commit.file_identity_binding.is_some();
    let verified = has_locator && has_identity;
    if has_locator != has_identity
        || commit.request.principal_id != ROOT_REVALIDATOR_PRINCIPAL
        || commit.request.request_id.trim().is_empty()
        || commit.runtime_id.trim().is_empty()
        || commit.runtime_incarnation_id.trim().is_empty()
        || commit.root.workspace_id.trim().is_empty()
        || commit.root.workspace_root_id.trim().is_empty()
        || commit.root.resource_id != commit.resource.resource_id
        || commit.resource.workspace_id != commit.root.workspace_id
        || commit.location.resource_id != commit.resource.resource_id
        || commit.root.location_id != commit.location.location_id
        || commit.location.runtime_id != commit.runtime_id
        || commit.location.provider_ref != "litecowork.local_filesystem"
        || commit.location.writable
        || commit.location.observed_revision_id.is_some()
        || commit.location.observed_digest.is_some()
        || commit.location.observed_at.trim().is_empty()
        || !matches!(
            commit.root.status.as_str(),
            "ACTIVE" | "PAUSED" | "UNAVAILABLE"
        )
        || commit
            .request
            .request_payload
            .as_object()
            .is_none_or(|object| object.len() != 8)
        || commit
            .request
            .request_payload
            .get("operation")
            .and_then(Value::as_str)
            != Some("workspace.root.revalidate.v1")
        || commit
            .request
            .request_payload
            .get("workspace_id")
            .and_then(Value::as_str)
            != Some(commit.root.workspace_id.as_str())
        || commit
            .request
            .request_payload
            .get("workspace_root_id")
            .and_then(Value::as_str)
            != Some(commit.root.workspace_root_id.as_str())
        || commit
            .request
            .request_payload
            .get("runtime_id")
            .and_then(Value::as_str)
            != Some(commit.runtime_id.as_str())
        || commit
            .request
            .request_payload
            .get("runtime_incarnation_id")
            .and_then(Value::as_str)
            != Some(commit.runtime_incarnation_id.as_str())
        || commit
            .request
            .request_payload
            .get("expected_root_version")
            .and_then(Value::as_u64)
            != Some(commit.expected_root_version)
        || commit
            .request
            .request_payload
            .get("outcome")
            .and_then(Value::as_str)
            != Some(if verified { "VERIFIED" } else { "UNAVAILABLE" })
        || contains_private_path_field(&commit.request.request_payload)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot revalidation commit is inconsistent".to_owned(),
        ));
    }
    let reason_code = commit
        .request
        .request_payload
        .get("reason_code")
        .and_then(Value::as_str);
    if (verified && reason_code != Some("ROOT_IDENTITY_REVALIDATED"))
        || (!verified
            && !matches!(
                reason_code,
                Some(
                    "NO_PRIOR_BINDING"
                        | "LOCATOR_BINDING_MISSING"
                        | "FILE_IDENTITY_BINDING_MISSING"
                        | "BINDING_MISMATCH"
                        | "UNSUPPORTED_PLATFORM"
                        | "INVALID_LOCATOR"
                        | "IDENTITY_CHANGED"
                        | "IDENTITY_UNAVAILABLE"
                )
            ))
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot revalidation reason is invalid".to_owned(),
        ));
    }
    if verified {
        let locator = commit
            .locator_binding
            .as_ref()
            .expect("checked binding pair");
        let identity = commit
            .file_identity_binding
            .as_ref()
            .expect("checked binding pair");
        if commit.location.availability != "AVAILABLE"
            || locator.location_id != commit.location.location_id
            || locator.locator_ref_id != commit.location.locator_ref_id
            || locator.runtime_id != commit.runtime_id
            || locator.runtime_incarnation_id != commit.runtime_incarnation_id
            || locator.observed_at != commit.location.observed_at
            || locator.private_locator.trim().is_empty()
            || identity.location_id != commit.location.location_id
            || identity.runtime_id != commit.runtime_id
            || identity.runtime_incarnation_id != commit.runtime_incarnation_id
            || identity.observed_at != commit.location.observed_at
            || identity.raw_filesystem_instance_id.trim().is_empty()
            || identity.raw_file_id.trim().is_empty()
            || !valid_workspace_root_raw_identity(identity)
        {
            return Err(StoreError::Invalid(
                "verified WorkspaceRoot bindings are inconsistent".to_owned(),
            ));
        }
    } else if commit.location.availability != "UNAVAILABLE"
        || !matches!(commit.root.status.as_str(), "PAUSED" | "UNAVAILABLE")
    {
        return Err(StoreError::Invalid(
            "failed WorkspaceRoot revalidation must fail closed".to_owned(),
        ));
    }
    let root_status_changed = commit.root_event.is_some();
    if let Some(event) = &commit.root_event
        && (event.workspace_id != commit.root.workspace_id
            || event.entity_type != "WorkspaceRoot"
            || event.entity_id != commit.root.workspace_root_id
            || event.entity_revision != commit.root.version
            || event.origin_runtime_id != commit.runtime_id
            || event.recorded_at != commit.location.observed_at
            || event.event_type != "workspace.root.status.changed.v1"
            || event
                .payload
                .as_object()
                .is_none_or(|payload| payload.len() != 5)
            || event
                .payload
                .get("workspace_root_id")
                .and_then(Value::as_str)
                != Some(commit.root.workspace_root_id.as_str())
            || event.payload.get("to").and_then(Value::as_str) != Some(commit.root.status.as_str())
            || event.payload.get("reason_code").and_then(Value::as_str) != reason_code
            || event
                .payload
                .get("aggregate_version")
                .and_then(Value::as_u64)
                != Some(commit.root.version)
            || contains_private_path_field(&event.payload))
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot revalidation event is inconsistent".to_owned(),
        ));
    }
    let location_event = commit.location_event.as_ref().ok_or_else(|| {
        StoreError::Invalid("WorkspaceRoot revalidation location event is missing".to_owned())
    })?;
    if location_event.workspace_id != commit.root.workspace_id
        || location_event.entity_type != "Resource"
        || location_event.entity_id != commit.resource.resource_id
        || location_event.entity_revision != commit.resource.version
        || location_event.origin_runtime_id != commit.runtime_id
        || location_event.recorded_at != commit.location.observed_at
        || location_event.event_type != "resource.location.changed.v1"
        || location_event
            .payload
            .as_object()
            .is_none_or(|payload| payload.len() != 4)
        || location_event
            .payload
            .get("location_id")
            .and_then(Value::as_str)
            != Some(commit.location.location_id.as_str())
        || location_event
            .payload
            .get("resource_id")
            .and_then(Value::as_str)
            != Some(commit.resource.resource_id.as_str())
        || location_event
            .payload
            .get("availability")
            .and_then(Value::as_str)
            != Some(commit.location.availability.as_str())
        || location_event
            .payload
            .get("observed_at")
            .and_then(Value::as_str)
            != Some(commit.location.observed_at.as_str())
        || contains_private_path_field(&location_event.payload)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot location event is inconsistent".to_owned(),
        ));
    }
    if root_status_changed && commit.root.version != commit.expected_root_version.saturating_add(1)
        || !root_status_changed && commit.root.version != commit.expected_root_version
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot revalidation version is inconsistent".to_owned(),
        ));
    }
    Ok(())
}

fn private_locator_binding_matches(
    left: &storage_core::LocalResourceLocationBindingRecord,
    right: &storage_core::LocalResourceLocationBindingRecord,
) -> bool {
    left.location_id == right.location_id
        && left.locator_ref_id == right.locator_ref_id
        && left.runtime_id == right.runtime_id
        && left.runtime_incarnation_id == right.runtime_incarnation_id
        && left.private_locator == right.private_locator
        && left.observed_at == right.observed_at
}

fn file_identity_binding_matches(
    left: &storage_core::LocalFileIdentityBindingRecord,
    right: &storage_core::LocalFileIdentityBindingRecord,
) -> bool {
    left.location_id == right.location_id
        && left.runtime_id == right.runtime_id
        && left.runtime_incarnation_id == right.runtime_incarnation_id
        && left.raw_filesystem_instance_id == right.raw_filesystem_instance_id
        && left.raw_volume_id == right.raw_volume_id
        && left.raw_file_id == right.raw_file_id
        && left.raw_generation == right.raw_generation
        && left.platform_kind == right.platform_kind
        && left.observed_at == right.observed_at
}

fn commit_workspace_root_revalidation_transaction(
    connection: &mut Connection,
    commit: WorkspaceRootRevalidationCommit,
    root_state_ref: Option<AggregateStateRef>,
    resource_state_ref: Option<AggregateStateRef>,
) -> Result<CommittedWorkspaceRootRevalidation, StoreError> {
    validate_workspace_root_revalidation_commit(&commit)?;
    if root_state_ref
        .as_ref()
        .is_some_and(|state| state.entity_revision != commit.root.version)
        || resource_state_ref
            .as_ref()
            .is_none_or(|state| state.entity_revision != commit.resource.version)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot revalidation state reference is inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&commit.request.request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![commit.request.principal_id, commit.request.request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((prior_digest, response_json, response_digest)) = prior {
        if prior_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response_json = response_json.ok_or_else(|| {
            StoreError::Integrity("WorkspaceRoot revalidation receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "WorkspaceRoot revalidation receipt digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json).map_err(|_| {
            StoreError::Integrity("WorkspaceRoot revalidation receipt is invalid".to_owned())
        });
    }
    let runtime_current: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtimes WHERE runtime_id = ?1 AND current_incarnation_id = ?2)",
        params![commit.runtime_id, commit.runtime_incarnation_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !runtime_current {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let current_root = load_workspace_root(
        &tx,
        &commit.root.workspace_id,
        &commit.root.workspace_root_id,
    )?
    .ok_or(StoreError::NotFound)?;
    if current_root.status == "REVOKED" {
        return Err(StoreError::NotFound);
    }
    if current_root.version != commit.expected_root_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_root_version),
            actual: Some(current_root.version),
        });
    }
    if current_root.resource_id != commit.root.resource_id
        || current_root.location_id != commit.root.location_id
        || current_root.display_name != commit.root.display_name
        || current_root.watch_policy != commit.root.watch_policy
        || current_root.replication_policy != commit.root.replication_policy
        || current_root.added_by != commit.root.added_by
        || current_root.created_at != commit.root.created_at
        || (commit.root_event.is_none() && current_root.updated_at != commit.root.updated_at)
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_root_version),
            actual: Some(current_root.version),
        });
    }
    let current_resource = load_resource_record(
        &tx,
        &commit.resource.workspace_id,
        &commit.resource.resource_id,
    )?
    .ok_or(StoreError::NotFound)?;
    if current_resource != commit.resource {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let current_location = load_resource_location_record(
        &tx,
        &commit.resource.resource_id,
        &commit.location.location_id,
    )?
    .ok_or(StoreError::NotFound)?;
    if current_location.runtime_id != commit.runtime_id
        || current_location.locator_ref_id != commit.location.locator_ref_id
        || current_location.provider_ref != commit.location.provider_ref
        || current_location.availability == "REVOKED"
        || current_location.writable
        || current_location.observed_revision_id.is_some()
        || current_location.observed_digest.is_some()
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let verified = commit.locator_binding.is_some();
    let expected_status = if verified {
        if current_root.status == "UNAVAILABLE" {
            "ACTIVE"
        } else {
            current_root.status.as_str()
        }
    } else if current_root.status == "PAUSED" {
        // Preserve explicit owner intent independently from the location's observed
        // availability. A paused root stays paused even if its directory is offline.
        "PAUSED"
    } else {
        "UNAVAILABLE"
    };
    if commit.root.status != expected_status {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_root_version),
            actual: Some(current_root.version),
        });
    }
    let root_changed = commit.root.status != current_root.status;
    if root_changed != commit.root_event.is_some() {
        return Err(StoreError::Invalid(
            "WorkspaceRoot status event does not match the transition".to_owned(),
        ));
    }
    if (root_changed && commit.root.updated_at != commit.location.observed_at)
        || (!root_changed && commit.root.updated_at != current_root.updated_at)
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_root_version),
            actual: Some(current_root.version),
        });
    }
    if let Some(event) = &commit.root_event
        && event.payload.get("from").and_then(Value::as_str) != Some(current_root.status.as_str())
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_root_version),
            actual: Some(current_root.version),
        });
    }
    if let Some(locator) = &commit.locator_binding {
        let current_locator: Option<(String, String, String, String, String)> = tx.query_row(
            "SELECT locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at
             FROM resource_location_bindings WHERE location_id = ?1 AND runtime_incarnation_id = ?2",
            params![commit.location.location_id, commit.runtime_incarnation_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).optional().map_err(map_database_error)?;
        let current_identity: Option<FileIdentityBindingRow> = tx.query_row(
            "SELECT runtime_id, raw_filesystem_instance_id, raw_volume_id, raw_file_id, raw_generation, platform_kind, observed_at
             FROM file_identity_bindings WHERE location_id = ?1 AND runtime_incarnation_id = ?2",
            params![commit.location.location_id, commit.runtime_incarnation_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        ).optional().map_err(map_database_error)?;
        match (current_locator, current_identity) {
            (None, None) => {
                tx.execute(
                    "INSERT INTO resource_location_bindings(location_id, locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                    params![locator.location_id, locator.locator_ref_id, locator.runtime_id, locator.runtime_incarnation_id, locator.private_locator, locator.observed_at],
                ).map_err(map_database_error)?;
                let identity = commit
                    .file_identity_binding
                    .as_ref()
                    .expect("validated binding pair");
                tx.execute(
                    "INSERT INTO file_identity_bindings(location_id, runtime_id, runtime_incarnation_id, raw_filesystem_instance_id, raw_volume_id, raw_file_id, raw_generation, platform_kind, observed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![identity.location_id, identity.runtime_id, identity.runtime_incarnation_id, identity.raw_filesystem_instance_id, identity.raw_volume_id, identity.raw_file_id, identity.raw_generation, identity.platform_kind, identity.observed_at],
                ).map_err(map_database_error)?;
            }
            (
                Some((locator_ref_id, runtime_id, incarnation_id, private_locator, observed_at)),
                Some((
                    identity_runtime,
                    raw_fs,
                    raw_volume,
                    raw_file,
                    raw_generation,
                    platform,
                    identity_observed_at,
                )),
            ) => {
                let proposed_identity = commit
                    .file_identity_binding
                    .as_ref()
                    .expect("validated binding pair");
                let existing_locator = storage_core::LocalResourceLocationBindingRecord {
                    location_id: commit.location.location_id.clone(),
                    locator_ref_id,
                    runtime_id,
                    runtime_incarnation_id: incarnation_id,
                    private_locator,
                    observed_at,
                };
                let existing_identity = storage_core::LocalFileIdentityBindingRecord {
                    location_id: commit.location.location_id.clone(),
                    runtime_id: identity_runtime,
                    runtime_incarnation_id: commit.runtime_incarnation_id.clone(),
                    raw_filesystem_instance_id: raw_fs,
                    raw_volume_id: raw_volume,
                    raw_file_id: raw_file,
                    raw_generation,
                    platform_kind: platform,
                    observed_at: identity_observed_at,
                };
                if !private_locator_binding_matches(&existing_locator, locator)
                    || !file_identity_binding_matches(&existing_identity, proposed_identity)
                {
                    return Err(StoreError::Integrity(
                        "current-incarnation WorkspaceRoot binding conflicts".to_owned(),
                    ));
                }
            }
            _ => {
                return Err(StoreError::Integrity(
                    "current-incarnation WorkspaceRoot bindings are incomplete".to_owned(),
                ));
            }
        }
    } else {
        tx.execute("DELETE FROM resource_location_bindings WHERE location_id = ?1 AND runtime_id = ?2 AND runtime_incarnation_id = ?3", params![commit.location.location_id, commit.runtime_id, commit.runtime_incarnation_id]).map_err(map_database_error)?;
        tx.execute("DELETE FROM file_identity_bindings WHERE location_id = ?1 AND runtime_id = ?2 AND runtime_incarnation_id = ?3", params![commit.location.location_id, commit.runtime_id, commit.runtime_incarnation_id]).map_err(map_database_error)?;
    }
    if root_changed {
        let changed = tx.execute(
            "UPDATE workspace_roots SET status = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND workspace_root_id = ?5 AND version = ?6 AND status = ?7",
            params![commit.root.status, commit.root.updated_at, to_sql_i64(commit.root.version, "WorkspaceRoot version")?, commit.root.workspace_id, commit.root.workspace_root_id, to_sql_i64(commit.expected_root_version, "expected WorkspaceRoot version")?, current_root.status],
        ).map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_root_version),
                actual: None,
            });
        }
    }
    tx.execute(
        "UPDATE resource_locations SET availability = ?1, observed_at = ?2, last_checked_at = ?2 WHERE location_id = ?3 AND resource_id = ?4 AND runtime_id = ?5",
        params![commit.location.availability, commit.location.observed_at, commit.location.location_id, commit.location.resource_id, commit.runtime_id],
    ).map_err(map_database_error)?;
    let mut events = Vec::with_capacity(2);
    if let Some(event) = commit.root_event {
        events.push(insert_domain_event(
            &tx,
            event,
            root_state_ref.expect("validated root state"),
        )?);
    }
    events.push(insert_domain_event(
        &tx,
        commit.location_event.expect("validated location event"),
        resource_state_ref.expect("validated resource state"),
    )?);
    let result = CommittedWorkspaceRootRevalidation {
        root: commit.root,
        location: commit.location,
        events,
    };
    let response_json = String::from_utf8(canonical_json(&result)?).map_err(|_| {
        StoreError::Invalid("WorkspaceRoot revalidation result is invalid".to_owned())
    })?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), result.location.observed_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(result)
}

fn load_workspace_root(
    connection: &Connection,
    workspace_id: &str,
    workspace_root_id: &str,
) -> Result<Option<WorkspaceRootRecord>, StoreError> {
    let row: Option<WorkspaceRootRow> = connection
        .query_row(
            "SELECT workspace_root_id, workspace_id, resource_id, location_id, display_name,
                watch_policy, replication_policy, status, added_by_json, created_at,
                updated_at, version
         FROM workspace_roots WHERE workspace_id = ?1 AND workspace_root_id = ?2",
            params![workspace_id, workspace_root_id],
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
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    row.map(
        |(
            workspace_root_id,
            workspace_id,
            resource_id,
            location_id,
            display_name,
            watch_policy,
            replication_policy,
            status,
            added_by_json,
            created_at,
            updated_at,
            version,
        )| {
            let added_by = serde_json::from_str(&added_by_json).map_err(|error| {
                StoreError::Integrity(format!(
                    "WorkspaceRoot principal projection is invalid: {error}"
                ))
            })?;
            Ok(WorkspaceRootRecord {
                workspace_root_id,
                workspace_id,
                resource_id,
                location_id,
                display_name,
                watch_policy,
                replication_policy,
                status,
                added_by,
                created_at,
                updated_at,
                version: from_sql_i64(version, "WorkspaceRoot version")?,
            })
        },
    )
    .transpose()
}

fn list_workspace_roots_page(
    connection: &Connection,
    workspace_id: &str,
    status: Option<&str>,
    after_created_at: Option<&str>,
    after_workspace_root_id: Option<&str>,
    limit: usize,
) -> Result<Vec<storage_core::WorkspaceRootListRecord>, StoreError> {
    if workspace_id.trim().is_empty()
        || !(1..=101).contains(&limit)
        || after_created_at.is_some() != after_workspace_root_id.is_some()
        || status
            .is_some_and(|value| !matches!(value, "ACTIVE" | "PAUSED" | "REVOKED" | "UNAVAILABLE"))
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot page query is invalid".to_owned(),
        ));
    }
    let mut statement = connection.prepare(
        "SELECT w.workspace_root_id, w.workspace_id, w.resource_id, w.location_id, w.display_name,
                w.watch_policy, w.replication_policy, w.status, w.added_by_json, w.created_at,
                w.updated_at, w.version, l.availability
         FROM workspace_roots w
         JOIN resource_locations l ON l.location_id = w.location_id AND l.resource_id = w.resource_id
         WHERE workspace_id = ?1
           AND (?2 IS NULL OR w.status = ?2)
           AND (?3 IS NULL OR w.created_at < ?3 OR (w.created_at = ?3 AND w.workspace_root_id < ?4))
         ORDER BY w.created_at DESC, w.workspace_root_id DESC
         LIMIT ?5",
    ).map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                workspace_id,
                status,
                after_created_at,
                after_workspace_root_id,
                to_sql_i64(limit as u64, "WorkspaceRoot page limit")?,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, i64>(11)?,
                    row.get::<_, String>(12)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    rows.map(|row| {
        let (
            workspace_root_id,
            workspace_id,
            resource_id,
            location_id,
            display_name,
            watch_policy,
            replication_policy,
            status,
            added_by_json,
            created_at,
            updated_at,
            version,
            location_availability,
        ) = row.map_err(map_database_error)?;
        let added_by = serde_json::from_str(&added_by_json).map_err(|error| {
            StoreError::Integrity(format!(
                "WorkspaceRoot principal projection is invalid: {error}"
            ))
        })?;
        Ok(storage_core::WorkspaceRootListRecord {
            root: WorkspaceRootRecord {
                workspace_root_id,
                workspace_id,
                resource_id,
                location_id,
                display_name,
                watch_policy,
                replication_policy,
                status,
                added_by,
                created_at,
                updated_at,
                version: from_sql_i64(version, "WorkspaceRoot version")?,
            },
            location_availability,
        })
    })
    .collect()
}

fn list_workspace_root_revalidation_candidates(
    connection: &Connection,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    after_created_at: Option<&str>,
    after_workspace_root_id: Option<&str>,
    limit: usize,
) -> Result<Vec<WorkspaceRootRevalidationCandidate>, StoreError> {
    if runtime_id.trim().is_empty()
        || runtime_incarnation_id.trim().is_empty()
        || !(1..=101).contains(&limit)
        || after_created_at.is_some() != after_workspace_root_id.is_some()
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot revalidation page is invalid".to_owned(),
        ));
    }
    let current: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtimes WHERE runtime_id = ?1 AND current_incarnation_id = ?2)",
        params![runtime_id, runtime_incarnation_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !current {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let mut statement = connection.prepare(
        "SELECT w.created_at, w.workspace_root_id
         FROM workspace_roots w
         JOIN resource_locations l ON l.location_id = w.location_id AND l.resource_id = w.resource_id
         WHERE l.runtime_id = ?1
           AND w.status <> 'REVOKED'
           AND (?2 IS NULL OR w.created_at < ?2 OR (w.created_at = ?2 AND w.workspace_root_id < ?3))
         ORDER BY w.created_at DESC, w.workspace_root_id DESC
         LIMIT ?4",
    ).map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                runtime_id,
                after_created_at,
                after_workspace_root_id,
                to_sql_i64(limit as u64, "WorkspaceRoot revalidation page size")?
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(map_database_error)?;
    let mut identities = Vec::new();
    for row in rows {
        identities.push(row.map_err(map_database_error)?);
    }
    let mut candidates = Vec::with_capacity(identities.len());
    for (_, workspace_root_id) in identities {
        let root = find_workspace_root_by_runtime(connection, runtime_id, &workspace_root_id)?
            .ok_or_else(|| {
                StoreError::Integrity("WorkspaceRoot projection is incomplete".to_owned())
            })?;
        let resource = load_resource_record(connection, &root.workspace_id, &root.resource_id)?
            .ok_or_else(|| {
                StoreError::Integrity("WorkspaceRoot Resource projection is incomplete".to_owned())
            })?;
        let location =
            load_resource_location_record(connection, &root.resource_id, &root.location_id)?
                .ok_or_else(|| {
                    StoreError::Integrity(
                        "WorkspaceRoot location projection is incomplete".to_owned(),
                    )
                })?;
        let bindings = load_workspace_root_revalidation_bindings(
            connection,
            runtime_id,
            runtime_incarnation_id,
            &location,
        )?;
        candidates.push(WorkspaceRootRevalidationCandidate {
            root,
            resource,
            location,
            bindings,
        });
    }
    Ok(candidates)
}

fn find_workspace_root_by_runtime(
    connection: &Connection,
    runtime_id: &str,
    workspace_root_id: &str,
) -> Result<Option<WorkspaceRootRecord>, StoreError> {
    let workspace_id: Option<String> = connection
        .query_row(
            "SELECT w.workspace_id FROM workspace_roots w JOIN resource_locations l
           ON l.location_id = w.location_id AND l.resource_id = w.resource_id
         WHERE w.workspace_root_id = ?1 AND l.runtime_id = ?2 AND w.status <> 'REVOKED'",
            params![workspace_root_id, runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match workspace_id {
        Some(workspace_id) => load_workspace_root(connection, &workspace_id, workspace_root_id),
        None => Ok(None),
    }
}

fn load_resource_record(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<Option<ResourceRecord>, StoreError> {
    let row: Option<ResourceRecordRow> = connection.query_row(
        "SELECT kind, provider_identity_json, identity_digest, display_name, current_revision_id,
                sensitivity, provenance_json, created_at, updated_at, version
         FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
        params![workspace_id, resource_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?)),
    ).optional().map_err(map_database_error)?;
    row.map(
        |(
            kind,
            provider_identity,
            identity_digest,
            display_name,
            current_revision_id,
            sensitivity,
            provenance,
            created_at,
            updated_at,
            version,
        )| {
            Ok(ResourceRecord {
                resource_id: resource_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                kind,
                provider_identity: serde_json::from_str(&provider_identity).map_err(|_| {
                    StoreError::CorruptSchema("Resource identity projection is invalid".to_owned())
                })?,
                identity_digest,
                display_name,
                current_revision_id,
                sensitivity,
                provenance: serde_json::from_str(&provenance).map_err(|_| {
                    StoreError::CorruptSchema(
                        "Resource provenance projection is invalid".to_owned(),
                    )
                })?,
                created_at,
                updated_at,
                version: from_sql_i64(version, "Resource version")?,
            })
        },
    )
    .transpose()
}

fn load_resource_detail_record(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<Option<storage_core::ResourceDetailRecord>, StoreError> {
    let Some(resource) = load_resource_record(connection, workspace_id, resource_id)? else {
        return Ok(None);
    };
    let context_document_json: Option<String> = connection.query_row(
        "SELECT context_document_json FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
        params![workspace_id, resource_id],
        |row| row.get(0),
    ).optional().map_err(map_database_error)?.flatten();
    let context_document = context_document_json
        .map(|value| {
            serde_json::from_str(&value).map_err(|_| {
                StoreError::CorruptSchema("ContextDocument metadata is invalid".to_owned())
            })
        })
        .transpose()?;
    Ok(Some(storage_core::ResourceDetailRecord {
        resource,
        context_document,
    }))
}

fn list_resource_location_views(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
) -> Result<Option<Vec<ResourceLocationViewRecord>>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT resource.current_revision_id, revision.content_digest,
                    location.location_id, location.resource_id, location.runtime_id,
                    location.environment_id, location.connection_id, location.availability,
                    location.writable, location.observed_revision_id, location.observed_digest,
                    location.observed_at, location.last_checked_at
             FROM resources resource
             LEFT JOIN resource_revisions revision
               ON revision.resource_id = resource.resource_id
              AND revision.resource_revision_id = resource.current_revision_id
             LEFT JOIN resource_locations location
               ON location.resource_id = resource.resource_id
              AND NOT EXISTS (
                SELECT 1
                FROM workspace_root_file_locations membership
                LEFT JOIN workspace_roots root
                  ON root.workspace_id = membership.workspace_id
                 AND root.workspace_root_id = membership.workspace_root_id
                WHERE membership.location_id = location.location_id
                  AND (root.workspace_root_id IS NULL OR root.status <> 'ACTIVE')
              )
             WHERE resource.workspace_id = ?1 AND resource.resource_id = ?2
             ORDER BY location.location_id ASC",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(params![workspace_id, resource_id], |row| {
            let current_revision_id: Option<String> = row.get(0)?;
            let current_digest: Option<String> = row.get(1)?;
            let Some(location_id) = row.get::<_, Option<String>>(2)? else {
                return Ok(None);
            };
            let availability: String = row.get(7)?;
            let observed_revision_id: Option<String> = row.get(9)?;
            let observed_digest: Option<String> = row.get(10)?;
            let freshness = match availability.as_str() {
                "OFFLINE" | "REVOKED" | "UNAVAILABLE" => "UNAVAILABLE",
                "PLACEHOLDER" | "UNKNOWN" => "UNKNOWN",
                "AVAILABLE"
                    if current_revision_id.is_some()
                        && observed_revision_id == current_revision_id
                        && observed_digest.is_some()
                        && observed_digest == current_digest =>
                {
                    "CURRENT"
                }
                "AVAILABLE"
                    if current_revision_id.is_none()
                        || current_digest.is_none()
                        || observed_revision_id.is_none()
                        || observed_digest.is_none() =>
                {
                    "UNKNOWN"
                }
                "AVAILABLE" => "STALE",
                _ => "UNKNOWN",
            }
            .to_owned();
            Ok(Some(ResourceLocationViewRecord {
                location_id,
                resource_id: row.get(3)?,
                runtime_id: row.get(4)?,
                environment_id: row.get(5)?,
                connection_id: row.get(6)?,
                availability,
                writable: row.get::<_, i64>(8)? != 0,
                observed_revision_id,
                observed_digest,
                observed_at: row.get(11)?,
                last_checked_at: row.get(12)?,
                freshness,
            }))
        })
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(rows.into_iter().flatten().collect()))
}

fn list_resource_revision_records_page(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
    after_revision_id: Option<&str>,
    limit: usize,
) -> Result<Vec<storage_core::ResourceRevisionViewRecord>, StoreError> {
    if !(1..=201).contains(&limit) || after_revision_id.is_some_and(|value| value.trim().is_empty())
    {
        return Err(StoreError::Invalid(
            "Resource revision page query is invalid".to_owned(),
        ));
    }
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resources WHERE workspace_id = ?1 AND resource_id = ?2)",
            params![workspace_id, resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let after_rowid = if let Some(cursor_revision_id) = after_revision_id {
        connection.query_row(
            "SELECT rowid FROM resource_revisions WHERE resource_id = ?1 AND resource_revision_id = ?2",
            params![resource_id, cursor_revision_id],
            |row| row.get::<_, i64>(0),
        ).optional().map_err(map_database_error)?
            .ok_or_else(|| StoreError::Invalid("Resource revision cursor is no longer valid".to_owned()))?
    } else {
        0
    };
    let mut statement = connection.prepare(
        "SELECT revision.rowid, revision.resource_revision_id, revision.provider_revision, revision.content_digest,
                revision.size_bytes, revision.media_type, revision.observed_at, revision.created_by_json,
                NOT EXISTS(SELECT 1 FROM resource_revision_parents child
                           WHERE child.resource_id = revision.resource_id
                             AND child.parent_revision_id = revision.resource_revision_id) AS is_head
         FROM resource_revisions revision
         WHERE revision.resource_id = ?1 AND revision.rowid > ?2
         ORDER BY revision.rowid
         LIMIT ?3"
    ).map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                resource_id,
                after_rowid,
                to_sql_i64(limit as u64, "Resource revision page size")?
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, bool>(8)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    let mut result = Vec::new();
    for row in rows {
        let (
            _rowid,
            revision_id,
            provider_revision,
            content_digest,
            size_bytes,
            media_type,
            observed_at,
            created_by,
            is_head,
        ) = row.map_err(map_database_error)?;
        let mut parents_statement = connection.prepare(
            "SELECT parent_revision_id FROM resource_revision_parents WHERE resource_id = ?1 AND child_revision_id = ?2 ORDER BY parent_revision_id"
        ).map_err(map_database_error)?;
        let parents = parents_statement
            .query_map(params![resource_id, revision_id], |row| {
                row.get::<_, String>(0)
            })
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?;
        result.push(storage_core::ResourceRevisionViewRecord {
            revision: ResourceRevisionRecord {
                resource_revision_id: revision_id,
                resource_id: resource_id.to_owned(),
                parent_revision_ids: parents,
                provider_revision,
                content_digest,
                size_bytes: size_bytes
                    .map(|value| from_sql_i64(value, "Resource revision size"))
                    .transpose()?,
                media_type,
                observed_at,
                created_by: serde_json::from_str(&created_by).map_err(|_| {
                    StoreError::CorruptSchema("Resource revision author is invalid".to_owned())
                })?,
            },
            is_head,
        });
    }
    Ok(result)
}

fn load_resource_location_record(
    connection: &Connection,
    resource_id: &str,
    location_id: &str,
) -> Result<Option<ResourceLocationRecord>, StoreError> {
    // Fail closed: a membership row whose WorkspaceRoot row is absent is not a grant,
    // so the predicate below treats a missing root exactly like a non-ACTIVE one.
    let row: Option<ResourceLocationRow> = connection
        .query_row(
            "SELECT resource_id, runtime_id, locator_ref_id, provider_ref, availability, writable,
                observed_revision_id, observed_digest, observed_at
         FROM resource_locations location
         WHERE location.location_id = ?1 AND location.resource_id = ?2
           AND NOT EXISTS (
             SELECT 1
             FROM workspace_root_file_locations membership
             LEFT JOIN workspace_roots root
               ON root.workspace_id = membership.workspace_id
              AND root.workspace_root_id = membership.workspace_root_id
             WHERE membership.location_id = location.location_id
               AND (root.workspace_root_id IS NULL OR root.status <> 'ACTIVE')
           )",
            params![location_id, resource_id],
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
                    row.get(8)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    row.map(
        |(
            resource_id,
            runtime_id,
            locator_ref_id,
            provider_ref,
            availability,
            writable,
            observed_revision_id,
            observed_digest,
            observed_at,
        )| {
            Ok(ResourceLocationRecord {
                location_id: location_id.to_owned(),
                resource_id,
                runtime_id,
                locator_ref_id,
                provider_ref,
                availability,
                writable: writable != 0,
                observed_revision_id,
                observed_digest,
                observed_at,
            })
        },
    )
    .transpose()
}

