async fn subscribe_runtime_inventory_stream(
    state: StreamApiState,
    workspace_id: String,
    runtime_id: String,
    resume_cursor: Option<String>,
) -> Result<Response, Response> {
    if runtime_id != state.runtime_id {
        return Err(presentation_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Runtime inventory is unavailable",
        ));
    }
    let stream_permit = Arc::clone(&state.stream_admission)
        .try_acquire_owned()
        .map_err(|_| {
            presentation_error(
                StatusCode::TOO_MANY_REQUESTS,
                "CAPACITY_EXCEEDED",
                "The local stream session limit has been reached",
            )
        })?;

    let now = operator_now()?;
    let authorization_store = state.store.clone();
    let owner = state.principal_id.clone();
    let authorized_workspace = workspace_id.clone();
    let authorized_runtime = runtime_id.clone();
    let expected_incarnation = state.local_incarnation_id.clone();
    tokio::task::spawn_blocking(move || {
        use storage_core::AgentCatalogStore;
        authorization_store.list_runtime_offers(storage_core::RuntimeOfferPageRequest {
            owner_principal_id: owner,
            workspace_id: authorized_workspace,
            runtime_id: authorized_runtime,
            expected_incarnation_id: Some(expected_incarnation),
            now,
            after: None,
            limit: 1,
        })
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Runtime inventory authorization is unavailable",
        )
    })?
    .map_err(|error| map_agent_store_error(error, "Runtime inventory is unavailable"))?;

    let current_revision = state.runtime_inventory_revision.load(Ordering::Acquire);
    let cursor = resume_cursor
        .as_deref()
        .and_then(|value| decode_runtime_inventory_cursor(value).ok());
    let should_resync = resume_cursor.is_some()
        && !cursor.as_ref().is_some_and(|cursor| {
            cursor.version == 1
                && cursor.workspace_id == workspace_id
                && cursor.runtime_id == runtime_id
                && cursor.runtime_incarnation_id == state.local_incarnation_id
                && cursor.projection_version == STREAM_PROJECTION_VERSION
                && cursor.revision <= current_revision
        });
    let ready_cursor = encode_runtime_inventory_cursor(&RuntimeInventoryStreamCursor {
        version: 1,
        workspace_id: workspace_id.clone(),
        runtime_id: runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        projection_version: STREAM_PROJECTION_VERSION,
        revision: current_revision,
    })?;
    let mut initial = vec![serialize_stream_frame(&StreamReady {
        frame_type: "stream.ready",
        workspace_id: &workspace_id,
        projection_version: STREAM_PROJECTION_VERSION,
        cursor: ready_cursor,
        max_frame_bytes: operator_ipc::MAX_STREAM_FRAME_BYTES,
    })?];
    if should_resync {
        initial.push(serialize_stream_frame(&StreamResyncRequired {
            frame_type: "stream.resync_required",
            workspace_id: &workspace_id,
            reason: "resume_cursor_invalid_or_expired",
        })?);
    }
    // Always send one initial invalidation. The consumer obtains current data only
    // through the separately authorized offers route.
    initial.push(serialize_runtime_inventory_notification(
        &workspace_id,
        &runtime_id,
        &state.local_incarnation_id,
        current_revision,
    )?);

    let shutdown = state.stream_shutdown.clone();
    let store = state.store;
    let owner = state.principal_id;
    let incarnation_for_poll = state.local_incarnation_id.clone();
    let revision = Arc::clone(&state.runtime_inventory_revision);
    let initial = initial.into_iter();
    let output = stream::unfold(
        (
            stream_permit,
            shutdown,
            store,
            owner,
            runtime_id,
            incarnation_for_poll,
            workspace_id,
            revision,
            current_revision,
            initial,
        ),
        |(
            permit,
            mut shutdown,
            store,
            owner,
            runtime_id,
            incarnation_id,
            workspace_id,
            revision,
            mut seen_revision,
            mut initial,
        )| async move {
            if let Some(frame) = initial.next() {
                return Some((
                    Ok::<Bytes, std::convert::Infallible>(Bytes::from(frame)),
                    (
                        permit,
                        shutdown,
                        store,
                        owner,
                        runtime_id,
                        incarnation_id,
                        workspace_id,
                        revision,
                        seen_revision,
                        initial,
                    ),
                ));
            }
            loop {
                tokio::select! {
                    _ = shutdown.changed() => return None,
                    _ = tokio::time::sleep(STREAM_POLL_INTERVAL) => {}
                }
                let page_store = store.clone();
                let page_owner = owner.clone();
                let page_workspace = workspace_id.clone();
                let page_runtime = runtime_id.clone();
                let page_incarnation = incarnation_id.clone();
                let now = match operator_now_value() {
                    Ok(now) => now,
                    Err(_) => return None,
                };
                let authorized = tokio::task::spawn_blocking(move || {
                    use storage_core::AgentCatalogStore;
                    page_store.list_runtime_offers(storage_core::RuntimeOfferPageRequest {
                        owner_principal_id: page_owner,
                        workspace_id: page_workspace,
                        runtime_id: page_runtime,
                        expected_incarnation_id: Some(page_incarnation),
                        now,
                        after: None,
                        limit: 1,
                    })
                })
                .await;
                if !matches!(authorized, Ok(Ok(_))) {
                    return None;
                }
                let latest_revision = revision.load(Ordering::Acquire);
                if latest_revision <= seen_revision {
                    continue;
                }
                let frame = match serialize_runtime_inventory_notification(
                    &workspace_id,
                    &runtime_id,
                    &incarnation_id,
                    latest_revision,
                ) {
                    Ok(frame) => frame,
                    Err(_) => return None,
                };
                seen_revision = latest_revision;
                return Some((
                    Ok(Bytes::from(frame)),
                    (
                        permit,
                        shutdown,
                        store,
                        owner,
                        runtime_id,
                        incarnation_id,
                        workspace_id,
                        revision,
                        seen_revision,
                        initial,
                    ),
                ));
            }
        },
    );
    let mut response = Response::new(Body::from_stream(output));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.litecowork.operator-stream+json"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn serialize_runtime_inventory_notification(
    workspace_id: &str,
    runtime_id: &str,
    incarnation_id: &str,
    revision: u64,
) -> Result<Vec<u8>, Response> {
    let cursor = encode_runtime_inventory_cursor(&RuntimeInventoryStreamCursor {
        version: 1,
        workspace_id: workspace_id.to_owned(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: incarnation_id.to_owned(),
        projection_version: STREAM_PROJECTION_VERSION,
        revision,
    })?;
    let payload = RuntimeInventoryNotification {
        runtime_id,
        change_kind: "OFFERS_CHANGED",
    };
    serialize_stream_frame(&StreamProjection {
        frame_type: "projection",
        workspace_id,
        projection_type: "runtime_inventory",
        projection_revision: revision,
        cursor,
        payload: &payload,
    })
}

fn encode_runtime_inventory_cursor(
    cursor: &RuntimeInventoryStreamCursor,
) -> Result<String, Response> {
    let bytes = serde_json::to_vec(cursor).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Runtime inventory cursor is unavailable",
        )
    })?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    if encoded.len() > 2048 {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Runtime inventory cursor is unavailable",
        ));
    }
    Ok(encoded)
}

