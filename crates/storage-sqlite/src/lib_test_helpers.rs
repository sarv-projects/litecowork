#[cfg(test)]
fn commit_workspace_transaction(
    connection: &mut Connection,
    expected_version: Option<u64>,
    workspace: Workspace,
    draft: EventDraft,
    state_ref: AggregateStateRef,
    failpoint: Option<Failpoint>,
) -> Result<CommittedWorkspace, StoreError> {
    commit_workspace_transaction_with_dedup(
        connection,
        expected_version,
        workspace,
        draft,
        state_ref,
        None,
        failpoint,
    )
}

fn commit_workspace_transaction_with_dedup(
    connection: &mut Connection,
    expected_version: Option<u64>,
    workspace: Workspace,
    draft: EventDraft,
    state_ref: AggregateStateRef,
    request: Option<RequestDeduplication>,
    failpoint: Option<Failpoint>,
) -> Result<CommittedWorkspace, StoreError> {
    if state_ref.entity_revision != workspace.version || state_ref.record_schema_version != 1 {
        return Err(StoreError::Invalid(
            "aggregate state reference revision/schema mismatch".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(request) = request.as_ref() {
        let prior: Option<(String, Option<String>, Option<String>)> = transaction
            .query_row(
                "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
                params![request.principal_id, request.request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(map_database_error)?;
        if let Some((prior_digest, response_json, response_digest)) = prior {
            if prior_digest != request.request_digest {
                return Err(StoreError::Conflict {
                    expected: None,
                    actual: None,
                });
            }
            let response_json = response_json.ok_or_else(|| {
                StoreError::Integrity("idempotency receipt has no committed response".to_owned())
            })?;
            if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
                return Err(StoreError::Integrity(
                    "idempotency response digest does not match".to_owned(),
                ));
            }
            return serde_json::from_str(&response_json)
                .map_err(|error| StoreError::Integrity(error.to_string()));
        }
    }
    let actual_version = transaction
        .query_row(
            "SELECT version FROM workspaces WHERE workspace_id = ?1",
            [&workspace.workspace_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(map_database_error)?
        .map(|version| from_sql_i64(version, "Workspace version"))
        .transpose()?;
    if actual_version != expected_version {
        return Err(StoreError::Conflict {
            expected: expected_version,
            actual: actual_version,
        });
    }
    if workspace.status == "ARCHIVED" {
        let Some(request) = request.as_ref() else {
            return Err(StoreError::Invalid(
                "Workspace archive requires an idempotency receipt".to_owned(),
            ));
        };
        if draft.event_type != "workspace.archived.v1"
            || request
                .archive_request_payload
                .as_ref()
                .and_then(Value::as_object)
                .is_none_or(|payload| {
                    payload.len() != 3
                        || payload.get("operation").and_then(Value::as_str)
                            != Some("workspace.archive.v1")
                        || payload.get("workspace_id").and_then(Value::as_str)
                            != Some(workspace.workspace_id.as_str())
                        || payload.get("expected_version").and_then(Value::as_u64)
                            != expected_version
                })
            || draft.payload.as_object().is_none_or(|payload| {
                payload.len() != 3
                    || !payload.contains_key("workspace_id")
                    || !payload.contains_key("archived_by")
                    || !payload.contains_key("aggregate_version")
            })
            || draft.payload.get("workspace_id").and_then(Value::as_str)
                != Some(workspace.workspace_id.as_str())
            || draft
                .payload
                .get("aggregate_version")
                .and_then(Value::as_u64)
                != Some(workspace.version)
            || draft
                .payload
                .get("archived_by")
                .and_then(Value::as_object)
                .is_none_or(|actor| {
                    actor.len() != 2
                        || actor.get("kind").and_then(Value::as_str) != Some("USER")
                        || actor.get("principal_id").and_then(Value::as_str)
                            != Some(request.principal_id.as_str())
                })
        {
            return Err(StoreError::Invalid(
                "Workspace archive event or request is inconsistent".to_owned(),
            ));
        }
        let current: Option<(String, String)> = transaction
            .query_row(
                "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
                [&workspace.workspace_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_database_error)?;
        match current {
            Some((owner, status))
                if owner == request.principal_id
                    && owner == workspace.owner_principal_id
                    && status == "ACTIVE" => {}
            Some((owner, _)) if owner != request.principal_id => return Err(StoreError::NotFound),
            Some(_) => {
                return Err(StoreError::Invalid(
                    "Workspace archive transition is not ACTIVE -> ARCHIVED".to_owned(),
                ));
            }
            None => return Err(StoreError::NotFound),
        }
        let blockers = workspace_archive::blockers(&transaction, &workspace.workspace_id)?;
        if !blockers.is_empty() {
            return Err(StoreError::WorkspaceNotQuiescent { blockers });
        }
    }
    validate_commit(&workspace, &draft, expected_version)?;

    match expected_version {
        None => {
            let version = to_sql_i64(workspace.version, "Workspace version")?;
            transaction
                .execute(
                    "INSERT INTO workspaces(workspace_id, name, owner_principal_id, replication_policy, current_instruction_revision, default_agent_binding_id, primary_coworker_id, hub_runtime_id, status, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        workspace.workspace_id,
                        workspace.name,
                        workspace.owner_principal_id,
                        workspace.replication_policy.as_str(),
                        workspace.current_instruction_revision.map(|value| to_sql_i64(value, "instruction revision")).transpose()?,
                        workspace.default_agent_binding_id,
                        workspace.primary_coworker_id,
                        workspace.hub_runtime_id,
                        workspace.status,
                        workspace.created_at,
                        workspace.updated_at,
                        version,
                    ],
                )
                .map_err(map_database_error)?;
        }
        Some(expected) => {
            let version = to_sql_i64(workspace.version, "Workspace version")?;
            let expected_sql = to_sql_i64(expected, "expected Workspace version")?;
            let affected = transaction
                .execute(
                    "UPDATE workspaces SET name = ?1, replication_policy = ?2, current_instruction_revision = ?3, default_agent_binding_id = ?4, primary_coworker_id = ?5, hub_runtime_id = ?6, status = ?7, updated_at = ?8, version = ?9 WHERE workspace_id = ?10 AND version = ?11",
                    params![
                        workspace.name,
                        workspace.replication_policy.as_str(),
                        workspace.current_instruction_revision.map(|value| to_sql_i64(value, "instruction revision")).transpose()?,
                        workspace.default_agent_binding_id,
                        workspace.primary_coworker_id,
                        workspace.hub_runtime_id,
                        workspace.status,
                        workspace.updated_at,
                        version,
                        workspace.workspace_id,
                        expected_sql,
                    ],
                )
                .map_err(map_database_error)?;
            if affected != 1 {
                return Err(StoreError::Conflict {
                    expected: Some(expected),
                    actual: None,
                });
            }
            transaction
                .execute(
                    "DELETE FROM workspace_replication_roots WHERE workspace_id = ?1",
                    [&workspace.workspace_id],
                )
                .map_err(map_database_error)?;
        }
    }
    fail_if(failpoint, Failpoint::AfterAggregate)?;

    for root_id in &workspace.replication_scope_root_ids {
        let active: Option<i64> = transaction
            .query_row(
                "SELECT 1 FROM workspace_roots WHERE workspace_id = ?1 AND workspace_root_id = ?2 AND status = 'ACTIVE'",
                params![workspace.workspace_id, root_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?;
        if active.is_none() || workspace.replication_policy != ReplicationPolicy::SelectedFolders {
            return Err(StoreError::Invalid(
                "replication scope must reference active roots in SELECTED_FOLDERS mode".to_owned(),
            ));
        }
        transaction
            .execute(
                "INSERT INTO workspace_replication_roots(workspace_id, workspace_root_id) VALUES (?1, ?2)",
                params![workspace.workspace_id, root_id],
            )
            .map_err(map_database_error)?;
    }

    transaction
        .execute(
            "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
            params![draft.workspace_id, draft.origin_runtime_id],
        )
        .map_err(map_database_error)?;
    let origin_sequence_sql: i64 = transaction
        .query_row(
            "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params![draft.workspace_id, draft.origin_runtime_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let origin_sequence = from_sql_i64(origin_sequence_sql, "origin sequence")?;
    fail_if(failpoint, Failpoint::AfterSequence)?;

    let payload_json = String::from_utf8(canonical_json(&draft.payload)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let payload_digest = digest(payload_json.as_bytes());
    let state_ref_json = String::from_utf8(canonical_json(&state_ref)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let event = DomainEvent {
        event_id: draft.event_id,
        workspace_id: draft.workspace_id,
        entity_type: draft.entity_type,
        entity_id: draft.entity_id,
        origin_runtime_id: draft.origin_runtime_id,
        origin_sequence,
        entity_revision: draft.entity_revision,
        hlc_timestamp: draft.hlc_timestamp,
        correlation_id: draft.correlation_id,
        causation_id: draft.causation_id,
        schema_version: draft.schema_version,
        event_type: draft.event_type,
        payload: draft.payload,
        aggregate_state_ref: state_ref,
        recorded_at: draft.recorded_at,
        payload_digest,
    };
    transaction
        .execute(
            "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                event.event_id,
                event.workspace_id,
                event.entity_type,
                event.entity_id,
                event.origin_runtime_id,
                to_sql_i64(event.origin_sequence, "origin sequence")?,
                to_sql_i64(event.entity_revision, "event revision")?,
                event.hlc_timestamp,
                event.correlation_id,
                event.causation_id,
                i64::from(event.schema_version),
                event.event_type,
                payload_json,
                state_ref_json,
                event.recorded_at,
                event.payload_digest,
            ],
        )
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::AfterEvent)?;
    let committed = CommittedWorkspace { workspace, event };
    if let Some(request) = request {
        let response_json = String::from_utf8(canonical_json(&committed)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let response_digest = digest(response_json.as_bytes());
        transaction
            .execute(
                "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                params![
                    request.principal_id,
                    request.request_id,
                    request.request_digest,
                    response_json,
                    response_digest,
                    request.created_at,
                ],
            )
            .map_err(map_database_error)?;
    }
    fail_if(failpoint, Failpoint::BeforeCommit)?;
    transaction.commit().map_err(map_database_error)?;

    Ok(committed)
}

fn fail_if(actual: Option<Failpoint>, at: Failpoint) -> Result<(), StoreError> {
    if actual == Some(at) {
        return Err(StoreError::Database(format!("injected {at:?}")));
    }
    Ok(())
}

type WorkspaceRow = (
    String,
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
    i64,
);

fn load_workspace(
    connection: &Connection,
    workspace_id: &str,
) -> Result<Option<Workspace>, StoreError> {
    let base: Option<WorkspaceRow> = connection
        .query_row(
            "SELECT workspace_id, name, owner_principal_id, replication_policy, current_instruction_revision, default_agent_binding_id, primary_coworker_id, hub_runtime_id, status, created_at, updated_at, version FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| Ok((
                row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?,
                row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?,
            )),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        id,
        name,
        owner,
        policy,
        instruction_revision,
        default_agent,
        primary_coworker,
        hub_runtime,
        status,
        created_at,
        updated_at,
        version_sql,
    )) = base
    else {
        return Ok(None);
    };

    let roots = {
        let mut statement = connection
            .prepare("SELECT workspace_root_id FROM workspace_replication_roots WHERE workspace_id = ?1 ORDER BY workspace_root_id")
            .map_err(map_database_error)?;
        statement
            .query_map([workspace_id], |row| row.get::<_, String>(0))
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };

    Ok(Some(Workspace {
        workspace_id: id,
        name,
        owner_principal_id: owner,
        replication_policy: parse_policy(&policy)?,
        replication_scope_root_ids: roots,
        current_instruction_revision: instruction_revision
            .map(|value| from_sql_i64(value, "instruction revision"))
            .transpose()?,
        default_agent_binding_id: default_agent,
        primary_coworker_id: primary_coworker,
        hub_runtime_id: hub_runtime,
        status,
        created_at,
        updated_at,
        version: from_sql_i64(version_sql, "Workspace version")?,
    }))
}

fn list_workspaces(connection: &Connection) -> Result<Vec<Workspace>, StoreError> {
    let workspace_ids = {
        let mut statement = connection
            .prepare(
                "SELECT workspace_id FROM workspaces
                 ORDER BY created_at ASC, workspace_id ASC",
            )
            .map_err(map_database_error)?;
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };

    workspace_ids
        .into_iter()
        .map(|workspace_id| {
            load_workspace(connection, &workspace_id)?.ok_or_else(|| {
                StoreError::Integrity(
                    "Workspace disappeared during serialized catalog read".to_owned(),
                )
            })
        })
        .collect()
}

fn list_resources_page(
    connection: &Connection,
    workspace_id: &str,
    after_created_at: Option<&str>,
    after_resource_id: Option<&str>,
    limit: usize,
) -> Result<Vec<ResourceSummary>, StoreError> {
    if !(1..=101).contains(&limit) || after_created_at.is_some() != after_resource_id.is_some() {
        return Err(StoreError::Invalid(
            "Resource page query is invalid".to_owned(),
        ));
    }
    let mut statement = connection
        .prepare(
            "SELECT r.resource_id, r.workspace_id, rev.resource_revision_id, r.display_name,
                COALESCE(rev.media_type, 'application/octet-stream'),
                rev.content_digest, rev.size_bytes, r.created_at
         FROM resources r
         JOIN resource_revisions rev
           ON rev.resource_id = r.resource_id AND rev.resource_revision_id = r.current_revision_id
         WHERE r.workspace_id = ?1
           AND rev.content_digest IS NOT NULL AND rev.size_bytes IS NOT NULL
           AND (?2 IS NULL OR r.created_at < ?2 OR (r.created_at = ?2 AND r.resource_id < ?3))
         ORDER BY r.created_at DESC, r.resource_id DESC LIMIT ?4",
        )
        .map_err(map_database_error)?;
    statement
        .query_map(
            params![
                workspace_id,
                after_created_at,
                after_resource_id,
                to_sql_i64(limit as u64, "Resource page limit")?,
            ],
            |row| {
                let size: i64 = row.get(6)?;
                Ok(ResourceSummary {
                    resource_id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    resource_revision_id: row.get(2)?,
                    display_name: row.get(3)?,
                    media_type: row.get(4)?,
                    content_digest: row.get(5)?,
                    size_bytes: u64::try_from(size)
                        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, size))?,
                    created_at: row.get(7)?,
                })
            },
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

#[allow(clippy::too_many_arguments)]
fn search_resources_page(
    connection: &Connection,
    workspace_id: &str,
    query: Option<&str>,
    kind: Option<&str>,
    freshness: Option<&str>,
    after_created_at: Option<&str>,
    after_resource_id: Option<&str>,
    limit: usize,
) -> Result<Vec<ResourceSearchRecord>, StoreError> {
    if workspace_id.trim().is_empty()
        || query.is_some_and(|value| value.len() > 256 || value.contains('\0'))
        || kind.is_some_and(|value| value.len() > 64 || value.contains('\0'))
        || kind.is_some_and(|value| {
            !matches!(
                value,
                "FILE" | "FOLDER" | "ARTIFACT" | "CONNECTOR_OBJECT" | "WEB_RESOURCE" | "OTHER"
            )
        })
        || freshness
            .is_some_and(|value| !matches!(value, "CURRENT" | "STALE" | "UNKNOWN" | "UNAVAILABLE"))
        || !(1..=201).contains(&limit)
        || after_created_at.is_some() != after_resource_id.is_some()
    {
        return Err(StoreError::Invalid(
            "Resource search query is invalid".to_owned(),
        ));
    }
    let freshness_expr = "CASE
        WHEN l.availability IN ('OFFLINE', 'REVOKED', 'UNAVAILABLE') THEN 'UNAVAILABLE'
        WHEN l.availability IN ('PLACEHOLDER', 'UNKNOWN') THEN 'UNKNOWN'
        WHEN l.observed_revision_id = rev.resource_revision_id
         AND l.observed_digest = rev.content_digest THEN 'CURRENT'
        WHEN l.observed_revision_id IS NULL OR l.observed_digest IS NULL THEN 'UNKNOWN'
        ELSE 'STALE' END";
    let sql = format!(
        "SELECT r.resource_id, r.workspace_id, rev.resource_revision_id, r.display_name,
                COALESCE(rev.media_type, 'application/octet-stream'),
                rev.content_digest, rev.size_bytes, r.created_at, r.kind,
                l.location_id, l.availability, l.writable, l.observed_revision_id,
                l.observed_digest, l.observed_at, l.last_checked_at, {freshness_expr}
         FROM resources r
         JOIN resource_revisions rev
           ON rev.resource_id = r.resource_id AND rev.resource_revision_id = r.current_revision_id
         JOIN resource_locations l
           ON l.location_id = (
                SELECT candidate.location_id FROM resource_locations candidate
                WHERE candidate.resource_id = r.resource_id
                  AND candidate.provider_ref = 'litecowork.encrypted_blob'
                ORDER BY (candidate.availability = 'AVAILABLE') DESC,
                         candidate.last_checked_at DESC, candidate.location_id ASC
                LIMIT 1
           )
         WHERE r.workspace_id = ?1
           AND (?2 IS NULL OR instr(lower(r.display_name), lower(?2)) > 0
                OR instr(lower(COALESCE(rev.media_type, '')), lower(?2)) > 0)
           AND (?3 IS NULL OR upper(r.kind) = upper(?3))
           AND (?4 IS NULL OR r.created_at < ?4 OR (r.created_at = ?4 AND r.resource_id < ?5))
           AND (?6 IS NULL OR ({freshness_expr}) = ?6)
         ORDER BY r.created_at DESC, r.resource_id DESC LIMIT ?7"
    );
    let mut statement = connection.prepare(&sql).map_err(map_database_error)?;
    statement
        .query_map(
            params![
                workspace_id,
                query,
                kind,
                after_created_at,
                after_resource_id,
                freshness,
                to_sql_i64(limit as u64, "Resource search page limit")?,
            ],
            |row| {
                let size: i64 = row.get(6)?;
                let display_name: String = row.get(3)?;
                let media_type: String = row.get(4)?;
                let mut match_reasons = Vec::new();
                if let Some(needle) = query {
                    if display_name
                        .to_ascii_lowercase()
                        .contains(&needle.to_ascii_lowercase())
                    {
                        match_reasons.push("NAME".to_owned());
                    }
                    if media_type
                        .to_ascii_lowercase()
                        .contains(&needle.to_ascii_lowercase())
                    {
                        match_reasons.push("MEDIA_TYPE".to_owned());
                    }
                }
                Ok(ResourceSearchRecord {
                    summary: ResourceSummary {
                        resource_id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        resource_revision_id: row.get(2)?,
                        display_name,
                        media_type,
                        content_digest: row.get(5)?,
                        size_bytes: u64::try_from(size)
                            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, size))?,
                        created_at: row.get(7)?,
                    },
                    kind: row.get(8)?,
                    location_id: row.get(9)?,
                    availability: row.get(10)?,
                    writable: row.get::<_, i64>(11)? != 0,
                    observed_revision_id: row.get(12)?,
                    observed_digest: row.get(13)?,
                    observed_at: row.get(14)?,
                    last_checked_at: row.get(15)?,
                    freshness: row.get(16)?,
                    match_reasons,
                })
            },
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn list_workspace_instruction_revisions(
    connection: &Connection,
    workspace_id: &str,
    after_revision: u64,
    limit: usize,
) -> Result<Vec<WorkspaceInstructionRevisionRecord>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT revision, parent_revisions_json, content_ref_json, content_digest, authored_by_json, created_at
             FROM workspace_instruction_revisions
             WHERE workspace_id = ?1 AND revision > ?2
             ORDER BY revision ASC
             LIMIT ?3",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                workspace_id,
                to_sql_i64(after_revision, "instruction cursor revision")?,
                to_sql_i64(limit as u64, "instruction page limit")?,
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    rows.map(|row| {
        let (revision, parents, content_ref, content_digest, authored_by, created_at) =
            row.map_err(map_database_error)?;
        Ok(WorkspaceInstructionRevisionRecord {
            workspace_id: workspace_id.to_owned(),
            revision: from_sql_i64(revision, "instruction revision")?,
            parent_revisions: serde_json::from_str(&parents)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            content_ref: serde_json::from_str(&content_ref)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            content_digest,
            authored_by: serde_json::from_str(&authored_by)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            created_at,
        })
    })
    .collect()
}

fn read_resource_content_metadata(
    connection: &Connection,
    workspace_id: &str,
    resource_id: &str,
    revision_id: Option<&str>,
    maximum_bytes: Option<u64>,
) -> Result<Option<(ResourceSummary, BlobRef)>, StoreError> {
    let row = connection
        .query_row(
            "SELECT r.resource_id, r.workspace_id, rev.resource_revision_id, r.display_name,
                    COALESCE(rev.media_type, 'application/octet-stream'),
                    rev.content_digest, rev.size_bytes, r.created_at,
                    l.availability, r.context_document_json,
                    EXISTS(SELECT 1 FROM resource_locations managed
                           WHERE managed.resource_id = r.resource_id
                             AND managed.provider_ref = 'litecowork.encrypted_blob'
                             AND managed.runtime_id IS NULL
                             AND managed.environment_id IS NULL
                             AND managed.connection_id IS NULL),
                    EXISTS(SELECT 1 FROM resource_locations managed
                           WHERE managed.resource_id = r.resource_id
                             AND managed.provider_ref = 'litecowork.encrypted_blob'
                             AND managed.runtime_id IS NULL
                             AND managed.environment_id IS NULL
                             AND managed.connection_id IS NULL
                             AND managed.availability = 'AVAILABLE')
             FROM resources r
             JOIN resource_revisions rev
               ON rev.resource_id = r.resource_id
              AND rev.resource_revision_id = COALESCE(?3, r.current_revision_id)
             LEFT JOIN resource_locations l
               ON l.resource_id = r.resource_id
              AND l.provider_ref = 'litecowork.encrypted_blob'
              AND l.runtime_id IS NULL
              AND l.environment_id IS NULL
              AND l.connection_id IS NULL
             WHERE r.workspace_id = ?1 AND r.resource_id = ?2
             ORDER BY (l.availability = 'AVAILABLE') DESC, l.observed_at DESC LIMIT 1",
            params![workspace_id, resource_id, revision_id],
            |row| {
                let size: i64 = row.get(6)?;
                Ok((
                    ResourceSummary {
                        resource_id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        resource_revision_id: row.get(2)?,
                        display_name: row.get(3)?,
                        media_type: row.get(4)?,
                        content_digest: row.get(5)?,
                        size_bytes: u64::try_from(size)
                            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, size))?,
                        created_at: row.get(7)?,
                    },
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, bool>(10)?,
                    row.get::<_, bool>(11)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((summary, availability, context_document, has_managed_location, managed_available)) =
        row
    else {
        return Ok(None);
    };
    ensure_context_document_content_readable(context_document.as_deref())?;
    if maximum_bytes.is_some_and(|maximum| summary.size_bytes > maximum) {
        return Err(StoreError::Invalid(
            "RESOURCE_READ_LIMIT_EXCEEDED".to_owned(),
        ));
    }
    if !has_managed_location {
        return Err(StoreError::Invalid("RESOURCE_CONTENT_EXTERNAL".to_owned()));
    }
    if !managed_available
        || availability
            .as_deref()
            .is_some_and(|value| value != "AVAILABLE")
    {
        return Err(StoreError::Invalid(
            "RESOURCE_LOCATION_UNAVAILABLE".to_owned(),
        ));
    }
    let blob = BlobRef {
        digest: summary.content_digest.clone(),
        size_bytes: summary.size_bytes,
        media_type: summary.media_type.clone(),
    };
    Ok(Some((summary, blob)))
}

/// An exact-revision content read is admitted only while a ContextDocument is ACTIVE. This check is
/// performed by the SQLite writer before the caller fetches/decrypts the referenced
/// BlobStore object. A read admitted while ACTIVE may finish if status changes afterward;
/// callers that publish derived state must recheck status in their final transaction.
fn ensure_context_document_content_readable(
    context_document_json: Option<&str>,
) -> Result<(), StoreError> {
    let Some(context_document_json) = context_document_json else {
        return Ok(());
    };
    let metadata: Value = serde_json::from_str(context_document_json).map_err(|error| {
        StoreError::Integrity(format!("ContextDocument metadata is invalid: {error}"))
    })?;
    let status = metadata
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            StoreError::Integrity("ContextDocument status is missing or invalid".to_owned())
        })?;
    match status {
        "ACTIVE" => Ok(()),
        "REVOKED" | "DELETION_PENDING" | "DELETED" => {
            match inactive_context_document_read_error(Some(status)) {
                Some(error) => Err(error),
                None => Err(StoreError::Integrity(
                    "ContextDocument status is unknown".to_owned(),
                )),
            }
        }
        _ => Err(StoreError::Integrity(
            "ContextDocument status is unknown".to_owned(),
        )),
    }
}

fn inactive_context_document_read_error(status: Option<&str>) -> Option<StoreError> {
    match status {
        Some("REVOKED") => Some(StoreError::Invalid("CONTEXT_DOCUMENT_REVOKED".to_owned())),
        Some("DELETION_PENDING") => Some(StoreError::Invalid(
            "CONTEXT_DOCUMENT_DELETION_PENDING".to_owned(),
        )),
        Some("DELETED") => Some(StoreError::Invalid("CONTEXT_DOCUMENT_DELETED".to_owned())),
        _ => None,
    }
}

fn prefer_context_document_status_error_after_read_failure(
    blob_error: StoreError,
    status_read: Result<Option<String>, StoreError>,
) -> StoreError {
    match status_read {
        Ok(status) => inactive_context_document_read_error(status.as_deref()).unwrap_or(blob_error),
        Err(_) => blob_error,
    }
}

fn parse_policy(value: &str) -> Result<ReplicationPolicy, StoreError> {
    match value {
        "LOCAL_ONLY" => Ok(ReplicationPolicy::LocalOnly),
        "METADATA_ONLY" => Ok(ReplicationPolicy::MetadataOnly),
        "ACTIVE_TASK_INPUTS" => Ok(ReplicationPolicy::ActiveTaskInputs),
        "SELECTED_FOLDERS" => Ok(ReplicationPolicy::SelectedFolders),
        "FULL_WORKSPACE" => Ok(ReplicationPolicy::FullWorkspace),
        _ => Err(StoreError::Integrity(
            "unknown stored replication policy".to_owned(),
        )),
    }
}

fn read_workspace_events(
    connection: &Connection,
    workspace_id: &str,
) -> Result<Vec<DomainEvent>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest FROM domain_events WHERE workspace_id = ?1 ORDER BY hlc_timestamp, origin_runtime_id, origin_sequence, event_id",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map([workspace_id], |row| {
            let payload_json: String = row.get(12)?;
            let state_ref_json: String = row.get(13)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, String>(11)?,
                payload_json,
                state_ref_json,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
            ))
        })
        .map_err(map_database_error)?;
    let mut events = Vec::new();
    for row in rows {
        let row = row.map_err(map_database_error)?;
        events.push(DomainEvent {
            event_id: row.0,
            workspace_id: row.1,
            entity_type: row.2,
            entity_id: row.3,
            origin_runtime_id: row.4,
            origin_sequence: from_sql_i64(row.5, "origin sequence")?,
            entity_revision: from_sql_i64(row.6, "event revision")?,
            hlc_timestamp: row.7,
            correlation_id: row.8,
            causation_id: row.9,
            schema_version: u32::try_from(row.10)
                .map_err(|_| StoreError::Integrity("event schema version is invalid".to_owned()))?,
            event_type: row.11,
            payload: serde_json::from_str(&row.12)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            aggregate_state_ref: serde_json::from_str(&row.13)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            recorded_at: row.14,
            payload_digest: row.15,
        });
    }
    Ok(events)
}

