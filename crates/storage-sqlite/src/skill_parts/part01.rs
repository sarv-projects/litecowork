fn authorize_owner(
    tx: &Transaction<'_>,
    workspace_id: &str,
    owner_principal_id: &str,
) -> Result<(), StoreError> {
    let active: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2 AND status='ACTIVE')",
            params![workspace_id, owner_principal_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if active {
        Ok(())
    } else {
        Err(StoreError::NotFound)
    }
}

fn encode<T: Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value)
        .map_err(|error| StoreError::Invalid(format!("Skill payload is not encodable: {error}")))
}

fn skill_guard_error(error: SkillGuardError) -> StoreError {
    StoreError::Invalid(format!(
        "Skill guard rejected the request: {}",
        error.reason_code()
    ))
}

/// The elapsed milliseconds between two RFC 3339 instants.
///
/// An unparsable instant fails closed: the capture's own bookkeeping is broken,
/// so recording stops instead of running with an unbounded duration.
fn elapsed_millis(started_at: &str, now: &str) -> u64 {
    let Ok(start) =
        time::OffsetDateTime::parse(started_at, &time::format_description::well_known::Rfc3339)
    else {
        return u64::MAX;
    };
    let Ok(end) = time::OffsetDateTime::parse(now, &time::format_description::well_known::Rfc3339)
    else {
        return u64::MAX;
    };
    let millis = (end - start).whole_milliseconds();
    if millis <= 0 { 0 } else { millis as u64 }
}

/// Write the aggregate-state blob and its snapshot row for one aggregate.
// Row identity, revision, payload and media type are distinct; a refactor would take a write struct.
#[allow(clippy::too_many_arguments)]
fn put_skill_aggregate_state<T: Serialize>(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    revision: u64,
    value: &T,
    media_type: &str,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(value)?;
    let blob = store.inner.blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        media_type,
    )?;
    if store
        .inner
        .blobs
        .get(workspace_id, BlobPurpose::AggregateState, &blob)?
        != bytes
    {
        return Err(StoreError::Integrity(
            "Skill aggregate state failed blob verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: revision,
        record_schema_version: 1,
    })
}