fn decode_runtime_inventory_cursor(encoded: &str) -> Result<RuntimeInventoryStreamCursor, ()> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

fn serialize_task_projection(
    snapshot: TaskPresentationSnapshot,
    workspace_id: &str,
    runtime_id: &str,
    task_id: &str,
    origin_sequence: u64,
    reason: Option<&'static str>,
) -> Result<Vec<Vec<u8>>, Response> {
    let cursor = encode_task_stream_cursor(&TaskStreamCursor {
        version: 1,
        workspace_id: workspace_id.to_owned(),
        origin_runtime_id: runtime_id.to_owned(),
        task_id: task_id.to_owned(),
        projection_version: STREAM_PROJECTION_VERSION,
        origin_sequence,
    })?;
    let mut frames = Vec::with_capacity(if reason.is_some() { 2 } else { 1 });
    if let Some(reason) = reason {
        frames.push(serialize_stream_frame(&StreamResyncRequired {
            frame_type: "stream.resync_required",
            workspace_id,
            reason,
        })?);
    }
    let payload = TaskStreamPayload {
        snapshot,
        origin_sequence: origin_sequence.to_string(),
    };
    frames.push(serialize_stream_frame(&StreamProjection {
        frame_type: "projection",
        workspace_id,
        projection_type: "task_presentation",
        projection_revision: task_projection_revision(origin_sequence)?,
        cursor,
        payload: &payload,
    })?);
    Ok(frames)
}

