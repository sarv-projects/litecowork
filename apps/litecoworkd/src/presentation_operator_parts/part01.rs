async fn subscribe_conversation_batch_stream(
    state: StreamApiState,
    workspace_id: String,
    conversation_ids: Vec<String>,
    resume_cursor: Option<String>,
) -> Result<Response, Response> {
    let stream_permit = Arc::clone(&state.stream_admission)
        .try_acquire_owned()
        .map_err(|_| {
            presentation_error(
                StatusCode::TOO_MANY_REQUESTS,
                "CAPACITY_EXCEEDED",
                "The local stream session limit has been reached",
            )
        })?;
    let snapshots = tokio::task::spawn_blocking({
        let store = state.store.clone();
        let principal = state.principal_id.clone();
        let runtime = state.runtime_id.clone();
        let workspace = workspace_id.clone();
        let ids = conversation_ids.clone();
        move || {
            let cursors = vec![None; ids.len()];
            read_stream_conversation_batch(
                &store, &principal, &runtime, &workspace, &ids, &cursors, 1,
            )
        }
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Conversation stream snapshot is unavailable",
        )
    })??;
    let snapshot_sequence = snapshots
        .first()
        .and_then(|snapshot| snapshot.origin_sequence.parse::<u64>().ok())
        .ok_or_else(|| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Conversation stream snapshot is unavailable",
            )
        })?;
    if snapshots
        .iter()
        .any(|snapshot| snapshot.origin_sequence != snapshot_sequence.to_string())
    {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation stream snapshots do not share a source frontier",
        ));
    }
    let filter_digest = conversation_filter_digest(&conversation_ids)?;
    let (resume, should_resync) = validate_batch_resume_cursor(
        resume_cursor.as_deref(),
        &workspace_id,
        &state.principal_id,
        &state.runtime_id,
        &conversation_ids,
        &state.store,
    )
    .await;
    let fresh_frontiers = snapshots
        .iter()
        .map(|snapshot| snapshot.stream_message_frontier.clone())
        .collect::<Vec<_>>();
    let fresh_projection_revisions = snapshots
        .iter()
        .map(|snapshot| snapshot.projection_revision)
        .collect::<Vec<_>>();
    let mut initial_cursor = if let Some(cursor) = resume.as_ref().filter(|_| !should_resync) {
        cursor.clone()
    } else {
        ConversationBatchStreamCursor {
            version: 1,
            workspace_id: workspace_id.clone(),
            origin_runtime_id: state.runtime_id.clone(),
            filter_digest: filter_digest.clone(),
            projection_version: STREAM_PROJECTION_VERSION,
            origin_sequence: 0,
            message_frontiers: vec![None; conversation_ids.len()],
            projection_revisions: vec![0; conversation_ids.len()],
            snapshot_complete: false,
        }
    };
    let mut initial = Vec::with_capacity(conversation_ids.len() + 2);
    initial.push(serialize_stream_frame(&StreamReady {
        frame_type: "stream.ready",
        workspace_id: &workspace_id,
        projection_version: STREAM_PROJECTION_VERSION,
        cursor: encode_batch_stream_cursor(&initial_cursor)?,
        max_frame_bytes: operator_ipc::MAX_STREAM_FRAME_BYTES,
    })?);
    if should_resync {
        initial.push(serialize_stream_frame(&StreamResyncRequired {
            frame_type: "stream.resync_required",
            workspace_id: &workspace_id,
            reason: "resume_cursor_invalid_or_expired",
        })?);
    }
    for (index, snapshot) in snapshots.iter().enumerate() {
        let cursor = if let Some(cursor) = resume.as_ref().filter(|_| !should_resync) {
            encode_batch_stream_cursor(cursor)?
        } else {
            initial_cursor.message_frontiers[index] = snapshot.stream_message_frontier.clone();
            initial_cursor.projection_revisions[index] = snapshot.projection_revision;
            if index + 1 == snapshots.len() {
                initial_cursor.origin_sequence = snapshot_sequence;
                initial_cursor
                    .message_frontiers
                    .clone_from(&fresh_frontiers);
                initial_cursor
                    .projection_revisions
                    .clone_from(&fresh_projection_revisions);
                initial_cursor.snapshot_complete = true;
            }
            encode_batch_stream_cursor(&initial_cursor)?
        };
        initial.push(serialize_stream_frame(&StreamProjection {
            frame_type: "projection",
            workspace_id: &workspace_id,
            projection_type: "conversation_presentation",
            projection_revision: snapshot.projection_revision,
            cursor,
            payload: snapshot,
        })?);
    }
    let (sequence, message_frontiers, projection_revisions, catch_up) =
        if let Some(cursor) = resume.filter(|_| !should_resync) {
            (
                cursor.origin_sequence,
                cursor.message_frontiers,
                cursor.projection_revisions,
                true,
            )
        } else {
            (
                snapshot_sequence,
                fresh_frontiers,
                fresh_projection_revisions,
                false,
            )
        };
    let initial = initial.into_iter();
    let mut response = Response::new(Body::from_stream(stream::unfold(
        (
            stream_permit,
            state.stream_shutdown,
            state.store,
            state.principal_id,
            state.runtime_id,
            workspace_id,
            conversation_ids,
            filter_digest,
            sequence,
            message_frontiers,
            projection_revisions,
            catch_up,
            initial,
        ),
        move |(
            permit,
            mut shutdown,
            store,
            principal,
            runtime,
            workspace,
            ids,
            filter_digest,
            mut sequence,
            mut frontiers,
            mut projection_revisions,
            mut catch_up,
            mut initial,
        )| async move {
            if let Some(frame) = initial.next() {
                return Some((
                    Ok::<Bytes, std::convert::Infallible>(Bytes::from(frame)),
                    (
                        permit,
                        shutdown,
                        store,
                        principal,
                        runtime,
                        workspace,
                        ids,
                        filter_digest,
                        sequence,
                        frontiers,
                        projection_revisions,
                        catch_up,
                        initial,
                    ),
                ));
            }
            if catch_up {
                // Cursor validation happens before the lazy stream body is polled.
                // Recheck retained history at the catch-up boundary so archival
                // between admission and replay cannot silently advance the cursor.
                let store_for_page = store.clone();
                let workspace_for_page = workspace.clone();
                let runtime_for_page = runtime.clone();
                let page = tokio::task::spawn_blocking(move || {
                    use storage_core::EventStore;
                    store_for_page.read_workspace_event_page(
                        &workspace_for_page,
                        &runtime_for_page,
                        sequence,
                        500,
                    )
                })
                .await;
                let page = match page {
                    Ok(Ok(page)) => page,
                    _ => return None,
                };
                if page.cursor_is_ahead || page.has_gap {
                    let store_read = store.clone();
                    let principal_read = principal.clone();
                    let runtime_read = runtime.clone();
                    let workspace_read = workspace.clone();
                    let ids_read = ids.clone();
                    let cursors_read = vec![None; ids.len()];
                    let snapshots = tokio::task::spawn_blocking(move || {
                        read_stream_conversation_batch(
                            &store_read,
                            &principal_read,
                            &runtime_read,
                            &workspace_read,
                            &ids_read,
                            &cursors_read,
                            1,
                        )
                    })
                    .await;
                    let Ok(Ok(snapshots)) = snapshots else {
                        return None;
                    };
                    let serialized = match serialize_conversation_resync_frames(
                        &snapshots,
                        &workspace,
                        &runtime,
                        &filter_digest,
                    ) {
                        Ok(serialized) => serialized,
                        Err(_) => return None,
                    };
                    sequence = serialized.origin_sequence;
                    frontiers = serialized.message_frontiers;
                    projection_revisions = serialized.projection_revisions;
                    catch_up = serialized.has_more;
                    initial = serialized.frames.into_iter();
                    let frame = initial.next()?;
                    return Some((
                        Ok(Bytes::from(frame)),
                        (
                            permit,
                            shutdown,
                            store,
                            principal,
                            runtime,
                            workspace,
                            ids,
                            filter_digest,
                            sequence,
                            frontiers,
                            projection_revisions,
                            catch_up,
                            initial,
                        ),
                    ));
                }
                let store_read = store.clone();
                let principal_read = principal.clone();
                let runtime_read = runtime.clone();
                let workspace_read = workspace.clone();
                let ids_read = ids.clone();
                let cursors_read = frontiers.clone();
                let revisions_read = projection_revisions.clone();
                let snapshots = tokio::task::spawn_blocking(move || {
                    read_stream_conversation_batch(
                        &store_read,
                        &principal_read,
                        &runtime_read,
                        &workspace_read,
                        &ids_read,
                        &cursors_read,
                        1,
                    )
                })
                .await;
                let Ok(Ok(snapshots)) = snapshots else {
                    return None;
                };
                let serialized = match serialize_conversation_batch_pages(
                    &snapshots,
                    &workspace,
                    &runtime,
                    &filter_digest,
                    sequence,
                    &frontiers,
                    &revisions_read,
                ) {
                    Ok(serialized) => serialized,
                    Err(_) => return None,
                };
                sequence = serialized.origin_sequence;
                frontiers = serialized.message_frontiers;
                projection_revisions = serialized.projection_revisions;
                catch_up = serialized.has_more;
                initial = serialized.frames.into_iter();
                let frame = initial.next()?;
                return Some((
                    Ok(Bytes::from(frame)),
                    (
                        permit,
                        shutdown,
                        store,
                        principal,
                        runtime,
                        workspace,
                        ids,
                        filter_digest,
                        sequence,
                        frontiers,
                        projection_revisions,
                        catch_up,
                        initial,
                    ),
                ));
            }
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return None,
                    _ = tokio::time::sleep(STREAM_POLL_INTERVAL) => {}
                }
                let store_for_auth = store.clone();
                let principal_for_auth = principal.clone();
                let workspace_for_auth = workspace.clone();
                let authorized = tokio::task::spawn_blocking(move || {
                    ensure_workspace_owner_for(
                        &store_for_auth,
                        &principal_for_auth,
                        &workspace_for_auth,
                    )
                })
                .await;
                if !matches!(authorized, Ok(Ok(_))) {
                    return None;
                }
                let store_for_page = store.clone();
                let workspace_for_page = workspace.clone();
                let runtime_for_page = runtime.clone();
                let page = tokio::task::spawn_blocking(move || {
                    use storage_core::EventStore;
                    store_for_page.read_workspace_event_page(
                        &workspace_for_page,
                        &runtime_for_page,
                        sequence,
                        500,
                    )
                })
                .await;
                let page = match page {
                    Ok(Ok(page)) => page,
                    _ => return None,
                };
                if page.cursor_is_ahead || page.has_gap {
                    let store_read = store.clone();
                    let principal_read = principal.clone();
                    let runtime_read = runtime.clone();
                    let workspace_read = workspace.clone();
                    let ids_read = ids.clone();
                    let cursors_read = vec![None; ids.len()];
                    let snapshots = tokio::task::spawn_blocking(move || {
                        read_stream_conversation_batch(
                            &store_read,
                            &principal_read,
                            &runtime_read,
                            &workspace_read,
                            &ids_read,
                            &cursors_read,
                            1,
                        )
                    })
                    .await;
                    let Ok(Ok(snapshots)) = snapshots else {
                        return None;
                    };
                    let serialized = match serialize_conversation_resync_frames(
                        &snapshots,
                        &workspace,
                        &runtime,
                        &filter_digest,
                    ) {
                        Ok(serialized) => serialized,
                        Err(_) => return None,
                    };
                    sequence = serialized.origin_sequence;
                    frontiers = serialized.message_frontiers;
                    projection_revisions = serialized.projection_revisions;
                    catch_up = serialized.has_more;
                    initial = serialized.frames.into_iter();
                    let frame = initial.next()?;
                    return Some((
                        Ok(Bytes::from(frame)),
                        (
                            permit,
                            shutdown,
                            store,
                            principal,
                            runtime,
                            workspace,
                            ids,
                            filter_digest,
                            sequence,
                            frontiers,
                            projection_revisions,
                            catch_up,
                            initial,
                        ),
                    ));
                }
                if page.head_sequence > sequence {
                    let store_read = store.clone();
                    let principal_read = principal.clone();
                    let runtime_read = runtime.clone();
                    let workspace_read = workspace.clone();
                    let ids_read = ids.clone();
                    let cursors_read = frontiers.clone();
                    let revisions_read = projection_revisions.clone();
                    let snapshots = tokio::task::spawn_blocking(move || {
                        read_stream_conversation_batch(
                            &store_read,
                            &principal_read,
                            &runtime_read,
                            &workspace_read,
                            &ids_read,
                            &cursors_read,
                            1,
                        )
                    })
                    .await;
                    let Ok(Ok(snapshots)) = snapshots else {
                        return None;
                    };
                    let serialized = match serialize_conversation_batch_pages(
                        &snapshots,
                        &workspace,
                        &runtime,
                        &filter_digest,
                        sequence,
                        &frontiers,
                        &revisions_read,
                    ) {
                        Ok(serialized) => serialized,
                        Err(_) => return None,
                    };
                    sequence = serialized.origin_sequence;
                    frontiers = serialized.message_frontiers;
                    projection_revisions = serialized.projection_revisions;
                    catch_up = serialized.has_more;
                    initial = serialized.frames.into_iter();
                    let frame = initial.next()?;
                    return Some((
                        Ok(Bytes::from(frame)),
                        (
                            permit,
                            shutdown,
                            store,
                            principal,
                            runtime,
                            workspace,
                            ids,
                            filter_digest,
                            sequence,
                            frontiers,
                            projection_revisions,
                            catch_up,
                            initial,
                        ),
                    ));
                }
            }
        },
    )));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.litecowork.operator-stream+json"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn read_stream_conversation_batch(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    runtime_id: &str,
    workspace_id: &str,
    conversation_ids: &[String],
    after_message_ids: &[Option<String>],
    limit: usize,
) -> Result<Vec<storage_core::rich_presentation::ConversationPresentationSnapshot>, Response> {
    if conversation_ids.is_empty()
        || conversation_ids.len() != after_message_ids.len()
        || conversation_ids.len() > MAX_CONVERSATION_PRESENTATION_BATCH
    {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation stream filters are invalid",
        ));
    }
    let reads = conversation_ids
        .iter()
        .zip(after_message_ids)
        .map(
            |(conversation_id, after_message_id)| ConversationPresentationRead {
                conversation_id: conversation_id.clone(),
                after_message_id: after_message_id.clone(),
            },
        )
        .collect::<Vec<_>>();
    SqliteRichPresentationStore::new(store.clone())
        .read_conversation_presentation_batch(principal_id, workspace_id, &reads, runtime_id, limit)
        .map_err(|error| match error {
            StoreError::NotFound => presentation_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Conversation is unavailable",
            ),
            StoreError::Invalid(_) => presentation_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Conversation stream subscription is invalid",
            ),
            _ => presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Conversation stream snapshot is unavailable",
            ),
        })
}

