//! Read-only, bounded Task presentation snapshots for the Operator.
//!
//! This module deliberately projects committed Task, Step, current Attempt, Evidence,
//! and Artifact records. It does not infer worker liveness, provider progress, progress
//! percentages, verification outcomes, or stream state. Mount [`routes`] from
//! `operator::build_operator_router` after adding
//! `#[path = "presentation_operator.rs"] mod presentation_operator;` alongside the
//! other Operator submodules.

#![allow(clippy::result_large_err)] // Handlers return full Axum Responses to preserve status, body, and headers.

use super::*;
use axum::body::Bytes;
use futures_util::stream;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use storage_core::{
    TaskPresentationActivityEvent, TaskPresentationReadModel, TaskPresentationReadStore,
    rich_presentation::{
        ConversationPresentationRead, MAX_CONVERSATION_PRESENTATION_BATCH,
        MAX_CONVERSATION_PRESENTATION_MESSAGES, MAX_RICH_PRESENTATION_BYTES,
        RichPresentationRecord, RichPresentationStore,
    },
};
use storage_sqlite::SqliteRichPresentationStore;

pub(super) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/v1/stream",
            post(subscribe_stream).layer(DefaultBodyLimit::max(
                operator_ipc::MAX_STREAM_SUBSCRIBE_BYTES,
            )),
        )
        .route(
            "/v1/conversations/{conversation_id}/presentation",
            get(get_conversation_presentation),
        )
        .route(
            "/v1/tasks/{task_id}/presentation",
            get(get_task_presentation),
        )
        .route("/v1/tasks/{task_id}/progress", get(get_task_progress))
        .route(
            "/v1/rich-presentations/{presentation_id}",
            get(get_rich_presentation),
        )
}

#[derive(Clone)]
pub(super) struct StreamApiState {
    pub(super) store: SqliteWorkspaceStore,
    pub(super) principal_id: String,
    pub(super) runtime_id: String,
    pub(super) local_incarnation_id: String,
    pub(super) runtime_inventory_revision: Arc<AtomicU64>,
    pub(super) stream_admission: Arc<tokio::sync::Semaphore>,
    pub(super) stream_shutdown: tokio::sync::watch::Receiver<bool>,
    #[cfg(test)]
    pub(super) task_stream_test_gate: Option<Arc<TaskStreamTestGate>>,
    #[cfg(test)]
    pub(super) task_stream_snapshot_test_gate: Option<Arc<TaskStreamTestGate>>,
}

#[cfg(test)]
pub(super) struct TaskStreamTestGate {
    pub(super) reached: tokio::sync::mpsc::UnboundedSender<()>,
    pub(super) release: tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

#[cfg(test)]
impl TaskStreamTestGate {
    async fn pause(&self) {
        let _ = self.reached.send(());
        if let Some(release) = self.release.lock().await.take() {
            let _ = release.await;
        }
    }
}

impl axum::extract::FromRef<ApiState> for StreamApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            runtime_inventory_revision: Arc::clone(&state.runtime_inventory_revision),
            stream_admission: Arc::clone(&state.stream_admission),
            stream_shutdown: state.stream_shutdown.clone(),
            #[cfg(test)]
            task_stream_test_gate: None,
            #[cfg(test)]
            task_stream_snapshot_test_gate: None,
        }
    }
}

/// Holds the stream admission permit together with this subscription's transient frame
/// receiver, so both live and die with the response body (001-T13).
struct StreamHold {
    _permit: tokio::sync::OwnedSemaphorePermit,
    transient: tokio::sync::broadcast::Receiver<crate::transient_frames::TransientFrame>,
}