async fn subscribe_task_stream(
    state: StreamApiState,
    workspace_id: String,
    task_id: String,
    resume_cursor: Option<String>,
) -> Result<Response, Response> {
    #[cfg(test)]
    let task_stream_test_gate = Arc::new(tokio::sync::Mutex::new(state.task_stream_test_gate));
    #[cfg(test)]
    let task_stream_snapshot_test_gate = Arc::new(tokio::sync::Mutex::new(
        state.task_stream_snapshot_test_gate,
    ));
    let stream_permit = Arc::clone(&state.stream_admission)
        .try_acquire_owned()
        .map_err(|_| {
            presentation_error(
                StatusCode::TOO_MANY_REQUESTS,
                "CAPACITY_EXCEEDED",
                "The local stream session limit has been reached",
            )
        })?;
    let snapshot_store = state.store.clone();
    let snapshot_principal = state.principal_id.clone();
    let snapshot_runtime = state.runtime_id.clone();
    let snapshot_workspace = workspace_id.clone();
    let snapshot_task = task_id.clone();
    let (snapshot, origin_sequence) = tokio::task::spawn_blocking(move || {
        read_task_stream_snapshot(
            &snapshot_store,
            &snapshot_principal,
            &snapshot_runtime,
            &snapshot_workspace,
            &snapshot_task,
        )
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task stream snapshot is unavailable",
        )
    })??;
    let should_resync = task_resume_requires_resync(
        resume_cursor.as_deref(),
        &workspace_id,
        &state.runtime_id,
        &task_id,
        &state.store,
    )
    .await;
    let initial_cursor = encode_task_stream_cursor(&TaskStreamCursor {
        version: 1,
        workspace_id: workspace_id.clone(),
        origin_runtime_id: state.runtime_id.clone(),
        task_id: task_id.clone(),
        projection_version: STREAM_PROJECTION_VERSION,
        origin_sequence,
    })?;
    let mut initial = vec![serialize_stream_frame(&StreamReady {
        frame_type: "stream.ready",
        workspace_id: &workspace_id,
        projection_version: STREAM_PROJECTION_VERSION,
        cursor: initial_cursor,
        max_frame_bytes: operator_ipc::MAX_STREAM_FRAME_BYTES,
    })?];
    initial.extend(serialize_task_projection(
        snapshot,
        &workspace_id,
        &state.runtime_id,
        &task_id,
        origin_sequence,
        should_resync.then_some("resume_cursor_invalid_or_expired"),
    )?);

    let shutdown = state.stream_shutdown;
    let store = state.store;
    let principal_id = state.principal_id;
    let runtime_id = state.runtime_id;
    let initial = initial.into_iter();
    let output = stream::unfold(
        (
            stream_permit,
            shutdown,
            store,
            principal_id,
            runtime_id,
            workspace_id,
            task_id,
            origin_sequence,
            initial,
        ),
        move |(
            permit,
            mut shutdown,
            store,
            principal_id,
            runtime_id,
            workspace_id,
            task_id,
            mut sequence,
            mut initial,
        )| {
            #[cfg(test)]
            let task_stream_test_gate = Arc::clone(&task_stream_test_gate);
            #[cfg(test)]
            let task_stream_snapshot_test_gate = Arc::clone(&task_stream_snapshot_test_gate);
            async move {
                if let Some(frame) = initial.next() {
                    return Some((
                        Ok::<Bytes, std::convert::Infallible>(Bytes::from(frame)),
                        (
                            permit,
                            shutdown,
                            store,
                            principal_id,
                            runtime_id,
                            workspace_id,
                            task_id,
                            sequence,
                            initial,
                        ),
                    ));
                }
                loop {
                    tokio::select! {
                        _ = shutdown.changed() => return None,
                        _ = tokio::time::sleep(STREAM_POLL_INTERVAL) => {}
                    }
                    let page_store = store.clone();
                    let page_workspace = workspace_id.clone();
                    let page_runtime = runtime_id.clone();
                    let page = tokio::task::spawn_blocking(move || {
                        use storage_core::EventStore;
                        page_store.read_workspace_event_page(
                            &page_workspace,
                            &page_runtime,
                            sequence,
                            500,
                        )
                    })
                    .await;
                    let Ok(Ok(page)) = page else {
                        return None;
                    };
                    if page.head_sequence <= sequence && !page.cursor_is_ahead && !page.has_gap {
                        continue;
                    }

                    #[cfg(test)]
                    {
                        let gate = task_stream_test_gate.lock().await.take();
                        if let Some(gate) = gate {
                            gate.pause().await;
                        }
                    }

                    let snapshot_store = store.clone();
                    let snapshot_principal = principal_id.clone();
                    let snapshot_runtime = runtime_id.clone();
                    let snapshot_workspace = workspace_id.clone();
                    let snapshot_task = task_id.clone();
                    let refreshed = tokio::task::spawn_blocking(move || {
                        read_task_stream_snapshot(
                            &snapshot_store,
                            &snapshot_principal,
                            &snapshot_runtime,
                            &snapshot_workspace,
                            &snapshot_task,
                        )
                    })
                    .await;
                    let Ok(Ok((snapshot, next_sequence))) = refreshed else {
                        return None;
                    };
                    #[cfg(test)]
                    {
                        let gate = task_stream_snapshot_test_gate.lock().await.take();
                        if let Some(gate) = gate {
                            gate.pause().await;
                        }
                    }
                    // Retention may change after the first replay read and before the
                    // authorized projection snapshot is read. Confirm the range again
                    // before advancing the response cursor so a newly missing event
                    // forces a replacement snapshot instead of a silent skip.
                    let confirmation_store = store.clone();
                    let confirmation_workspace = workspace_id.clone();
                    let confirmation_runtime = runtime_id.clone();
                    let confirmed = tokio::task::spawn_blocking(move || {
                        use storage_core::EventStore;
                        confirmation_store.read_workspace_event_page(
                            &confirmation_workspace,
                            &confirmation_runtime,
                            sequence,
                            500,
                        )
                    })
                    .await;
                    let Ok(Ok(confirmed_page)) = confirmed else {
                        return None;
                    };
                    if next_sequence < page.head_sequence
                        || next_sequence < confirmed_page.head_sequence
                    {
                        // Never advance the cursor past the source frontier represented by
                        // this snapshot. Leave the old cursor in place and retry after the
                        // next poll interval.
                        continue;
                    }
                    let resync_reason = (page.cursor_is_ahead
                        || page.has_gap
                        || confirmed_page.cursor_is_ahead
                        || confirmed_page.has_gap)
                        .then_some("replay_history_gap");
                    let frames = match serialize_task_projection(
                        snapshot,
                        &workspace_id,
                        &runtime_id,
                        &task_id,
                        next_sequence,
                        resync_reason,
                    ) {
                        Ok(frames) => frames,
                        Err(_) => return None,
                    };
                    sequence = next_sequence;
                    initial = frames.into_iter();
                    let frame = initial.next()?;
                    return Some((
                        Ok(Bytes::from(frame)),
                        (
                            permit,
                            shutdown,
                            store,
                            principal_id,
                            runtime_id,
                            workspace_id,
                            task_id,
                            sequence,
                            initial,
                        ),
                    ));
                }
            }
        },
    );
    let mut response = Response::new(Body::from_stream(output));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.litecowork.operator-stream+json"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn encode_stream_cursor(cursor: &StreamCursor) -> Result<String, Response> {
    let bytes = serde_json::to_vec(cursor).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Stream cursor is unavailable",
        )
    })?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    if encoded.len() > 2048 {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Stream cursor is unavailable",
        ));
    }
    Ok(encoded)
}