fn conversation_filter_digest(conversation_ids: &[String]) -> Result<String, Response> {
    let canonical = serde_json::to_vec(conversation_ids).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Conversation stream cursor is unavailable",
        )
    })?;
    Ok(hex::encode(Sha256::digest(canonical)))
}

fn encode_batch_stream_cursor(cursor: &ConversationBatchStreamCursor) -> Result<String, Response> {
    let bytes = serde_json::to_vec(cursor).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Conversation stream cursor is unavailable",
        )
    })?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    if encoded.len() > MAX_BATCH_STREAM_CURSOR_BYTES {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation stream cursor exceeds its limit",
        ));
    }
    Ok(encoded)
}

fn decode_batch_stream_cursor(encoded: &str) -> Result<ConversationBatchStreamCursor, ()> {
    if encoded.is_empty() || encoded.len() > MAX_BATCH_STREAM_CURSOR_BYTES {
        return Err(());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

async fn validate_batch_resume_cursor(
    encoded: Option<&str>,
    workspace_id: &str,
    principal_id: &str,
    runtime_id: &str,
    conversation_ids: &[String],
    store: &SqliteWorkspaceStore,
) -> (Option<ConversationBatchStreamCursor>, bool) {
    let Some(encoded) = encoded else {
        return (None, false);
    };
    let Ok(cursor) = decode_batch_stream_cursor(encoded) else {
        return (None, true);
    };
    let Ok(filter_digest) = conversation_filter_digest(conversation_ids) else {
        return (None, true);
    };
    if cursor.version != 1
        || cursor.workspace_id != workspace_id
        || cursor.origin_runtime_id != runtime_id
        || cursor.filter_digest != filter_digest
        || cursor.projection_version != STREAM_PROJECTION_VERSION
        || !cursor.snapshot_complete
        || cursor.message_frontiers.len() != conversation_ids.len()
        || cursor.projection_revisions.len() != conversation_ids.len()
        || cursor.projection_revisions.contains(&0)
        || cursor
            .message_frontiers
            .iter()
            .flatten()
            .any(|id| !valid_task_query_id(id))
    {
        return (None, true);
    }
    let validation_store = store.clone();
    let principal = principal_id.to_owned();
    let workspace = workspace_id.to_owned();
    let runtime = runtime_id.to_owned();
    let ids = conversation_ids.to_vec();
    let frontiers = cursor.message_frontiers.clone();
    let snapshot = tokio::task::spawn_blocking(move || {
        read_stream_conversation_batch(
            &validation_store,
            &principal,
            &runtime,
            &workspace,
            &ids,
            &frontiers,
            1,
        )
    })
    .await;
    if !matches!(snapshot, Ok(Ok(_))) {
        return (None, true);
    }
    let store = store.clone();
    let workspace = workspace_id.to_owned();
    let runtime = runtime_id.to_owned();
    let sequence = cursor.origin_sequence;
    match tokio::task::spawn_blocking(move || {
        use storage_core::EventStore;
        store.read_workspace_event_page(&workspace, &runtime, sequence, 1)
    })
    .await
    {
        Ok(Ok(page)) if !page.cursor_is_ahead && !page.has_gap => (Some(cursor), false),
        _ => (Some(cursor), true),
    }
}

struct SerializedConversationResync {
    frames: Vec<Vec<u8>>,
    message_frontiers: Vec<Option<String>>,
    projection_revisions: Vec<u64>,
    origin_sequence: u64,
    has_more: bool,
}

fn serialize_conversation_resync_frames(
    snapshots: &[storage_core::rich_presentation::ConversationPresentationSnapshot],
    workspace_id: &str,
    runtime_id: &str,
    filter_digest: &str,
) -> Result<SerializedConversationResync, Response> {
    let sequence = snapshots
        .first()
        .and_then(|snapshot| snapshot.origin_sequence.parse::<u64>().ok())
        .ok_or_else(|| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Conversation resync snapshot is unavailable",
            )
        })?;
    if snapshots
        .iter()
        .any(|snapshot| snapshot.origin_sequence != sequence.to_string())
    {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation resync snapshots do not share a source frontier",
        ));
    }
    let has_more = snapshots
        .iter()
        .any(|snapshot| snapshot.next_cursor.is_some());
    let projection_revisions = snapshots
        .iter()
        .map(|snapshot| snapshot.projection_revision)
        .collect::<Vec<_>>();
    let mut message_frontiers = vec![None; snapshots.len()];
    let mut frames = vec![serialize_stream_frame(&StreamResyncRequired {
        frame_type: "stream.resync_required",
        workspace_id,
        reason: "replay_history_gap",
    })?];
    let mut replacement = ConversationBatchStreamCursor {
        version: 1,
        workspace_id: workspace_id.to_owned(),
        origin_runtime_id: runtime_id.to_owned(),
        filter_digest: filter_digest.to_owned(),
        projection_version: STREAM_PROJECTION_VERSION,
        origin_sequence: 0,
        message_frontiers: vec![None; snapshots.len()],
        projection_revisions: vec![0; snapshots.len()],
        snapshot_complete: false,
    };
    for (index, snapshot) in snapshots.iter().enumerate() {
        let message_frontier = if snapshot.next_cursor.is_some() {
            Some(
                snapshot
                    .items
                    .last()
                    .and_then(|item| item.get("message"))
                    .and_then(|message| message.get("message_id"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|id| valid_task_query_id(id))
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        presentation_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "INTEGRITY_FAILURE",
                            "Conversation resync snapshot is unavailable",
                        )
                    })?,
            )
        } else {
            snapshot.stream_message_frontier.clone()
        };
        message_frontiers[index] = message_frontier;
        replacement.message_frontiers[index] = message_frontiers[index].clone();
        replacement.projection_revisions[index] = snapshot.projection_revision;
        if index + 1 == snapshots.len() {
            replacement.origin_sequence = sequence;
            replacement
                .projection_revisions
                .clone_from(&projection_revisions);
            replacement.snapshot_complete = true;
        }
        frames.push(serialize_stream_frame(&StreamProjection {
            frame_type: "projection",
            workspace_id,
            projection_type: "conversation_presentation",
            projection_revision: snapshot.projection_revision,
            cursor: encode_batch_stream_cursor(&replacement)?,
            payload: snapshot,
        })?);
    }
    Ok(SerializedConversationResync {
        frames,
        message_frontiers,
        projection_revisions,
        origin_sequence: sequence,
        has_more,
    })
}

