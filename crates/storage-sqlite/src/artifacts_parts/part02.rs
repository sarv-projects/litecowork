fn create_artifact_transaction(
    connection: &mut Connection,
    create: CreateArtifact,
    request_digest: &str,
    resource_state: storage_core::AggregateStateRef,
    artifact_state: storage_core::AggregateStateRef,
) -> Result<CommittedArtifactCreate, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let workspace: Option<(String, String)> = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&create.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, workspace_status)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != create.request.principal_id {
        return Err(StoreError::NotFound);
    }

    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![create.request.principal_id, create.request.request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((prior_digest, response_json, response_digest)) = prior {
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
        return Ok(response);
    }
    if workspace_status != "ACTIVE" {
        return Err(StoreError::NotFound);
    }

    let artifact_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE artifact_id = ?1)",
            [&create.artifact_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let resource_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resources WHERE resource_id = ?1)",
            [&create.resource_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if artifact_exists || resource_exists {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if let ArtifactSource::Imported {
        resource_id: source_resource_id,
        revision_id: source_revision_id,
    } = &create.source
    {
        if source_resource_id == &create.resource_id {
            return Err(StoreError::Invalid(
                "Imported Artifact cannot reuse the source Resource id".to_owned(),
            ));
        }
        let source_kind: Option<String> = tx
            .query_row(
                "SELECT kind FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
                params![create.workspace_id, source_resource_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?;
        let Some(source_kind) = source_kind else {
            return Err(StoreError::NotFound);
        };
        if source_kind == "ARTIFACT" {
            return Err(StoreError::Invalid(
                "Imported Artifact source must not be an ARTIFACT Resource".to_owned(),
            ));
        }
        let revision_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM resource_revisions WHERE resource_id = ?1 AND resource_revision_id = ?2)",
                params![source_resource_id, source_revision_id],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if !revision_exists {
            return Err(StoreError::NotFound);
        }
        let cites_source = create.version.input_refs.iter().any(|input| {
            input.get("workspace_id").and_then(Value::as_str) == Some(create.workspace_id.as_str())
                && input.get("resource_id").and_then(Value::as_str) == Some(source_resource_id.as_str())
                && input.get("revision_id").and_then(Value::as_str) == Some(source_revision_id.as_str())
        });
        if !cites_source {
            return Err(StoreError::Invalid(
                "Imported Artifact must pin the source Resource revision in input_refs"
                    .to_owned(),
            ));
        }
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
    let created_by_json = String::from_utf8(canonical_json(&create.resource_revision.created_by)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let provider_identity_json =
        String::from_utf8(canonical_json(&create.resource.provider_identity)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let provenance_json = String::from_utf8(canonical_json(&create.resource.provenance)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;

    tx.execute(
        "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, identity_digest, display_name, current_revision_id, sensitivity, context_document_json, provenance_json, created_at, updated_at, version) VALUES (?1, ?2, 'ARTIFACT', ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, ?10, 1)",
        params![
            create.resource_id,
            create.workspace_id,
            provider_identity_json,
            create.resource.identity_digest,
            create.resource.display_name,
            create.resource_revision.resource_revision_id,
            create.resource.sensitivity,
            provenance_json,
            create.resource.created_at,
            create.resource.updated_at,
        ],
    )
    .map_err(map_database_error)?;
    let (source_conversation_id, source_message_id) = match &create.conversation_origin {
        Some(origin) => (
            Some(origin.conversation_id.as_str()),
            Some(origin.message_id.as_str()),
        ),
        None => (None, None),
    };
    tx.execute(
        "INSERT INTO artifacts(artifact_id, workspace_id, resource_id, task_id, kind, display_name, current_version, library_status, created_at, version, source_conversation_id, source_message_id) VALUES (?1, ?2, ?3, NULL, ?4, ?5, 1, 'TRANSIENT', ?6, 1, ?7, ?8)",
        params![
            create.artifact_id,
            create.workspace_id,
            create.resource_id,
            create.artifact.kind,
            create.artifact.display_name,
            create.artifact.created_at,
            source_conversation_id,
            source_message_id,
        ],
    )
    .map_err(map_database_error)?;
    tx.execute(
        "INSERT INTO resource_revisions(resource_revision_id, resource_id, provider_revision, content_digest, size_bytes, media_type, observed_at, created_by_json) VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7)",
        params![
            create.resource_revision.resource_revision_id,
            create.resource_id,
            content_digest,
            to_sql_i64(*size_bytes, "Artifact size")?,
            media_type,
            create.resource_revision.observed_at,
            created_by_json,
        ],
    )
    .map_err(map_database_error)?;
    let storage_ref_json = String::from_utf8(canonical_json(storage_ref)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO artifact_versions(artifact_id, resource_id, version, resource_revision_id, created_by_attempt, input_refs_json, content_kind, content_digest, storage_ref_json, resource_ref_json, provider_revision, observed_digest, content_media_type, content_size_bytes, content_observed_at, provenance_json, verification_refs_json, created_at) VALUES (?1, ?2, 1, ?3, NULL, ?4, 'MANAGED_BLOB', ?5, ?6, NULL, NULL, NULL, ?7, ?8, NULL, ?9, ?10, ?11)",
        params![
            create.artifact_id,
            create.resource_id,
            create.resource_revision.resource_revision_id,
            String::from_utf8(canonical_json(&create.version.input_refs)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            content_digest,
            storage_ref_json,
            media_type,
            to_sql_i64(*size_bytes, "Artifact size")?,
            String::from_utf8(canonical_json(&create.version.provenance)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            String::from_utf8(canonical_json(&create.version.verification_refs)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            create.version.created_at,
        ],
    )
    .map_err(map_database_error)?;

    let dependent_ref = format!(
        "artifact://{}/{}@v{}",
        create.workspace_id, create.artifact_id, create.version.version
    );
    for input in &create.version.input_refs {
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
        if source_workspace != create.workspace_id || source_resource == create.resource_id {
            return Err(StoreError::Invalid(
                "Artifact input reference is outside the Workspace or self-referential".to_owned(),
            ));
        }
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
            params![
                edge_id,
                source_workspace,
                source_resource,
                source_revision,
                dependent_ref,
                create.artifact_id,
                to_sql_i64(create.version.version, "Artifact content version")?,
                create.version.created_at
            ],
        )
        .map_err(map_database_error)?;
    }

    if let ArtifactSource::Imported {
        resource_id: source_resource_id,
        ..
    } = &create.source
    {
        let source_kind_after: String = tx
            .query_row(
                "SELECT kind FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
                params![create.workspace_id, source_resource_id],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if source_kind_after == "ARTIFACT" {
            return Err(StoreError::Integrity(
                "Imported create must not relabel the source Resource as ARTIFACT".to_owned(),
            ));
        }
    }

    let resource_created =
        insert_domain_event(&tx, &create.resource_created_event, &resource_state)?;
    let resource_revision =
        insert_domain_event(&tx, &create.resource_revision_event, &resource_state)?;
    let artifact_created =
        insert_domain_event(&tx, &create.artifact_created_event, &artifact_state)?;
    let artifact_version =
        insert_domain_event(&tx, &create.artifact_version_event, &artifact_state)?;

    let mut committed = CommittedArtifactCreate {
        artifact: create.artifact,
        version: create.version,
        resource: create.resource,
        resource_revision: create.resource_revision,
        events: [
            resource_created,
            resource_revision,
            artifact_created,
            artifact_version,
        ],
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![
            create.request.principal_id,
            create.request.request_id,
            request_digest,
            response_json,
            digest(response_json.as_bytes()),
            committed.version.created_at
        ],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    committed.replayed = false;
    Ok(committed)
}

fn validate_source_inputs(
    tx: &Transaction<'_>,
    commit: &ArtifactVersionAppendCommit,
) -> Result<(), StoreError> {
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
        if source_workspace != commit.workspace_id || source_resource == commit.resource.resource_id
        {
            return Err(StoreError::Invalid(
                "Artifact input reference is outside the Workspace or self-referential".to_owned(),
            ));
        }
        let source_revision_row: Option<(Option<String>,)> = tx.query_row(
            "SELECT rr.content_digest FROM resources r JOIN resource_revisions rr ON rr.resource_id = r.resource_id WHERE r.workspace_id = ?1 AND r.resource_id = ?2 AND rr.resource_revision_id = ?3",
            params![source_workspace, source_resource, source_revision],
            |row| Ok((row.get(0)?,)),
        ).optional().map_err(map_database_error)?;
        if source_revision_row.is_none() {
            return Err(StoreError::NotFound);
        }
    }
    let provenance = &commit.version.provenance;
    let source_inputs = provenance
        .get("source_inputs")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            StoreError::Invalid("Artifact provenance source_inputs are required".to_owned())
        })?;
    let transformations = provenance
        .get("transformations")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            StoreError::Invalid("Artifact provenance transformations are required".to_owned())
        })?;
    let mut provenance_inputs: Vec<&Value> = source_inputs.iter().collect();
    for transformation in transformations {
        let inputs = transformation
            .get("inputs")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact transformation inputs are required".to_owned())
            })?;
        provenance_inputs.extend(inputs.iter());
    }
    for input in provenance_inputs {
        let resource_ref = input.get("resource_ref").ok_or_else(|| {
            StoreError::Invalid("Artifact provenance input has no resource_ref".to_owned())
        })?;
        let source_workspace = resource_ref
            .get("workspace_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact provenance input has no workspace_id".to_owned())
            })?;
        let source_resource = resource_ref
            .get("resource_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact provenance input has no resource_id".to_owned())
            })?;
        let source_revision = resource_ref
            .get("revision_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                StoreError::Invalid("Artifact provenance input has no revision_id".to_owned())
            })?;
        if let Some(observed_digest_value) = input.get("observed_digest") {
            let observed_digest = observed_digest_value.as_str().ok_or_else(|| {
                StoreError::Invalid(
                    "Artifact provenance input observed_digest must be a SHA-256 digest string"
                        .to_owned(),
                )
            })?;
            if !storage_core::is_sha256_digest(observed_digest) {
                return Err(StoreError::Invalid(
                    "Artifact provenance input observed_digest must be a SHA-256 digest string"
                        .to_owned(),
                ));
            }
            let source_digest: Option<Option<String>> = tx.query_row(
                "SELECT rr.content_digest FROM resources r JOIN resource_revisions rr ON rr.resource_id = r.resource_id WHERE r.workspace_id = ?1 AND r.resource_id = ?2 AND rr.resource_revision_id = ?3",
                params![source_workspace, source_resource, source_revision],
                |row| row.get(0),
            ).optional().map_err(map_database_error)?;
            if source_digest.as_ref().and_then(Option::as_deref) != Some(observed_digest) {
                return Err(StoreError::Integrity(
                    "Artifact provenance input digest does not match its pinned ResourceRevision"
                        .to_owned(),
                ));
            }
        }
    }
    Ok(())
}

