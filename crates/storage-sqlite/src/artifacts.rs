use super::*;
use serde::Serialize;
use storage_core::{
    ArtifactContentRecord, ArtifactCreateStore, ArtifactLibraryAction, ArtifactLibraryCommand,
    ArtifactLibraryWriteStore, ArtifactReadStore, ArtifactRecord, ArtifactSource,
    ArtifactVersionAppendCommit, ArtifactVersionRecord, ArtifactVersionWriteStore,
    CommittedArtifactCreate, CommittedArtifactLibraryCommand, CommittedArtifactVersionAppend,
    CreateArtifact, MAX_TASK_PRESENTATION_ARTIFACTS, MAX_TASK_PRESENTATION_STEPS,
    TaskPresentationActivityEvent, TaskPresentationArtifactVersion, TaskPresentationCurrentAttempt,
    TaskPresentationReadModel, TaskPresentationReadStore,
};

impl ArtifactLibraryWriteStore for SqliteWorkspaceStore {
    fn change_artifact_library(
        &self,
        command: ArtifactLibraryCommand,
    ) -> Result<CommittedArtifactLibraryCommand, StoreError> {
        validate_nonempty(&[
            &command.principal_id,
            &command.workspace_id,
            &command.artifact_id,
            &command.request_id,
        ])?;
        if command.expected_version == 0
            || !super::valid_shared_idempotency_key(&command.request_id)
            || command.event.workspace_id != command.workspace_id
            || command.event.entity_type != "Artifact"
            || command.event.entity_id != command.artifact_id
            || command.event.schema_version != 1
            || command.event.origin_runtime_id.is_empty()
            || command.event.event_id.is_empty()
            || command.event.correlation_id.is_empty()
        {
            return Err(StoreError::Invalid(
                "Artifact Library command is invalid".to_owned(),
            ));
        }
        canonicalize_utc_timestamp(&command.event.recorded_at)?;
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = library_command_transaction(connection, &blobs, command);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }
}

fn library_owner(
    connection: &Connection,
    command: &ArtifactLibraryCommand,
) -> Result<String, StoreError> {
    let workspace: Option<(String, String)> = connection
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&command.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != command.principal_id {
        return Err(StoreError::NotFound);
    }
    Ok(status)
}

fn library_replay(
    connection: &Connection,
    command: &ArtifactLibraryCommand,
    request_digest: &str,
) -> Result<Option<CommittedArtifactLibraryCommand>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = connection.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![command.principal_id, command.request_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((prior_digest, response_json, response_digest)) = prior else {
        return Ok(None);
    };
    if prior_digest != request_digest {
        return Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT".to_owned()));
    }
    let response_json = response_json.ok_or_else(|| {
        StoreError::Integrity("Artifact Library receipt is incomplete".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Artifact Library receipt digest is invalid".to_owned(),
        ));
    }
    let mut result: CommittedArtifactLibraryCommand = serde_json::from_str(&response_json)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    if result.artifact.workspace_id != command.workspace_id
        || result.artifact.artifact_id != command.artifact_id
    {
        return Err(StoreError::Integrity(
            "Artifact Library receipt identity mismatch".to_owned(),
        ));
    }
    result.replayed = true;
    Ok(Some(result))
}

fn library_next(
    current: &ArtifactRecord,
    command: &ArtifactLibraryCommand,
) -> Result<ArtifactRecord, StoreError> {
    // Stale archive must fail even when the Artifact is already archived.
    if current.version != command.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current.version),
        });
    }
    let target = match (command.action, current.library_status.as_str()) {
        (ArtifactLibraryAction::Promote, "TRANSIENT") => "SAVED",
        (ArtifactLibraryAction::Archive, "SAVED") => "ARCHIVED",
        (ArtifactLibraryAction::Archive, "ARCHIVED") => return Ok(current.clone()),
        _ => {
            return Err(StoreError::Invalid(
                "INVALID_ARTIFACT_TRANSITION".to_owned(),
            ));
        }
    };
    let mut next = current.clone();
    next.library_status = target.to_owned();
    next.version = next
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("Artifact version exhausted".to_owned()))?;
    to_sql_i64(next.version, "Artifact aggregate version")?;
    Ok(next)
}