/// The `domain_events` columns read by `read_workspace_event`.
type StoredDomainEventRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    String,
    String,
    Option<String>,
    i64,
    String,
    String,
    String,
    String,
    String,
);

fn read_workspace_event(
    connection: &Connection,
    workspace_id: &str,
    event_id: &str,
) -> Result<Option<DomainEvent>, StoreError> {
    let raw: Option<StoredDomainEventRow> = connection.query_row(
        "SELECT event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest FROM domain_events WHERE workspace_id = ?1 AND event_id = ?2",
        params![workspace_id, event_id],
        |row| Ok((
            row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?,
            row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?,
            row.get(12)?, row.get(13)?, row.get(14)?, row.get(15)?,
        )),
    ).optional().map_err(map_database_error)?;
    raw.map(|row| {
        Ok(DomainEvent {
            event_id: row.0,
            workspace_id: row.1,
            entity_type: row.2,
            entity_id: row.3,
            origin_runtime_id: row.4,
            origin_sequence: from_sql_i64(row.5, "origin sequence")?,
            entity_revision: from_sql_i64(row.6, "event revision")?,
            hlc_timestamp: row.7,
            correlation_id: row.8,
            causation_id: row.9,
            schema_version: u32::try_from(row.10)
                .map_err(|_| StoreError::Integrity("event schema version is invalid".to_owned()))?,
            event_type: row.11,
            payload: serde_json::from_str(&row.12)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            aggregate_state_ref: serde_json::from_str(&row.13)
                .map_err(|error| StoreError::Integrity(error.to_string()))?,
            recorded_at: row.14,
            payload_digest: row.15,
        })
    })
    .transpose()
}

