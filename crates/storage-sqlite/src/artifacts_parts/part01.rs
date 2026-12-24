impl ArtifactCreateStore for SqliteWorkspaceStore {
    fn resolve_artifact_create_replay(
        &self,
        principal_id: &str,
        workspace_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedArtifactCreate>, StoreError> {
        validate_nonempty(&[principal_id, workspace_id, request_id])?;
        let request_digest = digest(&canonical_json(request_payload)?);
        let principal_id = principal_id.to_owned();
        let workspace_id = workspace_id.to_owned();
        let request_id = request_id.to_owned();
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = resolve_artifact_create_replay(
                        connection,
                        &principal_id,
                        &workspace_id,
                        &request_id,
                        &request_digest,
                    );
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn create_artifact(
        &self,
        create: CreateArtifact,
    ) -> Result<CommittedArtifactCreate, StoreError> {
        validate_create_shape(&create)?;
        match &create.source {
            ArtifactSource::UserAuthored | ArtifactSource::Imported { .. } => {}
            ArtifactSource::TaskGenerated { .. }
            | ArtifactSource::RichPresentationSavedView { .. } => {
                return Err(StoreError::Invalid(
                    "ARTIFACT_CREATE_SOURCE_NOT_IMPLEMENTED".to_owned(),
                ));
            }
        }
        let request_payload = create_request_payload(&create)?;
        if canonical_json(&create.request.request_payload)? != canonical_json(&request_payload)? {
            return Err(StoreError::Invalid(
                "Artifact create request payload does not match its content and identity"
                    .to_owned(),
            ));
        }
        let request_fingerprint = digest(&canonical_json(&request_payload)?);
        if let Some(replayed) = self.resolve_artifact_create_replay(
            &create.request.principal_id,
            &create.workspace_id,
            &create.request.request_id,
            &request_payload,
        )? {
            return Ok(replayed);
        }

        let ArtifactContentRecord::ManagedBlob {
            storage_ref,
            content_digest,
            media_type,
            size_bytes,
        } = &create.version.content
        else {
            return Err(StoreError::Invalid(
                "EXTERNAL_ARTIFACT_PUBLICATION_UNSUPPORTED".to_owned(),
            ));
        };
        if media_type != &create.media_type
            || *size_bytes > MAX_USER_TEXT_ARTIFACT_BYTES
            || !(create.media_type == "text/plain" || create.media_type == "text/markdown")
        {
            return Err(StoreError::Invalid(
                "USER_TEXT_ARTIFACT_LIMIT_OR_MEDIA_INVALID".to_owned(),
            ));
        }
        let bytes = self.inner.blobs.get(
            &create.workspace_id,
            BlobPurpose::Artifact,
            storage_ref,
        )?;
        if bytes.len() as u64 != *size_bytes
            || digest(&bytes) != *content_digest
            || storage_ref.digest != *content_digest
            || storage_ref.size_bytes != *size_bytes
            || storage_ref.media_type != *media_type
            || std::str::from_utf8(&bytes).is_err()
        {
            return Err(StoreError::Integrity(
                "create Artifact blob does not match its committed metadata".to_owned(),
            ));
        }

        let resource_state = put_artifact_state(
            &self.inner.blobs,
            &create.workspace_id,
            &create.resource,
            "application/vnd.litecowork.resource+json",
            create.resource.version,
        )?;
        let artifact_state = put_artifact_state(
            &self.inner.blobs,
            &create.workspace_id,
            &ArtifactAggregateSnapshot {
                artifact: create.artifact.clone(),
                current_version: create.version.clone(),
            },
            "application/vnd.litecowork.artifact+json",
            create.artifact.version,
        )?;

        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = create_artifact_transaction(
                        connection,
                        create,
                        &request_fingerprint,
                        resource_state,
                        artifact_state,
                    );
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }
}

const MAX_USER_TEXT_ARTIFACT_BYTES: u64 = 1_048_576;

pub(super) fn authorize_artifact_append(
    connection: &Connection,
    workspace_id: &str,
    artifact_id: &str,
    principal_id: &str,
    expected_artifact_version: Option<u64>,
    expected_content_version: Option<u64>,
) -> Result<(), StoreError> {
    let workspace: Option<(String, String)> = connection
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != principal_id {
        return Err(StoreError::NotFound);
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::NotFound);
    }
    let artifact =
        get_artifact(connection, workspace_id, artifact_id)?.ok_or(StoreError::NotFound)?;
    if artifact.library_status == "ARCHIVED" {
        return Err(StoreError::Invalid("ARTIFACT_ARCHIVED".to_owned()));
    }
    if expected_artifact_version.is_some_and(|expected| artifact.version != expected)
        || expected_content_version.is_some_and(|expected| artifact.current_version != expected)
    {
        return Err(StoreError::Conflict {
            expected: expected_artifact_version,
            actual: Some(artifact.version),
        });
    }
    Ok(())
}

pub(super) fn get_artifact_append_heads(
    connection: &Connection,
    workspace_id: &str,
    artifact_id: &str,
) -> Result<Option<storage_core::ArtifactAppendHeads>, StoreError> {
    let Some(artifact) = get_artifact(connection, workspace_id, artifact_id)? else {
        return Ok(None);
    };
    let resource = load_resource_record(connection, workspace_id, &artifact.resource_id)?
        .ok_or_else(|| StoreError::Integrity("Artifact backing Resource is missing".to_owned()))?;
    Ok(Some(storage_core::ArtifactAppendHeads {
        artifact,
        resource,
    }))
}

pub(super) fn resolve_artifact_append_replay(
    connection: &Connection,
    workspace_id: &str,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedArtifactVersionAppend>, StoreError> {
    let owner: Option<String> = connection
        .query_row(
            "SELECT owner_principal_id FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if owner.as_deref() != Some(principal_id) {
        return Err(StoreError::NotFound);
    }
    let prior: Option<(String, Option<String>, Option<String>)> = connection.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![principal_id, request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((prior_digest, response_json, response_digest)) = prior else {
        return Ok(None);
    };
    if prior_digest != request_digest {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let response_json = response_json.ok_or_else(|| {
        StoreError::Integrity("Artifact append idempotency receipt is incomplete".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Artifact append idempotency receipt digest is invalid".to_owned(),
        ));
    }
    let mut response: CommittedArtifactVersionAppend = serde_json::from_str(&response_json)
        .map_err(|error| {
            StoreError::Integrity(format!("Artifact append receipt is invalid: {error}"))
        })?;
    response.replayed = true;
    Ok(Some(response))
}

#[derive(Serialize)]
struct ArtifactAggregateSnapshot {
    artifact: ArtifactRecord,
    current_version: ArtifactVersionRecord,
}

fn put_artifact_state<T: Serialize>(
    blobs: &Arc<dyn BlobStore>,
    workspace_id: &str,
    state: &T,
    media_type: &str,
    entity_revision: u64,
) -> Result<storage_core::AggregateStateRef, StoreError> {
    let bytes = canonical_json(state)?;
    let blob = blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        media_type,
    )?;
    if blob.digest != digest(&bytes)
        || blob.size_bytes != bytes.len() as u64
        || blobs.get(workspace_id, BlobPurpose::AggregateState, &blob)? != bytes
    {
        return Err(StoreError::Integrity(
            "Artifact aggregate-state blob failed verification".to_owned(),
        ));
    }
    Ok(storage_core::AggregateStateRef {
        blob,
        entity_revision,
        record_schema_version: 1,
    })
}

fn validate_append_commit_shape(commit: &ArtifactVersionAppendCommit) -> Result<(), StoreError> {
    for value in [
        commit.workspace_id.as_str(),
        commit.artifact_id.as_str(),
        commit.expected_parent_resource_revision_id.as_str(),
        commit.request.principal_id.as_str(),
        commit.request.request_id.as_str(),
    ] {
        if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
            return Err(StoreError::Invalid(
                "Artifact append identity is invalid".to_owned(),
            ));
        }
    }
    if commit.expected_artifact_version == 0
        || commit.expected_content_version == 0
        || commit.expected_resource_version == 0
        || commit.artifact.artifact_id != commit.artifact_id
        || commit.artifact.workspace_id != commit.workspace_id
        || commit.version.artifact_id != commit.artifact_id
        || commit.resource.workspace_id != commit.workspace_id
        || commit.resource.resource_id != commit.artifact.resource_id
        || commit.resource_revision.resource_id != commit.resource.resource_id
        || commit.version.resource_revision_id != commit.resource_revision.resource_revision_id
        || commit.version.version != commit.expected_content_version.checked_add(1).unwrap_or(0)
        || commit.artifact.current_version != commit.version.version
        || commit.artifact.version != commit.expected_artifact_version.checked_add(1).unwrap_or(0)
        || commit.resource.version != commit.expected_resource_version.checked_add(1).unwrap_or(0)
        || commit.resource.current_revision_id.as_deref()
            != Some(commit.resource_revision.resource_revision_id.as_str())
        || commit.resource_revision.parent_revision_ids
            != [commit.expected_parent_resource_revision_id.clone()]
        || commit.resource.updated_at != commit.resource_revision.observed_at
        || commit.version.created_at != commit.resource_revision.observed_at
        || commit
            .resource_revision
            .created_by
            .get("principal_id")
            .and_then(Value::as_str)
            != Some(commit.request.principal_id.as_str())
        || commit
            .resource_revision
            .created_by
            .get("kind")
            .and_then(Value::as_str)
            != Some("USER")
    {
        return Err(StoreError::Invalid(
            "Artifact append aggregate identities or expected heads are inconsistent".to_owned(),
        ));
    }
    let ArtifactContentRecord::ManagedBlob {
        content_digest,
        media_type,
        size_bytes,
        ..
    } = &commit.version.content
    else {
        return Err(StoreError::Invalid(
            "external Artifact append is unsupported".to_owned(),
        ));
    };
    if commit.resource_revision.content_digest.as_deref() != Some(content_digest.as_str())
        || commit.resource_revision.size_bytes != Some(*size_bytes)
        || commit.resource_revision.media_type.as_deref() != Some(media_type.as_str())
        || commit.resource_revision.provider_revision.is_some()
    {
        return Err(StoreError::Invalid(
            "Artifact ResourceRevision metadata does not match the published blob".to_owned(),
        ));
    }
    for timestamp in [
        &commit.resource_revision.observed_at,
        &commit.version.created_at,
        &commit.resource.updated_at,
        &commit.resource_event.recorded_at,
        &commit.artifact_event.recorded_at,
    ] {
        if canonicalize_utc_timestamp(timestamp)? != timestamp.as_str() {
            return Err(StoreError::Invalid(
                "Artifact append timestamps must be canonical UTC values".to_owned(),
            ));
        }
    }
    to_sql_i64(commit.expected_artifact_version, "Artifact version")?;
    to_sql_i64(commit.expected_content_version, "Artifact content version")?;
    to_sql_i64(commit.expected_resource_version, "Resource version")?;
    Ok(())
}

fn append_request_payload(
    commit: &ArtifactVersionAppendCommit,
) -> Result<serde_json::Value, StoreError> {
    let ArtifactContentRecord::ManagedBlob {
        content_digest,
        media_type,
        size_bytes,
        ..
    } = &commit.version.content
    else {
        return Err(StoreError::Invalid(
            "external Artifact append is unsupported".to_owned(),
        ));
    };
    Ok(json!({
        "workspace_id": commit.workspace_id,
        "artifact_id": commit.artifact_id,
        "expected_artifact_version": commit.expected_artifact_version,
        "expected_content_version": commit.expected_content_version,
        "expected_resource_version": commit.expected_resource_version,
        "expected_parent_resource_revision_id": commit.expected_parent_resource_revision_id,
        "resource_revision_id": commit.resource_revision.resource_revision_id,
        "content_digest": content_digest,
        "content_media_type": media_type,
        "content_size_bytes": size_bytes,
        "input_refs": commit.version.input_refs,
        "provenance": commit.version.provenance,
        "verification_refs": commit.version.verification_refs,
        "created_by_attempt": commit.version.created_by_attempt,
        "authored_by": commit.resource_revision.created_by,
    }))
}

fn append_request_fingerprint(commit: &ArtifactVersionAppendCommit) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&append_request_payload(commit)?)?))
}