const STREAM_PROJECTION_VERSION: u32 = 1;
const STREAM_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct StreamCursor {
    version: u32,
    workspace_id: String,
    origin_runtime_id: String,
    conversation_id: String,
    projection_version: u32,
    origin_sequence: u64,
    #[serde(default)]
    message_frontier: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ConversationBatchStreamCursor {
    version: u32,
    workspace_id: String,
    origin_runtime_id: String,
    filter_digest: String,
    projection_version: u32,
    origin_sequence: u64,
    message_frontiers: Vec<Option<String>>,
    projection_revisions: Vec<u64>,
    snapshot_complete: bool,
}

const MAX_BATCH_STREAM_CURSOR_BYTES: usize = 14 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct TaskStreamCursor {
    version: u32,
    workspace_id: String,
    origin_runtime_id: String,
    task_id: String,
    projection_version: u32,
    origin_sequence: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeInventoryStreamCursor {
    version: u32,
    workspace_id: String,
    runtime_id: String,
    runtime_incarnation_id: String,
    projection_version: u32,
    revision: u64,
}

#[derive(Serialize)]
struct RuntimeInventoryNotification<'a> {
    runtime_id: &'a str,
    change_kind: &'static str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StreamSubscribe {
    workspace_id: String,
    #[serde(default)]
    conversation_ids: Vec<String>,
    #[serde(default)]
    task_ids: Vec<String>,
    #[serde(default)]
    runtime_ids: Vec<String>,
    projection_types: Vec<String>,
    resume_cursor: Option<String>,
}

#[derive(Serialize)]
struct StreamReady<'a> {
    #[serde(rename = "type")]
    frame_type: &'static str,
    workspace_id: &'a str,
    projection_version: u32,
    cursor: String,
    max_frame_bytes: usize,
}

#[derive(Serialize)]
struct StreamResyncRequired<'a> {
    #[serde(rename = "type")]
    frame_type: &'static str,
    workspace_id: &'a str,
    reason: &'static str,
}

#[derive(Serialize)]
struct StreamProjection<'a, T: Serialize> {
    #[serde(rename = "type")]
    frame_type: &'static str,
    workspace_id: &'a str,
    projection_type: &'static str,
    projection_revision: u64,
    cursor: String,
    payload: &'a T,
}

#[derive(Serialize)]
struct TaskStreamPayload {
    #[serde(flatten)]
    snapshot: TaskPresentationSnapshot,
    origin_sequence: String,
}

#[derive(Serialize)]
struct ConversationProjectionUpsert<'a> {
    #[serde(rename = "type")]
    frame_type: &'static str,
    workspace_id: &'a str,
    projection_type: &'static str,
    projection_revision: u64,
    cursor: String,
    payload: ConversationProjectionUpsertPayload<'a>,
}

#[derive(Serialize)]
struct ConversationProjectionUpsertPayload<'a> {
    conversation_id: &'a str,
    stream_cursor: &'a str,
    origin_sequence: &'a str,
    item: &'a serde_json::Value,
}

