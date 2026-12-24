fn get_resource_upload_chunk_receipt(
    connection: &Connection,
    request: &ResourceUploadChunkReceiptRequest,
) -> Result<bool, StoreError> {
    if !valid_shared_idempotency_key(&request.request_id)
        || request.workspace_id.trim().is_empty()
        || request.upload_id.trim().is_empty()
        || request.sha256.len() != 71
        || !request.sha256.starts_with("sha256:")
        || !request.sha256[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(StoreError::Invalid(
            "upload chunk receipt request is invalid".to_owned(),
        ));
    }
    let session = load_resource_upload(connection, &request.workspace_id, &request.upload_id)?
        .ok_or(StoreError::NotFound)?;
    let expected_start = request
        .chunk_index
        .checked_mul(session.chunk_size_bytes)
        .ok_or_else(|| StoreError::Invalid("chunk index is out of range".to_owned()))?;
    let expected_size = session
        .expected_size_bytes
        .saturating_sub(expected_start)
        .min(session.chunk_size_bytes);
    let expected_end = expected_start
        .saturating_add(expected_size)
        .saturating_sub(1);
    if expected_size == 0
        || request.content_range.start_offset != expected_start
        || request.content_range.end_offset_inclusive != expected_end
        || request.content_range.total_size_bytes != session.expected_size_bytes
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let request_payload_digest = digest(&canonical_json(&json!({
        "upload_id": request.upload_id,
        "chunk_index": request.chunk_index,
        "start_offset": expected_start,
        "end_offset_inclusive": expected_end,
        "total_size_bytes": session.expected_size_bytes,
        "sha256": request.sha256,
    }))?);
    let prior_digest: Option<String> = connection
        .query_row(
            "SELECT request_payload_digest FROM resource_upload_chunk_requests WHERE upload_id = ?1 AND request_id = ?2",
            params![request.upload_id, request.request_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match prior_digest {
        Some(prior_digest) if prior_digest == request_payload_digest => Ok(true),
        Some(_) => Err(StoreError::Conflict {
            expected: None,
            actual: None,
        }),
        None => Ok(false),
    }
}

fn validate_upload_workspace_active(
    transaction: &Transaction<'_>,
    workspace_id: &str,
) -> Result<(), StoreError> {
    let status: Option<String> = transaction
        .query_row(
            "SELECT status FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    match status.as_deref() {
        Some("ACTIVE") => Ok(()),
        Some(_) => Err(StoreError::Invalid(
            "an archived Workspace is read-only".to_owned(),
        )),
        None => Err(StoreError::NotFound),
    }
}

fn reserve_resource_upload_blob_transaction(
    connection: &mut Connection,
    reservation: ResourceUploadBlobReservation<'_>,
) -> Result<ResourceUploadBlobReservationOutcome, StoreError> {
    let ResourceUploadBlobReservation {
        workspace_id,
        upload_id,
        request_id,
        chunk_index,
        chunk_digest,
        size_bytes,
        created_at,
        expires_at,
    } = reservation;
    if !valid_shared_idempotency_key(request_id)
        || chunk_digest.len() != 71
        || !chunk_digest.starts_with("sha256:")
        || !chunk_digest[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || size_bytes == 0
        || size_bytes > 4_194_304
    {
        return Err(StoreError::Invalid(
            "upload blob reservation is invalid".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let session =
        load_resource_upload(&transaction, workspace_id, upload_id)?.ok_or(StoreError::NotFound)?;
    let expected_start = chunk_index
        .checked_mul(session.chunk_size_bytes)
        .ok_or_else(|| StoreError::Invalid("chunk index is out of range".to_owned()))?;
    let expected_size = session
        .expected_size_bytes
        .saturating_sub(expected_start)
        .min(session.chunk_size_bytes);
    if expected_size == 0 || size_bytes != expected_size || session.chunk_size_bytes != 4_194_304 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let expected_end = expected_start
        .saturating_add(expected_size)
        .saturating_sub(1);
    let request_payload_digest = digest(&canonical_json(&json!({
        "upload_id": upload_id,
        "chunk_index": chunk_index,
        "start_offset": expected_start,
        "end_offset_inclusive": expected_end,
        "total_size_bytes": session.expected_size_bytes,
        "sha256": chunk_digest,
    }))?);
    let prior_request: Option<String> = transaction.query_row(
        "SELECT request_payload_digest FROM resource_upload_chunk_requests WHERE upload_id = ?1 AND request_id = ?2",
        params![upload_id, request_id],
        |row| row.get(0),
    ).optional().map_err(map_database_error)?;
    if let Some(prior_digest) = prior_request {
        if prior_digest != request_payload_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        reject_context_document_purge_chunk_replay(&transaction, &session)?;
        transaction.commit().map_err(map_database_error)?;
        return Ok(ResourceUploadBlobReservationOutcome::ExistingRequest);
    }

    // Exact accepted requests above remain replayable after TTL, Workspace archive,
    // or a later Resource-state change. A new/different request still passes current
    // admission checks before it can reserve a temporary blob or receipt.
    if session.state == ResourceUploadState::Expired {
        return Err(StoreError::Conflict {
            expected: Some(session.progress_version),
            actual: Some(session.progress_version),
        });
    }
    validate_upload_workspace_active(&transaction, workspace_id)?;
    if matches!(
        session.state,
        ResourceUploadState::Open | ResourceUploadState::ContentReceived
    ) {
        validate_revision_upload_resource_active(&transaction, &session)?;
    }

    let existing_chunk: Option<(i64, i64, String)> = transaction.query_row(
        "SELECT start_offset, end_offset_exclusive, sha256 FROM resource_upload_chunks WHERE upload_id = ?1 AND chunk_index = ?2",
        params![upload_id, to_sql_i64(chunk_index, "chunk index")?],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((start, end, existing_digest)) = existing_chunk {
        if from_sql_i64(start, "chunk start")? == expected_start
            && from_sql_i64(end, "chunk end")? == expected_end.saturating_add(1)
            && existing_digest == chunk_digest
            && matches!(
                session.state,
                ResourceUploadState::Open
                    | ResourceUploadState::ContentReceived
                    | ResourceUploadState::Committed
            )
            && created_at < session.expires_at.as_str()
        {
            transaction.commit().map_err(map_database_error)?;
            return Ok(ResourceUploadBlobReservationOutcome::ExistingChunk);
        }
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    if session.state != ResourceUploadState::Open
        || session.expires_at != expires_at
        || session.chunk_size_bytes != 4_194_304
        || size_bytes != expected_size
        || created_at >= session.expires_at.as_str()
    {
        return Err(StoreError::Conflict {
            expected: Some(session.progress_version),
            actual: Some(session.progress_version),
        });
    }
    let gc_fenced: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM resource_upload_blob_gc_fences WHERE workspace_id = ?1 AND digest = ?2)",
        params![workspace_id, chunk_digest],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if gc_fenced {
        return Err(StoreError::Busy);
    }
    let registry: Option<(i64, String)> = transaction
        .query_row(
            "SELECT size_bytes, state FROM resource_upload_chunk_blob_registry
             WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, chunk_digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some((registered_size, state)) = registry {
        if from_sql_i64(registered_size, "registered upload chunk size")? != size_bytes {
            return Err(StoreError::Integrity(
                "upload chunk digest has conflicting registered sizes".to_owned(),
            ));
        }
        if state == "DELETING" {
            return Err(StoreError::Busy);
        }
        if !matches!(state.as_str(), "RESERVED" | "TRACKED") {
            return Err(StoreError::Integrity(
                "upload chunk blob registry state is invalid".to_owned(),
            ));
        }
    } else {
        transaction
            .execute(
                "INSERT INTO resource_upload_chunk_blob_registry(
                   workspace_id, digest, size_bytes, created_at, expires_at, state, claimed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'RESERVED', NULL)",
                params![
                    workspace_id,
                    chunk_digest,
                    to_sql_i64(size_bytes, "upload chunk size")?,
                    created_at,
                    expires_at,
                ],
            )
            .map_err(map_database_error)?;
    }
    let existing: Option<(i64, String, i64, String)> = transaction.query_row(
        "SELECT chunk_index, digest, size_bytes, state FROM resource_upload_blob_reservations WHERE upload_id = ?1 AND request_id = ?2",
        params![upload_id, request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((prior_index, prior_digest, prior_size, prior_state)) = existing {
        if from_sql_i64(prior_index, "reserved chunk index")? != chunk_index
            || prior_digest != chunk_digest
            || from_sql_i64(prior_size, "reserved chunk size")? != size_bytes
            || prior_state != "RESERVED"
        {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        transaction.execute(
            "UPDATE resource_upload_blob_reservations SET created_at = ?1, expires_at = ?2 WHERE upload_id = ?3 AND request_id = ?4 AND state = 'RESERVED'",
            params![created_at, expires_at, upload_id, request_id],
        ).map_err(map_database_error)?;
    } else {
        transaction.execute(
            "INSERT INTO resource_upload_blob_reservations(upload_id, request_id, workspace_id, chunk_index, digest, size_bytes, created_at, expires_at, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'RESERVED')",
            params![upload_id, request_id, workspace_id, to_sql_i64(chunk_index, "reserved chunk index")?, chunk_digest, to_sql_i64(size_bytes, "reserved chunk size")?, created_at, expires_at],
        ).map_err(map_database_error)?;
    }
    transaction.commit().map_err(map_database_error)?;
    Ok(ResourceUploadBlobReservationOutcome::WriteObject)
}

fn validate_revision_upload_resource_active(
    transaction: &Transaction<'_>,
    session: &ResourceUploadSessionRecord,
) -> Result<(), StoreError> {
    let Some(resource_id) = session.resource_id.as_deref() else {
        return Ok(());
    };
    let actual: Option<(i64, Option<String>)> = transaction
        .query_row(
            "SELECT version, json_extract(context_document_json, '$.status')
             FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
            params![session.workspace_id, resource_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((version, context_status)) = actual else {
        return Err(StoreError::NotFound);
    };
    let expected = session.expected_resource_version.ok_or_else(|| {
        StoreError::CorruptSchema("revision upload has no pinned Resource version".to_owned())
    })?;
    let actual_version = from_sql_i64(version, "Resource version")?;
    if actual_version != expected
        || context_status
            .as_deref()
            .is_some_and(|status| status != "ACTIVE")
    {
        return Err(StoreError::Conflict {
            expected: Some(expected),
            actual: Some(actual_version),
        });
    }
    Ok(())
}

fn reject_context_document_purge_chunk_replay(
    connection: &Connection,
    session: &ResourceUploadSessionRecord,
) -> Result<(), StoreError> {
    if session.state != ResourceUploadState::Expired {
        return Ok(());
    }
    let Some(resource_id) = session.resource_id.as_deref() else {
        return Ok(());
    };
    let context_document_status: Option<Option<String>> = connection
        .query_row(
            "SELECT json_extract(context_document_json, '$.status')
             FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
            params![session.workspace_id, resource_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(context_document_status) = context_document_status else {
        return Err(StoreError::NotFound);
    };
    if matches!(
        context_document_status.as_deref(),
        Some("DELETION_PENDING" | "DELETED")
    ) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    Ok(())
}

fn claim_orphan_resource_upload_blobs_transaction(
    connection: &mut Connection,
    now: &str,
    limit: usize,
) -> Result<Vec<(String, BlobRef)>, StoreError> {
    if OffsetDateTime::parse(now, &Rfc3339).is_err() {
        return Err(StoreError::Invalid(
            "orphan upload blob sweep time is invalid".to_owned(),
        ));
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let mut statement = transaction
        .prepare(
            "SELECT registry.workspace_id, registry.digest, registry.size_bytes
         FROM resource_upload_chunk_blob_registry registry
         WHERE (registry.state = 'DELETING'
                OR registry.state = 'TRACKED'
                OR (registry.state = 'RESERVED' AND registry.expires_at <= ?1)
                OR EXISTS (
                  SELECT 1 FROM resource_upload_blob_reservations deleting
                  WHERE deleting.workspace_id = registry.workspace_id
                    AND deleting.digest = registry.digest AND deleting.state = 'DELETING'
                ))
           AND NOT EXISTS (
             SELECT 1 FROM resource_upload_chunks chunk
             JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
             WHERE session.workspace_id = registry.workspace_id
               AND chunk.temporary_blob_ref = registry.digest
               AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
           )
           AND NOT EXISTS (
             SELECT 1 FROM resource_upload_blob_reservations active
             JOIN resource_upload_sessions session ON session.upload_id = active.upload_id
             WHERE active.workspace_id = registry.workspace_id
               AND active.digest = registry.digest AND active.state = 'RESERVED'
               AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
           )
         ORDER BY COALESCE(registry.claimed_at, registry.created_at),
                  registry.workspace_id, registry.digest
         LIMIT ?2",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![now, to_sql_i64(limit as u64, "orphan blob sweep limit")?],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    let mut candidates = Vec::new();
    for row in rows {
        let (workspace_id, digest, size_bytes) = row.map_err(map_database_error)?;
        candidates.push((
            workspace_id,
            digest,
            from_sql_i64(size_bytes, "orphan blob size")?,
        ));
    }
    drop(statement);
    let mut claimed = Vec::with_capacity(candidates.len());
    for (workspace_id, digest, size_bytes) in candidates {
        let changed = transaction
            .execute(
                "UPDATE resource_upload_chunk_blob_registry
                 SET state = 'DELETING', expires_at = NULL, claimed_at = ?1
                 WHERE workspace_id = ?2 AND digest = ?3
                   AND (state = 'DELETING' OR state = 'TRACKED'
                        OR (state = 'RESERVED' AND expires_at <= ?1)
                        OR EXISTS (
                          SELECT 1 FROM resource_upload_blob_reservations deleting
                          WHERE deleting.workspace_id = ?2 AND deleting.digest = ?3
                            AND deleting.state = 'DELETING'
                        ))
                   AND NOT EXISTS (
                     SELECT 1 FROM resource_upload_chunks chunk
                     JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
                     WHERE session.workspace_id = ?2 AND chunk.temporary_blob_ref = ?3
                       AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
                   )
                   AND NOT EXISTS (
                     SELECT 1 FROM resource_upload_blob_reservations active
                     JOIN resource_upload_sessions session ON session.upload_id = active.upload_id
                     WHERE active.workspace_id = ?2 AND active.digest = ?3
                       AND active.state = 'RESERVED'
                       AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
                   )",
                params![now, workspace_id, digest],
            )
            .map_err(map_database_error)?;
        if changed != 1 {
            continue;
        }
        transaction
            .execute(
                "INSERT INTO resource_upload_blob_gc_fences(
                   workspace_id, digest, size_bytes, claimed_at
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(workspace_id, digest) DO UPDATE SET
                   size_bytes = excluded.size_bytes, claimed_at = excluded.claimed_at",
                params![
                    workspace_id,
                    digest,
                    to_sql_i64(size_bytes, "orphan blob size")?,
                    now,
                ],
            )
            .map_err(map_database_error)?;
        transaction
            .execute(
                "UPDATE resource_upload_blob_reservations SET state = 'DELETING'
                 WHERE workspace_id = ?1 AND digest = ?2 AND state = 'RESERVED'
                   AND NOT EXISTS (
                     SELECT 1 FROM resource_upload_sessions session
                     WHERE session.upload_id = resource_upload_blob_reservations.upload_id
                       AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
                   )",
                params![workspace_id, digest],
            )
            .map_err(map_database_error)?;
        let still_referenced: bool = transaction
            .query_row(
                "SELECT EXISTS(
                   SELECT 1 FROM resource_upload_chunks chunk
                   JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
                   WHERE session.workspace_id = ?1 AND chunk.temporary_blob_ref = ?2
                     AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
                 ) OR EXISTS(
                   SELECT 1 FROM resource_upload_blob_reservations reservation
                   JOIN resource_upload_sessions session ON session.upload_id = reservation.upload_id
                   WHERE reservation.workspace_id = ?1 AND reservation.digest = ?2
                     AND reservation.state = 'RESERVED'
                     AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
                 )",
                params![workspace_id, digest],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if still_referenced {
            return Err(StoreError::Integrity(
                "orphan upload chunk acquired a live reference while being claimed".to_owned(),
            ));
        }
        claimed.push((
            workspace_id,
            BlobRef {
                digest,
                size_bytes,
                media_type: "application/octet-stream".to_owned(),
            },
        ));
    }
    transaction.commit().map_err(map_database_error)?;
    Ok(claimed)
}

fn finish_orphan_resource_upload_blob_transaction(
    connection: &mut Connection,
    workspace_id: &str,
    digest: &str,
) -> Result<bool, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let fenced: bool = transaction
        .query_row(
            "SELECT EXISTS(
           SELECT 1 FROM resource_upload_blob_gc_fences fence
           JOIN resource_upload_chunk_blob_registry registry
             ON registry.workspace_id = fence.workspace_id AND registry.digest = fence.digest
           WHERE fence.workspace_id = ?1 AND fence.digest = ?2
             AND registry.state = 'DELETING'
         )",
            params![workspace_id, digest],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !fenced {
        let registry_exists: bool = transaction
            .query_row(
                "SELECT EXISTS(
                   SELECT 1 FROM resource_upload_chunk_blob_registry
                   WHERE workspace_id = ?1 AND digest = ?2
                 )",
                params![workspace_id, digest],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        if !registry_exists {
            transaction.commit().map_err(map_database_error)?;
            return Ok(false);
        }
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let referenced: bool = transaction
        .query_row(
            "SELECT EXISTS(
           SELECT 1 FROM resource_upload_chunks chunk
           JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
           WHERE session.workspace_id = ?1 AND chunk.temporary_blob_ref = ?2
             AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
         ) OR EXISTS(
           SELECT 1 FROM resource_upload_blob_reservations reservation
           JOIN resource_upload_sessions session ON session.upload_id = reservation.upload_id
           WHERE reservation.workspace_id = ?1 AND reservation.digest = ?2
             AND reservation.state = 'RESERVED'
             AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
         )",
            params![workspace_id, digest],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if referenced {
        return Err(StoreError::Integrity(
            "refusing to release a live upload chunk blob".to_owned(),
        ));
    }
    transaction.execute(
        "DELETE FROM resource_upload_blob_reservations WHERE workspace_id = ?1 AND digest = ?2 AND state = 'DELETING'",
        params![workspace_id, digest],
    ).map_err(map_database_error)?;
    let removed = transaction
        .execute(
            "DELETE FROM resource_upload_chunk_blob_registry
             WHERE workspace_id = ?1 AND digest = ?2 AND state = 'DELETING'",
            params![workspace_id, digest],
        )
        .map_err(map_database_error)?;
    if removed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let removed_fence = transaction
        .execute(
            "DELETE FROM resource_upload_blob_gc_fences WHERE workspace_id = ?1 AND digest = ?2",
            params![workspace_id, digest],
        )
        .map_err(map_database_error)?;
    if removed_fence != 1 {
        return Err(StoreError::Integrity(
            "upload chunk GC registry was removed without its fence".to_owned(),
        ));
    }
    transaction.commit().map_err(map_database_error)?;
    Ok(true)
}

fn load_resource_upload_ranges(
    connection: &Connection,
    upload_id: &str,
) -> Result<Vec<storage_core::ResourceUploadRange>, StoreError> {
    let mut statement = connection.prepare("SELECT start_offset, end_offset_exclusive, sha256 FROM resource_upload_chunks WHERE upload_id = ?1 ORDER BY start_offset").map_err(map_database_error)?;
    let rows = statement
        .query_map([upload_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(map_database_error)?;
    let mut ranges = Vec::new();
    for row in rows {
        let (start, end, sha256) = row.map_err(map_database_error)?;
        if end <= start {
            return Err(StoreError::CorruptSchema(
                "invalid persisted Resource upload range".to_owned(),
            ));
        }
        ranges.push(storage_core::ResourceUploadRange {
            start_offset: from_sql_i64(start, "chunk start")?,
            end_offset_inclusive: from_sql_i64(end - 1, "chunk end")?,
            sha256,
        });
    }
    Ok(ranges)
}

fn load_resource_upload_chunks(
    connection: &Connection,
    workspace_id: &str,
    upload_id: &str,
) -> Result<Vec<(u64, BlobRef, String, u64)>, StoreError> {
    let exists: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM resource_upload_sessions WHERE upload_id = ?1 AND workspace_id = ?2)", params![upload_id, workspace_id], |row| row.get(0)).map_err(map_database_error)?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let mut statement = connection.prepare("SELECT chunk_index, start_offset, end_offset_exclusive, sha256, temporary_blob_ref FROM resource_upload_chunks WHERE upload_id = ?1 ORDER BY chunk_index").map_err(map_database_error)?;
    let rows = statement
        .query_map([upload_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(map_database_error)?;
    let mut chunks = Vec::new();
    for row in rows {
        let (index, start, end, sha256, blob_digest) = row.map_err(map_database_error)?;
        let size = from_sql_i64(end - start, "chunk size")?;
        chunks.push((
            from_sql_i64(index, "chunk index")?,
            BlobRef {
                digest: blob_digest,
                size_bytes: size,
                media_type: "application/octet-stream".to_owned(),
            },
            sha256,
            size,
        ));
    }
    Ok(chunks)
}

fn load_resource_upload_blob_digests(
    connection: &Connection,
    workspace_id: &str,
    upload_id: &str,
) -> Result<Vec<String>, StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resource_upload_sessions
               WHERE workspace_id = ?1 AND upload_id = ?2
             )",
            params![workspace_id, upload_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let mut statement = connection
        .prepare(
            "SELECT digest FROM (
               SELECT chunk.temporary_blob_ref AS digest
               FROM resource_upload_chunks chunk
               JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
               WHERE chunk.upload_id = ?1 AND session.workspace_id = ?2
               UNION
               SELECT digest FROM resource_upload_blob_reservations
               WHERE upload_id = ?1 AND workspace_id = ?2
             ) ORDER BY digest",
        )
        .map_err(map_database_error)?;
    statement
        .query_map(params![upload_id, workspace_id], |row| {
            row.get::<_, String>(0)
        })
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)
}

fn consume_upload_blob_reservation(
    transaction: &Transaction<'_>,
    workspace_id: &str,
    chunk: &ResourceUploadChunkInput,
) -> Result<(), StoreError> {
    let changed = transaction.execute(
        "DELETE FROM resource_upload_blob_reservations WHERE upload_id = ?1 AND request_id = ?2 AND workspace_id = ?3 AND chunk_index = ?4 AND digest = ?5 AND size_bytes = ?6 AND state = 'RESERVED'",
        params![chunk.upload_id, chunk.request_id, workspace_id, to_sql_i64(chunk.chunk_index, "chunk index")?, chunk.sha256, to_sql_i64(chunk.content.len() as u64, "chunk size")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    Ok(())
}

fn put_resource_upload_chunk_transaction(
    connection: &mut Connection,
    chunk: ResourceUploadChunkInput,
    blob: BlobRef,
    expected_progress_version: u64,
    completion_event: Option<EventDraft>,
    completion_state_ref: Option<AggregateStateRef>,
) -> Result<ResourceUploadSessionRecord, StoreError> {
    if !valid_shared_idempotency_key(&chunk.request_id) {
        return Err(StoreError::Invalid("chunk RequestId is invalid".to_owned()));
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let session = load_resource_upload(&tx, "", &chunk.upload_id)?.ok_or(StoreError::NotFound)?;
    if chunk.sha256 != digest(&chunk.content) {
        return Err(StoreError::Invalid(
            "Resource upload chunk digest does not match content".to_owned(),
        ));
    }
    let request_payload_digest = digest(&canonical_json(&json!({
        "upload_id": chunk.upload_id.clone(),
        "chunk_index": chunk.chunk_index,
        "start_offset": chunk.content_range.start_offset,
        "end_offset_inclusive": chunk.content_range.end_offset_inclusive,
        "total_size_bytes": chunk.content_range.total_size_bytes,
        "sha256": chunk.sha256.clone(),
    }))?);
    let prior_request: Option<String> = tx.query_row(
        "SELECT request_payload_digest FROM resource_upload_chunk_requests WHERE upload_id = ?1 AND request_id = ?2",
        params![chunk.upload_id, chunk.request_id],
        |row| row.get(0),
    ).optional().map_err(map_database_error)?;
    if let Some(prior_digest) = prior_request {
        if prior_digest != request_payload_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        reject_context_document_purge_chunk_replay(&tx, &session)?;
        tx.commit().map_err(map_database_error)?;
        return Ok(session);
    }
    validate_upload_workspace_active(&tx, &session.workspace_id)?;
    validate_upload_chunk(&session, &chunk)?;
    let existing: Option<(i64, i64, String)> = tx.query_row("SELECT start_offset, end_offset_exclusive, sha256 FROM resource_upload_chunks WHERE upload_id = ?1 AND chunk_index = ?2", params![chunk.upload_id, to_sql_i64(chunk.chunk_index, "chunk index")?], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).optional().map_err(map_database_error)?;
    if let Some((start, end, sha256)) = existing {
        if from_sql_i64(start, "chunk start")? == chunk.content_range.start_offset
            && from_sql_i64(end - 1, "chunk end")? == chunk.content_range.end_offset_inclusive
            && sha256 == chunk.sha256
        {
            if session.state != ResourceUploadState::Committed {
                validate_revision_upload_resource_active(&tx, &session)?;
            }
            let reservation: Option<(String, i64, String)> = tx.query_row(
                "SELECT digest, size_bytes, state FROM resource_upload_blob_reservations WHERE upload_id = ?1 AND request_id = ?2 AND workspace_id = ?3 AND chunk_index = ?4",
                params![chunk.upload_id, chunk.request_id, session.workspace_id, to_sql_i64(chunk.chunk_index, "chunk index")?],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional().map_err(map_database_error)?;
            if let Some((reserved_digest, reserved_size, reservation_state)) = reservation {
                if reservation_state != "RESERVED"
                    || reserved_digest != chunk.sha256
                    || from_sql_i64(reserved_size, "reserved upload chunk size")?
                        != chunk.content.len() as u64
                {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let removed = tx.execute(
                    "DELETE FROM resource_upload_blob_reservations WHERE upload_id = ?1 AND request_id = ?2 AND workspace_id = ?3 AND chunk_index = ?4 AND state = 'RESERVED'",
                    params![chunk.upload_id, chunk.request_id, session.workspace_id, to_sql_i64(chunk.chunk_index, "chunk index")?],
                ).map_err(map_database_error)?;
                if removed != 1 {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
            }
            tx.execute(
                "INSERT INTO resource_upload_chunk_requests(upload_id, request_id, chunk_index, request_payload_digest, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![chunk.upload_id, chunk.request_id, to_sql_i64(chunk.chunk_index, "chunk index")?, request_payload_digest, chunk.received_at],
            ).map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            return Ok(session);
        }
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if session.progress_version != expected_progress_version {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: Some(session.progress_version),
        });
    }
    if session.state != ResourceUploadState::Open {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: Some(session.progress_version),
        });
    }
    validate_revision_upload_resource_active(&tx, &session)?;
    let reservation: Option<(String, i64, String)> = tx.query_row(
        "SELECT digest, size_bytes, state FROM resource_upload_blob_reservations WHERE upload_id = ?1 AND request_id = ?2 AND workspace_id = ?3 AND chunk_index = ?4",
        params![chunk.upload_id, chunk.request_id, session.workspace_id, to_sql_i64(chunk.chunk_index, "chunk index")?],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let Some((reserved_digest, reserved_size, reservation_state)) = reservation else {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: Some(session.progress_version),
        });
    };
    if reservation_state != "RESERVED"
        || reserved_digest != chunk.sha256
        || from_sql_i64(reserved_size, "reserved upload chunk size")? != chunk.content.len() as u64
    {
        return Err(StoreError::Busy);
    }
    if blob.digest != chunk.sha256 || blob.size_bytes != chunk.content.len() as u64 {
        return Err(StoreError::Integrity(
            "upload chunk BlobRef does not match its reserved content".to_owned(),
        ));
    }
    let tracked = tx
        .execute(
            "UPDATE resource_upload_chunk_blob_registry
             SET state = 'TRACKED', expires_at = NULL, claimed_at = NULL
             WHERE workspace_id = ?1 AND digest = ?2 AND size_bytes = ?3
               AND state IN ('RESERVED', 'TRACKED')",
            params![
                session.workspace_id,
                chunk.sha256,
                to_sql_i64(chunk.content.len() as u64, "upload chunk size")?,
            ],
        )
        .map_err(map_database_error)?;
    if tracked != 1 {
        return Err(StoreError::Busy);
    }
    tx.execute(
        "INSERT INTO resource_upload_chunks(upload_id, chunk_index, start_offset, end_offset_exclusive, sha256, temporary_blob_ref, received_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![chunk.upload_id, to_sql_i64(chunk.chunk_index, "chunk index")?, to_sql_i64(chunk.content_range.start_offset, "chunk start")?, to_sql_i64(chunk.content_range.end_offset_inclusive + 1, "chunk end")?, chunk.sha256, blob.digest, chunk.received_at],
    ).map_err(map_database_error)?;
    consume_upload_blob_reservation(&tx, &session.workspace_id, &chunk)?;
    tx.execute(
        "INSERT INTO resource_upload_chunk_requests(upload_id, request_id, chunk_index, request_payload_digest, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![chunk.upload_id, chunk.request_id, to_sql_i64(chunk.chunk_index, "chunk index")?, request_payload_digest, chunk.received_at],
    ).map_err(map_database_error)?;
    let session_size = to_sql_i64(session.expected_size_bytes, "upload size")?;
    let contiguous: i64 = tx.query_row("SELECT COALESCE(SUM(end_offset_exclusive - start_offset), 0) FROM resource_upload_chunks WHERE upload_id = ?1", [&chunk.upload_id], |row| row.get(0)).map_err(map_database_error)?;
    let completed = contiguous == session_size;
    if completed != completion_event.is_some() || completed != completion_state_ref.is_some() {
        return Err(StoreError::Integrity(
            "upload completion event does not match accepted coverage".to_owned(),
        ));
    }
    let next_progress_version = session
        .progress_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("upload progress version overflow".to_owned()))?;
    let next_version = if completed {
        session
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("upload lifecycle version overflow".to_owned()))?
    } else {
        session.version
    };
    let new_state = if completed {
        "CONTENT_RECEIVED"
    } else {
        "OPEN"
    };
    let changed = tx.execute(
        "UPDATE resource_upload_sessions SET state = ?1, version = ?2, progress_version = ?3 WHERE upload_id = ?4 AND state = 'OPEN' AND version = ?5 AND progress_version = ?6",
        params![new_state, to_sql_i64(next_version, "upload lifecycle version")?, to_sql_i64(next_progress_version, "upload progress version")?, chunk.upload_id, to_sql_i64(session.version, "upload lifecycle version")?, to_sql_i64(expected_progress_version, "expected upload progress version")?],
    ).map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(expected_progress_version),
            actual: None,
        });
    }
    let updated = load_resource_upload(&tx, "", &chunk.upload_id)?.ok_or(StoreError::NotFound)?;
    if completed {
        let event = completion_event.ok_or_else(|| {
            StoreError::Integrity("upload completion event is missing".to_owned())
        })?;
        let state_ref = completion_state_ref.ok_or_else(|| {
            StoreError::Integrity("upload completion state reference is missing".to_owned())
        })?;
        if event.workspace_id != updated.workspace_id
            || event.entity_type != "ResourceUpload"
            || event.entity_id != updated.upload_id
            || event.entity_revision != updated.version
            || event.event_type != "resource.upload.status.changed.v1"
            || event.payload.get("upload_id").and_then(Value::as_str)
                != Some(updated.upload_id.as_str())
            || event.payload.get("from").and_then(Value::as_str) != Some("OPEN")
            || event.payload.get("to").and_then(Value::as_str) != Some("CONTENT_RECEIVED")
            || event
                .payload
                .get("aggregate_version")
                .and_then(Value::as_u64)
                != Some(updated.version)
            || state_ref.entity_revision != updated.version
            || updated.progress_version != next_progress_version
        {
            return Err(StoreError::Integrity(
                "upload completion event does not match the committed session".to_owned(),
            ));
        }
        insert_upload_domain_event(&tx, event, state_ref)?;
    }
    tx.commit().map_err(map_database_error)?;
    Ok(updated)
}