fn library_command_transaction(
    connection: &mut Connection,
    blobs: &Arc<dyn BlobStore>,
    command: ArtifactLibraryCommand,
) -> Result<CommittedArtifactLibraryCommand, StoreError> {
    let request_digest = digest(&canonical_json(&json!({
        "operation":"artifact.library.v1", "workspace_id":command.workspace_id,
        "artifact_id":command.artifact_id, "expected_version":command.expected_version, "action":command.action,
    }))?);
    let status = library_owner(connection, &command)?;
    if let Some(result) = library_replay(connection, &command, &request_digest)? {
        return Ok(result);
    }
    if status != "ACTIVE" {
        return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned()));
    }
    let before = get_artifact(connection, &command.workspace_id, &command.artifact_id)?
        .ok_or(StoreError::NotFound)?;
    let next = library_next(&before, &command)?;
    let content = get_artifact_version(
        connection,
        &command.workspace_id,
        &command.artifact_id,
        before.current_version,
    )?
    .ok_or(StoreError::NotFound)?;
    let resource = load_resource_record(connection, &command.workspace_id, &before.resource_id)?
        .ok_or(StoreError::NotFound)?;
    if resource.kind != "ARTIFACT"
        || resource.current_revision_id.as_deref() != Some(content.resource_revision_id.as_str())
    {
        return Err(StoreError::Integrity(
            "Artifact Resource head mismatch".to_owned(),
        ));
    }
    // The same full immutable aggregate snapshot shape is used by append. No
    // provider/content fetch is necessary for a local Library metadata transition.
    let state = if next != before {
        Some(put_artifact_state(
            blobs,
            &command.workspace_id,
            &ArtifactAggregateSnapshot {
                artifact: next.clone(),
                current_version: content,
            },
            "application/vnd.litecowork.artifact+json",
            next.version,
        )?)
    } else {
        None
    };

    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let status = library_owner(&tx, &command)?;
    if let Some(result) = library_replay(&tx, &command, &request_digest)? {
        return Ok(result);
    }
    if status != "ACTIVE" {
        return Err(StoreError::Invalid("WORKSPACE_ARCHIVED".to_owned()));
    }
    let current = get_artifact(&tx, &command.workspace_id, &command.artifact_id)?
        .ok_or(StoreError::NotFound)?;
    let authoritative_next = library_next(&current, &command)?;
    if current != before || authoritative_next != next {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_version),
            actual: Some(current.version),
        });
    }
    let current_resource = load_resource_record(&tx, &command.workspace_id, &before.resource_id)?
        .ok_or(StoreError::NotFound)?;
    if current_resource != resource {
        return Err(StoreError::Integrity(
            "Artifact Resource changed without its Artifact head".to_owned(),
        ));
    }
    let event = if let Some(state) = state {
        let mut draft = command.event.clone();
        draft.entity_revision = next.version;
        draft.event_type = match command.action {
            ArtifactLibraryAction::Promote => "artifact.library.promoted.v1",
            ArtifactLibraryAction::Archive => "artifact.library.archived.v1",
        }
        .to_owned();
        draft.payload = json!({"artifact_id":next.artifact_id, "from":before.library_status, "to":next.library_status, "aggregate_version":next.version});
        let changed = tx.execute("UPDATE artifacts SET library_status = ?1, version = ?2 WHERE workspace_id = ?3 AND artifact_id = ?4 AND version = ?5 AND library_status = ?6",
            params![next.library_status, to_sql_i64(next.version, "Artifact version")?, command.workspace_id, command.artifact_id, to_sql_i64(command.expected_version, "Artifact version")?, before.library_status]).map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: None,
            });
        }
        Some(insert_domain_event(&tx, &draft, &state)?)
    } else {
        None
    };
    let result = CommittedArtifactLibraryCommand {
        artifact: next,
        event,
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&result)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute("INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![command.principal_id, command.request_id, request_digest, response_json, digest(response_json.as_bytes()), command.event.recorded_at]).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(result)
}

impl ArtifactReadStore for SqliteWorkspaceStore {
    fn get_artifact(
        &self,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<Option<ArtifactRecord>, StoreError> {
        validate_nonempty(&[workspace_id, artifact_id])?;
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::GetArtifact {
                workspace_id: workspace_id.to_owned(),
                artifact_id: artifact_id.to_owned(),
                reply,
            },
            receive,
        )
    }

    fn get_artifact_append_heads(
        &self,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<Option<storage_core::ArtifactAppendHeads>, StoreError> {
        validate_nonempty(&[workspace_id, artifact_id])?;
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::GetArtifactAppendHeads {
                workspace_id: workspace_id.to_owned(),
                artifact_id: artifact_id.to_owned(),
                reply,
            },
            receive,
        )
    }

