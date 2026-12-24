//! Authenticated local Conversation catalog lifecycle and turn routes (submit, retry,
//! cancel). Submit commits the USER message, OPEN turn and dispatch intent atomically and
//! returns 202; native work (today the OpenCode v2.0.32 adapter path only) starts through
//! `AgentTurnCoordinator`, never directly from a handler. Without a supervisor the turn is
//! settled FAILED and the Operator reports the dependency as unavailable.
// Route handlers intentionally return full Axum Responses to preserve status, body, and headers.
#![allow(clippy::result_large_err)]

use super::*;
use storage_core::conversation::{
    CONVERSATION_ARCHIVED, CONVERSATION_DELETED, CONVERSATION_NOT_QUIESCENT,
    CONVERSATION_SESSION_ADMISSION_UNAVAILABLE, CONVERSATION_TURN_IN_PROGRESS, ConversationStatus, DeleteConversation,
    ConversationTurn, ConversationTurnStatus, PresentationPreference, RenameConversation,
    RuntimeExecutionFence, SetConversationArchived, TurnCommand, request_payload_value,
};
use storage_core::{
    AgentSessionRecord, AgentSessionStore, CommittedConversation, CommittedConversationFirstTurn,
    ConversationContextAdmission, ConversationHistoryStore, ConversationMessageRecord,
    ConversationRecord, ConversationSearchStore, ConversationStore, ConversationTurnReceipt, ConversationTurnStore,
    CreateConversationCommit, CreateConversationTurnCommit, CreateConversationWithFirstTurnCommit,
    EventDraft, SetConversationAgentBinding, WorkspaceCreateRequest,
};
use storage_sqlite::SqliteConversationStore;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    workspace_id: String,
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateConversationFirstTurnBody {
    workspace_id: String,
    title: Option<String>,
    content: Vec<ConversationTurnContentBlock>,
    #[serde(default)]
    resource_refs: Vec<ConversationTurnResourceRef>,
    agent_binding_id: String,
    #[serde(default)]
    presentation_preference: Option<String>,
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct ConversationFirstTurnAdmission {
    conversation: ConversationRecord,
    turn: ConversationTurnReceipt,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetConversationAgentBindingBody {
    agent_binding_id: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameConversationBody {
    /// Contract shape is `{ "title": string or null }`. `null` is accepted and then
    /// refused: a durable Conversation title is never empty, so V1 has no un-rename.
    title: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    cursor: Option<String>,
    limit: Option<usize>,
    /// `ACTIVE` (default) or `ARCHIVED` (014 contract row 14).
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitConversationTurnBody {
    content: Vec<ConversationTurnContentBlock>,
    #[serde(default)]
    resource_refs: Vec<ConversationTurnResourceRef>,
    #[serde(default)]
    agent_binding_id: Option<String>,
    #[serde(default)]
    presentation_preference: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum ConversationTurnContentBlock {
    #[serde(rename = "TEXT")]
    Text { text: String },
    #[serde(rename = "RESOURCE")]
    Resource {
        resource_ref: ConversationTurnResourceRef,
        #[serde(default)]
        display_name: Option<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConversationTurnResourceRef {
    workspace_id: String,
    resource_id: String,
    #[serde(default)]
    revision_id: Option<String>,
}

#[derive(Serialize)]
struct ConversationListResponse {
    items: Vec<ConversationRecord>,
    next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    version: u8,
    workspace_id: String,
    created_at: String,
    conversation_id: String,
}

#[derive(Clone)]
struct ConversationApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    supervisor: Option<Arc<crate::agents::AgentSessionSupervisor>>,
}

impl FromRef<ApiState> for ConversationApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            // The Operator's single process-lifetime supervisor, never a new one: the
            // Stop registry must be the same map the admitted turn registered into.
            supervisor: Some(Arc::clone(&state.supervisor)),
        }
    }
}

pub(super) fn routes() -> Router<ApiState> {
    routes_with_state::<ApiState>()
}

fn routes_with_state<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    ConversationApiState: FromRef<S>,
{
    Router::new()
        .route(
            "/v1/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route(
            "/v1/conversations/first-turn",
            post(create_conversation_with_first_turn),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns",
            post(submit_conversation_turn),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns/{turn_id}/activity",
            get(list_conversation_turn_activity),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns/{turn_id}/context-used",
            get(get_conversation_turn_context_used),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns/{turn_id}/permissions",
            get(list_live_conversation_turn_permissions),
        )
        .route(
            "/v1/conversation-permissions",
            get(list_workspace_live_conversation_permissions),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns/{turn_id}/permissions/{prompt_token}/reply",
            post(reply_live_conversation_turn_permission),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns/{turn_id}/retry",
            post(retry_conversation_turn),
        )
        .route(
            "/v1/conversations/{conversation_id}/turns/{turn_id}/cancel",
            post(cancel_conversation_turn),
        )
        .route(
            "/v1/conversations/{conversation_id}/agent-binding",
            axum::routing::patch(set_conversation_agent_binding),
        )
        .route(
            "/v1/conversations/{conversation_id}/archive",
            post(archive_conversation),
        )
        .route(
            "/v1/conversations/{conversation_id}/unarchive",
            post(unarchive_conversation),
        )
        .route("/v1/conversations/search", get(search_conversations))
        .route(
            "/v1/conversations/{conversation_id}",
            get(get_conversation).patch(rename_conversation).delete(delete_conversation),
        )
}

#[cfg(test)]
pub(super) fn test_router(
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
) -> Router {
    let local_incarnation_id = ensure_test_local_runtime_ready(&store, &runtime_id);
    routes_with_state::<ConversationApiState>()
        .route_layer(middleware::from_fn(authenticate))
        .with_state(ConversationApiState {
            store,
            principal_id,
            runtime_id,
            local_incarnation_id,
            supervisor: None,
        })
}

#[cfg(test)]
fn ensure_test_local_runtime_ready(store: &SqliteWorkspaceStore, runtime_id: &str) -> String {
    use sha2::Digest;
    use storage_core::{
        DeviceIdentityRecord, RuntimeIncarnationLocalObservationRecord, RuntimeIncarnationRecord,
        RuntimeIncarnationStateUpdate, RuntimeLifecycleStore, RuntimeRecord,
    };

    const NOW: &str = "2026-10-15T12:00:00.000000000Z";
    let incarnation_id = format!("{runtime_id}-test-incarnation");
    if store
        .read_local_lifecycle_snapshot(runtime_id, &incarnation_id)
        .expect("read test Runtime lifecycle")
        .is_none()
    {
        let public_key: [u8; 32] = sha2::Sha256::digest(runtime_id.as_bytes()).into();
        let device_id = format!(
            "ed25519-sha256:{}",
            hex::encode(sha2::Sha256::digest(public_key))
        );
        let registered = store
            .register_local_incarnation(
                RuntimeRecord {
                    runtime_id: runtime_id.to_owned(),
                    device_identity: DeviceIdentityRecord {
                        device_id,
                        public_key: format!("ed25519:{}", hex::encode(public_key)),
                        key_version: 1,
                        issued_at: NOW.to_owned(),
                        display_name: None,
                    },
                    runtime_version: "0.1.0-test".to_owned(),
                    platform: std::env::consts::OS.to_owned(),
                    architecture: std::env::consts::ARCH.to_owned(),
                    roles: vec!["OPERATOR_ENDPOINT".to_owned()],
                    trust_zone: "PERSONAL_DEVICE".to_owned(),
                    availability: "RECOVERING".to_owned(),
                    startup_policy: "MANUAL".to_owned(),
                    current_incarnation_id: incarnation_id.clone(),
                    resource_capacity: serde_json::json!({"sampled_at": NOW}),
                    last_seen: NOW.to_owned(),
                },
                RuntimeIncarnationRecord {
                    runtime_incarnation_id: incarnation_id.clone(),
                    runtime_id: runtime_id.to_owned(),
                    process_started_at: NOW.to_owned(),
                    litecowork_version: "0.1.0-test".to_owned(),
                    recovered_from_unclean_shutdown: false,
                    recovery_state: "RECOVERING".to_owned(),
                    ready_at: None,
                    stopped_at: None,
                    version: 1,
                },
                RuntimeIncarnationLocalObservationRecord {
                    runtime_incarnation_id: incarnation_id.clone(),
                    os_boot_id: Some("test-boot".to_owned()),
                    observed_at: NOW.to_owned(),
                },
            )
            .expect("register test daemon Runtime");
        store
            .transition_local_incarnation(RuntimeIncarnationStateUpdate {
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: incarnation_id.clone(),
                expected_version: registered.version,
                recovery_state: "READY".to_owned(),
                availability: "ONLINE".to_owned(),
                observed_at: NOW.to_owned(),
                stopped_at: None,
            })
            .expect("mark test daemon Runtime READY");
    }
    incarnation_id
}

#[cfg(test)]
pub(super) fn test_router_with_supervisor(
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    supervisor: Arc<crate::agents::AgentSessionSupervisor>,
) -> Router {
    routes_with_state::<ConversationApiState>()
        .route_layer(middleware::from_fn(authenticate))
        .with_state(ConversationApiState {
            store,
            principal_id,
            runtime_id,
            local_incarnation_id,
            supervisor: Some(supervisor),
        })
}

async fn create_conversation(
    State(state): State<ConversationApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if body.workspace_id != workspace_id {
        return Err(error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let title = body.title.map(|title| title.trim().to_owned());
    if title.as_ref().is_some_and(|value| {
        value.is_empty() || value.chars().count() > 160 || value.chars().any(char::is_control)
    }) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation title must contain 1 to 160 printable characters",
        ));
    }
    let request_id = idempotency_key(&headers)?;
    let conversation_id = new_id("con").map_err(|_| internal())?;
    let correlation_id = new_id("cor").map_err(|_| internal())?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let conversation = ConversationRecord {
        conversation_id: conversation_id.clone(),
        workspace_id: workspace_id.clone(),
        title: title.clone(),
        active_agent_binding_id: None,
        version: 1,
        created_at: context.recorded_at.clone(),
    };
    let commit = CreateConversationCommit {
        request: WorkspaceCreateRequest {
            principal_id: state.principal_id.clone(),
            request_id: request_id.to_owned(),
            request_payload: request_payload_value(&workspace_id, title.as_deref()),
        },
        conversation,
        event: storage_core::EventDraft {
            event_id: context.event_id,
            workspace_id,
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id.clone(),
            origin_runtime_id: context.origin_runtime_id,
            entity_revision: 1,
            hlc_timestamp: context.hlc_timestamp,
            correlation_id: context.correlation_id,
            causation_id: context.causation_id,
            schema_version: 1,
            event_type: "conversation.created.v1".to_owned(),
            payload: json!({"conversation_id": conversation_id, "created_by":{"kind":"USER","principal_id":state.principal_id}}),
            recorded_at: context.recorded_at,
        },
    };
    // Conversation creation writes a content-addressed aggregate blob and waits for the
    // serialized SQLite writer. Keep that blocking persistence work off the Tokio
    // reactor, as the read routes and the other storage-backed write routes do.
    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).create_conversation(commit)
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    let correlation =
        header::HeaderValue::from_str(&committed.event.correlation_id).map_err(|_| internal())?;
    let mut response = (StatusCode::CREATED, Json(committed.conversation)).into_response();
    response.headers_mut().insert(
        header::HeaderName::from_static("x-correlation-id"),
        correlation,
    );
    Ok(response)
}

/// Creates the Conversation and admits its first user turn in one owner transaction.
/// The durable receipt is keyed by the exact user request, so a lost acknowledgement
/// can be retried without creating a title-only Conversation or a duplicate turn.
async fn create_conversation_with_first_turn(
    State(state): State<ConversationApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateConversationFirstTurnBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if body.workspace_id != workspace_id {
        return Err(error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)?;
    let title = body.title.as_ref().map(|value| value.trim().to_owned());
    if title.as_ref().is_some_and(|value| {
        value.is_empty() || value.chars().count() > 160 || value.chars().any(char::is_control)
    }) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation title must contain 1 to 160 printable characters",
        ));
    }
    let turn_body = SubmitConversationTurnBody {
        content: body.content,
        resource_refs: body.resource_refs,
        agent_binding_id: Some(body.agent_binding_id.clone()),
        presentation_preference: body.presentation_preference.clone(),
    };
    validate_turn_request(&turn_body, &workspace_id)?;
    let presentation_preference =
        parse_presentation_preference(turn_body.presentation_preference.as_deref())?;
    check_turn_resources(&state, &workspace_id, &turn_body).await?;

    // The UI sends the exact binding displayed in its selector, including the
    // Workspace default. Pinning it makes ambiguous replay immune to a later
    // default change. SQLite rechecks enabled and lead-eligible facts atomically.
    let workspace = state
        .store
        .get_workspace(&workspace_id)
        .map_err(|_| internal())?
        .ok_or_else(not_found)?;
    if workspace.owner_principal_id != state.principal_id || workspace.status != "ACTIVE" {
        return Err(not_found());
    }
    let selected_binding = turn_body
        .agent_binding_id
        .clone()
        .filter(|value| valid_task_query_id(value))
        .ok_or_else(agent_unavailable)?;

    let request_id = idempotency_key(&headers)?;
    let principal_id = state.principal_id.clone();
    let conversation_id =
        idempotent_id("con", &principal_id, &request_id, "conversation-first-turn");
    let message_id = idempotent_id(
        "msg",
        &principal_id,
        &request_id,
        "conversation-first-turn-message",
    );
    let turn_id = idempotent_id(
        "turn",
        &principal_id,
        &request_id,
        "conversation-first-turn",
    );
    let correlation_id =
        idempotent_id("cor", &principal_id, &request_id, "conversation-first-turn");
    let request_payload = json!({
        "operation": "conversation.create_first_turn.v1",
        "workspace_id": workspace_id,
        "title": title,
        "content": turn_body.content,
        "resource_refs": turn_body.resource_refs,
        "requested_agent_binding_id": turn_body.agent_binding_id,
        "presentation_preference": serde_json::to_value(presentation_preference)
            .map_err(|_| invalid_turn_request())?,
    });
    let content = request_payload
        .get("content")
        .cloned()
        .ok_or_else(invalid_turn_request)?;
    let resource_refs = request_payload
        .get("resource_refs")
        .cloned()
        .ok_or_else(invalid_turn_request)?;
    let title = request_payload
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let content_digest = canonical_digest(&content)?;
    let author = json!({"kind":"USER","principal_id":principal_id});
    let created = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let message_created =
        event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let turn_created = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let conversation = ConversationRecord {
        conversation_id: conversation_id.clone(),
        workspace_id: workspace_id.clone(),
        title,
        active_agent_binding_id: Some(selected_binding.clone()),
        version: 1,
        created_at: created.recorded_at.clone(),
    };
    let message = ConversationMessageRecord {
        message_id: message_id.clone(),
        conversation_id: conversation_id.clone(),
        author: author.clone(),
        role: "USER".to_owned(),
        agent_session_id: None,
        agent_binding_id: None,
        turn_id: Some(turn_id.clone()),
        content,
        resource_refs: resource_refs.clone(),
        source_channel_ref: None,
        created_at: created.recorded_at.clone(),
    };
    let turn = ConversationTurn {
        turn_id: turn_id.clone(),
        conversation_id: conversation_id.clone(),
        user_message_id: message_id.clone(),
        agent_session_id: None,
        status: ConversationTurnStatus::Open,
        retry_ordinal: 0,
        presentation_preference,
        created_at: created.recorded_at.clone(),
        settled_at: None,
        version: 1,
    };
    let admission_content = request_payload
        .get("content")
        .cloned()
        .unwrap_or(Value::Null);
    let context_admission = build_turn_context_admission(
        &state,
        &workspace_id,
        &conversation_id,
        &turn_id,
        &admission_content,
        &turn_body,
        &created.recorded_at,
    )
    .await?;
    let commit = CreateConversationWithFirstTurnCommit {
        request: WorkspaceCreateRequest {
            principal_id: principal_id.clone(),
            request_id: request_id.clone(),
            request_payload,
        },
        principal_id: principal_id.clone(),
        workspace_id: workspace_id.clone(),
        runtime_fence: RuntimeExecutionFence {
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        },
        conversation,
        conversation_event: EventDraft {
            event_id: created.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id.clone(),
            origin_runtime_id: created.origin_runtime_id,
            entity_revision: 1,
            hlc_timestamp: created.hlc_timestamp,
            correlation_id: created.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.created.v1".to_owned(),
            payload: json!({"conversation_id":conversation_id,"created_by":{"kind":"USER","principal_id":principal_id}}),
            recorded_at: created.recorded_at,
        },
        message,
        turn,
        message_event: EventDraft {
            event_id: message_created.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id.clone(),
            origin_runtime_id: message_created.origin_runtime_id,
            entity_revision: 2,
            hlc_timestamp: message_created.hlc_timestamp,
            correlation_id: message_created.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.message.added.v1".to_owned(),
            payload: json!({
                "message_id": message_id,
                "conversation_id": conversation_id,
                "author": author,
                "content_digest": content_digest,
                "resource_refs": resource_refs,
            }),
            recorded_at: message_created.recorded_at,
        },
        turn_event: EventDraft {
            event_id: turn_created.event_id,
            workspace_id: workspace_id.clone(),
            entity_type: "ConversationTurn".to_owned(),
            entity_id: turn_id.clone(),
            origin_runtime_id: turn_created.origin_runtime_id,
            entity_revision: 1,
            hlc_timestamp: turn_created.hlc_timestamp,
            correlation_id: turn_created.correlation_id,
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.turn.created.v2".to_owned(),
            payload: json!({
                "turn_id": turn_id,
                "conversation_id": conversation_id,
                "user_message_id": message_id,
                "agent_binding_id": selected_binding,
                "aggregate_version": 1,
                "presentation_preference": serde_json::to_value(presentation_preference)
                    .map_err(|_| invalid_turn_request())?,
            }),
            recorded_at: turn_created.recorded_at,
        },
    };
    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || {
        let adapter = SqliteConversationStore::new(store);
        match context_admission {
            Some(admission) => {
                adapter.create_conversation_with_first_turn_with_context(commit, Some(admission))
            }
            None => adapter.create_conversation_with_first_turn(commit),
        }
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;

    if let Some(supervisor) = state.supervisor.as_ref() {
        crate::agents::turn_coordinator::AgentTurnCoordinator::new(supervisor.clone())
            .dispatch_admitted_turn(
                &state.local_incarnation_id,
                &principal_id,
                &workspace_id,
                &committed.conversation.conversation_id,
                committed.turn.clone(),
                &correlation_id,
            );
        let admission = first_turn_response(&committed, correlation_id.clone());
        let correlation = header::HeaderValue::from_str(&correlation_id).map_err(|_| internal())?;
        let mut response = (StatusCode::ACCEPTED, Json(admission)).into_response();
        response.headers_mut().insert(
            header::HeaderName::from_static("x-correlation-id"),
            correlation,
        );
        return Ok(response);
    }

    settle_unavailable_first_turn(
        &state,
        &committed,
        &workspace_id,
        &principal_id,
        &correlation_id,
    )
    .await?;
    Err(turn_admission_unavailable())
}