struct SerializedConversationBatchPage {
    frames: Vec<Vec<u8>>,
    message_frontiers: Vec<Option<String>>,
    projection_revisions: Vec<u64>,
    origin_sequence: u64,
    has_more: bool,
}

fn serialize_conversation_batch_pages(
    snapshots: &[storage_core::rich_presentation::ConversationPresentationSnapshot],
    workspace_id: &str,
    runtime_id: &str,
    filter_digest: &str,
    previous_sequence: u64,
    previous_frontiers: &[Option<String>],
    previous_projection_revisions: &[u64],
) -> Result<SerializedConversationBatchPage, Response> {
    if snapshots.len() != previous_frontiers.len()
        || snapshots.len() != previous_projection_revisions.len()
    {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation stream batch is unavailable",
        ));
    }
    let sequence = snapshots
        .first()
        .and_then(|snapshot| snapshot.origin_sequence.parse::<u64>().ok())
        .ok_or_else(|| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Conversation stream batch is unavailable",
            )
        })?;
    if snapshots
        .iter()
        .any(|snapshot| snapshot.origin_sequence != sequence.to_string())
    {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation stream batch has inconsistent frontiers",
        ));
    }
    let has_more = snapshots
        .iter()
        .any(|snapshot| snapshot.next_cursor.is_some());
    let mut message_frontiers = previous_frontiers.to_vec();
    let mut projection_revisions = previous_projection_revisions.to_vec();
    let mut frames = Vec::new();
    for (index, snapshot) in snapshots.iter().enumerate() {
        let conversation_id = &snapshot.conversation_id;
        for item in &snapshot.items {
            let message_id = item
                .get("message")
                .and_then(|message| message.get("message_id"))
                .and_then(serde_json::Value::as_str)
                .filter(|id| valid_task_query_id(id))
                .ok_or_else(|| {
                    presentation_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTEGRITY_FAILURE",
                        "Conversation stream batch is unavailable",
                    )
                })?;
            let mut cursor = ConversationBatchStreamCursor {
                version: 1,
                workspace_id: workspace_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                filter_digest: filter_digest.to_owned(),
                projection_version: STREAM_PROJECTION_VERSION,
                origin_sequence: previous_sequence,
                message_frontiers: message_frontiers.clone(),
                projection_revisions: projection_revisions.clone(),
                // This serializer runs only after a complete baseline was delivered.
                // Per-message cursors are resumable; stale projection revisions cause
                // an authorized snapshot refresh if disconnect interrupts catch-up.
                snapshot_complete: true,
            };
            cursor.message_frontiers[index] = Some(message_id.to_owned());
            cursor.origin_sequence = sequence;
            let encoded_cursor = encode_batch_stream_cursor(&cursor)?;
            frames.push(serialize_stream_frame(&ConversationProjectionUpsert {
                frame_type: "projection",
                workspace_id,
                projection_type: "conversation_presentation",
                projection_revision: snapshot.projection_revision,
                cursor: encoded_cursor,
                payload: ConversationProjectionUpsertPayload {
                    conversation_id,
                    stream_cursor: &snapshot.stream_cursor,
                    origin_sequence: &snapshot.origin_sequence,
                    item,
                },
            })?);
            message_frontiers[index] = Some(message_id.to_owned());
        }
        let projection_changed = snapshot.projection_revision != projection_revisions[index];
        if snapshot.next_cursor.is_none() && (projection_changed || index + 1 == snapshots.len()) {
            message_frontiers[index] = snapshot.stream_message_frontier.clone();
            projection_revisions[index] = snapshot.projection_revision;
            let cursor = ConversationBatchStreamCursor {
                version: 1,
                workspace_id: workspace_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                filter_digest: filter_digest.to_owned(),
                projection_version: STREAM_PROJECTION_VERSION,
                origin_sequence: sequence,
                message_frontiers: message_frontiers.clone(),
                projection_revisions: projection_revisions.clone(),
                // Every cursor in a live catch-up stream can resume because the initial
                // all-filter baseline is complete and the cursor retains each filter's
                // own message frontier and projection revision.
                snapshot_complete: true,
            };
            frames.push(serialize_stream_frame(&StreamProjection {
                frame_type: "projection",
                workspace_id,
                projection_type: "conversation_presentation",
                projection_revision: snapshot.projection_revision,
                cursor: encode_batch_stream_cursor(&cursor)?,
                payload: snapshot,
            })?);
        }
    }
    Ok(SerializedConversationBatchPage {
        frames,
        message_frontiers,
        projection_revisions,
        origin_sequence: sequence,
        has_more,
    })
}

