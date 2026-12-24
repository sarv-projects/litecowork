fn resume_workspace_root_transaction(
    connection: &mut Connection,
    commit: WorkspaceRootResumeCommit,
    root_state_ref: AggregateStateRef,
    resource_state_ref: AggregateStateRef,
) -> Result<CommittedWorkspaceRootStatus, StoreError> {
    validate_workspace_root_resume_commit(&commit)?;
    if root_state_ref.entity_revision != commit.root.version
        || resource_state_ref.entity_revision != commit.resource.version
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot Resume state references are inconsistent".to_owned(),
        ));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(receipt) = get_workspace_root_status_receipt(&tx, &commit.request)? {
        return Ok(receipt);
    }
    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&commit.root.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match workspace {
        Some((owner, status)) if status == "ACTIVE" && owner == commit.request.principal_id => {}
        Some((owner, _)) if owner != commit.request.principal_id => {
            return Err(StoreError::NotFound);
        }
        Some(_) | None => return Err(StoreError::NotFound),
    }
    let runtime_ready: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM runtimes r
           JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id
           WHERE r.runtime_id = ?1 AND r.current_incarnation_id = ?2
             AND r.trust_zone = 'PERSONAL_DEVICE'
             AND r.availability IN ('ONLINE', 'DEGRADED')
             AND i.recovery_state IN ('READY', 'DEGRADED')
         )",
        params![commit.runtime_id, commit.runtime_incarnation_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !runtime_ready {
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
    if current_root.version != commit.expected_version
        || current_root.status != "PAUSED"
        || commit.root.resource_id != current_root.resource_id
        || commit.root.location_id != current_root.location_id
        || commit.root.display_name != current_root.display_name
        || commit.root.watch_policy != current_root.watch_policy
        || commit.root.replication_policy != current_root.replication_policy
        || commit.root.added_by != current_root.added_by
        || commit.root.created_at != current_root.created_at
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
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
        || current_location.availability != "AVAILABLE"
        || current_location.writable
        || current_location.observed_revision_id.is_some()
        || current_location.observed_digest.is_some()
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
            actual: Some(current_root.version),
        });
    }
    let previous_bindings = load_workspace_root_revalidation_bindings(
        &tx,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
        &current_location,
    )?;
    let source_matches = match previous_bindings {
        WorkspaceRootRevalidationBindings::Previous {
            locator,
            file_identity,
        }
        | WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        } => {
            private_locator_binding_matches(&locator, &commit.previous_locator_binding)
                && file_identity_binding_matches(
                    &file_identity,
                    &commit.previous_file_identity_binding,
                )
        }
        WorkspaceRootRevalidationBindings::Unavailable(_) => false,
    };
    if !source_matches {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let current_locator: Option<(String, String, String, String, String)> = tx.query_row(
        "SELECT locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at
         FROM resource_location_bindings WHERE location_id = ?1 AND runtime_id = ?2 AND runtime_incarnation_id = ?3",
        params![commit.location.location_id, commit.runtime_id, commit.runtime_incarnation_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(map_database_error)?;
    let current_identity: Option<FileIdentityBindingRow> = tx.query_row(
        "SELECT runtime_id, raw_filesystem_instance_id, raw_volume_id, raw_file_id, raw_generation, platform_kind, observed_at
         FROM file_identity_bindings WHERE location_id = ?1 AND runtime_id = ?2 AND runtime_incarnation_id = ?3",
        params![commit.location.location_id, commit.runtime_id, commit.runtime_incarnation_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
    ).optional().map_err(map_database_error)?;
    match (current_locator, current_identity) {
        (None, None) => {
            tx.execute(
                "INSERT INTO resource_location_bindings(location_id, locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                params![commit.locator_binding.location_id, commit.locator_binding.locator_ref_id,
                    commit.locator_binding.runtime_id, commit.locator_binding.runtime_incarnation_id,
                    commit.locator_binding.private_locator, commit.locator_binding.observed_at],
            ).map_err(map_database_error)?;
            tx.execute(
                "INSERT INTO file_identity_bindings(location_id, runtime_id, runtime_incarnation_id, raw_filesystem_instance_id, raw_volume_id, raw_file_id, raw_generation, platform_kind, observed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![commit.file_identity_binding.location_id, commit.file_identity_binding.runtime_id,
                    commit.file_identity_binding.runtime_incarnation_id, commit.file_identity_binding.raw_filesystem_instance_id,
                    commit.file_identity_binding.raw_volume_id, commit.file_identity_binding.raw_file_id,
                    commit.file_identity_binding.raw_generation, commit.file_identity_binding.platform_kind,
                    commit.file_identity_binding.observed_at],
            ).map_err(map_database_error)?;
        }
        (
            Some((locator_ref, runtime, incarnation, private_locator, _)),
            Some((identity_runtime, raw_fs, volume, raw_file, generation, platform, _)),
        ) => {
            let existing_locator = storage_core::LocalResourceLocationBindingRecord {
                location_id: commit.location.location_id.clone(),
                locator_ref_id: locator_ref,
                runtime_id: runtime,
                runtime_incarnation_id: incarnation,
                private_locator,
                observed_at: String::new(),
            };
            let proposed_locator_identity = storage_core::LocalResourceLocationBindingRecord {
                observed_at: String::new(),
                ..commit.locator_binding.clone()
            };
            let existing_file_identity = storage_core::LocalFileIdentityBindingRecord {
                location_id: commit.location.location_id.clone(),
                runtime_id: identity_runtime,
                runtime_incarnation_id: commit.runtime_incarnation_id.clone(),
                raw_filesystem_instance_id: raw_fs,
                raw_volume_id: volume,
                raw_file_id: raw_file,
                raw_generation: generation,
                platform_kind: platform,
                observed_at: String::new(),
            };
            let proposed_file_identity = storage_core::LocalFileIdentityBindingRecord {
                observed_at: String::new(),
                ..commit.file_identity_binding
            };
            if !private_locator_binding_matches(&existing_locator, &proposed_locator_identity)
                || !file_identity_binding_matches(&existing_file_identity, &proposed_file_identity)
            {
                return Err(StoreError::Integrity(
                    "current-incarnation WorkspaceRoot binding conflicts".to_owned(),
                ));
            }
            tx.execute(
                "UPDATE resource_location_bindings SET observed_at = ?1 WHERE location_id = ?2 AND runtime_id = ?3 AND runtime_incarnation_id = ?4",
                params![commit.location.observed_at, commit.location.location_id, commit.runtime_id, commit.runtime_incarnation_id],
            ).map_err(map_database_error)?;
            tx.execute(
                "UPDATE file_identity_bindings SET observed_at = ?1 WHERE location_id = ?2 AND runtime_id = ?3 AND runtime_incarnation_id = ?4",
                params![commit.location.observed_at, commit.location.location_id, commit.runtime_id, commit.runtime_incarnation_id],
            ).map_err(map_database_error)?;
        }
        _ => {
            return Err(StoreError::Integrity(
                "current-incarnation WorkspaceRoot bindings are incomplete".to_owned(),
            ));
        }
    }
    let changed_root = tx.execute(
        "UPDATE workspace_roots SET status = 'ACTIVE', updated_at = ?1, version = ?2 WHERE workspace_id = ?3 AND workspace_root_id = ?4 AND status = 'PAUSED' AND version = ?5",
        params![commit.root.updated_at, to_sql_i64(commit.root.version, "WorkspaceRoot version")?,
            commit.root.workspace_id, commit.root.workspace_root_id,
            to_sql_i64(commit.expected_version, "expected WorkspaceRoot version")?],
    ).map_err(map_database_error)?;
    if changed_root != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
            actual: None,
        });
    }
    let changed_location = tx.execute(
        "UPDATE resource_locations SET availability = 'AVAILABLE', observed_at = ?1, last_checked_at = ?1 WHERE location_id = ?2 AND resource_id = ?3 AND runtime_id = ?4 AND availability <> 'REVOKED'",
        params![commit.location.observed_at, commit.location.location_id, commit.location.resource_id, commit.runtime_id],
    ).map_err(map_database_error)?;
    if changed_location != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
            actual: Some(commit.expected_version),
        });
    }
    let event = insert_domain_event(&tx, &commit.root_event, &root_state_ref)?;
    insert_domain_event(&tx, &commit.location_event, &resource_state_ref)?;
    let root_updated_at = commit.root.updated_at.clone();
    let result = CommittedWorkspaceRootStatus {
        root: commit.root,
        location_availability: Some("AVAILABLE".to_owned()),
        event,
    };
    let response_json = String::from_utf8(canonical_json(&result)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id,
            digest(&canonical_json(&commit.request.request_payload)?), response_json,
            digest(response_json.as_bytes()), root_updated_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(result)
}