fn first_turn_response(
    committed: &CommittedConversationFirstTurn,
    correlation_id: String,
) -> ConversationFirstTurnAdmission {
    ConversationFirstTurnAdmission {
        conversation: committed.conversation.clone(),
        turn: ConversationTurnReceipt {
            turn_id: committed.turn.turn_id.clone(),
            conversation_id: committed.turn.conversation_id.clone(),
            user_message_id: committed.turn.user_message_id.clone(),
            status: committed.turn.status,
            accepted_at: committed.turn.created_at.clone(),
            correlation_id,
            presentation_preference: committed.turn.presentation_preference,
        },
    }
}

async fn settle_unavailable_first_turn(
    state: &ConversationApiState,
    committed: &CommittedConversationFirstTurn,
    workspace_id: &str,
    principal_id: &str,
    correlation_id: &str,
) -> Result<(), Response> {
    let store = state.store.clone();
    let lookup_workspace = workspace_id.to_owned();
    let lookup_conversation = committed.conversation.conversation_id.clone();
    let lookup_turn = committed.turn.turn_id.clone();
    let current = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(store).get_conversation_turn(
            &lookup_workspace,
            &lookup_conversation,
            &lookup_turn,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?
    .ok_or_else(not_found)?;
    if current.status == ConversationTurnStatus::Failed {
        return Ok(());
    }
    if current.status != ConversationTurnStatus::Open {
        return Ok(());
    }
    let expected_turn_revision = current.version.checked_add(1).ok_or_else(internal)?;
    let settled_context =
        event_context(&state.runtime_id, correlation_id).map_err(|_| internal())?;
    let settled_at = settled_context.recorded_at.clone();
    let event = EventDraft {
        event_id: settled_context.event_id,
        workspace_id: workspace_id.to_owned(),
        entity_type: "ConversationTurn".to_owned(),
        entity_id: current.turn_id.clone(),
        origin_runtime_id: settled_context.origin_runtime_id,
        entity_revision: expected_turn_revision,
        hlc_timestamp: settled_context.hlc_timestamp,
        correlation_id: settled_context.correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "conversation.turn.settled.v1".to_owned(),
        payload: json!({
            "turn_id": current.turn_id,
            "from": "OPEN",
            "to": "FAILED",
            "reason_code": CONVERSATION_SESSION_ADMISSION_UNAVAILABLE,
            "aggregate_version": expected_turn_revision,
        }),
        recorded_at: settled_context.recorded_at,
    };
    match run_turn_transition(
        state.store.clone(),
        principal_id.to_owned(),
        workspace_id.to_owned(),
        current.conversation_id,
        current.turn_id,
        current.version,
        TurnCommand::Fail { settled_at },
        event,
        None,
    )
    .await
    {
        Ok(turn) if turn.status == ConversationTurnStatus::Failed => Ok(()),
        Err(StoreError::Conflict { .. }) => Ok(()),
        Ok(_) => Err(settlement_inconsistent()),
        Err(_) => Err(turn_settlement_failed()),
    }
}

async fn set_conversation_agent_binding(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SetConversationAgentBindingBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&conversation_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation ID is invalid",
        ));
    }
    let agent_binding_id = match body.agent_binding_id {
        Value::Null => None,
        Value::String(binding_id) if valid_task_query_id(&binding_id) => Some(binding_id),
        _ => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Conversation AgentBinding selection is invalid",
            ));
        }
    };
    let expected_version = super::parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let request_payload = json!({
        "operation": "conversation.agent_binding.set.v1",
        "workspace_id": workspace_id,
        "conversation_id": conversation_id,
        "expected_version": expected_version,
        "agent_binding_id": agent_binding_id,
    });
    let correlation_id = idempotent_id(
        "cor",
        &state.principal_id,
        &request_id,
        "conversation-agent-binding",
    );
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let commit = SetConversationAgentBinding {
        request: WorkspaceCreateRequest {
            principal_id: state.principal_id.clone(),
            request_id,
            request_payload,
        },
        principal_id: state.principal_id.clone(),
        workspace_id: workspace_id.clone(),
        conversation_id: conversation_id.clone(),
        expected_version,
        agent_binding_id,
        event: EventDraft {
            event_id: context.event_id,
            workspace_id,
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id,
            origin_runtime_id: context.origin_runtime_id,
            entity_revision: expected_version.checked_add(1).ok_or_else(internal)?,
            hlc_timestamp: context.hlc_timestamp,
            correlation_id: context.correlation_id,
            causation_id: context.causation_id,
            schema_version: 1,
            event_type: "conversation.agent_binding.changed.v1".to_owned(),
            payload: json!({}),
            recorded_at: context.recorded_at,
        },
    };
    let committed = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(state.store.clone())
            .set_conversation_agent_binding_idempotent(commit)
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    let correlation =
        header::HeaderValue::from_str(&committed.event.correlation_id).map_err(|_| internal())?;
    let mut response = Json(committed.conversation).into_response();
    response.headers_mut().insert(
        header::HeaderName::from_static("x-correlation-id"),
        correlation,
    );
    Ok(response)
}

