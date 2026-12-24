fn validate_workspace_root_commit(commit: &WorkspaceRootCreateCommit) -> Result<(), StoreError> {
    let resource = &commit.resource;
    let location = &commit.location;
    let binding = &commit.private_binding;
    let identity_binding = &commit.file_identity_binding;
    let root = &commit.root;
    let request = &commit.request;
    if request.principal_id.trim().is_empty()
        || request.request_id.trim().is_empty()
        || resource.workspace_id.trim().is_empty()
        || resource.resource_id.trim().is_empty()
        || root.workspace_root_id.trim().is_empty()
        || resource.kind != "FOLDER"
        || resource.version != 1
        || resource.current_revision_id.is_some()
        || resource
            .identity_digest
            .as_deref()
            .is_none_or(|value| !storage_core::is_sha256_digest(value))
        || resource
            .provider_identity
            .as_object()
            .is_none_or(|object| object.len() != 4)
        || resource
            .provider_identity
            .get("provider_instance_id")
            .and_then(Value::as_str)
            != Some("litecowork.local_filesystem")
        || resource
            .provider_identity
            .get("stable_object_id")
            .and_then(Value::as_str)
            != resource.identity_digest.as_deref()
        || resource
            .provider_identity
            .get("identity_confidence")
            .and_then(Value::as_str)
            != Some("PROVIDER_SCOPED")
        || resource
            .provider_identity
            .get("file_identity")
            .and_then(Value::as_object)
            .is_none_or(|identity| {
                identity.len() != 5
                    || identity
                        .get("filesystem_instance_id")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || !(identity.get("volume_id").is_some_and(Value::is_null)
                        || identity
                            .get("volume_id")
                            .and_then(Value::as_str)
                            .is_some_and(|value| !value.is_empty()))
                    || identity
                        .get("file_id")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    || !(identity.get("generation").is_some_and(Value::is_null)
                        || identity
                            .get("generation")
                            .and_then(Value::as_str)
                            .is_some_and(|value| !value.is_empty()))
                    || !matches!(
                        identity.get("platform_kind").and_then(Value::as_str),
                        Some(
                            "LINUX_DEVICE_INODE"
                                | "MACOS_DEVICE_INODE"
                                | "WINDOWS_VOLUME_FILE_ID_128"
                        )
                    )
            })
        || resource.sensitivity != "PERSONAL"
        || contains_private_path_field(&resource.provider_identity)
        || contains_private_path_field(&resource.provenance)
        || resource.display_name.is_empty()
        || resource.display_name.len() > 255
        || resource.display_name.contains('/')
        || resource.display_name.contains('\\')
        || resource.display_name.chars().any(char::is_control)
        || location.location_id.trim().is_empty()
        || location.runtime_id.trim().is_empty()
        || location.locator_ref_id.trim().is_empty()
        || location.observed_at.trim().is_empty()
        || location.provider_ref != "litecowork.local_filesystem"
        || location.availability != "AVAILABLE"
        || location.writable
        || location.observed_revision_id.is_some()
        || location.observed_digest.is_some()
        || binding.private_locator.trim().is_empty()
        || binding.private_locator.len()
            > MAX_WORKSPACE_ROOT_ENCODED_LOCATOR_BYTES + WINDOWS_WORKSPACE_ROOT_LOCATOR_PREFIX.len()
        || binding.private_locator.contains('\0')
        || binding.location_id != location.location_id
        || binding.locator_ref_id != location.locator_ref_id
        || binding.runtime_id != location.runtime_id
        || binding.runtime_incarnation_id.trim().is_empty()
        || binding.observed_at != location.observed_at
        || identity_binding.location_id != location.location_id
        || identity_binding.runtime_id != location.runtime_id
        || identity_binding.runtime_incarnation_id != binding.runtime_incarnation_id
        || identity_binding
            .raw_filesystem_instance_id
            .trim()
            .is_empty()
        || identity_binding.raw_filesystem_instance_id.len() > 128
        || identity_binding.raw_file_id.trim().is_empty()
        || identity_binding.raw_file_id.len() > 128
        || identity_binding
            .raw_volume_id
            .as_ref()
            .is_some_and(|value| value.len() > 128 || value.contains('\0'))
        || identity_binding
            .raw_generation
            .as_ref()
            .is_some_and(|value| value.len() > 128 || value.contains('\0'))
        || !valid_workspace_root_raw_identity(identity_binding)
        || identity_binding.observed_at != location.observed_at
        || root.workspace_id != resource.workspace_id
        || root.resource_id != resource.resource_id
        || root.location_id != location.location_id
        || root.display_name != resource.display_name
        || root.status != "ACTIVE"
        || root.version != 1
        || root.created_at != root.updated_at
        || resource.created_at != resource.updated_at
        || !matches!(
            root.watch_policy.as_str(),
            "METADATA" | "CONTENT_DIGESTS" | "SELECTED_TEXT_EXTRACTION"
        )
        || !matches!(
            root.replication_policy.as_str(),
            "NONE" | "ACTIVE_TASKS" | "SELECTED_WORKSPACE_POLICY"
        )
        || root.added_by.get("kind").and_then(Value::as_str) != Some("USER")
        || root
            .added_by
            .as_object()
            .is_none_or(|object| object.len() != 2)
        || root.added_by.get("principal_id").and_then(Value::as_str)
            != Some(request.principal_id.as_str())
        || request
            .request_payload
            .get("operation")
            .and_then(Value::as_str)
            != Some("workspace.root.create.v1")
        || request
            .request_payload
            .as_object()
            .is_none_or(|object| object.len() != 13)
        || request
            .request_payload
            .get("workspace_id")
            .and_then(Value::as_str)
            != Some(root.workspace_id.as_str())
        || request
            .request_payload
            .get("expected_workspace_version")
            .and_then(Value::as_u64)
            .is_none()
        || request
            .request_payload
            .get("resource_id")
            .and_then(Value::as_str)
            != Some(resource.resource_id.as_str())
        || request
            .request_payload
            .get("identity_digest")
            .and_then(Value::as_str)
            != resource.identity_digest.as_deref()
        || request
            .request_payload
            .get("location_id")
            .and_then(Value::as_str)
            != Some(location.location_id.as_str())
        || request
            .request_payload
            .get("locator_ref_id")
            .and_then(Value::as_str)
            != Some(location.locator_ref_id.as_str())
        || request
            .request_payload
            .get("workspace_root_id")
            .and_then(Value::as_str)
            != Some(root.workspace_root_id.as_str())
        || request
            .request_payload
            .get("runtime_id")
            .and_then(Value::as_str)
            != Some(binding.runtime_id.as_str())
        || request
            .request_payload
            .get("runtime_incarnation_id")
            .and_then(Value::as_str)
            != Some(binding.runtime_incarnation_id.as_str())
        || request
            .request_payload
            .get("display_name")
            .and_then(Value::as_str)
            != Some(root.display_name.as_str())
        || request
            .request_payload
            .get("watch_policy")
            .and_then(Value::as_str)
            != Some(root.watch_policy.as_str())
        || request
            .request_payload
            .get("replication_policy")
            .and_then(Value::as_str)
            != Some(root.replication_policy.as_str())
        || contains_private_path_field(&request.request_payload)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot creation payload is inconsistent".to_owned(),
        ));
    }
    let resource_event = &commit.resource_created_event;
    let location_event = &commit.location_observed_event;
    let root_event = &commit.root_created_event;
    if resource_event.event_id == location_event.event_id
        || resource_event.event_id == root_event.event_id
        || location_event.event_id == root_event.event_id
        || [resource_event, location_event].iter().any(|event| {
            event.workspace_id != resource.workspace_id
                || event.schema_version != 1
                || event.entity_type != "Resource"
                || event.entity_id != resource.resource_id
                || event.entity_revision != resource.version
                || event.origin_runtime_id != binding.runtime_id
                || event.recorded_at != root.created_at
        })
        || resource_event.event_type != "resource.created.v1"
        || resource_event
            .payload
            .as_object()
            .is_none_or(|object| object.len() != 6)
        || contains_private_path_field(&resource_event.payload)
        || resource_event
            .payload
            .get("resource_id")
            .and_then(Value::as_str)
            != Some(resource.resource_id.as_str())
        || resource_event
            .payload
            .get("workspace_id")
            .and_then(Value::as_str)
            != Some(resource.workspace_id.as_str())
        || resource_event.payload.get("kind").and_then(Value::as_str) != Some("FOLDER")
        || resource_event
            .payload
            .get("identity_digest")
            .and_then(Value::as_str)
            != resource.identity_digest.as_deref()
        || resource_event.payload.get("provenance") != Some(&resource.provenance)
        || resource_event
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(resource.version)
        || location_event.event_type != "resource.location.changed.v1"
        || location_event
            .payload
            .as_object()
            .is_none_or(|object| object.len() != 4)
        || contains_private_path_field(&location_event.payload)
        || location_event
            .payload
            .get("location_id")
            .and_then(Value::as_str)
            != Some(location.location_id.as_str())
        || location_event
            .payload
            .get("resource_id")
            .and_then(Value::as_str)
            != Some(resource.resource_id.as_str())
        || location_event
            .payload
            .get("availability")
            .and_then(Value::as_str)
            != Some("AVAILABLE")
        || location_event
            .payload
            .get("observed_at")
            .and_then(Value::as_str)
            != Some(location.observed_at.as_str())
        || root_event.workspace_id != root.workspace_id
        || root_event.entity_type != "WorkspaceRoot"
        || root_event.entity_id != root.workspace_root_id
        || root_event.entity_revision != root.version
        || root_event.origin_runtime_id != binding.runtime_id
        || root_event.schema_version != 1
        || root_event.recorded_at != root.created_at
        || root_event.event_type != "workspace.root.created.v1"
        || root_event
            .payload
            .as_object()
            .is_none_or(|object| object.len() != 6)
        || contains_private_path_field(&root_event.payload)
        || root_event
            .payload
            .get("workspace_root_id")
            .and_then(Value::as_str)
            != Some(root.workspace_root_id.as_str())
        || root_event
            .payload
            .get("workspace_id")
            .and_then(Value::as_str)
            != Some(root.workspace_id.as_str())
        || root_event
            .payload
            .get("resource_id")
            .and_then(Value::as_str)
            != Some(root.resource_id.as_str())
        || root_event
            .payload
            .get("location_id")
            .and_then(Value::as_str)
            != Some(root.location_id.as_str())
        || root_event.payload.get("added_by") != Some(&root.added_by)
        || root_event
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(root.version)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot creation events do not match their records".to_owned(),
        ));
    }
    Ok(())
}