fn update_workspace_root_status_transaction(
    connection: &mut Connection,
    commit: WorkspaceRootStatusCommit,
    root_state_ref: AggregateStateRef,
) -> Result<CommittedWorkspaceRootStatus, StoreError> {
    validate_workspace_root_status_commit(&commit)?;
    if root_state_ref.entity_revision != commit.root.version {
        return Err(StoreError::Invalid(
            "WorkspaceRoot aggregate state revision is inconsistent".to_owned(),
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
            return Err(StoreError::IdempotencyConflict);
        }
        let response_json = response_json.ok_or_else(|| {
            StoreError::Integrity("WorkspaceRoot status receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "WorkspaceRoot status receipt digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }
    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&commit.root.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match workspace {
        Some((owner, status)) if owner == commit.request.principal_id && status == "ACTIVE" => {}
        Some((owner, _)) if owner != commit.request.principal_id => {
            return Err(StoreError::NotFound);
        }
        Some(_) | None => return Err(StoreError::NotFound),
    }
    let current = load_workspace_root(
        &tx,
        &commit.root.workspace_id,
        &commit.root.workspace_root_id,
    )?
    .ok_or(StoreError::NotFound)?;
    if current.version != commit.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
            actual: Some(current.version),
        });
    }
    let transition_allowed = match commit.action {
        WorkspaceRootStatusAction::Pause => current.status == "ACTIVE",
        WorkspaceRootStatusAction::Resume => current.status == "PAUSED",
        WorkspaceRootStatusAction::Revoke => {
            matches!(current.status.as_str(), "ACTIVE" | "PAUSED" | "UNAVAILABLE")
        }
    };
    if !transition_allowed
        || commit.event.payload.get("from").and_then(Value::as_str) != Some(current.status.as_str())
        || commit.root.workspace_id != current.workspace_id
        || commit.root.resource_id != current.resource_id
        || commit.root.location_id != current.location_id
        || commit.root.display_name != current.display_name
        || commit.root.watch_policy != current.watch_policy
        || commit.root.replication_policy != current.replication_policy
        || commit.root.added_by != current.added_by
        || commit.root.created_at != current.created_at
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
            actual: Some(current.version),
        });
    }
    if commit.action == WorkspaceRootStatusAction::Resume {
        let runtime_id = commit
            .runtime_id
            .as_deref()
            .ok_or_else(|| StoreError::Invalid("root resume requires a Runtime".to_owned()))?;
        let runtime_incarnation_id = commit.runtime_incarnation_id.as_deref().ok_or_else(|| {
            StoreError::Invalid("root resume requires a Runtime incarnation".to_owned())
        })?;
        let identity_ready: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM resource_locations l JOIN resource_location_bindings lb ON lb.location_id = l.location_id AND lb.locator_ref_id = l.locator_ref_id JOIN file_identity_bindings fib ON fib.location_id = lb.location_id AND fib.runtime_id = lb.runtime_id AND fib.runtime_incarnation_id = lb.runtime_incarnation_id JOIN runtimes r ON r.runtime_id = lb.runtime_id AND r.current_incarnation_id = lb.runtime_incarnation_id JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE l.location_id = ?1 AND l.resource_id = ?2 AND l.runtime_id = ?3 AND l.availability = 'AVAILABLE' AND lb.runtime_id = ?3 AND lb.runtime_incarnation_id = ?4 AND i.recovery_state IN ('READY', 'DEGRADED'))",
            params![commit.root.location_id, commit.root.resource_id, runtime_id, runtime_incarnation_id],
            |row| row.get(0),
        ).map_err(map_database_error)?;
        if !identity_ready {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_version),
                actual: Some(current.version),
            });
        }
    }
    let changed = tx.execute(
        "UPDATE workspace_roots SET status = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND workspace_root_id = ?5 AND status = ?6 AND version = ?7",
        params![commit.action.target_status(), commit.root.updated_at, to_sql_i64(commit.root.version, "WorkspaceRoot version")?, commit.root.workspace_id, commit.root.workspace_root_id, current.status, to_sql_i64(commit.expected_version, "expected WorkspaceRoot version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_version),
            actual: None,
        });
    }
    if commit.action == WorkspaceRootStatusAction::Revoke {
        resource_index::workspace_root_membership::fence_revoked_workspace_root_file_locations(
            &tx,
            &commit.root.workspace_id,
            &commit.root.workspace_root_id,
            &commit.root.updated_at,
        )?;
        tx.execute(
            "UPDATE resource_locations SET availability = 'REVOKED', writable = 0 WHERE location_id = ?1 AND resource_id = ?2",
            params![commit.root.location_id, commit.root.resource_id],
        ).map_err(map_database_error)?;
        tx.execute(
            "DELETE FROM resource_location_bindings WHERE location_id = ?1",
            [&commit.root.location_id],
        )
        .map_err(map_database_error)?;
        tx.execute(
            "DELETE FROM file_identity_bindings WHERE location_id = ?1",
            [&commit.root.location_id],
        )
        .map_err(map_database_error)?;
        tx.execute(
            "DELETE FROM workspace_replication_roots WHERE workspace_id = ?1 AND workspace_root_id = ?2",
            params![commit.root.workspace_id, commit.root.workspace_root_id],
        ).map_err(map_database_error)?;
    }
    let event = insert_domain_event(&tx, &commit.event, &root_state_ref)?;
    let location_availability: String = tx.query_row(
        "SELECT availability FROM resource_locations WHERE location_id = ?1 AND resource_id = ?2",
        params![commit.root.location_id, commit.root.resource_id],
        |row| row.get(0),
    ).optional().map_err(map_database_error)?
        .ok_or_else(|| StoreError::Integrity("WorkspaceRoot ResourceLocation disappeared during status change".to_owned()))?;
    let result = CommittedWorkspaceRootStatus {
        root: commit.root,
        location_availability: Some(location_availability),
        event,
    };
    let response_json = String::from_utf8(canonical_json(&result)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), result.root.updated_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(result)
}