fn decode_stream_cursor(encoded: &str) -> Result<StreamCursor, ()> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

fn serialize_stream_frame(frame: &impl Serialize) -> Result<Vec<u8>, Response> {
    let bytes = serde_json::to_vec(frame).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Stream frame could not be created",
        )
    })?;
    if bytes.is_empty() || bytes.len() > operator_ipc::MAX_STREAM_FRAME_BYTES {
        return Err(presentation_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "LIMIT_EXCEEDED",
            "Stream projection exceeds the frame limit",
        ));
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationPresentationQuery {
    cursor: Option<String>,
    limit: Option<usize>,
}

async fn get_conversation_presentation(
    State(state): State<ApiState>,
    Path(conversation_id): Path<String>,
    Query(query): Query<ConversationPresentationQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let limit = query.limit.unwrap_or(50);
    if !valid_task_query_id(&workspace_id)
        || !valid_task_query_id(&conversation_id)
        || query
            .cursor
            .as_deref()
            .is_some_and(|id| !valid_task_query_id(id))
        || !(1..=MAX_CONVERSATION_PRESENTATION_MESSAGES).contains(&limit)
    {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation presentation lookup is invalid",
        ));
    }

    tokio::task::spawn_blocking(move || {
        conversation_presentation_response(
            &state.store,
            &state.principal_id,
            &state.runtime_id,
            &workspace_id,
            &conversation_id,
            query.cursor.as_deref(),
            limit,
        )
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Conversation presentation is unavailable",
        )
    })?
}