fn validate_append_provenance(commit: &ArtifactVersionAppendCommit) -> Result<(), StoreError> {
    let provenance =
        commit.version.provenance.as_object().ok_or_else(|| {
            StoreError::Invalid("Artifact provenance must be an object".to_owned())
        })?;
    let mut inputs = Vec::<serde_json::Value>::new();
    let mut collect = |value: &serde_json::Value| -> Result<(), StoreError> {
        let list = value
            .as_array()
            .ok_or_else(|| StoreError::Invalid("provenance inputs must be arrays".to_owned()))?;
        for input in list {
            let reference = input.get("resource_ref").ok_or_else(|| {
                StoreError::Invalid("Artifact ResourceInput is missing resource_ref".to_owned())
            })?;
            let workspace = reference
                .get("workspace_id")
                .and_then(serde_json::Value::as_str);
            let resource = reference
                .get("resource_id")
                .and_then(serde_json::Value::as_str);
            let revision = reference
                .get("revision_id")
                .and_then(serde_json::Value::as_str);
            if workspace != Some(commit.workspace_id.as_str())
                || resource.is_none_or(str::is_empty)
                || revision.is_none_or(str::is_empty)
                || resource == Some(commit.resource.resource_id.as_str())
            {
                return Err(StoreError::Invalid(
                    "Artifact input reference is invalid or self-referential".to_owned(),
                ));
            }
            inputs.push(reference.clone());
        }
        Ok(())
    };
    collect(provenance.get("source_inputs").ok_or_else(|| {
        StoreError::Invalid("Artifact provenance source_inputs are required".to_owned())
    })?)?;
    let transformations = provenance
        .get("transformations")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            StoreError::Invalid("Artifact provenance transformations are required".to_owned())
        })?;
    for transformation in transformations {
        collect(transformation.get("inputs").ok_or_else(|| {
            StoreError::Invalid("transformation inputs are required".to_owned())
        })?)?;
    }
    let mut input_keys = inputs
        .into_iter()
        .map(|value| Ok((canonical_json(&value)?, value)))
        .collect::<Result<Vec<_>, StoreError>>()?;
    input_keys.sort_by(|left, right| left.0.cmp(&right.0));
    input_keys.dedup_by(|left, right| left.0 == right.0);
    let mut declared_keys = commit
        .version
        .input_refs
        .iter()
        .map(canonical_json)
        .collect::<Result<Vec<_>, _>>()?;
    declared_keys.sort();
    if declared_keys
        != input_keys
            .into_iter()
            .map(|(key, _)| key)
            .collect::<Vec<_>>()
    {
        return Err(StoreError::Invalid(
            "Artifact input_refs do not match provenance inputs".to_owned(),
        ));
    }
    Ok(())
}