const ARTIFACT_COLUMNS: &str = "artifact_id, workspace_id, resource_id, task_id, kind, display_name, current_version, library_status, created_at, version";

fn artifact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactRecord> {
    Ok(ArtifactRecord {
        artifact_id: row.get(0)?,
        workspace_id: row.get(1)?,
        resource_id: row.get(2)?,
        task_id: row.get(3)?,
        kind: row.get(4)?,
        display_name: row.get(5)?,
        current_version: from_row_u64(row, 6)?,
        library_status: row.get(7)?,
        created_at: row.get(8)?,
        version: from_row_u64(row, 9)?,
    })
}

pub(super) fn get_artifact(
    connection: &Connection,
    workspace_id: &str,
    artifact_id: &str,
) -> Result<Option<ArtifactRecord>, StoreError> {
    connection.query_row(&format!("SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE workspace_id = ?1 AND artifact_id = ?2"), params![workspace_id, artifact_id], artifact_row)
        .optional().map_err(map_database_error)
}

pub(super) fn list_artifacts(
    connection: &Connection,
    workspace_id: &str,
    status: Option<&str>,
    task_id: Option<&str>,
    after_created_at: Option<&str>,
    after_id: Option<&str>,
    limit: usize,
) -> Result<Vec<ArtifactRecord>, StoreError> {
    let mut statement = connection.prepare(&format!("SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE workspace_id = ?1 AND (?2 IS NULL OR library_status = ?2) AND (?3 IS NULL OR task_id = ?3) AND (?4 IS NULL OR created_at < ?4 OR (created_at = ?4 AND artifact_id < ?5)) ORDER BY created_at DESC, artifact_id DESC LIMIT ?6")).map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                workspace_id,
                status,
                task_id,
                after_created_at,
                after_id,
                limit as i64
            ],
            artifact_row,
        )
        .map_err(map_database_error)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_database_error)
}