async fn get_conversation(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ConversationRecord>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&conversation_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation ID is invalid",
        ));
    }
    let record = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(state.store.clone()).get_conversation(
            &state.principal_id,
            &workspace_id,
            &conversation_id,
        )
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_store_error)?;
    record.map(Json).ok_or_else(not_found)
}

/// `PATCH /v1/conversations/{conversation_id}` (014 contract row 16): version-fenced,
/// idempotent rename. The committed event carries `title_digest` only, never the title.
async fn rename_conversation(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<RenameConversationBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&conversation_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation ID is invalid",
        ));
    }
    let title = match body.title {
        Value::String(title) => title.trim().to_owned(),
        // The contract shape admits `null`; a Conversation title is never empty, so
        // clearing it is refused rather than silently accepted as a no-op.
        Value::Null => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "A Conversation title cannot be cleared",
            ));
        }
        _ => return Err(invalid_conversation_title()),
    };
    if title.is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control) {
        return Err(invalid_conversation_title());
    }
    let expected_version = super::parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let request_payload = json!({
        "operation": "conversation.rename.v1",
        "workspace_id": workspace_id,
        "conversation_id": conversation_id,
        "expected_version": expected_version,
        "title": title,
    });
    let correlation_id = idempotent_id(
        "cor",
        &state.principal_id,
        &request_id,
        "conversation-rename",
    );
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let commit = RenameConversation {
        request: WorkspaceCreateRequest {
            principal_id: state.principal_id.clone(),
            request_id,
            request_payload,
        },
        principal_id: state.principal_id.clone(),
        workspace_id: workspace_id.clone(),
        conversation_id: conversation_id.clone(),
        expected_version,
        title,
        event: EventDraft {
            event_id: context.event_id,
            workspace_id,
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id,
            origin_runtime_id: context.origin_runtime_id,
            entity_revision: expected_version.checked_add(1).ok_or_else(internal)?,
            hlc_timestamp: context.hlc_timestamp,
            correlation_id: context.correlation_id,
            causation_id: context.causation_id,
            schema_version: 1,
            event_type: "conversation.renamed.v1".to_owned(),
            payload: json!({}),
            recorded_at: context.recorded_at,
        },
    };
    let committed = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(state.store.clone()).rename_conversation(commit)
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_history_store_error)?;
    conversation_history_response(committed)
}