fn validate_append_events(commit: &ArtifactVersionAppendCommit) -> Result<(), StoreError> {
    let resource = &commit.resource_event;
    let artifact = &commit.artifact_event;
    let mut expected_resource_payload = json!({
        "resource_id": commit.resource.resource_id,
        "resource_revision_id": commit.resource_revision.resource_revision_id,
        "parent_revision_ids": commit.resource_revision.parent_revision_ids,
        "observed_at": commit.resource_revision.observed_at,
    });
    if let Some(value) = &commit.resource_revision.provider_revision {
        expected_resource_payload["provider_revision"] = json!(value);
    }
    if let Some(value) = &commit.resource_revision.content_digest {
        expected_resource_payload["content_digest"] = json!(value);
    }
    let ArtifactContentRecord::ManagedBlob {
        storage_ref,
        content_digest,
        ..
    } = &commit.version.content
    else {
        return Err(StoreError::Invalid(
            "external Artifact append is unsupported".to_owned(),
        ));
    };
    let mut expected_artifact_payload = json!({
        "artifact_id": commit.artifact.artifact_id,
        "version": commit.version.version,
        "resource_id": commit.artifact.resource_id,
        "resource_revision_id": commit.version.resource_revision_id,
        "input_refs": commit.version.input_refs,
        "content_kind": "MANAGED_BLOB",
        "content_digest": content_digest,
        "storage_ref": storage_ref,
        "aggregate_version": commit.artifact.version,
    });
    if let Some(value) = &commit.version.created_by_attempt {
        expected_artifact_payload["created_by_attempt"] = json!(value);
    }
    if resource.workspace_id != commit.workspace_id
        || resource.entity_type != "Resource"
        || resource.entity_id != commit.resource.resource_id
        || resource.event_type != "resource.revision.observed.v1"
        || resource.entity_revision != commit.resource.version
        || artifact.workspace_id != commit.workspace_id
        || artifact.entity_type != "Artifact"
        || artifact.entity_id != commit.artifact.artifact_id
        || artifact.event_type != "artifact.version.created.v1"
        || artifact.entity_revision != commit.artifact.version
        || resource.schema_version != 1
        || artifact.schema_version != 1
        || resource.event_id == artifact.event_id
        || resource.origin_runtime_id != artifact.origin_runtime_id
        || resource.correlation_id != artifact.correlation_id
        || resource.recorded_at != artifact.recorded_at
        || resource.recorded_at != commit.version.created_at
        || canonical_json(&resource.payload)? != canonical_json(&expected_resource_payload)?
        || canonical_json(&artifact.payload)? != canonical_json(&expected_artifact_payload)?
    {
        return Err(StoreError::Invalid(
            "Artifact append events do not match their immutable records".to_owned(),
        ));
    }
    Ok(())
}