fn conversation_presentation_response(
    store: &storage_sqlite::SqliteWorkspaceStore,
    principal_id: &str,
    origin_runtime_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<Response, Response> {
    let snapshot = SqliteRichPresentationStore::new(store.clone())
        .read_conversation_presentation(
            principal_id,
            workspace_id,
            conversation_id,
            origin_runtime_id,
            cursor,
            limit,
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
                "Conversation presentation lookup is invalid",
            ),
            _ => presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Conversation presentation is unavailable",
            ),
        })?;
    let mut response = Json(snapshot).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

#[derive(Serialize)]
struct RichPresentationDocumentResponse {
    workspace_id: String,
    conversation_id: String,
    message_id: String,
    presentation_id: String,
    schema_version: u32,
    renderer_contract_version: u32,
    semantic_content_digest: String,
    document_digest: String,
    document_size_bytes: u64,
    document: serde_json::Value,
}

async fn get_rich_presentation(
    State(state): State<ApiState>,
    Path(presentation_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&presentation_id) {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Rich presentation lookup is invalid",
        ));
    }

    tokio::task::spawn_blocking(move || {
        rich_presentation_response(
            &state.store,
            &state.principal_id,
            &workspace_id,
            &presentation_id,
        )
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Rich presentation is unavailable",
        )
    })?
}

/// Reads only the explicitly contracted document fields. The storage adapter checks
/// owner authority again and verifies the immutable document digest, semantic message
/// digest, Conversation/Message binding, and producer-session binding in its read
/// transaction. This Operator boundary repeats identity/size checks before JSON
/// serialization and never returns private session or host-guidance metadata.
fn rich_presentation_response(
    store: &storage_sqlite::SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    presentation_id: &str,
) -> Result<Response, Response> {
    let workspace = store.get_workspace(workspace_id).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Rich presentation is unavailable",
        )
    })?;
    if workspace
        .as_ref()
        .is_none_or(|workspace| workspace.owner_principal_id != principal_id)
    {
        return Err(presentation_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }

    let stored = SqliteRichPresentationStore::new(store.clone())
        .read_rich_presentation(principal_id, workspace_id, presentation_id)
        .map_err(|_| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTEGRITY_FAILURE",
                "Rich presentation is unavailable",
            )
        })?
        .ok_or_else(|| {
            presentation_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Rich presentation is unavailable",
            )
        })?;

    let record = stored.presentation;
    let bytes = stored.canonical_document;
    let document: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Rich presentation is unavailable",
        )
    })?;
    if !document.is_object()
        || !rich_presentation_response_binding_is_valid(
            &record,
            workspace_id,
            presentation_id,
            &bytes,
            &document,
        )
    {
        return Err(presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Rich presentation is unavailable",
        ));
    }

    let response = RichPresentationDocumentResponse {
        workspace_id: record.workspace_id,
        conversation_id: record.conversation_id,
        message_id: record.message_id,
        presentation_id: record.presentation_id,
        schema_version: record.schema_version,
        renderer_contract_version: record.renderer_contract_version,
        semantic_content_digest: record.semantic_content_digest,
        document_digest: record.document_digest,
        document_size_bytes: record.document_size_bytes,
        document,
    };
    let mut response = Json(response).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