    fn list_artifacts_page(
        &self,
        workspace_id: &str,
        library_status: Option<&str>,
        task_id: Option<&str>,
        after_created_at: Option<&str>,
        after_artifact_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ArtifactRecord>, StoreError> {
        validate_nonempty(&[workspace_id])?;
        if !(1..=201).contains(&limit)
            || library_status
                .is_some_and(|status| !["TRANSIENT", "SAVED", "ARCHIVED"].contains(&status))
            || after_created_at.is_some() != after_artifact_id.is_some()
            || task_id.is_some_and(|id| id.trim().is_empty())
        {
            return Err(StoreError::Invalid(
                "Artifact page query is invalid".to_owned(),
            ));
        }
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::ListArtifacts {
                workspace_id: workspace_id.to_owned(),
                library_status: library_status.map(str::to_owned),
                task_id: task_id.map(str::to_owned),
                after_created_at: after_created_at.map(str::to_owned),
                after_artifact_id: after_artifact_id.map(str::to_owned),
                limit,
                reply,
            },
            receive,
        )
    }

    fn list_dependency_invalidations_page(
        &self,
        request: storage_core::DependencyInvalidationPageRequest,
    ) -> Result<Option<Vec<storage_core::InvalidationRecord>>, StoreError> {
        validate_nonempty(&[
            &request.owner_principal_id,
            &request.workspace_id,
            &request.dependency_edge_id,
        ])?;
        if !(1..=201).contains(&request.limit)
            || request.after_created_at.is_some() != request.after_invalidation_record_id.is_some()
            || request
                .after_created_at
                .as_deref()
                .is_some_and(|value| value.is_empty() || value.len() > 64)
            || request
                .after_invalidation_record_id
                .as_deref()
                .is_some_and(|value| value.is_empty() || value.len() > 256)
        {
            return Err(StoreError::Invalid(
                "Dependency invalidation page query is invalid".to_owned(),
            ));
        }
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::ListDependencyInvalidations { request, reply },
            receive,
        )
    }

    fn get_artifact_version(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        version: u64,
    ) -> Result<Option<ArtifactVersionRecord>, StoreError> {
        validate_nonempty(&[workspace_id, artifact_id])?;
        if version == 0 {
            return Err(StoreError::Invalid(
                "Artifact version is invalid".to_owned(),
            ));
        }
        to_sql_i64(version, "Artifact version")?;
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::GetArtifactVersion {
                workspace_id: workspace_id.to_owned(),
                artifact_id: artifact_id.to_owned(),
                version,
                reply,
            },
            receive,
        )
    }

    fn read_artifact_content_bounded(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        version: u64,
        maximum_bytes: u64,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(version) = self.get_artifact_version(workspace_id, artifact_id, version)? else {
            return Ok(None);
        };
        let ArtifactContentRecord::ManagedBlob {
            storage_ref,
            content_digest,
            media_type,
            size_bytes,
        } = version.content
        else {
            // External provider resolution must recheck current source authorization;
            // a pinned locator is not permission to perform a direct fetch.
            return Err(StoreError::Invalid(
                "ARTIFACT_EXTERNAL_CONTENT_UNAVAILABLE".to_owned(),
            ));
        };
        if size_bytes > maximum_bytes {
            return Err(StoreError::Invalid(
                "ARTIFACT_READ_LIMIT_EXCEEDED".to_owned(),
            ));
        }
        if !storage_core::is_sha256_digest(&content_digest)
            || storage_ref.digest != content_digest
            || storage_ref.size_bytes != size_bytes
            || storage_ref.media_type != media_type
        {
            return Err(StoreError::Integrity(
                "Artifact content metadata does not match".to_owned(),
            ));
        }
        let bytes = self
            .inner
            .blobs
            .get(workspace_id, BlobPurpose::Artifact, &storage_ref)?;
        if bytes.len() as u64 != size_bytes || digest(&bytes) != content_digest {
            return Err(StoreError::Integrity(
                "Artifact content failed verification".to_owned(),
            ));
        }
        Ok(Some(bytes))
    }
}