fn append_artifact_version_transaction(
    connection: &mut Connection,
    commit: ArtifactVersionAppendCommit,
    request_digest: &str,
    resource_state: storage_core::AggregateStateRef,
    artifact_state: storage_core::AggregateStateRef,
) -> Result<CommittedArtifactVersionAppend, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&commit.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != commit.request.principal_id {
        return Err(StoreError::NotFound);
    }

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
            StoreError::Integrity("Artifact append idempotency receipt is incomplete".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "Artifact append idempotency receipt digest is invalid".to_owned(),
            ));
        }
        let mut response: CommittedArtifactVersionAppend = serde_json::from_str(&response_json)
            .map_err(|error| {
                StoreError::Integrity(format!("Artifact append receipt is invalid: {error}"))
            })?;
        response.replayed = true;
        return Ok(response);
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::NotFound);
    }

    let current_artifact = get_artifact(&tx, &commit.workspace_id, &commit.artifact_id)?
        .ok_or(StoreError::NotFound)?;
    if current_artifact.library_status == "ARCHIVED" {
        return Err(StoreError::Invalid(
            "ARCHIVED_ARTIFACT_IMMUTABLE".to_owned(),
        ));
    }
    if current_artifact.version != commit.expected_artifact_version
        || current_artifact.current_version != commit.expected_content_version
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_artifact_version),
            actual: Some(current_artifact.version),
        });
    }
    if current_artifact.resource_id != commit.resource.resource_id
        || current_artifact.workspace_id != commit.workspace_id
        || current_artifact.kind != commit.artifact.kind
        || current_artifact.display_name != commit.artifact.display_name
        || current_artifact.task_id != commit.artifact.task_id
        || current_artifact.created_at != commit.artifact.created_at
        || current_artifact.library_status != commit.artifact.library_status
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_artifact_version),
            actual: Some(current_artifact.version),
        });
    }
    let current_resource =
        load_resource_record(&tx, &commit.workspace_id, &commit.resource.resource_id)?
            .ok_or(StoreError::NotFound)?;
    if current_resource.version != commit.expected_resource_version
        || current_resource.current_revision_id.as_deref()
            != Some(commit.expected_parent_resource_revision_id.as_str())
    {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_resource_version),
            actual: Some(current_resource.version),
        });
    }
    if current_resource.kind != "ARTIFACT"
        || current_resource.provider_identity != commit.resource.provider_identity
        || current_resource.identity_digest != commit.resource.identity_digest
        || current_resource.display_name != commit.resource.display_name
        || current_resource.sensitivity != commit.resource.sensitivity
        || current_resource.provenance != commit.resource.provenance
        || current_resource.created_at != commit.resource.created_at
    {
        return Err(StoreError::Integrity(
            "Artifact Resource immutable metadata changed".to_owned(),
        ));
    }
    let current_parent_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM resource_revisions WHERE resource_id = ?1 AND resource_revision_id = ?2)",
        params![commit.resource.resource_id, commit.expected_parent_resource_revision_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if !current_parent_exists {
        return Err(StoreError::Integrity(
            "Artifact Resource head revision is missing".to_owned(),
        ));
    }

    validate_source_inputs(&tx, &commit)?;
    if let Some(attempt_id) = &commit.version.created_by_attempt {
        let attempt_task: Option<(String, String)> = tx.query_row(
            "SELECT a.task_id, t.workspace_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE a.attempt_id = ?1",
            [attempt_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(map_database_error)?;
        let Some((attempt_task_id, attempt_workspace_id)) = attempt_task else {
            return Err(StoreError::NotFound);
        };
        if attempt_workspace_id != commit.workspace_id
            || commit
                .artifact
                .task_id
                .as_deref()
                .is_some_and(|artifact_task_id| artifact_task_id != attempt_task_id)
        {
            return Err(StoreError::Invalid(
                "Artifact creating Attempt is outside its Workspace or Task".to_owned(),
            ));
        }
    }
    let new_revision_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resource_revisions WHERE resource_revision_id = ?1)",
            [&commit.resource_revision.resource_revision_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if new_revision_exists {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let ArtifactContentRecord::ManagedBlob {
        storage_ref: _,
        content_digest,
        media_type,
        size_bytes,
    } = &commit.version.content
    else {
        return Err(StoreError::Invalid(
            "EXTERNAL_ARTIFACT_PUBLICATION_UNSUPPORTED".to_owned(),
        ));
    };
    let created_by_json = String::from_utf8(canonical_json(&commit.resource_revision.created_by)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO resource_revisions(resource_revision_id, resource_id, provider_revision, content_digest, size_bytes, media_type, observed_at, created_by_json) VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7)",
        params![commit.resource_revision.resource_revision_id, commit.resource.resource_id, content_digest,
            to_sql_i64(*size_bytes, "Artifact size")?, media_type, commit.resource_revision.observed_at, created_by_json],
    ).map_err(map_database_error)?;
    for parent_revision_id in &commit.resource_revision.parent_revision_ids {
        tx.execute(
            "INSERT INTO resource_revision_parents(resource_id, child_revision_id, parent_revision_id) VALUES (?1, ?2, ?3)",
            params![commit.resource.resource_id, commit.resource_revision.resource_revision_id, parent_revision_id],
        ).map_err(map_database_error)?;
    }

    let updated_resource = tx.execute(
        "UPDATE resources SET current_revision_id = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND resource_id = ?5 AND version = ?6 AND current_revision_id = ?7",
        params![commit.resource_revision.resource_revision_id, commit.resource.updated_at,
            to_sql_i64(commit.resource.version, "Resource version")?, commit.workspace_id,
            commit.resource.resource_id, to_sql_i64(commit.expected_resource_version, "Resource version")?,
            commit.expected_parent_resource_revision_id],
    ).map_err(map_database_error)?;
    if updated_resource != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_resource_version),
            actual: None,
        });
    }

    let (content_kind, storage_ref_json, resource_ref_json): (
        &str,
        Option<String>,
        Option<String>,
    ) = match &commit.version.content {
        ArtifactContentRecord::ManagedBlob { storage_ref, .. } => (
            "MANAGED_BLOB",
            Some(
                String::from_utf8(canonical_json(storage_ref)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
            ),
            None,
        ),
        ArtifactContentRecord::ExternalResource { .. } => {
            unreachable!("external publication rejected before transaction")
        }
    };
    tx.execute(
        "INSERT INTO artifact_versions(artifact_id, resource_id, version, resource_revision_id, created_by_attempt, input_refs_json, content_kind, content_digest, storage_ref_json, resource_ref_json, provider_revision, observed_digest, content_media_type, content_size_bytes, content_observed_at, provenance_json, verification_refs_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL, ?11, ?12, NULL, ?13, ?14, ?15)",
        params![commit.artifact_id, commit.resource.resource_id, to_sql_i64(commit.version.version, "Artifact content version")?,
            commit.version.resource_revision_id, commit.version.created_by_attempt,
            String::from_utf8(canonical_json(&commit.version.input_refs)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            content_kind, content_digest, storage_ref_json, resource_ref_json, media_type,
            to_sql_i64(*size_bytes, "Artifact size")?,
            String::from_utf8(canonical_json(&commit.version.provenance)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            String::from_utf8(canonical_json(&commit.version.verification_refs)?).map_err(|error| StoreError::Invalid(error.to_string()))?,
            commit.version.created_at],
    ).map_err(map_database_error)?;

    let dependent_ref = format!(
        "artifact://{}/{}@v{}",
        commit.workspace_id, commit.artifact_id, commit.version.version
    );
    for input in &commit.version.input_refs {
        let source_workspace = input
            .get("workspace_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact input reference has no workspace_id".to_owned())
            })?;
        let source_resource = input
            .get("resource_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact input reference has no resource_id".to_owned())
            })?;
        let source_revision = input
            .get("revision_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact input reference has no revision_id".to_owned())
            })?;
        let identity = json!([
            source_resource,
            source_revision,
            "ARTIFACT_VERSION",
            dependent_ref
        ]);
        let edge_id = format!(
            "dependency-{}",
            digest(&canonical_json(&identity)?).trim_start_matches("sha256:")
        );
        tx.execute(
            "INSERT INTO dependency_edges(dependency_edge_id, workspace_id, source_resource_id, source_revision_id, dependent_kind, dependent_ref, artifact_id, artifact_version, verification_run_id, created_at) VALUES (?1, ?2, ?3, ?4, 'ARTIFACT_VERSION', ?5, ?6, ?7, NULL, ?8)",
            params![edge_id, source_workspace, source_resource, source_revision, dependent_ref,
                commit.artifact_id, to_sql_i64(commit.version.version, "Artifact content version")?, commit.version.created_at],
        ).map_err(map_database_error)?;
    }

    let invalidation_edges: Vec<(String, String)> = {
        let mut statement = tx.prepare("SELECT dependency_edge_id, source_revision_id FROM dependency_edges WHERE source_resource_id = ?1 AND source_revision_id <> ?2 ORDER BY dependency_edge_id")
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(
                params![
                    commit.resource.resource_id,
                    commit.resource_revision.resource_revision_id
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(map_database_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_database_error)?
    };
    for (dependency_edge_id, _source_revision_id) in invalidation_edges {
        let invalidation_id = format!(
            "invalidation-{}",
            digest(&canonical_json(&json!([
                dependency_edge_id,
                commit.resource_revision.resource_revision_id
            ]))?)
            .trim_start_matches("sha256:")
        );
        tx.execute(
            "INSERT OR IGNORE INTO invalidation_records(invalidation_record_id, dependency_edge_id, observed_revision_id, reason_code, created_at) VALUES (?1, ?2, ?3, 'SOURCE_RESOURCE_REVISION_ADVANCED', ?4)",
            params![invalidation_id, dependency_edge_id, commit.resource_revision.resource_revision_id, commit.version.created_at],
        ).map_err(map_database_error)?;
    }

    let updated_artifact = tx.execute(
        "UPDATE artifacts SET current_version = ?1, version = ?2 WHERE workspace_id = ?3 AND artifact_id = ?4 AND current_version = ?5 AND version = ?6 AND library_status <> 'ARCHIVED'",
        params![to_sql_i64(commit.artifact.current_version, "Artifact content version")?,
            to_sql_i64(commit.artifact.version, "Artifact aggregate version")?, commit.workspace_id,
            commit.artifact_id, to_sql_i64(commit.expected_content_version, "Artifact content version")?,
            to_sql_i64(commit.expected_artifact_version, "Artifact aggregate version")?],
    ).map_err(map_database_error)?;
    if updated_artifact != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_artifact_version),
            actual: None,
        });
    }

    let resource_event = insert_domain_event(&tx, &commit.resource_event, &resource_state)?;
    let artifact_event = insert_domain_event(&tx, &commit.artifact_event, &artifact_state)?;
    let mut committed = CommittedArtifactVersionAppend {
        artifact: commit.artifact,
        version: commit.version,
        resource: commit.resource,
        resource_revision: commit.resource_revision,
        events: [resource_event, artifact_event],
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![commit.request.principal_id, commit.request.request_id, request_digest,
            response_json, digest(response_json.as_bytes()), committed.version.created_at],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    // Keep the response's replay flag false on the first commit; retries decode the
    // exact receipt and set it true without re-running any append side effects.
    committed.replayed = false;
    Ok(committed)
}