fn rich_presentation_response_binding_is_valid(
    record: &RichPresentationRecord,
    workspace_id: &str,
    presentation_id: &str,
    bytes: &[u8],
    document: &serde_json::Value,
) -> bool {
    record.workspace_id == workspace_id
        && record.presentation_id == presentation_id
        && record.schema_version == 1
        && record.renderer_contract_version >= 1
        && record.version == 1
        && record.document_size_bytes > 0
        && record.document_size_bytes <= MAX_RICH_PRESENTATION_BYTES
        && record.document_size_bytes == bytes.len() as u64
        && record.document_ref.size_bytes == record.document_size_bytes
        && record.document_ref.digest == record.document_digest
        && record.document_digest == sha256_digest(bytes)
        && document["presentation_id"] == record.presentation_id
        && document["message_id"] == record.message_id
        && document["semantic_content_digest"] == record.semantic_content_digest
        && document["schema_version"] == record.schema_version
        && document["renderer_contract_version"] == record.renderer_contract_version
}

#[derive(Serialize)]
struct TaskProgressProjection {
    task_id: String,
    computed_at: String,
    last_activity_at: Option<String>,
    last_activity_source: Option<&'static str>,
    last_evidence_at: Option<String>,
    activity_summary: Option<String>,
    active_workstreams: Vec<TaskWorkstreamProjection>,
    blockers: Vec<serde_json::Value>,
    newest_artifact: Option<ArtifactVersionRef>,
}

#[derive(Serialize)]
struct TaskWorkstreamProjection {
    step_id: String,
    title: String,
    step_status: String,
    active_attempt_ids: Vec<String>,
    worker_labels: Vec<String>,
    last_activity_at: Option<String>,
}

#[derive(Serialize)]
struct ArtifactVersionRef {
    workspace_id: String,
    artifact_id: String,
    version: u64,
}

#[derive(Serialize)]
struct TaskPresentationSnapshot {
    workspace_id: String,
    task_id: String,
    computed_at: String,
    freshness: &'static str,
    items: Vec<PresentationItem>,
}

#[derive(Serialize)]
struct PresentationItem {
    item_key: String,
    kind: &'static str,
    payload_version: u32,
    source_refs: Vec<PresentationSourceRef>,
    occurred_at: Option<String>,
    order_key: String,
    status: &'static str,
    label: Option<String>,
    payload: serde_json::Value,
    freshness: &'static str,
}

#[derive(Serialize)]
struct PresentationSourceRef {
    kind: &'static str,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
}