fn read_workspace_origin_frontier(
    connection: &Connection,
    workspace_id: &str,
    origin_runtime_id: &str,
) -> Result<u64, StoreError> {
    let head: Option<i64> = connection
        .query_row(
            "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params![workspace_id, origin_runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    let head_sequence = head
        .map(|value| from_sql_i64(value, "workspace origin head"))
        .transpose()?
        .unwrap_or(0);
    let persisted_through: Option<i64> = connection
        .query_row(
            "SELECT MAX(origin_sequence) FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params![workspace_id, origin_runtime_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if persisted_through
        .map(|sequence| from_sql_i64(sequence, "persisted workspace origin sequence"))
        .transpose()?
        .is_some_and(|sequence| sequence > head_sequence)
    {
        return Err(StoreError::Integrity(
            "workspace origin sequence head is behind a persisted event".to_owned(),
        ));
    }
    Ok(head_sequence)
}

fn read_workspace_event_page(
    connection: &mut Connection,
    workspace_id: &str,
    origin_runtime_id: &str,
    after_sequence: u64,
    limit: usize,
) -> Result<WorkspaceEventReplayPage, StoreError> {
    if workspace_id.trim().is_empty()
        || origin_runtime_id.trim().is_empty()
        || !(1..=MAX_WORKSPACE_EVENT_REPLAY_PAGE_SIZE).contains(&limit)
    {
        return Err(StoreError::Invalid(
            "workspace event replay page request is invalid".to_owned(),
        ));
    }

    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(map_database_error)?;
    let head_sequence =
        read_workspace_origin_frontier(&transaction, workspace_id, origin_runtime_id)?;
    let retained_from: Option<i64> = transaction
        .query_row(
            "SELECT MIN(origin_sequence) FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params![workspace_id, origin_runtime_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let retained_from_sequence = retained_from
        .map(|value| from_sql_i64(value, "retained workspace origin sequence"))
        .transpose()?;
    let cursor_is_ahead = after_sequence > head_sequence;

    let mut events = Vec::new();
    let mut has_more = false;
    if !cursor_is_ahead {
        let after = to_sql_i64(after_sequence, "workspace event replay cursor")?;
        let query_limit = i64::try_from(limit + 1).map_err(|_| {
            StoreError::Invalid("workspace event replay limit is invalid".to_owned())
        })?;
        let mut statement = transaction
            .prepare(
                "SELECT origin_sequence, event_id, entity_type, entity_id, entity_revision, type FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2 AND origin_sequence > ?3 ORDER BY origin_sequence LIMIT ?4",
            )
            .map_err(map_database_error)?;
        let rows = statement
            .query_map(
                params![workspace_id, origin_runtime_id, after, query_limit],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .map_err(map_database_error)?;
        for row in rows {
            let (sequence, event_id, entity_type, entity_id, revision, event_type) =
                row.map_err(map_database_error)?;
            if events.len() == limit {
                has_more = true;
                break;
            }
            events.push(WorkspaceEventReplayEntry {
                origin_sequence: from_sql_i64(sequence, "workspace event origin sequence")?,
                event_id,
                entity_type,
                entity_id,
                entity_revision: from_sql_i64(revision, "workspace event entity revision")?,
                event_type,
            });
        }
    }

    let mut expected = after_sequence.saturating_add(1);
    let mut has_gap = false;
    for event in &events {
        if event.origin_sequence != expected {
            has_gap = true;
        }
        expected = event.origin_sequence.saturating_add(1);
    }
    if !cursor_is_ahead && after_sequence < head_sequence {
        // Checking only the returned page misses corruption after its truncation point.
        // The replay cursor is valid only when every allocated sequence through this
        // SQLite snapshot's durable head still has a retained event.
        let retained_count: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE workspace_id = ?1 AND origin_runtime_id = ?2 AND origin_sequence > ?3 AND origin_sequence <= ?4",
                params![
                    workspace_id,
                    origin_runtime_id,
                    to_sql_i64(after_sequence, "workspace event replay cursor")?,
                    to_sql_i64(head_sequence, "workspace event replay head")?,
                ],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        let retained_count = from_sql_i64(retained_count, "retained workspace event count")?;
        has_gap |= retained_count != head_sequence - after_sequence;
    }

    transaction.commit().map_err(map_database_error)?;
    Ok(WorkspaceEventReplayPage {
        head_sequence,
        retained_from_sequence,
        events,
        has_more,
        has_gap,
        cursor_is_ahead,
    })
}

fn canonical_json<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
    let value = serde_json::to_value(value)
        .map_err(|error| StoreError::Invalid(format!("value is not valid JSON: {error}")))?;
    validate_jcs_numbers(&value)?;
    serde_json_canonicalizer::to_vec(&value)
        .map_err(|error| StoreError::Invalid(format!("value is not canonical JSON: {error}")))
}

fn validate_jcs_numbers(value: &Value) -> Result<(), StoreError> {
    const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
    match value {
        Value::Number(number) if number.is_u64() => {
            if number
                .as_u64()
                .is_some_and(|integer| integer > MAX_SAFE_INTEGER)
            {
                return Err(StoreError::Invalid(
                    "integer exceeds the exact RFC 8785/I-JSON range; encode it as a string"
                        .to_owned(),
                ));
            }
        }
        Value::Number(number) if number.is_i64() => {
            if number
                .as_i64()
                .is_some_and(|integer| integer.unsigned_abs() > MAX_SAFE_INTEGER)
            {
                return Err(StoreError::Invalid(
                    "integer exceeds the exact RFC 8785/I-JSON range; encode it as a string"
                        .to_owned(),
                ));
            }
        }
        Value::Array(items) => {
            for item in items {
                validate_jcs_numbers(item)?;
            }
        }
        Value::Object(fields) => {
            for item in fields.values() {
                validate_jcs_numbers(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn to_sql_i64(value: u64, field: &str) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|_| StoreError::Invalid(format!("{field} exceeds SQLite INTEGER range")))
}

pub(crate) fn from_sql_i64(value: i64, field: &str) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::Integrity(format!("stored {field} is negative")))
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn map_database_error(error: rusqlite::Error) -> StoreError {
    if let rusqlite::Error::SqliteFailure(code, _) = &error {
        match code.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => return StoreError::Busy,
            ErrorCode::DiskFull => return StoreError::Io("database disk is full".to_owned()),
            ErrorCode::ConstraintViolation => {
                if error
                    .to_string()
                    .contains("DEFAULT_AGENT_BINDING_NOT_LEAD_ELIGIBLE")
                {
                    return StoreError::Invalid("AGENT_NOT_LEAD_ELIGIBLE".to_owned());
                }
                if error.to_string().contains("CONVERSATION_TURN_IN_PROGRESS") {
                    return StoreError::Invalid("CONVERSATION_TURN_IN_PROGRESS".to_owned());
                }
                return StoreError::Database("database constraint rejected the write".to_owned());
            }
            _ => {}
        }
    }
    StoreError::Database(error.to_string())
}

#[cfg(test)]
mod tests;