pub(super) fn list_dependency_invalidations(
    connection: &Connection,
    request: &storage_core::DependencyInvalidationPageRequest,
) -> Result<Option<Vec<storage_core::InvalidationRecord>>, StoreError> {
    let edge_exists: bool = connection
        .query_row(
            "SELECT EXISTS(
                 SELECT 1
                 FROM dependency_edges edge
                 JOIN workspaces workspace ON workspace.workspace_id = edge.workspace_id
                 WHERE edge.dependency_edge_id = ?1
                   AND edge.workspace_id = ?2
                   AND workspace.owner_principal_id = ?3
             )",
            params![
                request.dependency_edge_id,
                request.workspace_id,
                request.owner_principal_id
            ],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !edge_exists {
        return Ok(None);
    }

    let limit = i64::try_from(request.limit).map_err(|_| {
        StoreError::Invalid("Dependency invalidation page limit is invalid".to_owned())
    })?;
    let mut statement = connection
        .prepare(
            "SELECT invalidation.invalidation_record_id,
                    invalidation.dependency_edge_id,
                    invalidation.observed_revision_id,
                    invalidation.reason_code,
                    invalidation.created_at
             FROM invalidation_records invalidation
             JOIN dependency_edges edge
               ON edge.dependency_edge_id = invalidation.dependency_edge_id
             JOIN workspaces workspace
               ON workspace.workspace_id = edge.workspace_id
             WHERE edge.dependency_edge_id = ?1
               AND edge.workspace_id = ?2
               AND workspace.owner_principal_id = ?3
               AND (?4 IS NULL
                    OR invalidation.created_at COLLATE BINARY > ?4
                    OR (invalidation.created_at COLLATE BINARY = ?4
                        AND invalidation.invalidation_record_id COLLATE BINARY > ?5))
             ORDER BY invalidation.created_at COLLATE BINARY ASC,
                      invalidation.invalidation_record_id COLLATE BINARY ASC
             LIMIT ?6",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                request.dependency_edge_id,
                request.workspace_id,
                request.owner_principal_id,
                request.after_created_at,
                request.after_invalidation_record_id,
                limit,
            ],
            |row| {
                Ok(storage_core::InvalidationRecord {
                    invalidation_record_id: row.get(0)?,
                    dependency_edge_id: row.get(1)?,
                    observed_revision_id: row.get(2)?,
                    reason_code: row.get(3)?,
                    created_at: row.get(4)?,
                })
            },
        )
        .map_err(map_database_error)?;
    let page = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_database_error)?;
    Ok(Some(page))
}