const WORKSPACE_ROOT_SCAN_OPERATION: &str = "workspace.root.scan.v1";

fn validate_workspace_root_scan_request(
    request: &WorkspaceCreateRequest,
) -> Result<(), StoreError> {
    let payload = &request.request_payload;
    let object = payload.as_object();
    let required_string = |field: &str| {
        payload
            .get(field)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty() && !value.contains('\0'))
    };
    if request.principal_id.trim().is_empty()
        || request.principal_id.contains('\0')
        || !valid_shared_idempotency_key(&request.request_id)
        || contains_private_path_field(payload)
        || object.is_none_or(|object| object.len() != 4)
        || required_string("operation") != Some(WORKSPACE_ROOT_SCAN_OPERATION)
        || required_string("workspace_id").is_none()
        || required_string("workspace_root_id").is_none()
        || payload
            .get("root_version")
            .and_then(Value::as_u64)
            .is_none_or(|version| version == 0)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot scan receipt request is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn validate_workspace_root_scan_result(
    result: &WorkspaceRootScanResult,
    workspace_id: &str,
    workspace_root_id: &str,
    request_id: &str,
    root_version: u64,
) -> Result<(), StoreError> {
    let partial_reason_valid = matches!(
        (&result.status, result.partial_reason.as_deref()),
        (WorkspaceRootScanStatus::Complete, None)
            | (
                WorkspaceRootScanStatus::Partial,
                Some(
                    "TIME_LIMIT_REACHED"
                        | "SCAN_BUDGET_REACHED"
                        | "ENTRY_CHANGED_OR_UNREADABLE"
                        | "MOUNT_BOUNDARY_REACHED",
                ),
            )
    );
    if result.workspace_id != workspace_id
        || result.workspace_root_id != workspace_root_id
        || result.request_id != request_id
        || result.root_version != root_version
        || root_version == 0
        || result.entries_examined > storage_core::MAX_WORKSPACE_ROOT_SCAN_ENTRIES
        || result.files_observed > result.entries_examined
        || !partial_reason_valid
        || result.completed_at.len() > 64
        || OffsetDateTime::parse(&result.completed_at, &Rfc3339).is_err()
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot scan result is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn validate_workspace_root_scan_commit(commit: &WorkspaceRootScanCommit) -> Result<(), StoreError> {
    validate_workspace_root_scan_request(&commit.request)?;
    let payload = &commit.request.request_payload;
    let payload_version = payload
        .get("root_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| StoreError::Invalid("WorkspaceRoot scan version is invalid".to_owned()))?;
    if commit.workspace_id.trim().is_empty()
        || commit.workspace_root_id.trim().is_empty()
        || commit.runtime_id.trim().is_empty()
        || commit.runtime_incarnation_id.trim().is_empty()
        || [
            commit.workspace_id.as_str(),
            commit.workspace_root_id.as_str(),
            commit.runtime_id.as_str(),
            commit.runtime_incarnation_id.as_str(),
        ]
        .iter()
        .any(|value| value.contains('\0'))
        || payload.get("workspace_id").and_then(Value::as_str) != Some(commit.workspace_id.as_str())
        || payload.get("workspace_root_id").and_then(Value::as_str)
            != Some(commit.workspace_root_id.as_str())
        || payload_version != commit.expected_root_version
        || commit.observations.len() != commit.result.files_observed as usize
        || commit.observations.len() > MAX_WORKSPACE_ROOT_SCAN_ENTRIES as usize
        || commit.memberships.len() > commit.observations.len()
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot scan commit does not match its receipt request".to_owned(),
        ));
    }
    let observations_by_id: HashMap<_, _> = commit
        .observations
        .iter()
        .map(|observation| (observation.observation_id.as_str(), observation))
        .collect();
    if observations_by_id.len() != commit.observations.len() {
        return Err(StoreError::Invalid(
            "WorkspaceRoot scan contains duplicate observation identities".to_owned(),
        ));
    }
    let mut membership_ids = HashSet::with_capacity(commit.memberships.len());
    for membership in &commit.memberships {
        let candidate = &membership.observation;
        let Some(observation) = observations_by_id.get(candidate.observation_id.as_str()) else {
            return Err(StoreError::Invalid(
                "WorkspaceRoot membership has no matching scan observation".to_owned(),
            ));
        };
        if !membership_ids.insert(candidate.observation_id.as_str())
            || candidate.file_identity_digest != observation.file_identity_digest
            || candidate.display_name != observation.display_name
            || candidate.size_bytes != observation.size_bytes
            || candidate.modified_at != observation.modified_at
            || candidate.observed_at != observation.observed_at
            || candidate.private_relative_locator != observation.private_relative_locator
        {
            return Err(StoreError::Invalid(
                "WorkspaceRoot membership does not match its scan observation".to_owned(),
            ));
        }
    }
    validate_workspace_root_scan_result(
        &commit.result,
        &commit.workspace_id,
        &commit.workspace_root_id,
        &commit.request.request_id,
        commit.expected_root_version,
    )
}