fn create_request_payload(create: &CreateArtifact) -> Result<Value, StoreError> {
    let ArtifactContentRecord::ManagedBlob {
        content_digest,
        media_type,
        size_bytes,
        ..
    } = &create.version.content
    else {
        return Err(StoreError::Invalid(
            "EXTERNAL_ARTIFACT_PUBLICATION_UNSUPPORTED".to_owned(),
        ));
    };
    Ok(json!({
        "operation": "artifact.create.v1",
        "workspace_id": create.workspace_id,
        "artifact_id": create.artifact_id,
        "resource_id": create.resource_id,
        "source": create.source,
        "conversation_origin": create.conversation_origin,
        "media_type": create.media_type,
        "kind": create.artifact.kind,
        "display_name": create.artifact.display_name,
        "task_id": create.artifact.task_id,
        "library_status": create.artifact.library_status,
        "content_digest": content_digest,
        "content_media_type": media_type,
        "content_size_bytes": size_bytes,
        "input_refs": create.version.input_refs,
        "provenance": create.version.provenance,
        "verification_refs": create.version.verification_refs,
        "created_by_attempt": create.version.created_by_attempt,
        "resource_revision_id": create.resource_revision.resource_revision_id,
        "authored_by": create.resource_revision.created_by,
    }))
}