fn insert_skill_aggregate_snapshot(
    tx: &Transaction<'_>,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
    state_ref: &AggregateStateRef,
    recorded_at: &str,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO aggregate_snapshots(workspace_id,entity_type,entity_id,through_revision,projection_schema_version,state_digest,blob_ref_json,created_at) VALUES (?1,?2,?3,?4,1,?5,?6,?7)",
        params![
            workspace_id,
            entity_type,
            entity_id,
            to_sql_i64(state_ref.entity_revision, "Skill aggregate revision")?,
            state_ref.blob.digest,
            encode(&state_ref.blob)?,
            recorded_at
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

/// SQL-only current revision for CAS without BlobStore I/O under Immediate.
fn current_aggregate_revision(
    tx: &Transaction<'_>,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<u64>, StoreError> {
    let revision: Option<i64> = tx
        .query_row(
            "SELECT MAX(through_revision) FROM aggregate_snapshots WHERE workspace_id=?1 AND entity_type=?2 AND entity_id=?3",
            params![workspace_id, entity_type, entity_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    match revision {
        None => Ok(None),
        Some(value) => Ok(Some(u64::try_from(value).map_err(|_| {
            StoreError::Integrity("Skill aggregate revision is invalid".to_owned())
        })?)),
    }
}

fn require_aggregate_revision(
    tx: &Transaction<'_>,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
    expected: Option<u64>,
) -> Result<(), StoreError> {
    let actual = current_aggregate_revision(tx, workspace_id, entity_type, entity_id)?;
    if actual != expected {
        return Err(StoreError::Conflict { expected, actual });
    }
    Ok(())
}

/// Load the current aggregate state of one entity.
fn load_aggregate<T: for<'de> Deserialize<'de>>(
    tx: &Transaction<'_>,
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<T>, StoreError> {
    let row: Option<(i64, String)> = tx
        .query_row(
            "SELECT through_revision, blob_ref_json FROM aggregate_snapshots WHERE workspace_id=?1 AND entity_type=?2 AND entity_id=?3 ORDER BY through_revision DESC LIMIT 1",
            params![workspace_id, entity_type, entity_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((_revision, blob_json)) = row else {
        return Ok(None);
    };
    let blob: BlobRef = serde_json::from_str(&blob_json).map_err(|_| {
        StoreError::Integrity("Skill aggregate blob reference is malformed".to_owned())
    })?;
    let bytes = store
        .inner
        .blobs
        .get(workspace_id, BlobPurpose::AggregateState, &blob)?;
    let value = serde_json::from_slice(&bytes)
        .map_err(|_| StoreError::Integrity("Skill aggregate state is malformed".to_owned()))?;
    Ok(Some(value))
}

/// A bounded, keyset-paginated page of one aggregate kind.
pub(super) struct AggregatePage<T> {
    items: Vec<T>,
    /// The keyset key of every returned item, in the same order.
    keys: Vec<(String, String)>,
    /// The exclusive cursor that continues past this page.
    next: Option<(String, String)>,
    /// True when the underlying projection holds rows beyond this page.
    has_more: bool,
}

/// A bounded, keyset-paginated page of one aggregate kind with a predicate.
///
/// The predicate runs while the page is built, so a filtered page neither
/// skips a matching aggregate nor returns one twice.
pub(super) fn list_aggregate_filtered<T, F>(
    tx: &Transaction<'_>,
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    entity_type: &str,
    after: Option<(String, String)>,
    limit: usize,
    keep: F,
) -> Result<AggregatePage<T>, StoreError>
where
    T: for<'de> Deserialize<'de>,
    F: Fn(&T) -> bool + Send + 'static,
{
    let mut cursor = after;
    let mut items: Vec<T> = Vec::with_capacity(limit);
    let mut keys: Vec<(String, String)> = Vec::with_capacity(limit);
    let mut has_more = false;
    // The scan is bounded so a filter that matches nothing cannot walk the
    // whole Workspace on every request.
    let scan_budget = limit.saturating_mul(8).max(64);
    let mut scanned = 0usize;
    'scan: while items.len() < limit && scanned < scan_budget {
        let page =
            list_aggregate::<T>(tx, store, workspace_id, entity_type, cursor.clone(), limit)?;
        scanned = scanned.saturating_add(page.items.len());
        let page_has_more = page.has_more;
        let page_next = page.next.clone();
        for (value, key) in page.items.into_iter().zip(page.keys) {
            cursor = Some(key.clone());
            if keep(&value) {
                items.push(value);
                keys.push(key);
                if items.len() == limit {
                    has_more = page_has_more;
                    break 'scan;
                }
            }
        }
        if !page_has_more {
            break;
        }
        match page_next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(AggregatePage {
        items,
        keys,
        next: if has_more { cursor } else { None },
        has_more,
    })
}

fn list_aggregate<T: for<'de> Deserialize<'de>>(
    tx: &Transaction<'_>,
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    entity_type: &str,
    after: Option<(String, String)>,
    limit: usize,
) -> Result<AggregatePage<T>, StoreError> {
    let after_created = after.as_ref().map(|value| value.0.clone());
    let after_id = after.as_ref().map(|value| value.1.clone());
    let mut statement = tx
        .prepare(
            "SELECT entity_id, rev, created FROM (SELECT entity_id, MAX(through_revision) AS rev, MIN(created_at) AS created FROM aggregate_snapshots WHERE workspace_id=?1 AND entity_type=?2 GROUP BY entity_id) WHERE (?3 IS NULL OR created > ?3 OR (created = ?3 AND entity_id > ?4)) ORDER BY created ASC, entity_id ASC LIMIT ?5",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                workspace_id,
                entity_type,
                after_created.as_deref(),
                after_id.as_deref(),
                (limit + 1) as i64
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(map_database_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_database_error)?;
    let has_more = rows.len() > limit;
    let mut items = Vec::with_capacity(rows.len().min(limit));
    let mut keys = Vec::with_capacity(rows.len().min(limit));
    let mut last: Option<(String, String)> = None;
    for (entity_id, _revision) in rows.iter().take(limit) {
        let created: String = tx
            .query_row(
                "SELECT MIN(created_at) FROM aggregate_snapshots WHERE workspace_id=?1 AND entity_type=?2 AND entity_id=?3",
                params![workspace_id, entity_type, entity_id],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if let Some(value) = load_aggregate::<T>(tx, store, workspace_id, entity_type, entity_id)? {
            items.push(value);
            keys.push((created.clone(), entity_id.clone()));
            last = Some((created, entity_id.clone()));
        }
    }
    let next = if has_more { last } else { None };
    Ok(AggregatePage {
        items,
        keys,
        next,
        has_more,
    })
}

/// Prove that a proposal only references same-Workspace work.
///
/// A proposal that names a Task, Artifact, or Resource from another Workspace —
/// or one that does not exist at all — is rejected before it is stored.
fn verify_proposal_references(
    tx: &Transaction<'_>,
    workspace_id: &str,
    proposal: &SkillProposalRecord,
) -> Result<(), StoreError> {
    let task_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE task_id=?1 AND workspace_id=?2)",
            params![proposal.source_task_id, workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !task_exists {
        return Err(StoreError::NotFound);
    }
    let artifact_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE artifact_id=?1 AND workspace_id=?2)",
            params![proposal.source_artifact_id, workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !artifact_exists {
        return Err(StoreError::NotFound);
    }
    let resource_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resources WHERE resource_id=?1 AND workspace_id=?2)",
            params![proposal.draft_resource_ref, workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !resource_exists {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

fn find_receipt<T: for<'de> Deserialize<'de> + Replayable>(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<T>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest,response_json,response_digest FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = prior else {
        return Ok(None);
    };
    if stored_digest != request_digest {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response
        .ok_or_else(|| StoreError::Integrity("Skill request receipt has no response".to_owned()))?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Skill request receipt digest mismatch".to_owned(),
        ));
    }
    let mut committed: T = serde_json::from_str(&response)
        .map_err(|_| StoreError::Integrity("Skill request receipt is malformed".to_owned()))?;
    committed.mark_replayed();
    Ok(Some(committed))
}

fn write_receipt(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
    response: &str,
    recorded_at: &str,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![principal_id, request_id, request_digest, response, digest(response.as_bytes()), recorded_at],
    )
    .map_err(map_database_error)?;
    Ok(())
}

fn write_audit(
    tx: &Transaction<'_>,
    workspace_id: &str,
    principal_id: &str,
    action: &str,
    resource_ref: &Value,
    context: &SkillEventContext,
    payload: &Value,
) -> Result<(), StoreError> {
    let audit_digest = digest(canonical_json(payload)?.as_slice());
    tx.execute(
        "INSERT INTO audit_records(audit_record_id,workspace_id,principal_json,action,resource_ref_json,decision,reason_code,correlation_id,occurred_at,payload_digest) VALUES (?1,?2,?3,?4,?5,'ALLOW','OWNER_AUTHORIZED',?6,?7,?8)",
        params![
            format!("{}:audit", context.event_id),
            workspace_id,
            encode(&json!({"principal_id": principal_id, "kind": "USER"}))?,
            action,
            encode(resource_ref)?,
            context.correlation_id,
            context.recorded_at,
            audit_digest
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

fn event_draft(
    context: &SkillEventContext,
    workspace_id: &str,
    entity_type: &str,
    entity_id: &str,
    entity_revision: u64,
    event_type: &str,
    payload: Value,
) -> Result<EventDraft, StoreError> {
    Ok(EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: workspace_id.to_owned(),
        entity_type: entity_type.to_owned(),
        entity_id: entity_id.to_owned(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        recorded_at: context.recorded_at.clone(),
    })
}