fn json_column<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    serde_json::from_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

pub(super) fn get_artifact_version(
    connection: &Connection,
    workspace_id: &str,
    artifact_id: &str,
    version: u64,
) -> Result<Option<ArtifactVersionRecord>, StoreError> {
    connection.query_row(
        "SELECT av.artifact_id, av.version, av.resource_revision_id, av.input_refs_json, av.content_kind, av.storage_ref_json, av.content_digest, av.content_media_type, av.content_size_bytes, av.resource_ref_json, av.provider_revision, av.observed_digest, av.content_observed_at, av.provenance_json, av.created_by_attempt, av.verification_refs_json, av.created_at FROM artifact_versions av JOIN artifacts a ON a.artifact_id = av.artifact_id AND a.resource_id = av.resource_id JOIN resource_revisions rr ON rr.resource_id = av.resource_id AND rr.resource_revision_id = av.resource_revision_id WHERE a.workspace_id = ?1 AND av.artifact_id = ?2 AND av.version = ?3",
        params![workspace_id, artifact_id, to_sql_i64(version, "Artifact version")?],
        |row| {
            let kind: String = row.get(4)?;
            let content = match kind.as_str() {
                "MANAGED_BLOB" => ArtifactContentRecord::ManagedBlob { storage_ref: json_column(row, 5)?, content_digest: row.get(6)?, media_type: row.get(7)?, size_bytes: from_row_u64(row, 8)? },
                "EXTERNAL_RESOURCE" => ArtifactContentRecord::ExternalResource { resource_ref: json_column(row, 9)?, provider_revision: row.get(10)?, observed_digest: row.get(11)?, observed_at: row.get(12)? },
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(ArtifactVersionRecord { artifact_id: row.get(0)?, version: from_row_u64(row, 1)?, resource_revision_id: row.get(2)?, input_refs: json_column(row, 3)?, content, provenance: json_column(row, 13)?, created_by_attempt: row.get(14)?, verification_refs: json_column(row, 15)?, created_at: row.get(16)? })
        },
    ).optional().map_err(map_database_error)
}