fn get_workspace_root_scan_candidate(
    connection: &mut Connection,
    principal_id: &str,
    workspace_id: &str,
    workspace_root_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Result<Option<WorkspaceRootScanCandidate>, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(map_database_error)?;
    let candidate = get_workspace_root_scan_candidate_snapshot(
        &tx,
        principal_id,
        workspace_id,
        workspace_root_id,
        runtime_id,
        runtime_incarnation_id,
    )?;
    tx.commit().map_err(map_database_error)?;
    Ok(candidate)
}

fn get_workspace_root_scan_candidate_snapshot(
    connection: &Connection,
    principal_id: &str,
    workspace_id: &str,
    workspace_root_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Result<Option<WorkspaceRootScanCandidate>, StoreError> {
    let workspace_owner_and_status: Option<(String, String)> = connection
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if !matches!(workspace_owner_and_status, Some((ref owner, ref status)) if owner == principal_id && status == "ACTIVE")
    {
        return Ok(None);
    }

    let Some(root) = load_workspace_root(connection, workspace_id, workspace_root_id)? else {
        return Ok(None);
    };
    if root.status != "ACTIVE" {
        return Ok(None);
    }
    let Some(resource) = load_resource_record(connection, workspace_id, &root.resource_id)? else {
        return Err(StoreError::Integrity(
            "WorkspaceRoot Resource projection is missing".to_owned(),
        ));
    };
    let Some(location) =
        load_resource_location_record(connection, &root.resource_id, &root.location_id)?
    else {
        return Err(StoreError::Integrity(
            "WorkspaceRoot ResourceLocation projection is missing".to_owned(),
        ));
    };
    if resource.workspace_id != workspace_id
        || resource.kind != "FOLDER"
        || resource
            .provider_identity
            .get("provider_instance_id")
            .and_then(Value::as_str)
            != Some("litecowork.local_filesystem")
        || location.resource_id != root.resource_id
        || location.location_id != root.location_id
        || location.runtime_id != runtime_id
        || location.provider_ref != "litecowork.local_filesystem"
        || location.availability != "AVAILABLE"
        || location.writable
        || location.observed_revision_id.is_some()
        || location.observed_digest.is_some()
    {
        return Ok(None);
    }

    let runtime_ready: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1
               FROM runtimes r
               JOIN runtime_incarnations i
                 ON i.runtime_id = r.runtime_id
                AND i.runtime_incarnation_id = r.current_incarnation_id
               JOIN runtime_workspace_bindings b
                 ON b.runtime_id = r.runtime_id
                AND b.workspace_id = ?1
                AND b.status = 'ACTIVE'
                AND b.revoked_at IS NULL
               WHERE r.runtime_id = ?2
                 AND r.current_incarnation_id = ?3
                 AND r.trust_zone = 'PERSONAL_DEVICE'
                 AND ((r.availability = 'ONLINE' AND i.recovery_state = 'READY')
                   OR (r.availability = 'DEGRADED' AND i.recovery_state = 'DEGRADED'))
                 AND EXISTS (SELECT 1 FROM json_each(r.roles_json) role WHERE role.value = 'OPERATOR_ENDPOINT')
                 AND EXISTS (SELECT 1 FROM json_each(b.roles_json) role WHERE role.value = 'EXECUTOR')
             )",
            params![workspace_id, runtime_id, runtime_incarnation_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !runtime_ready {
        return Ok(None);
    }

    let bindings = load_workspace_root_revalidation_bindings(
        connection,
        runtime_id,
        runtime_incarnation_id,
        &location,
    )?;
    let WorkspaceRootRevalidationBindings::CurrentIncarnation {
        locator,
        file_identity,
    } = &bindings
    else {
        return Ok(None);
    };
    if locator.location_id != location.location_id
        || locator.locator_ref_id != location.locator_ref_id
        || locator.runtime_id != runtime_id
        || locator.runtime_incarnation_id != runtime_incarnation_id
        || locator.observed_at != location.observed_at
        || file_identity.location_id != location.location_id
        || file_identity.runtime_id != runtime_id
        || file_identity.runtime_incarnation_id != runtime_incarnation_id
        || file_identity.observed_at != location.observed_at
    {
        return Ok(None);
    }
    workspace_root_private_path(&locator.private_locator)?;
    Ok(Some(WorkspaceRootScanCandidate {
        root,
        resource,
        location,
        bindings,
    }))
}

fn get_workspace_root_scan_receipt(
    connection: &Connection,
    request: &WorkspaceCreateRequest,
) -> Result<Option<WorkspaceRootScanResult>, StoreError> {
    validate_workspace_root_scan_request(request)?;
    let request_digest = digest(&canonical_json(&request.request_payload)?);
    let receipt = verify_request_receipt::<WorkspaceRootScanResult>(
        connection,
        &request.principal_id,
        &request.request_id,
        &request_digest,
    )
    .map_err(|error| match error {
        StoreError::Conflict {
            expected: None,
            actual: None,
        } => StoreError::IdempotencyConflict,
        other => other,
    })?;
    if let Some(result) = &receipt {
        let payload = &request.request_payload;
        validate_workspace_root_scan_result(
            result,
            payload["workspace_id"].as_str().unwrap_or_default(),
            payload["workspace_root_id"].as_str().unwrap_or_default(),
            &request.request_id,
            payload["root_version"].as_u64().unwrap_or_default(),
        )
        .map_err(|_| StoreError::Integrity("WorkspaceRoot scan receipt is invalid".to_owned()))?;
    }
    Ok(receipt)
}

fn commit_workspace_root_scan_transaction(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    mut commit: WorkspaceRootScanCommit,
) -> Result<WorkspaceRootScanResult, StoreError> {
    validate_workspace_root_scan_commit(&commit)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&commit.request.request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![commit.request.principal_id, commit.request.request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((prior_digest, response_json, response_digest)) = prior {
        if prior_digest != request_digest {
            return Err(StoreError::IdempotencyConflict);
        }
        let response_json = response_json.ok_or_else(|| {
            StoreError::Integrity("WorkspaceRoot scan receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "WorkspaceRoot scan receipt digest does not match".to_owned(),
            ));
        }
        let result: WorkspaceRootScanResult =
            serde_json::from_str(&response_json).map_err(|_| {
                StoreError::Integrity("WorkspaceRoot scan receipt is invalid".to_owned())
            })?;
        validate_workspace_root_scan_result(
            &result,
            &commit.workspace_id,
            &commit.workspace_root_id,
            &commit.request.request_id,
            commit.expected_root_version,
        )
        .map_err(|_| StoreError::Integrity("WorkspaceRoot scan receipt is invalid".to_owned()))?;
        return Ok(result);
    }

    let owner_and_status: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&commit.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if !matches!(owner_and_status, Some((ref owner, ref status)) if owner == &commit.request.principal_id && status == "ACTIVE")
    {
        return Err(StoreError::NotFound);
    }

    let root = load_workspace_root(&tx, &commit.workspace_id, &commit.workspace_root_id)?
        .filter(|root| root.status != "REVOKED")
        .ok_or(StoreError::NotFound)?;
    if root.version != commit.expected_root_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_root_version),
            actual: Some(root.version),
        });
    }
    if root.status != "ACTIVE" {
        return Err(StoreError::NotFound);
    }

    let current_incarnation: Option<Option<String>> = tx
        .query_row(
            "SELECT current_incarnation_id FROM runtimes WHERE runtime_id = ?1",
            [&commit.runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match current_incarnation.flatten() {
        Some(incarnation) if incarnation == commit.runtime_incarnation_id => {}
        Some(_) => {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        None => return Err(StoreError::NotFound),
    }

    let Some(resource) = load_resource_record(&tx, &commit.workspace_id, &root.resource_id)? else {
        return Err(StoreError::Integrity(
            "WorkspaceRoot Resource projection is missing".to_owned(),
        ));
    };
    let Some(location) = load_resource_location_record(&tx, &root.resource_id, &root.location_id)?
    else {
        return Err(StoreError::Integrity(
            "WorkspaceRoot ResourceLocation projection is missing".to_owned(),
        ));
    };
    if root.workspace_id != commit.workspace_id
        || resource.workspace_id != commit.workspace_id
        || resource.kind != "FOLDER"
        || resource
            .provider_identity
            .get("provider_instance_id")
            .and_then(Value::as_str)
            != Some("litecowork.local_filesystem")
        || location.runtime_id != commit.runtime_id
        || location.provider_ref != "litecowork.local_filesystem"
        || location.availability != "AVAILABLE"
        || location.writable
        || location.observed_revision_id.is_some()
        || location.observed_digest.is_some()
    {
        return Err(StoreError::NotFound);
    }
    let runtime_and_workspace_binding_ready: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1
               FROM runtimes r
               JOIN runtime_incarnations i
                 ON i.runtime_id = r.runtime_id
                AND i.runtime_incarnation_id = r.current_incarnation_id
               JOIN runtime_workspace_bindings b
                 ON b.runtime_id = r.runtime_id
                AND b.workspace_id = ?1
                AND b.status = 'ACTIVE'
                AND b.revoked_at IS NULL
               WHERE r.runtime_id = ?2
                 AND r.current_incarnation_id = ?3
                 AND r.trust_zone = 'PERSONAL_DEVICE'
                 AND ((r.availability = 'ONLINE' AND i.recovery_state = 'READY')
                   OR (r.availability = 'DEGRADED' AND i.recovery_state = 'DEGRADED'))
                 AND EXISTS (SELECT 1 FROM json_each(r.roles_json) role WHERE role.value = 'OPERATOR_ENDPOINT')
                 AND EXISTS (SELECT 1 FROM json_each(b.roles_json) role WHERE role.value = 'EXECUTOR')
             )",
            params![commit.workspace_id, commit.runtime_id, commit.runtime_incarnation_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !runtime_and_workspace_binding_ready {
        return Err(StoreError::NotFound);
    }
    let bindings = load_workspace_root_revalidation_bindings(
        &tx,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
        &location,
    )?;
    let WorkspaceRootRevalidationBindings::CurrentIncarnation {
        locator,
        file_identity,
    } = bindings
    else {
        return Err(StoreError::NotFound);
    };
    if locator.location_id != location.location_id
        || locator.locator_ref_id != location.locator_ref_id
        || locator.runtime_id != commit.runtime_id
        || locator.runtime_incarnation_id != commit.runtime_incarnation_id
        || locator.observed_at != location.observed_at
        || file_identity.location_id != location.location_id
        || file_identity.runtime_id != commit.runtime_id
        || file_identity.runtime_incarnation_id != commit.runtime_incarnation_id
        || file_identity.observed_at != location.observed_at
    {
        return Err(StoreError::NotFound);
    }
    workspace_root_private_path(&locator.private_locator).map_err(|_| StoreError::NotFound)?;

    let mut resource_states: HashMap<String, (ResourceRecord, AggregateStateRef)> = HashMap::new();
    for candidate in commit.memberships {
        let observation_id = candidate.observation.observation_id.clone();
        let mutation = resource_index::workspace_root_membership::reconcile_file_membership(
            &tx,
            &commit.workspace_id,
            &commit.workspace_root_id,
            &commit.runtime_id,
            &commit.runtime_incarnation_id,
            resource_index::workspace_root_membership::WorkspaceRootFileMembershipCandidate {
                observation: candidate.observation,
                resource: candidate.resource,
                location: candidate.location,
                locator_binding: candidate.locator_binding,
                file_identity_binding: candidate.file_identity_binding,
            },
        )?;
        let resource_id = mutation.resource.resource_id.clone();
        let state_ref = if mutation.resource_created || mutation.location_created_or_rebound {
            Some(
                if let Some((cached_resource, state_ref)) = resource_states.get(&resource_id) {
                    if cached_resource != &mutation.resource {
                        return Err(StoreError::Integrity(
                            "FILE Resource changed while one root scan was committing".to_owned(),
                        ));
                    }
                    state_ref.clone()
                } else {
                    let state_bytes = canonical_json(&mutation.resource)?;
                    let blob = blobs.put(
                        &mutation.resource.workspace_id,
                        BlobPurpose::AggregateState,
                        &state_bytes,
                        "application/vnd.litecow.resource+json",
                    )?;
                    if blobs.get(
                        &mutation.resource.workspace_id,
                        BlobPurpose::AggregateState,
                        &blob,
                    )? != state_bytes
                    {
                        return Err(StoreError::Integrity(
                            "FILE Resource state blob failed verification".to_owned(),
                        ));
                    }
                    let state_ref = AggregateStateRef {
                        blob,
                        entity_revision: mutation.resource.version,
                        record_schema_version: 1,
                    };
                    resource_states.insert(
                        resource_id.clone(),
                        (mutation.resource.clone(), state_ref.clone()),
                    );
                    state_ref
                },
            )
        } else {
            None
        };
        if mutation.resource_created {
            let event_seed = canonical_json(&json!({
                "request_id": commit.request.request_id,
                "resource_id": resource_id,
                "event_type": "resource.created.v1",
            }))?;
            let event = EventDraft {
                event_id: format!(
                    "workspace-root-scan-{}",
                    digest(&event_seed).trim_start_matches("sha256:")
                ),
                workspace_id: mutation.resource.workspace_id.clone(),
                entity_type: "Resource".to_owned(),
                entity_id: resource_id.clone(),
                origin_runtime_id: commit.runtime_id.clone(),
                entity_revision: mutation.resource.version,
                hlc_timestamp: commit.result.completed_at.clone(),
                correlation_id: commit.request.request_id.clone(),
                causation_id: Some(commit.request.request_id.clone()),
                schema_version: 1,
                event_type: "resource.created.v1".to_owned(),
                payload: json!({
                    "resource_id": mutation.resource.resource_id,
                    "workspace_id": mutation.resource.workspace_id,
                    "kind": "FILE",
                    "provenance": mutation.resource.provenance,
                    "aggregate_version": mutation.resource.version,
                }),
                recorded_at: commit.result.completed_at.clone(),
            };
            insert_domain_event(
                &tx,
                &event,
                state_ref.as_ref().ok_or_else(|| {
                    StoreError::Integrity("FILE Resource event has no state reference".to_owned())
                })?,
            )?;
        }
        if mutation.location_created_or_rebound {
            let event_seed = canonical_json(&json!({
                "request_id": commit.request.request_id,
                "resource_id": resource_id,
                "location_id": mutation.location.location_id,
                "event_type": "resource.location.changed.v1",
            }))?;
            let event = EventDraft {
                event_id: format!(
                    "workspace-root-scan-{}",
                    digest(&event_seed).trim_start_matches("sha256:")
                ),
                workspace_id: mutation.resource.workspace_id.clone(),
                entity_type: "Resource".to_owned(),
                entity_id: resource_id.clone(),
                origin_runtime_id: commit.runtime_id.clone(),
                entity_revision: mutation.resource.version,
                hlc_timestamp: commit.result.completed_at.clone(),
                correlation_id: commit.request.request_id.clone(),
                causation_id: Some(commit.request.request_id.clone()),
                schema_version: 1,
                event_type: "resource.location.changed.v1".to_owned(),
                payload: json!({
                    "location_id": mutation.location.location_id,
                    "resource_id": resource_id,
                    "availability": mutation.location.availability,
                    "observed_at": mutation.location.observed_at,
                }),
                recorded_at: commit.result.completed_at.clone(),
            };
            insert_domain_event(
                &tx,
                &event,
                state_ref.as_ref().ok_or_else(|| {
                    StoreError::Integrity(
                        "ResourceLocation event has no state reference".to_owned(),
                    )
                })?,
            )?;
        }
        let Some(observation) = commit
            .observations
            .iter_mut()
            .find(|observation| observation.observation_id == observation_id)
        else {
            return Err(StoreError::Integrity(
                "WorkspaceRoot membership observation disappeared before commit".to_owned(),
            ));
        };
        observation.resource_id = Some(resource_id);
    }

    resource_index::workspace_root_observations::reconcile_workspace_root_observations_in_transaction(
        &tx,
        &WorkspaceRootObservationBatch {
            workspace_id: commit.workspace_id.clone(),
            workspace_root_id: commit.workspace_root_id.clone(),
            expected_root_version: commit.expected_root_version,
            runtime_id: commit.runtime_id.clone(),
            runtime_incarnation_id: commit.runtime_incarnation_id.clone(),
            request_id: commit.request.request_id.clone(),
            request_digest: request_digest.clone(),
            status: match commit.result.status {
                WorkspaceRootScanStatus::Complete => RootObservationScanStatus::Complete,
                WorkspaceRootScanStatus::Partial => RootObservationScanStatus::Partial,
            },
            observations: commit.observations,
            completed_at: commit.result.completed_at.clone(),
        },
    )?;

    let response_json = String::from_utf8(canonical_json(&commit.result)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![
            commit.request.principal_id,
            commit.request.request_id,
            request_digest,
            response_json,
            digest(response_json.as_bytes()),
            commit.result.completed_at,
        ],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(commit.result)
}

const ROOT_REVALIDATOR_PRINCIPAL: &str = "service:workspace-root-revalidator";