/// `POST /v1/conversations/{conversation_id}/archive` (014 contract row 17).
async fn archive_conversation(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    set_conversation_archived_state(state, conversation_id, headers, true).await
}

/// `POST /v1/conversations/{conversation_id}/unarchive` (014 contract row 18).
async fn unarchive_conversation(
    State(state): State<ConversationApiState>,
    Path(conversation_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    set_conversation_archived_state(state, conversation_id, headers, false).await
}

/// Version-fenced, idempotent archive or unarchive of one Conversation. Archiving is
/// refused while a turn is still nonterminal, and only the storage transaction decides
/// that so the check cannot race a concurrent turn.
async fn set_conversation_archived_state(
    state: ConversationApiState,
    conversation_id: String,
    headers: HeaderMap,
    archived: bool,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if !valid_task_query_id(&conversation_id) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Conversation ID is invalid",
        ));
    }
    let expected_version = super::parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let operation = if archived {
        "conversation.archive.v1"
    } else {
        "conversation.unarchive.v1"
    };
    let event_type = if archived {
        "conversation.archived.v1"
    } else {
        "conversation.unarchived.v1"
    };
    let request_payload = json!({
        "operation": operation,
        "workspace_id": workspace_id,
        "conversation_id": conversation_id,
        "expected_version": expected_version,
    });
    let correlation_id = idempotent_id(
        "cor",
        &state.principal_id,
        &request_id,
        "conversation-archive",
    );
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| internal())?;
    let commit = SetConversationArchived {
        request: WorkspaceCreateRequest {
            principal_id: state.principal_id.clone(),
            request_id,
            request_payload,
        },
        principal_id: state.principal_id.clone(),
        workspace_id: workspace_id.clone(),
        conversation_id: conversation_id.clone(),
        expected_version,
        archived,
        event: EventDraft {
            event_id: context.event_id,
            workspace_id,
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id,
            origin_runtime_id: context.origin_runtime_id,
            entity_revision: expected_version.checked_add(1).ok_or_else(internal)?,
            hlc_timestamp: context.hlc_timestamp,
            correlation_id: context.correlation_id,
            causation_id: context.causation_id,
            schema_version: 1,
            event_type: event_type.to_owned(),
            payload: json!({}),
            recorded_at: context.recorded_at,
        },
    };
    let committed = tokio::task::spawn_blocking(move || {
        SqliteConversationStore::new(state.store.clone()).set_conversation_archived(commit)
    })
    .await
    .map_err(|_| internal())?
    .map_err(map_history_store_error)?;
    conversation_history_response(committed)
}


include!("conversation_operator_parts/part01.rs");
include!("conversation_operator_parts/part02.rs");