fn read_stream_conversation_snapshot(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    runtime_id: &str,
    workspace_id: &str,
    conversation_id: &str,
) -> Result<storage_core::rich_presentation::ConversationPresentationSnapshot, Response> {
    read_stream_conversation_page(
        store,
        principal_id,
        runtime_id,
        workspace_id,
        conversation_id,
        None,
    )
}

fn read_stream_conversation_page(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    runtime_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    after_message_id: Option<&str>,
) -> Result<storage_core::rich_presentation::ConversationPresentationSnapshot, Response> {
    SqliteRichPresentationStore::new(store.clone())
        .read_conversation_presentation(
            principal_id,
            workspace_id,
            conversation_id,
            runtime_id,
            after_message_id,
            MAX_CONVERSATION_PRESENTATION_MESSAGES,
        )
        .map_err(|error| match error {
            StoreError::NotFound => presentation_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Conversation is unavailable",
            ),
            StoreError::Invalid(_) => presentation_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Conversation stream subscription is invalid",
            ),
            _ => presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Conversation stream snapshot is unavailable",
            ),
        })
}

struct SerializedConversationPage {
    frames: Vec<Vec<u8>>,
    message_frontier: Option<String>,
    has_more: bool,
}

fn serialize_conversation_stream_page(
    snapshot: &storage_core::rich_presentation::ConversationPresentationSnapshot,
    workspace_id: &str,
    runtime_id: &str,
    conversation_id: &str,
) -> Result<SerializedConversationPage, Response> {
    let sequence = snapshot.origin_sequence.parse::<u64>().map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation stream snapshot is unavailable",
        )
    })?;
    let mut frames =
        Vec::with_capacity(snapshot.items.len() + usize::from(snapshot.next_cursor.is_none()));
    let mut message_frontier = None;
    for item in &snapshot.items {
        let message_id = item
            .get("message")
            .and_then(|message| message.get("message_id"))
            .and_then(serde_json::Value::as_str)
            .filter(|id| valid_task_query_id(id))
            .ok_or_else(|| {
                presentation_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTEGRITY_FAILURE",
                    "Conversation stream snapshot is unavailable",
                )
            })?;
        let cursor = encode_stream_cursor(&StreamCursor {
            version: 1,
            workspace_id: workspace_id.to_owned(),
            origin_runtime_id: runtime_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            projection_version: STREAM_PROJECTION_VERSION,
            origin_sequence: sequence,
            message_frontier: Some(message_id.to_owned()),
        })?;
        frames.push(serialize_stream_frame(&ConversationProjectionUpsert {
            frame_type: "projection",
            workspace_id,
            projection_type: "conversation_presentation",
            projection_revision: snapshot.projection_revision,
            cursor,
            payload: ConversationProjectionUpsertPayload {
                conversation_id: &snapshot.conversation_id,
                stream_cursor: &snapshot.stream_cursor,
                origin_sequence: &snapshot.origin_sequence,
                item,
            },
        })?);
        message_frontier = Some(message_id.to_owned());
    }
    if snapshot.next_cursor.is_none() {
        let cursor = encode_stream_cursor(&StreamCursor {
            version: 1,
            workspace_id: workspace_id.to_owned(),
            origin_runtime_id: runtime_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            projection_version: STREAM_PROJECTION_VERSION,
            origin_sequence: sequence,
            message_frontier: snapshot.stream_message_frontier.clone(),
        })?;
        frames.push(serialize_stream_frame(&StreamProjection {
            frame_type: "projection",
            workspace_id,
            projection_type: "conversation_presentation",
            projection_revision: snapshot.projection_revision,
            cursor,
            payload: snapshot,
        })?);
        message_frontier = snapshot.stream_message_frontier.clone();
    }
    Ok(SerializedConversationPage {
        frames,
        message_frontier,
        has_more: snapshot.next_cursor.is_some(),
    })
}