fn validate_create_shape(create: &CreateArtifact) -> Result<(), StoreError> {
    validate_nonempty(&[
        &create.request.principal_id,
        &create.workspace_id,
        &create.artifact_id,
        &create.resource_id,
        &create.request.request_id,
        &create.media_type,
    ])?;
    if let Some(origin) = &create.conversation_origin {
        validate_nonempty(&[&origin.conversation_id, &origin.message_id])?;
    }
    if !super::valid_shared_idempotency_key(&create.request.request_id)
        || create.artifact.artifact_id != create.artifact_id
        || create.artifact.workspace_id != create.workspace_id
        || create.artifact.resource_id != create.resource_id
        || create.resource.resource_id != create.resource_id
        || create.resource.workspace_id != create.workspace_id
        || create.resource.kind != "ARTIFACT"
        || create.artifact.version != 1
        || create.artifact.current_version != 1
        || create.resource.version != 1
        || create.version.version != 1
        || create.version.artifact_id != create.artifact_id
        || create.version.resource_revision_id != create.resource_revision.resource_revision_id
        || create.resource.current_revision_id.as_deref()
            != Some(create.resource_revision.resource_revision_id.as_str())
        || !create.resource_revision.parent_revision_ids.is_empty()
        || create.resource_revision.resource_id != create.resource_id
        || create.artifact.library_status != "TRANSIENT"
        || create.artifact.task_id.is_some()
    {
        return Err(StoreError::Invalid(
            "Artifact create commit shape is invalid".to_owned(),
        ));
    }
    canonicalize_utc_timestamp(&create.artifact.created_at)?;
    canonicalize_utc_timestamp(&create.resource.created_at)?;
    canonicalize_utc_timestamp(&create.resource.updated_at)?;
    canonicalize_utc_timestamp(&create.version.created_at)?;
    canonicalize_utc_timestamp(&create.resource_revision.observed_at)?;
    Ok(())
}

fn resolve_artifact_create_replay(
    connection: &Connection,
    principal_id: &str,
    workspace_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<CommittedArtifactCreate>, StoreError> {
    let workspace: Option<(String,)> = connection
        .query_row(
            "SELECT owner_principal_id FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| Ok((row.get(0)?,)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner,)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != principal_id {
        return Err(StoreError::NotFound);
    }
    let prior: Option<(String, Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((prior_digest, response_json, response_digest)) = prior else {
        return Ok(None);
    };
    if prior_digest != request_digest {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let response_json = response_json.ok_or_else(|| {
        StoreError::Integrity("Artifact create idempotency receipt is incomplete".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Artifact create idempotency receipt digest is invalid".to_owned(),
        ));
    }
    let mut response: CommittedArtifactCreate = serde_json::from_str(&response_json)
        .map_err(|error| {
            StoreError::Integrity(format!("Artifact create receipt is invalid: {error}"))
        })?;
    response.replayed = true;
    Ok(Some(response))
}