pub(super) async fn subscribe_stream(
    State(state): State<StreamApiState>,
    headers: HeaderMap,
    Json(subscribe): Json<StreamSubscribe>,
) -> Result<Response, Response> {
    let selected = selected_workspace(&headers)?;
    if selected != subscribe.workspace_id {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Stream Workspace does not match the selected Workspace",
        ));
    }
    if valid_task_query_id(&selected)
        && subscribe.conversation_ids.is_empty()
        && subscribe.task_ids.is_empty()
        && subscribe.runtime_ids.len() == 1
        && subscribe.projection_types == ["runtime_inventory"]
        && valid_task_query_id(&subscribe.runtime_ids[0])
    {
        let runtime_id = subscribe.runtime_ids[0].clone();
        let resume_cursor = subscribe.resume_cursor.clone();
        return subscribe_runtime_inventory_stream(state, selected, runtime_id, resume_cursor)
            .await;
    }
    if valid_task_query_id(&selected)
        && subscribe.conversation_ids.is_empty()
        && subscribe.runtime_ids.is_empty()
        && subscribe.task_ids.len() == 1
        && subscribe.projection_types == ["task_presentation"]
        && valid_task_query_id(&subscribe.task_ids[0])
    {
        let task_id = subscribe.task_ids[0].clone();
        let resume_cursor = subscribe.resume_cursor.clone();
        return subscribe_task_stream(state, selected, task_id, resume_cursor).await;
    }
    if !valid_task_query_id(&selected)
        || subscribe.conversation_ids.is_empty()
        || subscribe.conversation_ids.len() > MAX_CONVERSATION_PRESENTATION_BATCH
        || !subscribe.task_ids.is_empty()
        || !subscribe.runtime_ids.is_empty()
        || subscribe.projection_types != ["conversation_presentation"]
    {
        return Err(presentation_error(
            StatusCode::NOT_IMPLEMENTED,
            "UNSUPPORTED_PROJECTION",
            "This local stream supports only Conversation, Task, or Runtime inventory projections",
        ));
    }
    let mut conversation_ids = subscribe.conversation_ids;
    if conversation_ids.iter().any(|id| !valid_task_query_id(id)) {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation stream filters are invalid",
        ));
    }
    conversation_ids.sort();
    if conversation_ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(presentation_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation stream filters are invalid",
        ));
    }
    if conversation_ids.len() > 1 {
        return subscribe_conversation_batch_stream(
            state,
            selected,
            conversation_ids,
            subscribe.resume_cursor,
        )
        .await;
    }
    let conversation_id = conversation_ids[0].clone();
    let stream_permit = Arc::clone(&state.stream_admission)
        .try_acquire_owned()
        .map_err(|_| {
            presentation_error(
                StatusCode::TOO_MANY_REQUESTS,
                "CAPACITY_EXCEEDED",
                "The local stream session limit has been reached",
            )
        })?;
    let stream_permit = StreamHold {
        _permit: stream_permit,
        transient: crate::transient_frames::transient_bus().subscribe(),
    };

    let snapshot = tokio::task::spawn_blocking({
        let store = state.store.clone();
        let principal_id = state.principal_id.clone();
        let runtime_id = state.runtime_id.clone();
        let workspace_id = selected.clone();
        let conversation_id = conversation_id.clone();
        move || {
            read_stream_conversation_snapshot(
                &store,
                &principal_id,
                &runtime_id,
                &workspace_id,
                &conversation_id,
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
    let snapshot_sequence = snapshot.origin_sequence.parse::<u64>().map_err(|_| {
        presentation_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTEGRITY_FAILURE",
            "Conversation stream snapshot is unavailable",
        )
    })?;
    let cursor = StreamCursor {
        version: 1,
        workspace_id: selected.clone(),
        origin_runtime_id: state.runtime_id.clone(),
        conversation_id: conversation_id.clone(),
        projection_version: STREAM_PROJECTION_VERSION,
        origin_sequence: snapshot_sequence,
        message_frontier: snapshot.stream_message_frontier.clone(),
    };
    let (resume_cursor, should_resync) = validate_resume_cursor(
        subscribe.resume_cursor.as_deref(),
        &selected,
        &state.runtime_id,
        &conversation_id,
        &state.store,
    )
    .await;
    let first_message_cursor = resume_cursor
        .as_ref()
        .and_then(|cursor| cursor.message_frontier.clone())
        .or_else(|| {
            should_resync
                .then(|| {
                    snapshot.items.last().and_then(|item| {
                        item.get("message")?
                            .get("message_id")?
                            .as_str()
                            .map(str::to_owned)
                    })
                })
                .flatten()
        })
        .or_else(|| snapshot.stream_message_frontier.clone());
    let mut emitted_cursor = if !should_resync {
        resume_cursor.clone().unwrap_or(cursor)
    } else {
        cursor
    };
    if should_resync {
        emitted_cursor.message_frontier = first_message_cursor.clone();
    }
    let current_cursor = encode_stream_cursor(&emitted_cursor)?;

    let mut initial = Vec::with_capacity(3);
    initial.push(serialize_stream_frame(&StreamReady {
        frame_type: "stream.ready",
        workspace_id: &selected,
        projection_version: STREAM_PROJECTION_VERSION,
        cursor: current_cursor.clone(),
        max_frame_bytes: operator_ipc::MAX_STREAM_FRAME_BYTES,
    })?);
    if should_resync {
        initial.push(serialize_stream_frame(&StreamResyncRequired {
            frame_type: "stream.resync_required",
            workspace_id: &selected,
            reason: "resume_cursor_invalid_or_expired",
        })?);
    }
    initial.push(serialize_stream_frame(&StreamProjection {
        frame_type: "projection",
        workspace_id: &selected,
        projection_type: "conversation_presentation",
        projection_revision: snapshot.projection_revision,
        cursor: current_cursor,
        payload: &snapshot,
    })?);

    let shutdown = state.stream_shutdown.clone();
    let store = state.store;
    let principal_id = state.principal_id;
    let runtime_id = state.runtime_id;
    let workspace_id = selected;
    // Start polling from the frontier captured in the exact snapshot transaction.
    // In particular, never advance to a resume cursor newer than that snapshot: a
    // concurrent writer could otherwise be skipped between the two reads.
    let first_sequence = if !should_resync {
        resume_cursor
            .as_ref()
            .map_or(snapshot_sequence, |cursor| cursor.origin_sequence)
    } else {
        snapshot_sequence
    };
    let first_catch_up = resume_cursor.is_some() || should_resync;
    let initial = initial.into_iter();
    let next_poll_deadline = tokio::time::Instant::now() + STREAM_POLL_INTERVAL;
    let output = stream::unfold(
        (
            stream_permit,
            shutdown,
            store,
            principal_id,
            runtime_id,
            workspace_id,
            conversation_id,
            first_sequence,
            first_message_cursor,
            first_catch_up,
            initial,
            next_poll_deadline,
        ),
        move |(
            mut permit,
            mut shutdown,
            store,
            principal_id,
            runtime_id,
            workspace_id,
            conversation_id,
            mut sequence,
            mut message_cursor,
            mut catch_up,
            mut initial,
            mut next_poll_deadline,
        )| async move {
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
                        conversation_id,
                        sequence,
                        message_cursor,
                        catch_up,
                        initial,
                        next_poll_deadline,
                    ),
                ));
            }
            if catch_up {
                // Cursor validation precedes the lazy body stream. Recheck its
                // retained event range here so history archived in that window
                // produces an explicit resync instead of a silent cursor advance.
                let store_for_page = store.clone();
                let workspace_for_page = workspace_id.clone();
                let runtime_for_page = runtime_id.clone();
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
                    let snapshot_for_read = store.clone();
                    let workspace_for_read = workspace_id.clone();
                    let conversation_for_read = conversation_id.clone();
                    let principal_for_read = principal_id.clone();
                    let runtime_for_read = runtime_id.clone();
                    let latest = tokio::task::spawn_blocking(move || {
                        read_stream_conversation_snapshot(
                            &snapshot_for_read,
                            &principal_for_read,
                            &runtime_for_read,
                            &workspace_for_read,
                            &conversation_for_read,
                        )
                    })
                    .await;
                    let Ok(Ok(latest)) = latest else {
                        return None;
                    };
                    let Ok(next_sequence) = latest.origin_sequence.parse::<u64>() else {
                        return None;
                    };
                    let cursor = StreamCursor {
                        version: 1,
                        workspace_id: workspace_id.clone(),
                        origin_runtime_id: runtime_id.clone(),
                        conversation_id: conversation_id.clone(),
                        projection_version: STREAM_PROJECTION_VERSION,
                        origin_sequence: next_sequence,
                        message_frontier: message_cursor.clone(),
                    };
                    let Ok(cursor) = encode_stream_cursor(&cursor) else {
                        return None;
                    };
                    let Ok(resync) = serialize_stream_frame(&StreamResyncRequired {
                        frame_type: "stream.resync_required",
                        workspace_id: &workspace_id,
                        reason: "replay_history_gap",
                    }) else {
                        return None;
                    };
                    let Ok(projection) = serialize_stream_frame(&StreamProjection {
                        frame_type: "projection",
                        workspace_id: &workspace_id,
                        projection_type: "conversation_presentation",
                        projection_revision: latest.projection_revision,
                        cursor,
                        payload: &latest,
                    }) else {
                        return None;
                    };
                    sequence = next_sequence;
                    catch_up = latest.stream_message_frontier != message_cursor;
                    initial = vec![resync, projection].into_iter();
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
                            conversation_id,
                            sequence,
                            message_cursor,
                            catch_up,
                            initial,
                            next_poll_deadline,
                        ),
                    ));
                }
                let store_for_read = store.clone();
                let principal_for_read = principal_id.clone();
                let runtime_for_read = runtime_id.clone();
                let workspace_for_read = workspace_id.clone();
                let conversation_for_read = conversation_id.clone();
                let cursor_for_read = message_cursor.clone();
                let page = tokio::task::spawn_blocking(move || {
                    read_stream_conversation_page(
                        &store_for_read,
                        &principal_for_read,
                        &runtime_for_read,
                        &workspace_for_read,
                        &conversation_for_read,
                        cursor_for_read.as_deref(),
                    )
                })
                .await;
                let Ok(Ok(page)) = page else {
                    return None;
                };
                let page_frames = match serialize_conversation_stream_page(
                    &page,
                    &workspace_id,
                    &runtime_id,
                    &conversation_id,
                ) {
                    Ok(result) => result,
                    Err(_) => return None,
                };
                let Ok(next_sequence) = page.origin_sequence.parse::<u64>() else {
                    return None;
                };
                sequence = next_sequence;
                message_cursor = page_frames.message_frontier;
                catch_up = page_frames.has_more;
                initial = page_frames.frames.into_iter();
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
                        conversation_id,
                        sequence,
                        message_cursor,
                        catch_up,
                        initial,
                        next_poll_deadline,
                    ),
                ));
            }
            loop {
                // Wait until the persistent poll deadline, forwarding matching transient
                // frames (`turn.delta`, `turn.activity`, `turn.settled`) without resetting
                // the deadline so continuous transient traffic cannot starve durable SQLite
                // polling. On broadcast lag, force immediate SQLite reconciliation.
                let tick = tokio::time::sleep_until(next_poll_deadline);
                tokio::pin!(tick);
                loop {
                    tokio::select! {
                        _ = shutdown.changed() => return None,
                        _ = &mut tick => break,
                        received = permit.transient.recv() => match received {
                            Ok(frame) if frame.workspace_id == workspace_id
                                && frame.conversation_id == conversation_id =>
                            {
                                return Some((
                                    Ok(Bytes::from(frame.bytes)),
                                    (
                                        permit,
                                        shutdown,
                                        store,
                                        principal_id,
                                        runtime_id,
                                        workspace_id,
                                        conversation_id,
                                        sequence,
                                        message_cursor,
                                        catch_up,
                                        initial,
                                        next_poll_deadline,
                                    ),
                                ));
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                next_poll_deadline = tokio::time::Instant::now();
                                break;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                (&mut tick).await;
                                break;
                            }
                            _ => {}
                        },
                    }
                }
                if tokio::time::Instant::now() >= next_poll_deadline {
                    next_poll_deadline = tokio::time::Instant::now() + STREAM_POLL_INTERVAL;
                }
                let store_for_page = store.clone();
                let workspace_for_page = workspace_id.clone();
                let runtime_for_page = runtime_id.clone();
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
                    let snapshot_for_read = store.clone();
                    let workspace_for_read = workspace_id.clone();
                    let conversation_for_read = conversation_id.clone();
                    let principal_for_read = principal_id.clone();
                    let runtime_for_read = runtime_id.clone();
                    let latest = tokio::task::spawn_blocking(move || {
                        read_stream_conversation_snapshot(
                            &snapshot_for_read,
                            &principal_for_read,
                            &runtime_for_read,
                            &workspace_for_read,
                            &conversation_for_read,
                        )
                    })
                    .await;
                    let Ok(Ok(latest)) = latest else {
                        return None;
                    };
                    let Ok(next_sequence) = latest.origin_sequence.parse::<u64>() else {
                        return None;
                    };
                    let cursor = StreamCursor {
                        version: 1,
                        workspace_id: workspace_id.clone(),
                        origin_runtime_id: runtime_id.clone(),
                        conversation_id: conversation_id.clone(),
                        projection_version: STREAM_PROJECTION_VERSION,
                        origin_sequence: next_sequence,
                        message_frontier: message_cursor.clone(),
                    };
                    let Ok(cursor) = encode_stream_cursor(&cursor) else {
                        return None;
                    };
                    let resync = StreamResyncRequired {
                        frame_type: "stream.resync_required",
                        workspace_id: &workspace_id,
                        reason: "replay_history_gap",
                    };
                    let projection = StreamProjection {
                        frame_type: "projection",
                        workspace_id: &workspace_id,
                        projection_type: "conversation_presentation",
                        projection_revision: latest.projection_revision,
                        cursor: cursor.clone(),
                        payload: &latest,
                    };
                    let Ok(resync) = serialize_stream_frame(&resync) else {
                        return None;
                    };
                    let Ok(projection) = serialize_stream_frame(&projection) else {
                        return None;
                    };
                    sequence = next_sequence;
                    catch_up = latest.stream_message_frontier != message_cursor;
                    initial = vec![resync, projection].into_iter();
                    if let Some(frame) = initial.next() {
                        return Some((
                            Ok(Bytes::from(frame)),
                            (
                                permit,
                                shutdown,
                                store,
                                principal_id,
                                runtime_id,
                                workspace_id,
                                conversation_id,
                                sequence,
                                message_cursor,
                                catch_up,
                                initial,
                                next_poll_deadline,
                            ),
                        ));
                    }
                    continue;
                }
                if page.head_sequence > sequence {
                    let snapshot_for_read = store.clone();
                    let workspace_for_read = workspace_id.clone();
                    let conversation_for_read = conversation_id.clone();
                    let principal_for_read = principal_id.clone();
                    let runtime_for_read = runtime_id.clone();
                    let cursor_for_read = message_cursor.clone();
                    let latest = tokio::task::spawn_blocking(move || {
                        read_stream_conversation_page(
                            &snapshot_for_read,
                            &principal_for_read,
                            &runtime_for_read,
                            &workspace_for_read,
                            &conversation_for_read,
                            cursor_for_read.as_deref(),
                        )
                    })
                    .await;
                    let Ok(Ok(latest)) = latest else {
                        return None;
                    };
                    let Ok(next_sequence) = latest.origin_sequence.parse::<u64>() else {
                        return None;
                    };
                    let page_frames = match serialize_conversation_stream_page(
                        &latest,
                        &workspace_id,
                        &runtime_id,
                        &conversation_id,
                    ) {
                        Ok(result) => result,
                        Err(_) => return None,
                    };
                    sequence = next_sequence;
                    message_cursor = page_frames.message_frontier;
                    catch_up = page_frames.has_more;
                    initial = page_frames.frames.into_iter();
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
                            conversation_id,
                            sequence,
                            message_cursor,
                            catch_up,
                            initial,
                            next_poll_deadline,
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

include!("presentation_operator_parts/part01.rs");
include!("presentation_operator_parts/part02.rs");
include!("presentation_operator_parts/part03.rs");