async fn validate_resume_cursor(
    encoded: Option<&str>,
    workspace_id: &str,
    runtime_id: &str,
    conversation_id: &str,
    store: &SqliteWorkspaceStore,
) -> (Option<StreamCursor>, bool) {
    let Some(encoded) = encoded else {
        return (None, false);
    };
    let Ok(cursor) = decode_stream_cursor(encoded) else {
        return (None, true);
    };
    if cursor.version != 1
        || cursor.workspace_id != workspace_id
        || cursor.origin_runtime_id != runtime_id
        || cursor.conversation_id != conversation_id
        || cursor.projection_version != STREAM_PROJECTION_VERSION
        || cursor
            .message_frontier
            .as_deref()
            .is_some_and(|id| !valid_task_query_id(id))
    {
        return (None, true);
    }
    let store = store.clone();
    let workspace_id = workspace_id.to_owned();
    let runtime_id = runtime_id.to_owned();
    let sequence = cursor.origin_sequence;
    match tokio::task::spawn_blocking(move || {
        use storage_core::EventStore;
        store.read_workspace_event_page(&workspace_id, &runtime_id, sequence, 1)
    })
    .await
    {
        Ok(Ok(page)) if !page.cursor_is_ahead && !page.has_gap => (Some(cursor), false),
        _ => (Some(cursor), true),
    }
}