fn task_presentation_view(
    snapshot: TaskPresentationReadModel,
    workspace_id: String,
) -> Result<(TaskPresentationSnapshot, u64), Response> {
    if snapshot.steps_overflow {
        return Err(presentation_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Task has too many current Steps for one presentation snapshot",
        ));
    }
    if snapshot.artifacts_overflow {
        return Err(presentation_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Task has too many Artifacts for one presentation snapshot",
        ));
    }
    let origin_sequence = snapshot.origin_sequence;
    let task = snapshot.task;
    let task_id = task.task.task_id.clone();
    let mut items = Vec::with_capacity(1 + snapshot.steps.len() + snapshot.artifacts.len());
    items.push(PresentationItem {
        item_key: format!("task:{task_id}"),
        kind: "TASK_CARD",
        payload_version: 1,
        source_refs: vec![PresentationSourceRef {
            kind: "TASK",
            id: task_id.clone(),
            revision: Some(task.task.version.to_string()),
        }],
        occurred_at: Some(task.task.updated_at.clone()),
        order_key: format!("0:{task_id}"),
        status: task_presentation_status(&task.task.status),
        label: Some(presentation_label(
            &task.current_spec_revision.objective,
            512,
        )),
        payload: json!({
            "task_id": task_id,
            "objective": task.current_spec_revision.objective,
            "status": task.task.status,
        }),
        freshness: "CURRENT",
    });

    for step in snapshot.steps {
        items.push(PresentationItem {
            item_key: format!("step:{}", step.step_id),
            kind: "ACTIVITY",
            payload_version: 1,
            source_refs: vec![PresentationSourceRef {
                kind: "STEP",
                id: step.step_id.clone(),
                revision: Some(step.version.to_string()),
            }],
            occurred_at: Some(step.updated_at.clone()),
            order_key: format!("1:{}:{}", step.plan_revision, step.step_id),
            status: step_presentation_status(&step.status),
            label: Some(presentation_label(&step.title, 512)),
            payload: json!({
                "summary": step.title,
                "detail": format!("Step status: {}", step.status),
            }),
            freshness: "CURRENT",
        });
    }

    for source in snapshot.artifacts {
        let artifact = source.artifact;
        let version = source.version;
        if version.version > 9_007_199_254_740_991 {
            return Err(presentation_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INTEGRITY_FAILURE",
                "Task presentation contains an unsupported Artifact version",
            ));
        }
        let source_refs = vec![
            PresentationSourceRef {
                kind: "ARTIFACT_VERSION",
                id: artifact.artifact_id.clone(),
                revision: Some(version.version.to_string()),
            },
            PresentationSourceRef {
                kind: "RESOURCE_REVISION",
                id: version.resource_revision_id.clone(),
                revision: None,
            },
        ];
        items.push(PresentationItem {
            item_key: format!("artifact:{}:{}", artifact.artifact_id, version.version),
            kind: "ARTIFACT",
            payload_version: 1,
            source_refs,
            occurred_at: Some(version.created_at.clone()),
            order_key: format!("2:{}:{}", version.created_at, artifact.artifact_id),
            status: "UNKNOWN",
            label: Some(presentation_label(&artifact.display_name, 512)),
            payload: json!({
                "artifact_id": artifact.artifact_id,
                "version": version.version,
                "display_name": artifact.display_name,
                "artifact_kind": artifact.kind,
            }),
            freshness: "CURRENT",
        });
    }

    let computed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task presentation is unavailable",
            )
        })?;
    Ok((
        TaskPresentationSnapshot {
            workspace_id,
            task_id,
            computed_at,
            freshness: "CURRENT",
            items,
        },
        origin_sequence,
    ))
}

async fn get_task_presentation(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task presentation lookup is invalid",
        ));
    }

    let projection = tokio::task::spawn_blocking(move || {
        ensure_workspace_owner(&state, &workspace_id)?;
        let Some(snapshot) = state
            .store
            .get_task_presentation(&workspace_id, &task_id, &state.runtime_id)
            .map_err(|_| {
                presentation_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task presentation is unavailable",
                )
            })?
        else {
            return Err(presentation_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Task presentation is unavailable",
            ));
        };
        task_presentation_view(snapshot, workspace_id).map(|(projection, _)| projection)
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task presentation is unavailable",
        )
    })??;

    let mut response = Json(projection).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Returns a bounded progress projection from one persisted Task presentation read.
/// This endpoint does not sample process liveness, provider progress, or Environment
/// observations, so those source classes remain absent rather than inferred.
async fn get_task_progress(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&workspace_id) || !valid_task_query_id(&task_id) {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task progress lookup is invalid",
        ));
    }

    let projection = tokio::task::spawn_blocking(move || {
        ensure_workspace_owner(&state, &workspace_id)?;
        let Some(snapshot) = state
            .store
            .get_task_presentation(&workspace_id, &task_id, &state.runtime_id)
            .map_err(|_| {
                presentation_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Task progress is unavailable",
                )
            })?
        else {
            return Err(presentation_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Task progress is unavailable",
            ));
        };
        if snapshot.steps_overflow || snapshot.artifacts_overflow {
            return Err(presentation_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "INVALID_ARGUMENT",
                "Task progress source set exceeds the bounded projection limit",
            ));
        }
        project_task_progress(snapshot)
    })
    .await
    .map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Task progress request did not complete",
        )
    })??;

    let mut response = Json(projection).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