impl TaskPresentationReadStore for SqliteWorkspaceStore {
    fn get_task_presentation(
        &self,
        workspace_id: &str,
        task_id: &str,
        origin_runtime_id: &str,
    ) -> Result<Option<TaskPresentationReadModel>, StoreError> {
        validate_nonempty(&[workspace_id, task_id, origin_runtime_id])?;
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::GetTaskPresentation {
                workspace_id: workspace_id.to_owned(),
                task_id: task_id.to_owned(),
                origin_runtime_id: origin_runtime_id.to_owned(),
                reply,
            },
            receive,
        )
    }
}

/// Collects every source through one deferred read transaction. The SQLite writer
/// queue also prevents another LiteCowork write command from interleaving this read;
/// the transaction pins the database view for all SELECTs explicitly.
pub(super) fn read_task_presentation(
    connection: &mut Connection,
    workspace_id: &str,
    task_id: &str,
    origin_runtime_id: &str,
) -> Result<Option<TaskPresentationReadModel>, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(map_database_error)?;
    let origin_sequence =
        super::read_workspace_origin_frontier(&transaction, workspace_id, origin_runtime_id)?;
    let Some(task) = super::load_task_view(&transaction, workspace_id, task_id)? else {
        return Ok(None);
    };

    let (steps, steps_overflow) = if let Some(plan_revision) = task.task.current_plan_revision {
        let mut steps =
            list_presentation_steps(&transaction, workspace_id, task_id, plan_revision)?;
        let overflow = steps.len() > MAX_TASK_PRESENTATION_STEPS;
        if overflow {
            steps.truncate(MAX_TASK_PRESENTATION_STEPS);
        }
        (steps, overflow)
    } else {
        (Vec::new(), false)
    };

    // Activity is sourced only from committed domain-event rows. Read the newest
    // Task/current-Step events, plus the latest event for the exact current Attempt
    // attached to each current-plan Step, whether terminal or nonterminal. The source
    // set stays bounded by the published Step cap. Consumers independently decide
    // whether an Attempt is eligible to appear as an active workstream.
    let mut activity_events = Vec::with_capacity(1 + steps.len() * 2);
    if let Some(event) =
        latest_task_presentation_event(&transaction, workspace_id, "Task", task_id)?
    {
        activity_events.push(event);
    }
    let mut current_attempts = Vec::new();
    for step in &steps {
        if let Some(event) =
            latest_task_presentation_event(&transaction, workspace_id, "Step", &step.step_id)?
        {
            activity_events.push(event);
        }
        if let Some(attempt_id) = step.current_attempt_id.as_deref()
            && let Some(attempt) = read_task_presentation_current_attempt(
                &transaction,
                workspace_id,
                task_id,
                &step.step_id,
                attempt_id,
            )?
        {
            if let Some(event) = attempt.last_event.clone() {
                activity_events.push(event);
            }
            current_attempts.push(attempt);
        }
    }

    let last_evidence_at: Option<String> = transaction.query_row(
        "SELECT created_at FROM evidence WHERE task_id = ?1 ORDER BY created_at DESC, evidence_id DESC LIMIT 1",
        [task_id],
        |row| row.get(0),
    ).optional().map_err(map_database_error)?;

    let mut artifact_rows = list_artifacts(
        &transaction,
        workspace_id,
        None,
        Some(task_id),
        None,
        None,
        MAX_TASK_PRESENTATION_ARTIFACTS + 1,
    )?;
    let artifacts_overflow = artifact_rows.len() > MAX_TASK_PRESENTATION_ARTIFACTS;
    artifact_rows.truncate(MAX_TASK_PRESENTATION_ARTIFACTS);

    let mut artifacts = Vec::with_capacity(artifact_rows.len());
    for artifact in artifact_rows {
        if let Some(version) = get_artifact_version(
            &transaction,
            workspace_id,
            &artifact.artifact_id,
            artifact.current_version,
        )? {
            artifacts.push(TaskPresentationArtifactVersion { artifact, version });
        }
    }

    transaction.commit().map_err(map_database_error)?;
    Ok(Some(TaskPresentationReadModel {
        origin_sequence,
        task,
        steps,
        steps_overflow,
        artifacts,
        artifacts_overflow,
        activity_events,
        current_attempts,
        last_evidence_at,
    }))
}