fn encode_task_stream_cursor(cursor: &TaskStreamCursor) -> Result<String, Response> {
    let bytes = serde_json::to_vec(cursor).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task stream cursor is unavailable",
        )
    })?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    if encoded.len() > 2048 {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Task stream cursor is unavailable",
        ));
    }
    Ok(encoded)
}

fn decode_task_stream_cursor(encoded: &str) -> Result<TaskStreamCursor, ()> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

async fn task_resume_requires_resync(
    encoded: Option<&str>,
    workspace_id: &str,
    runtime_id: &str,
    task_id: &str,
    store: &SqliteWorkspaceStore,
) -> bool {
    let Some(encoded) = encoded else {
        return false;
    };
    let Ok(cursor) = decode_task_stream_cursor(encoded) else {
        return true;
    };
    if cursor.version != 1
        || cursor.workspace_id != workspace_id
        || cursor.origin_runtime_id != runtime_id
        || cursor.task_id != task_id
        || cursor.projection_version != STREAM_PROJECTION_VERSION
    {
        return true;
    }
    let store = store.clone();
    let workspace_id = workspace_id.to_owned();
    let runtime_id = runtime_id.to_owned();
    let sequence = cursor.origin_sequence;
    !matches!(
        tokio::task::spawn_blocking(move || {
            use storage_core::EventStore;
            store.read_workspace_event_page(&workspace_id, &runtime_id, sequence, 1)
        })
        .await,
        Ok(Ok(page)) if !page.cursor_is_ahead && !page.has_gap
    )
}

fn read_task_stream_snapshot(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    runtime_id: &str,
    workspace_id: &str,
    task_id: &str,
) -> Result<(TaskPresentationSnapshot, u64), Response> {
    ensure_workspace_owner_for(store, principal_id, workspace_id)?;
    let snapshot = store
        .get_task_presentation(workspace_id, task_id, runtime_id)
        .map_err(|_| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task presentation is unavailable",
            )
        })?
        .ok_or_else(|| {
            presentation_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Task presentation is unavailable",
            )
        })?;
    task_presentation_view(snapshot, workspace_id.to_owned())
}

fn task_projection_revision(origin_sequence: u64) -> Result<u64, Response> {
    let revision = origin_sequence.max(1);
    if revision > 9_007_199_254_740_991 {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Task presentation revision is unavailable",
        ));
    }
    Ok(revision)
}