fn contains_private_path_field(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.iter().any(|(key, child)| {
            matches!(
                key.as_str(),
                "private_locator" | "absolute_path" | "filesystem_path"
            ) || (key == "path" && !child.is_null())
                || contains_private_path_field(child)
        }),
        Value::Array(items) => items.iter().any(contains_private_path_field),
        _ => false,
    }
}

fn create_workspace_root_transaction(
    connection: &mut Connection,
    commit: WorkspaceRootCreateCommit,
    resource_state_ref: AggregateStateRef,
    root_state_ref: AggregateStateRef,
) -> Result<CommittedWorkspaceRoot, StoreError> {
    validate_workspace_root_commit(&commit)?;
    if resource_state_ref.entity_revision != commit.resource.version
        || root_state_ref.entity_revision != commit.root.version
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot aggregate state revision is inconsistent".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let request_digest = digest(&canonical_json(&commit.request.request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = transaction.query_row(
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
            StoreError::Integrity("WorkspaceRoot idempotency receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "WorkspaceRoot idempotency response digest does not match".to_owned(),
            ));
        }
        return serde_json::from_str(&response_json)
            .map_err(|error| StoreError::Integrity(error.to_string()));
    }
    let owner_and_status: Option<(String, String)> = transaction
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&commit.root.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match owner_and_status {
        Some((owner, status)) if owner == commit.request.principal_id && status == "ACTIVE" => {}
        Some((owner, _)) if owner != commit.request.principal_id => {
            return Err(StoreError::NotFound);
        }
        Some(_) | None => return Err(StoreError::NotFound),
    }
    let expected_workspace_version = commit
        .request
        .request_payload
        .get("expected_workspace_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            StoreError::Invalid("WorkspaceRoot expected version is missing".to_owned())
        })?;
    let actual_workspace_version: i64 = transaction
        .query_row(
            "SELECT version FROM workspaces WHERE workspace_id = ?1",
            [&commit.root.workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let actual_workspace_version = from_sql_i64(actual_workspace_version, "Workspace version")?;
    if actual_workspace_version != expected_workspace_version {
        return Err(StoreError::Conflict {
            expected: Some(expected_workspace_version),
            actual: Some(actual_workspace_version),
        });
    }
    let runtime_authorized: bool = transaction.query_row(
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
           WHERE r.runtime_id = ?2
             AND r.current_incarnation_id = ?3
             AND r.trust_zone = 'PERSONAL_DEVICE'
             AND r.availability IN ('ONLINE', 'DEGRADED')
             AND i.recovery_state IN ('READY', 'DEGRADED')
             AND EXISTS (SELECT 1 FROM json_each(r.roles_json) role WHERE role.value = 'OPERATOR_ENDPOINT')
             AND EXISTS (SELECT 1 FROM json_each(b.roles_json) role WHERE role.value = 'EXECUTOR')
         )",
        params![commit.root.workspace_id, commit.private_binding.runtime_id, commit.private_binding.runtime_incarnation_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !runtime_authorized {
        return Err(StoreError::NotFound);
    }

    // The keyed directory identity is stable across aliases and survives a new request
    // ID. Check it while holding this transaction so concurrent folder selections cannot
    // create duplicate live roots for the same Workspace directory. The receipt lookup
    // above intentionally remains first so a lost-response retry still returns its exact
    // original committed response.
    let duplicate_live_root: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1
               FROM workspace_roots existing_root
               JOIN resources existing_resource
                 ON existing_resource.workspace_id = existing_root.workspace_id
                AND existing_resource.resource_id = existing_root.resource_id
               WHERE existing_root.workspace_id = ?1
                 AND existing_root.status <> 'REVOKED'
                 AND existing_resource.kind = 'FOLDER'
                 AND existing_resource.identity_digest = ?2
             )",
            params![commit.root.workspace_id, commit.resource.identity_digest],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if duplicate_live_root {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let proposed_path = workspace_root_private_path(&commit.private_binding.private_locator)?;
    let existing_locators = {
        let mut statement = transaction
            .prepare(
                "SELECT existing_binding.private_locator
                 FROM workspace_roots existing_root
                 JOIN resources existing_resource
                   ON existing_resource.workspace_id = existing_root.workspace_id
                  AND existing_resource.resource_id = existing_root.resource_id
                 LEFT JOIN resource_location_bindings existing_binding
                   ON existing_binding.location_id = existing_root.location_id
                 WHERE existing_root.workspace_id = ?1
                   AND existing_root.status <> 'REVOKED'
                   AND existing_resource.kind = 'FOLDER'
                 ORDER BY existing_root.workspace_root_id",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map([&commit.root.workspace_id], |row| {
                row.get::<_, Option<String>>(0)
            })
            .map_err(map_database_error)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };
    for locator in existing_locators {
        let locator = locator.ok_or_else(|| {
            StoreError::Integrity("WorkspaceRoot private locator is unavailable".to_owned())
        })?;
        let existing_path = workspace_root_private_path(&locator)?;
        if workspace_root_paths_overlap(&proposed_path, &existing_path)? {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
    }

    let resource = &commit.resource;
    let location = &commit.location;
    let binding = &commit.private_binding;
    let identity_binding = &commit.file_identity_binding;
    let root = &commit.root;
    transaction.execute(
        "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, identity_digest, display_name, current_revision_id, sensitivity, context_document_json, provenance_json, created_at, updated_at, version) VALUES (?1, ?2, 'FOLDER', ?3, ?4, ?5, NULL, ?6, NULL, ?7, ?8, ?9, 1)",
        params![resource.resource_id, resource.workspace_id,
            String::from_utf8(canonical_json(&resource.provider_identity)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            resource.identity_digest, resource.display_name, resource.sensitivity,
            String::from_utf8(canonical_json(&resource.provenance)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            resource.created_at, resource.updated_at],
    ).map_err(map_database_error)?;
    transaction.execute(
        "INSERT INTO resource_locations(location_id, resource_id, runtime_id, environment_id, connection_id, provider_ref, locator_ref_id, availability, writable, observed_revision_id, observed_digest, observed_at, last_checked_at) VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, 'AVAILABLE', 0, NULL, NULL, ?6, ?6)",
        params![location.location_id, location.resource_id, location.runtime_id,
            location.provider_ref, location.locator_ref_id, location.observed_at],
    ).map_err(map_database_error)?;
    transaction.execute(
        "INSERT INTO resource_location_bindings(location_id, locator_ref_id, runtime_id, runtime_incarnation_id, private_locator, observed_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![binding.location_id, binding.locator_ref_id, binding.runtime_id,
            binding.runtime_incarnation_id, binding.private_locator, binding.observed_at],
    ).map_err(map_database_error)?;
    transaction.execute(
        "INSERT INTO file_identity_bindings(location_id, runtime_id, runtime_incarnation_id, raw_filesystem_instance_id, raw_volume_id, raw_file_id, raw_generation, platform_kind, observed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![identity_binding.location_id, identity_binding.runtime_id,
            identity_binding.runtime_incarnation_id, identity_binding.raw_filesystem_instance_id,
            identity_binding.raw_volume_id, identity_binding.raw_file_id,
            identity_binding.raw_generation, identity_binding.platform_kind, identity_binding.observed_at],
    ).map_err(map_database_error)?;
    transaction.execute(
        "INSERT INTO workspace_roots(workspace_root_id, workspace_id, resource_id, location_id, display_name, watch_policy, replication_policy, status, added_by_json, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'ACTIVE', ?8, ?9, ?10, 1)",
        params![root.workspace_root_id, root.workspace_id, root.resource_id, root.location_id,
            root.display_name, root.watch_policy, root.replication_policy,
            String::from_utf8(canonical_json(&root.added_by)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            root.created_at, root.updated_at],
    ).map_err(map_database_error)?;

    let resource_event = insert_domain_event(
        &transaction,
        &commit.resource_created_event,
        &resource_state_ref,
    )?;
    let location_event = insert_domain_event(
        &transaction,
        &commit.location_observed_event,
        &resource_state_ref,
    )?;
    let root_event =
        insert_domain_event(&transaction, &commit.root_created_event, &root_state_ref)?;
    let root_created_at = commit.root.created_at.clone();
    let result = CommittedWorkspaceRoot {
        resource: commit.resource,
        location: commit.location,
        root: commit.root,
        events: vec![resource_event, location_event, root_event],
    };
    let response_json = String::from_utf8(canonical_json(&result)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id, request_digest,
            response_json, digest(response_json.as_bytes()), root_created_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

#[cfg(windows)]
fn workspace_root_paths_overlap(left: &Path, right: &Path) -> Result<bool, StoreError> {
    windows_local_security::windows_absolute_paths_overlap(left, right).map_err(|_| {
        StoreError::Integrity("WorkspaceRoot private locator cannot be compared safely".to_owned())
    })
}

#[cfg(not(windows))]
fn workspace_root_paths_overlap(left: &Path, right: &Path) -> Result<bool, StoreError> {
    Ok(left.starts_with(right) || right.starts_with(left))
}

fn workspace_root_private_path(locator: &str) -> Result<PathBuf, StoreError> {
    if locator.starts_with(WINDOWS_WORKSPACE_ROOT_LOCATOR_PREFIX) {
        let units = decode_windows_workspace_root_locator(locator)?;
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&units)));
        }
        #[cfg(not(windows))]
        {
            let _ = units;
            return Err(StoreError::Integrity(
                "WorkspaceRoot private locator is unsupported".to_owned(),
            ));
        }
    }

    let encoded = locator.strip_prefix("unix-path-b64:").ok_or_else(|| {
        StoreError::Integrity("WorkspaceRoot private locator is unsupported".to_owned())
    })?;
    if encoded.is_empty() || encoded.len() > MAX_WORKSPACE_ROOT_ENCODED_LOCATOR_BYTES {
        return Err(StoreError::Integrity(
            "WorkspaceRoot private locator exceeds its size limit".to_owned(),
        ));
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
        StoreError::Integrity("WorkspaceRoot private locator is malformed".to_owned())
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;

        if bytes.contains(&0) {
            return Err(StoreError::Integrity(
                "WorkspaceRoot private locator is malformed".to_owned(),
            ));
        }
        if bytes.len() > MAX_WORKSPACE_ROOT_PATH_BYTES {
            return Err(StoreError::Integrity(
                "WorkspaceRoot private locator exceeds its size limit".to_owned(),
            ));
        }
        let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
        if !path.is_absolute()
            || !path
                .components()
                .any(|component| matches!(component, std::path::Component::Normal(_)))
            || path.components().any(|component| {
                !matches!(
                    component,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
        {
            return Err(StoreError::Integrity(
                "WorkspaceRoot private locator is malformed".to_owned(),
            ));
        }
        let mut normalized_path = PathBuf::from("/");
        for component in path.components() {
            if let std::path::Component::Normal(name) = component {
                normalized_path.push(name);
            }
        }
        use std::os::unix::ffi::OsStrExt;
        if normalized_path.as_os_str().as_bytes() != path.as_os_str().as_bytes() {
            return Err(StoreError::Integrity(
                "WorkspaceRoot private locator is not canonical".to_owned(),
            ));
        }
        Ok(path)
    }
    #[cfg(not(unix))]
    {
        let _ = bytes;
        Err(StoreError::Integrity(
            "WorkspaceRoot private locator is unsupported".to_owned(),
        ))
    }
}

fn decode_windows_workspace_root_locator(locator: &str) -> Result<Vec<u16>, StoreError> {
    let encoded = locator
        .strip_prefix(WINDOWS_WORKSPACE_ROOT_LOCATOR_PREFIX)
        .ok_or_else(|| {
            StoreError::Integrity("WorkspaceRoot private locator is unsupported".to_owned())
        })?;
    if encoded.is_empty() || encoded.len() > MAX_WORKSPACE_ROOT_ENCODED_LOCATOR_BYTES {
        return Err(StoreError::Integrity(
            "WorkspaceRoot private locator exceeds its size limit".to_owned(),
        ));
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
        StoreError::Integrity("WorkspaceRoot private locator is malformed".to_owned())
    })?;
    if bytes.len() % 2 != 0
        || bytes.len() > MAX_WINDOWS_WORKSPACE_ROOT_PATH_UNITS * 2
        || URL_SAFE_NO_PAD.encode(&bytes) != encoded
    {
        return Err(StoreError::Integrity(
            "WorkspaceRoot private locator is malformed".to_owned(),
        ));
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect::<Vec<_>>();
    let path = String::from_utf16(&units).map_err(|_| {
        StoreError::Integrity("WorkspaceRoot private locator is malformed".to_owned())
    })?;
    if !canonical_windows_workspace_root_path(&path) {
        return Err(StoreError::Integrity(
            "WorkspaceRoot private locator is malformed".to_owned(),
        ));
    }
    Ok(units)
}

fn canonical_windows_workspace_root_path(path: &str) -> bool {
    let units = path.encode_utf16().collect::<Vec<_>>();
    if units.len() < 3
        || units.len() > MAX_WINDOWS_WORKSPACE_ROOT_PATH_UNITS
        || !(u16::from(b'A')..=u16::from(b'Z')).contains(&units[0])
            && !(u16::from(b'a')..=u16::from(b'z')).contains(&units[0])
        || units[1] != b':' as u16
        || units[2] != b'\\' as u16
        || units.contains(&0)
    {
        return false;
    }

    // Keep one canonical drive-rooted spelling. This excludes UNC/device paths,
    // drive-relative paths, alternate separators, dot segments and ambiguous
    // trailing separators before any path comparison or OS reopen is attempted.
    let tail = &path[3..];
    if tail.is_empty() {
        return true;
    }
    if tail.ends_with('\\') {
        return false;
    }
    tail.split('\\').all(|component| {
        !component.is_empty()
            && component != "."
            && component != ".."
            && !component.ends_with(' ')
            && !component.ends_with('.')
            && !component.chars().any(|character| {
                character.is_control()
                    || matches!(character, '/' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
            })
    })
}

fn valid_workspace_root_raw_identity(
    identity: &storage_core::LocalFileIdentityBindingRecord,
) -> bool {
    match identity.platform_kind.as_str() {
        "LINUX_DEVICE_INODE" | "MACOS_DEVICE_INODE" => true,
        "WINDOWS_VOLUME_FILE_ID_128" => {
            identity.raw_filesystem_instance_id.len() == 16
                && identity
                    .raw_filesystem_instance_id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && identity.raw_volume_id.is_none()
                && identity.raw_file_id.len() == 32
                && identity
                    .raw_file_id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && identity.raw_generation.is_none()
        }
        _ => false,
    }
}

fn validate_workspace_root_status_commit(
    commit: &WorkspaceRootStatusCommit,
) -> Result<(), StoreError> {
    if commit.action == WorkspaceRootStatusAction::Resume {
        return Err(StoreError::Invalid(
            "root Resume requires a fresh filesystem identity proof".to_owned(),
        ));
    }
    let expected_next_version = commit
        .expected_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("WorkspaceRoot version overflow".to_owned()))?;
    let event = &commit.event;
    let from_status_valid = match commit.action {
        WorkspaceRootStatusAction::Pause => {
            event.payload.get("from").and_then(Value::as_str) == Some("ACTIVE")
        }
        WorkspaceRootStatusAction::Resume => false,
        WorkspaceRootStatusAction::Revoke => matches!(
            event.payload.get("from").and_then(Value::as_str),
            Some("ACTIVE" | "PAUSED" | "UNAVAILABLE")
        ),
    };
    let runtime_fields_valid = commit
        .request
        .request_payload
        .as_object()
        .is_some_and(|payload| payload.len() == 4)
        && commit.runtime_id.is_none()
        && commit.runtime_incarnation_id.is_none()
        && commit.request.request_payload.get("runtime_id").is_none()
        && commit
            .request
            .request_payload
            .get("runtime_incarnation_id")
            .is_none();
    let expected_reason = commit.action.reason_code();
    let expected_operation = commit.action.operation();
    if commit.request.principal_id.trim().is_empty()
        || commit.request.request_id.trim().is_empty()
        || commit.root.workspace_id.trim().is_empty()
        || commit.root.workspace_root_id.trim().is_empty()
        || commit.root.status != commit.action.target_status()
        || commit.root.version != expected_next_version
        || commit.root.updated_at.trim().is_empty()
        || commit.root.updated_at != event.recorded_at
        || event.workspace_id != commit.root.workspace_id
        || event.entity_type != "WorkspaceRoot"
        || event.entity_id != commit.root.workspace_root_id
        || event.entity_revision != commit.root.version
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
        || !from_status_valid
        || event.payload.get("to").and_then(Value::as_str) != Some(commit.action.target_status())
        || event.payload.get("reason_code").and_then(Value::as_str) != Some(expected_reason)
        || event
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(commit.root.version)
        || commit
            .request
            .request_payload
            .get("operation")
            .and_then(Value::as_str)
            != Some(expected_operation)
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
            .get("expected_version")
            .and_then(Value::as_u64)
            != Some(commit.expected_version)
        || !runtime_fields_valid
        || contains_private_path_field(&commit.request.request_payload)
        || contains_private_path_field(&event.payload)
    {
        return Err(StoreError::Invalid(
            "WorkspaceRoot status transition is inconsistent".to_owned(),
        ));
    }
    Ok(())
}

fn get_workspace_root_status_receipt(
    connection: &Connection,
    request: &WorkspaceCreateRequest,
) -> Result<Option<CommittedWorkspaceRootStatus>, StoreError> {
    let request_digest = digest(&canonical_json(&request.request_payload)?);
    let prior: Option<(String, Option<String>, Option<String>)> = connection.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![request.principal_id, request.request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((prior_digest, response_json, response_digest)) = prior else {
        return Ok(None);
    };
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
    let result: CommittedWorkspaceRootStatus = serde_json::from_str(&response_json)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    if result.root.workspace_id
        != request
            .request_payload
            .get("workspace_id")
            .and_then(Value::as_str)
            .unwrap_or("")
        || result.root.workspace_root_id
            != request
                .request_payload
                .get("workspace_root_id")
                .and_then(Value::as_str)
                .unwrap_or("")
    {
        return Err(StoreError::Integrity(
            "WorkspaceRoot status receipt identifies another root".to_owned(),
        ));
    }
    Ok(Some(result))
}

fn validate_workspace_root_resume_commit(
    commit: &WorkspaceRootResumeCommit,
) -> Result<(), StoreError> {
    let expected_next_version = commit
        .expected_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("WorkspaceRoot version overflow".to_owned()))?;
    let request = &commit.request.request_payload;
    let root_event = &commit.root_event;
    let location_event = &commit.location_event;
    let same_identity = commit
        .previous_file_identity_binding
        .raw_filesystem_instance_id
        == commit.file_identity_binding.raw_filesystem_instance_id
        && commit.previous_file_identity_binding.raw_volume_id
            == commit.file_identity_binding.raw_volume_id
        && commit.previous_file_identity_binding.raw_file_id
            == commit.file_identity_binding.raw_file_id
        && commit.previous_file_identity_binding.raw_generation
            == commit.file_identity_binding.raw_generation
        && commit.previous_file_identity_binding.platform_kind
            == commit.file_identity_binding.platform_kind;
    if commit.request.principal_id.trim().is_empty()
        || commit.request.request_id.trim().is_empty()
        || commit.runtime_id.trim().is_empty()
        || commit.runtime_incarnation_id.trim().is_empty()
        || commit.root.workspace_id.trim().is_empty()
        || commit.root.workspace_root_id.trim().is_empty()
        || commit.root.status != "ACTIVE"
        || commit.root.version != expected_next_version
        || commit.root.updated_at.trim().is_empty()
        || commit.root.updated_at != commit.location.observed_at
        || commit.location.availability != "AVAILABLE"
        || commit.location.resource_id != commit.resource.resource_id
        || commit.location.runtime_id != commit.runtime_id
        || commit.location.writable
        || commit.location.observed_revision_id.is_some()
        || commit.location.observed_digest.is_some()
        || commit.resource.workspace_id != commit.root.workspace_id
        || commit.root.resource_id != commit.resource.resource_id
        || commit.root.location_id != commit.location.location_id
        || commit.previous_locator_binding.location_id != commit.location.location_id
        || commit.previous_file_identity_binding.location_id != commit.location.location_id
        || commit.previous_locator_binding.locator_ref_id != commit.location.locator_ref_id
        || commit.previous_locator_binding.runtime_id != commit.runtime_id
        || commit
            .previous_locator_binding
            .runtime_incarnation_id
            .trim()
            .is_empty()
        || commit
            .previous_locator_binding
            .private_locator
            .trim()
            .is_empty()
        || commit.previous_file_identity_binding.runtime_id != commit.runtime_id
        || commit.previous_file_identity_binding.runtime_incarnation_id
            != commit.previous_locator_binding.runtime_incarnation_id
        || commit
            .previous_file_identity_binding
            .raw_filesystem_instance_id
            .trim()
            .is_empty()
        || commit
            .previous_file_identity_binding
            .raw_file_id
            .trim()
            .is_empty()
        || !valid_workspace_root_raw_identity(&commit.previous_file_identity_binding)
        || commit.locator_binding.location_id != commit.location.location_id
        || commit.locator_binding.locator_ref_id != commit.location.locator_ref_id
        || commit.locator_binding.runtime_id != commit.runtime_id
        || commit.locator_binding.runtime_incarnation_id != commit.runtime_incarnation_id
        || commit.locator_binding.private_locator != commit.previous_locator_binding.private_locator
        || commit.locator_binding.observed_at != commit.location.observed_at
        || commit.file_identity_binding.location_id != commit.location.location_id
        || commit.file_identity_binding.runtime_id != commit.runtime_id
        || commit.file_identity_binding.runtime_incarnation_id != commit.runtime_incarnation_id
        || commit.file_identity_binding.observed_at != commit.location.observed_at
        || !same_identity
        || request.as_object().is_none_or(|payload| payload.len() != 4)
        || request.get("operation").and_then(Value::as_str) != Some("workspace.root.resume.v2")
        || request.get("workspace_id").and_then(Value::as_str)
            != Some(commit.root.workspace_id.as_str())
        || request.get("workspace_root_id").and_then(Value::as_str)
            != Some(commit.root.workspace_root_id.as_str())
        || request.get("expected_version").and_then(Value::as_u64) != Some(commit.expected_version)
        || root_event.workspace_id != commit.root.workspace_id
        || root_event.entity_type != "WorkspaceRoot"
        || root_event.entity_id != commit.root.workspace_root_id
        || root_event.entity_revision != commit.root.version
        || root_event.event_type != "workspace.root.status.changed.v1"
        || root_event.recorded_at != commit.root.updated_at
        || root_event
            .payload
            .as_object()
            .is_none_or(|payload| payload.len() != 5)
        || root_event
            .payload
            .get("workspace_root_id")
            .and_then(Value::as_str)
            != Some(commit.root.workspace_root_id.as_str())
        || root_event.payload.get("from").and_then(Value::as_str) != Some("PAUSED")
        || root_event.payload.get("to").and_then(Value::as_str) != Some("ACTIVE")
        || root_event
            .payload
            .get("reason_code")
            .and_then(Value::as_str)
            != Some("USER_RESUMED")
        || root_event
            .payload
            .get("aggregate_version")
            .and_then(Value::as_u64)
            != Some(commit.root.version)
        || location_event.workspace_id != commit.root.workspace_id
        || location_event.entity_type != "Resource"
        || location_event.entity_id != commit.resource.resource_id
        || location_event.entity_revision != commit.resource.version
        || location_event.event_type != "resource.location.changed.v1"
        || location_event.recorded_at != commit.location.observed_at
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
            != Some("AVAILABLE")
        || location_event
            .payload
            .get("observed_at")
            .and_then(Value::as_str)
            != Some(commit.location.observed_at.as_str())
        || contains_private_path_field(request)
        || contains_private_path_field(&root_event.payload)
        || contains_private_path_field(&location_event.payload)
    {
        return Err(StoreError::Invalid(
            "atomic WorkspaceRoot Resume proof is inconsistent".to_owned(),
        ));
    }
    Ok(())
}