fn latest_task_presentation_event(
    connection: &Connection,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<TaskPresentationActivityEvent>, StoreError> {
    connection
        .query_row(
            "SELECT entity_type, entity_id, type, recorded_at FROM domain_events
         WHERE workspace_id = ?1 AND entity_type = ?2 AND entity_id = ?3
         ORDER BY entity_revision DESC LIMIT 1",
            rusqlite::params![workspace_id, entity_type, entity_id],
            |row| {
                Ok(TaskPresentationActivityEvent {
                    entity_type: row.get(0)?,
                    entity_id: row.get(1)?,
                    event_type: row.get(2)?,
                    recorded_at: row.get(3)?,
                })
            },
        )
        .optional()
        .map_err(map_database_error)
}

fn read_task_presentation_current_attempt(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
    step_id: &str,
    attempt_id: &str,
) -> Result<Option<TaskPresentationCurrentAttempt>, StoreError> {
    let attempt: Option<(String, Option<String>)> = connection.query_row(
        "SELECT a.status, p.display_name
         FROM attempts a
         JOIN tasks t ON t.task_id = a.task_id AND t.workspace_id = ?1
         LEFT JOIN agent_bindings b ON b.workspace_id = t.workspace_id AND b.agent_binding_id = a.agent_binding_id
         LEFT JOIN agent_profiles p ON p.agent_profile_id = b.agent_profile_id
         WHERE a.task_id = ?2 AND a.step_id = ?3 AND a.attempt_id = ?4",
        rusqlite::params![workspace_id, task_id, step_id, attempt_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(map_database_error)?;
    let Some((status, worker_label)) = attempt else {
        return Ok(None);
    };
    let last_event =
        latest_task_presentation_event(connection, workspace_id, "Attempt", attempt_id)?;
    Ok(Some(TaskPresentationCurrentAttempt {
        step_id: step_id.to_owned(),
        attempt_id: attempt_id.to_owned(),
        status,
        worker_label,
        last_event,
    }))
}

fn list_presentation_steps(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
    plan_revision: u64,
) -> Result<Vec<storage_core::StepRecord>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT s.step_id, s.task_id, s.plan_revision, s.logical_key, s.title, s.objective,
                s.dependencies_json, s.required_capabilities_json, s.acceptance_criteria_json,
                s.status, s.current_attempt_id, s.created_at, s.updated_at, s.version
         FROM steps s JOIN tasks t ON t.task_id = s.task_id
         WHERE t.workspace_id = ?1 AND s.task_id = ?2 AND s.plan_revision = ?3
         ORDER BY s.created_at ASC, s.step_id ASC LIMIT ?4",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                workspace_id,
                task_id,
                to_sql_i64(plan_revision, "PlanRevision")?,
                to_sql_i64(
                    (MAX_TASK_PRESENTATION_STEPS + 1) as u64,
                    "Task presentation Step limit"
                )?,
            ],
            |row| {
                let parse_json = |index: usize| -> rusqlite::Result<serde_json::Value> {
                    let text: String = row.get(index)?;
                    serde_json::from_str(&text).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            index,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                };
                let dependencies: Vec<String> =
                    serde_json::from_value(parse_json(6)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            6,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                let required_capabilities: Vec<serde_json::Value> =
                    serde_json::from_value(parse_json(7)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            7,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                let acceptance_criteria: Vec<serde_json::Value> =
                    serde_json::from_value(parse_json(8)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            8,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                Ok(storage_core::StepRecord {
                    step_id: row.get(0)?,
                    task_id: row.get(1)?,
                    plan_revision: from_row_u64(row, 2)?,
                    logical_key: row.get(3)?,
                    title: row.get(4)?,
                    objective: row.get(5)?,
                    dependencies,
                    required_capabilities,
                    acceptance_criteria,
                    status: row.get(9)?,
                    current_attempt_id: row.get(10)?,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                    version: from_row_u64(row, 13)?,
                })
            },
        )
        .map_err(map_database_error)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

impl ArtifactVersionWriteStore for SqliteWorkspaceStore {
    fn resolve_artifact_version_append_replay(
        &self,
        principal_id: &str,
        workspace_id: &str,
        request_id: &str,
        request_payload: &serde_json::Value,
    ) -> Result<Option<CommittedArtifactVersionAppend>, StoreError> {
        validate_nonempty(&[principal_id, workspace_id, request_id])?;
        let request_digest = digest(&canonical_json(request_payload)?);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::ResolveArtifactAppendReplay {
                workspace_id: workspace_id.to_owned(),
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_digest,
                reply,
            },
            receive,
        )
    }

    fn stage_text_content(
        &self,
        principal_id: &str,
        workspace_id: &str,
        artifact_id: &str,
        bytes: &[u8],
    ) -> Result<storage_core::BlobRef, StoreError> {
        validate_nonempty(&[principal_id, workspace_id, artifact_id])?;
        if bytes.len() as u64 > MAX_USER_TEXT_ARTIFACT_BYTES || std::str::from_utf8(bytes).is_err()
        {
            return Err(StoreError::Invalid(
                "USER_TEXT_ARTIFACT_LIMIT_OR_ENCODING_INVALID".to_owned(),
            ));
        }
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::AuthorizeArtifactAppend {
                workspace_id: workspace_id.to_owned(),
                artifact_id: artifact_id.to_owned(),
                principal_id: principal_id.to_owned(),
                expected_artifact_version: None,
                expected_content_version: None,
                reply,
            },
            receive,
        )?;
        // Media type is taken from the current Artifact head so Markdown publish
        // (007-T04) stages as text/markdown without inventing a second staging API.
        let heads = {
            let (heads_reply, heads_receive) = mpsc::channel();
            self.execute_command(
                Command::GetArtifactAppendHeads {
                    workspace_id: workspace_id.to_owned(),
                    artifact_id: artifact_id.to_owned(),
                    reply: heads_reply,
                },
                heads_receive,
            )?
        };
        let Some(heads) = heads else {
            return Err(StoreError::NotFound);
        };
        let current = {
            let (version_reply, version_receive) = mpsc::channel();
            self.execute_command(
                Command::GetArtifactVersion {
                    workspace_id: workspace_id.to_owned(),
                    artifact_id: artifact_id.to_owned(),
                    version: heads.artifact.current_version,
                    reply: version_reply,
                },
                version_receive,
            )?
        };
        let Some(current) = current else {
            return Err(StoreError::NotFound);
        };
        let media_type = match &current.content {
            ArtifactContentRecord::ManagedBlob { media_type, .. }
                if media_type == "text/plain" || media_type == "text/markdown" =>
            {
                media_type.clone()
            }
            _ => {
                return Err(StoreError::Invalid(
                    "UNSUPPORTED_MEDIA_TYPE".to_owned(),
                ));
            }
        };
        let blob = self
            .inner
            .blobs
            .put(workspace_id, BlobPurpose::Artifact, bytes, &media_type)?;
        if blob.size_bytes != bytes.len() as u64
            || blob.digest != digest(bytes)
            || blob.media_type != media_type
            || self
                .inner
                .blobs
                .get(workspace_id, BlobPurpose::Artifact, &blob)?
                != bytes
        {
            return Err(StoreError::Integrity(
                "staged Artifact text failed BlobStore verification".to_owned(),
            ));
        }
        Ok(blob)
    }

    fn append_artifact_version(
        &self,
        commit: ArtifactVersionAppendCommit,
    ) -> Result<CommittedArtifactVersionAppend, StoreError> {
        validate_append_commit_shape(&commit)?;
        let request_fingerprint = append_request_fingerprint(&commit)?;
        let expected_payload = append_request_payload(&commit)?;
        if canonical_json(&commit.request.request_payload)? != canonical_json(&expected_payload)? {
            return Err(StoreError::Invalid(
                "Artifact append request payload does not match its content and pinned heads"
                    .to_owned(),
            ));
        }
        let (replay_reply, replay_receive) = mpsc::channel();
        if let Some(replayed) = self.execute_command(
            Command::ResolveArtifactAppendReplay {
                workspace_id: commit.workspace_id.clone(),
                principal_id: commit.request.principal_id.clone(),
                request_id: commit.request.request_id.clone(),
                request_digest: request_fingerprint.clone(),
                reply: replay_reply,
            },
            replay_receive,
        )? {
            return Ok(replayed);
        }
        let (authorization_reply, authorization_receive) = mpsc::channel();
        self.execute_command(
            Command::AuthorizeArtifactAppend {
                workspace_id: commit.workspace_id.clone(),
                artifact_id: commit.artifact_id.clone(),
                principal_id: commit.request.principal_id.clone(),
                expected_artifact_version: Some(commit.expected_artifact_version),
                expected_content_version: Some(commit.expected_content_version),
                reply: authorization_reply,
            },
            authorization_receive,
        )?;
        let ArtifactContentRecord::ManagedBlob {
            storage_ref,
            content_digest,
            media_type,
            size_bytes,
        } = &commit.version.content
        else {
            return Err(StoreError::Invalid(
                "EXTERNAL_ARTIFACT_PUBLICATION_UNSUPPORTED".to_owned(),
            ));
        };
        if !(media_type == "text/plain" || media_type == "text/markdown")
            || *size_bytes > MAX_USER_TEXT_ARTIFACT_BYTES
        {
            return Err(StoreError::Invalid(
                "USER_TEXT_ARTIFACT_LIMIT_EXCEEDED".to_owned(),
            ));
        }

        // The local text editor is deliberately bounded so verifying the referenced
        // object cannot allocate an unbounded payload. BlobStore I/O occurs before the
        // SQLite writer transaction, as required by the storage contract.
        let bytes =
            self.inner
                .blobs
                .get(&commit.workspace_id, BlobPurpose::Artifact, storage_ref)?;
        if bytes.len() as u64 != *size_bytes
            || digest(&bytes) != *content_digest
            || storage_ref.digest != *content_digest
            || storage_ref.size_bytes != *size_bytes
            || storage_ref.media_type != *media_type
            || std::str::from_utf8(&bytes).is_err()
        {
            return Err(StoreError::Integrity(
                "text Artifact blob does not match its committed metadata".to_owned(),
            ));
        }

        validate_append_provenance(&commit)?;
        validate_append_events(&commit)?;
        let resource_state = put_artifact_state(
            &self.inner.blobs,
            &commit.workspace_id,
            &commit.resource,
            "application/vnd.litecowork.resource+json",
            commit.resource.version,
        )?;
        let artifact_state = put_artifact_state(
            &self.inner.blobs,
            &commit.workspace_id,
            &ArtifactAggregateSnapshot {
                artifact: commit.artifact.clone(),
                current_version: commit.version.clone(),
            },
            "application/vnd.litecowork.artifact+json",
            commit.artifact.version,
        )?;

        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = append_artifact_version_transaction(
                        connection,
                        commit,
                        &request_fingerprint,
                        resource_state,
                        artifact_state,
                    );
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
        .map_err(|error| match error {
            StoreError::NotFound => StoreError::NotFound,
            other => other,
        })
    }
}

impl SqliteWorkspaceStore {
    /// Stage verified first-version bytes for B-30 create outside the SQLite writer
    /// transaction. Authorizes Workspace owner + ACTIVE, then puts Artifact-purpose
    /// content through BlobStore. Operator create uses this so `inner.blobs` stays private.
    pub fn stage_managed_artifact_create_blob(
        &self,
        principal_id: &str,
        workspace_id: &str,
        media_type: &str,
        bytes: &[u8],
    ) -> Result<storage_core::BlobRef, StoreError> {
        validate_nonempty(&[principal_id, workspace_id, media_type])?;
        if !(media_type == "text/plain" || media_type == "text/markdown")
            || bytes.len() as u64 > MAX_USER_TEXT_ARTIFACT_BYTES
            || std::str::from_utf8(bytes).is_err()
        {
            return Err(StoreError::Invalid(
                "USER_TEXT_ARTIFACT_LIMIT_OR_MEDIA_INVALID".to_owned(),
            ));
        }
        let principal_id_owned = principal_id.to_owned();
        let workspace_id_owned = workspace_id.to_owned();
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = authorize_artifact_create_stage(
                        connection,
                        &workspace_id_owned,
                        &principal_id_owned,
                    );
                    let _ = reply.send(result);
                }),
            },
            receive,
        )?;
        let blob = self.inner.blobs.put(
            workspace_id,
            BlobPurpose::Artifact,
            bytes,
            media_type,
        )?;
        if blob.size_bytes != bytes.len() as u64
            || blob.digest != digest(bytes)
            || blob.media_type != media_type
            || self
                .inner
                .blobs
                .get(workspace_id, BlobPurpose::Artifact, &blob)?
                != bytes
        {
            return Err(StoreError::Integrity(
                "staged Artifact create blob failed BlobStore verification".to_owned(),
            ));
        }
        Ok(blob)
    }
}

fn authorize_artifact_create_stage(
    connection: &Connection,
    workspace_id: &str,
    principal_id: &str,
) -> Result<(), StoreError> {
    let workspace: Option<(String, String)> = connection
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != principal_id || status != "ACTIVE" {
        // Match create_artifact_transaction: unknown/foreign/archived → NotFound.
        return Err(StoreError::NotFound);
    }
    Ok(())
}

include!("artifacts_parts/part01.rs");
include!("artifacts_parts/part02.rs");
