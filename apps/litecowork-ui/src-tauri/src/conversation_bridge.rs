use super::*;
use std::io::Read;

const MAX_CONVERSATION_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONVERSATION_CURSOR_BYTES: usize = 2048;

fn conversation_create_journal(
    app: &AppHandle,
) -> Result<super::conversation_create_journal::ConversationCreateJournal, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "LiteCowork application data directory is unavailable".to_owned())?;
    Ok(super::conversation_create_journal::ConversationCreateJournal::new(app_data_dir))
}

fn valid_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn conversation_list_limit(value: Option<u16>) -> Result<u16, String> {
    let limit = value.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err("Conversation list limit is invalid".to_owned());
    }
    Ok(limit)
}

fn valid_conversation_turn_receipt(
    value: &serde_json::Value,
    conversation_id: &str,
    expected_preference: &str,
) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 7
        && [
            "turn_id",
            "conversation_id",
            "user_message_id",
            "status",
            "accepted_at",
            "correlation_id",
            "presentation_preference",
        ]
        .iter()
        .all(|field| object.contains_key(*field))
        && value
            .get("conversation_id")
            .and_then(serde_json::Value::as_str)
            == Some(conversation_id)
        && value
            .get("turn_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_id)
        && value
            .get("user_message_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_id)
        && value
            .get("status")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|status| {
                matches!(
                    status,
                    "OPEN"
                        | "RUNNING"
                        | "WAITING_USER"
                        | "WAITING_DEPENDENCY"
                        | "CANCEL_REQUESTED"
                        | "COMPLETED"
                        | "FAILED"
                        | "CANCELLED"
                )
            })
        && value
            .get("accepted_at")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|timestamp| {
                !timestamp.is_empty()
                    && timestamp.len() <= 64
                    && !timestamp.chars().any(char::is_control)
            })
        && value
            .get("correlation_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_id)
        && value
            .get("presentation_preference")
            .and_then(serde_json::Value::as_str)
            == Some(expected_preference)
        && matches!(expected_preference, "AUTO" | "SIMPLE" | "RICH")
}

fn definitive_precommit_turn_refusal(status: u16, value: &serde_json::Value) -> bool {
    let Some(error) = value.get("error").and_then(serde_json::Value::as_object) else {
        return false;
    };
    if error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .is_none()
        || error.get("retryable").and_then(serde_json::Value::as_bool) != Some(false)
        || !error
            .get("correlation_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_id)
    {
        return false;
    }
    let Some(code) = error.get("code").and_then(serde_json::Value::as_str) else {
        return false;
    };
    matches!(
        (status, code),
        (400, "INVALID_ARGUMENT" | "INVALID_RESOURCE_REF")
            | (409, "RESOURCE_STALE" | "CONVERSATION_TURN_IN_PROGRESS")
            | (
                422,
                "INVALID_RESOURCE_REF" | "AGENT_UNAVAILABLE" | "AGENT_NOT_LEAD_ELIGIBLE"
            )
    )
}

fn admitted_send_outcome(
    receipt: serde_json::Value,
    conversation_id: &str,
    presentation_preference: &str,
) -> Result<serde_json::Value, String> {
    if !valid_conversation_turn_receipt(&receipt, conversation_id, presentation_preference) {
        return Err("Local Runtime returned an invalid Conversation turn receipt".to_owned());
    }
    Ok(serde_json::json!({"kind": "ADMITTED", "receipt": receipt}))
}

fn read_send_response(response: LocalOperatorResponse) -> Result<serde_json::Value, String> {
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .take(MAX_CONVERSATION_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Local Conversation response could not be read".to_owned())?;
    if bytes.len() > MAX_CONVERSATION_RESPONSE_BYTES {
        return Err("Local Conversation response exceeds its size limit".to_owned());
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Local Runtime returned an unsupported Conversation response".to_owned())?;
    if !(200..300).contains(&status) {
        let message = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Local Conversation operation failed")
            .to_owned();
        if definitive_precommit_turn_refusal(status, &value) {
            let code = value
                .pointer("/error/code")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "Local Conversation refusal did not contain its code".to_owned())?;
            return Ok(serde_json::json!({
                "kind": "REFUSED",
                "status": status,
                "code": code,
                "message": message,
            }));
        }
        return Err(message);
    }
    Ok(value)
}

fn record_send_before_dispatch<T>(
    journal: &super::conversation_create_journal::ConversationCreateJournal,
    pending: super::conversation_create_journal::PendingConversationSend,
    dispatch: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    journal.record_send(pending)?;
    dispatch()
}

fn valid_cursor(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CONVERSATION_CURSOR_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_rich_presentation_response(
    value: &serde_json::Value,
    workspace_id: &str,
    conversation_id: &str,
    message_id: &str,
    presentation_id: &str,
    semantic_content_digest: &str,
) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 10
        && object.contains_key("workspace_id")
        && object.contains_key("conversation_id")
        && object.contains_key("message_id")
        && object.contains_key("presentation_id")
        && object.contains_key("schema_version")
        && object.contains_key("renderer_contract_version")
        && object.contains_key("semantic_content_digest")
        && object.contains_key("document_digest")
        && object.contains_key("document_size_bytes")
        && object.contains_key("document")
        && value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            == Some(workspace_id)
        && value
            .get("conversation_id")
            .and_then(serde_json::Value::as_str)
            == Some(conversation_id)
        && value.get("message_id").and_then(serde_json::Value::as_str) == Some(message_id)
        && value
            .get("presentation_id")
            .and_then(serde_json::Value::as_str)
            == Some(presentation_id)
        && value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            == Some(1)
        && value
            .get("renderer_contract_version")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|version| version >= 1)
        && value
            .get("semantic_content_digest")
            .and_then(serde_json::Value::as_str)
            == Some(semantic_content_digest)
        && value
            .get("document_digest")
            .and_then(serde_json::Value::as_str)
            .is_some_and(valid_digest)
        && value
            .get("document_size_bytes")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|size| (1..=1_048_576).contains(&size))
        && value
            .get("document")
            .is_some_and(serde_json::Value::is_object)
}

fn valid_native_permission_prompt(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let allowed_states = [
        "PENDING",
        "REPLYING",
        "ANSWERED",
        "OUTCOME_UNKNOWN",
        "SESSION_ENDED",
    ];
    let allowed_decisions = ["ALLOW_ONCE", "REJECT_SESSION_PENDING"];
    object.len() == 8
        && [
            "sequence",
            "prompt_token",
            "state",
            "action",
            "explanation",
            "resource_count",
            "resources",
            "decision",
        ]
        .iter()
        .all(|key| object.contains_key(*key))
        && value
            .get("sequence")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|seq| (1..=4096).contains(&seq))
        && value
            .get("prompt_token")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|token| {
                (32..=128).contains(&token.len())
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            })
        && value
            .get("state")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|state| allowed_states.contains(&state))
        && value
            .get("action")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| valid_permission_text(text, 128))
        && value.get("explanation").is_some_and(|text| {
            text.is_null()
                || text
                    .as_str()
                    .is_some_and(|value| valid_permission_text(value, 512))
        })
        && value
            .get("resource_count")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|count| count <= 64)
        && value
            .get("resources")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|resources| {
                resources.len() <= 16
                    && resources.iter().all(|resource| {
                        resource
                            .as_str()
                            .is_some_and(|text| valid_permission_text(text, 128))
                    })
            })
        && value.get("decision").is_some_and(|decision| {
            decision.is_null()
                || decision
                    .as_str()
                    .is_some_and(|value| allowed_decisions.contains(&value))
        })
}

fn valid_permission_text(value: &str, max_length: usize) -> bool {
    !value.is_empty() && value.len() <= max_length && !value.chars().any(char::is_control)
}

fn valid_conversation_permission_snapshot(
    value: &serde_json::Value,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 6
        && [
            "workspace_id",
            "conversation_id",
            "turn_id",
            "retry_ordinal",
            "sequence",
            "items",
        ]
        .iter()
        .all(|key| object.contains_key(*key))
        && value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            == Some(workspace_id)
        && value
            .get("conversation_id")
            .and_then(serde_json::Value::as_str)
            == Some(conversation_id)
        && value.get("turn_id").and_then(serde_json::Value::as_str) == Some(turn_id)
        && value
            .get("retry_ordinal")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|value| value <= u32::MAX as u64)
        && value
            .get("sequence")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|value| value <= 4096)
        && value
            .get("items")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items.len() <= 32
                    && items.iter().all(|item| {
                        valid_native_permission_prompt(item)
                            && item
                                .get("sequence")
                                .and_then(serde_json::Value::as_u64)
                                .zip(value.get("sequence").and_then(serde_json::Value::as_u64))
                                .is_some_and(|(item_sequence, snapshot_sequence)| {
                                    item_sequence <= snapshot_sequence
                                })
                    })
            })
}

fn valid_workspace_permission_snapshot(value: &serde_json::Value, workspace_id: &str) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 2
        && object.contains_key("workspace_id")
        && object.contains_key("items")
        && value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            == Some(workspace_id)
        && value
            .get("items")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items.len() <= 256
                    && items.iter().all(|item| {
                        let Some(item) = item.as_object() else {
                            return false;
                        };
                        item.len() == 6
                            && [
                                "conversation_id",
                                "conversation_title",
                                "turn_id",
                                "retry_ordinal",
                                "sequence",
                                "prompt",
                            ]
                            .iter()
                            .all(|key| item.contains_key(*key))
                            && item
                                .get("conversation_id")
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(valid_id)
                            && item.get("conversation_title").is_some_and(|title| {
                                title.is_null()
                                    || title
                                        .as_str()
                                        .is_some_and(|text| valid_permission_text(text, 160))
                            })
                            && item
                                .get("turn_id")
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(valid_id)
                            && item
                                .get("retry_ordinal")
                                .and_then(serde_json::Value::as_u64)
                                .is_some_and(|value| value <= u32::MAX as u64)
                            && item
                                .get("sequence")
                                .and_then(serde_json::Value::as_u64)
                                .is_some_and(|value| value <= 4096)
                            && item
                                .get("prompt")
                                .is_some_and(valid_native_permission_prompt)
                            && item
                                .get("prompt")
                                .and_then(|prompt| prompt.get("sequence"))
                                .and_then(serde_json::Value::as_u64)
                                .zip(item.get("sequence").and_then(serde_json::Value::as_u64))
                                .is_some_and(|(prompt_sequence, attempt_sequence)| {
                                    prompt_sequence <= attempt_sequence
                                })
                    })
            })
}

fn valid_native_permission_reply_receipt(value: &serde_json::Value, prompt_token: &str) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let states = [
        "PENDING",
        "REPLYING",
        "ANSWERED",
        "OUTCOME_UNKNOWN",
        "SESSION_ENDED",
    ];
    let decisions = ["ALLOW_ONCE", "REJECT_SESSION_PENDING"];
    object.len() == 4
        && ["prompt_token", "state", "decision", "sequence"]
            .iter()
            .all(|key| object.contains_key(*key))
        && value
            .get("prompt_token")
            .and_then(serde_json::Value::as_str)
            == Some(prompt_token)
        && value
            .get("state")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|state| states.contains(&state))
        && value.get("decision").is_some_and(|decision| {
            decision.is_null()
                || decision
                    .as_str()
                    .is_some_and(|value| decisions.contains(&value))
        })
        && value
            .get("sequence")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|sequence| (1..=4096).contains(&sequence))
}

fn read_json(response: LocalOperatorResponse) -> Result<serde_json::Value, String> {
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .take(MAX_CONVERSATION_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Local Conversation response could not be read".to_owned())?;
    if bytes.len() > MAX_CONVERSATION_RESPONSE_BYTES {
        return Err("Local Conversation response exceeds its size limit".to_owned());
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Local Runtime returned an unsupported Conversation response".to_owned())?;
    if !(200..300).contains(&status) {
        let message = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Local Conversation operation failed");
        return Err(message.to_owned());
    }
    Ok(value)
}

fn clear_pending_create(
    journal: &super::conversation_create_journal::ConversationCreateJournal,
    workspace_id: &str,
    request_id: &str,
) -> Result<(), String> {
    journal
        .acknowledge(workspace_id, request_id)
        .map_err(|_| "Pending Conversation retry record could not be cleared".to_owned())
}

fn initialize_create_client<T>(
    journal: &super::conversation_create_journal::ConversationCreateJournal,
    workspace_id: &str,
    request_id: &str,
    initialize: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    match initialize() {
        Ok(client) => Ok(client),
        Err(error) => {
            clear_pending_create(journal, workspace_id, request_id).map_err(|cleanup_error| {
                format!("{error}; pending retry record could not be cleared: {cleanup_error}")
            })?;
            Err(error)
        }
    }
}

fn read_create_response(
    response: LocalOperatorResponse,
    journal: &super::conversation_create_journal::ConversationCreateJournal,
    workspace_id: &str,
    request_id: &str,
) -> Result<serde_json::Value, String> {
    let status = response.status();
    let result = read_json(response);
    if (400..500).contains(&status) {
        clear_pending_create(journal, workspace_id, request_id)?;
    }
    result
}

#[tauri::command]
pub(crate) async fn list_conversations(
    app: AppHandle,
    workspace_id: String,
    cursor: Option<String>,
    limit: Option<u16>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) {
            return Err("Conversation Workspace selection is invalid".to_owned());
        }
        let limit = conversation_list_limit(limit)?.to_string();
        if cursor.as_ref().is_some_and(|value| !valid_cursor(value)) {
            return Err("Conversation pagination cursor is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let mut request = client
            .get("/v1/conversations")
            .header("X-Workspace-ID", &workspace_id)
            .query(&[("limit", limit.as_str())]);
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        let value = read_json(
            request
                .send()
                .map_err(|_| "Local Conversations are unavailable".to_owned())?,
        )?;
        let items = value
            .get("items")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "Local Runtime returned an invalid Conversation list".to_owned())?;
        if items.iter().any(|item| {
            item.get("workspace_id").and_then(serde_json::Value::as_str)
                != Some(workspace_id.as_str())
        }) {
            return Err(
                "Local Runtime returned a Conversation outside the selected Workspace".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Conversation list request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn search_conversations(
    app: AppHandle,
    workspace_id: String,
    q: String,
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<u16>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) {
            return Err("Conversation Workspace selection is invalid".to_owned());
        }
        let query_trimmed = q.trim();
        if query_trimmed.is_empty() || query_trimmed.len() > 256 {
            return Err("Conversation search query must be between 1 and 256 characters".to_owned());
        }
        let limit = conversation_list_limit(limit)?.to_string();
        if cursor.as_ref().is_some_and(|value| !valid_cursor(value)) {
            return Err("Conversation search cursor is invalid".to_owned());
        }
        if let Some(ref s) = status {
            if !matches!(s.as_str(), "ACTIVE" | "ARCHIVED") {
                return Err("Conversation search status must be ACTIVE or ARCHIVED".to_owned());
            }
        }
        let (client, _) = operator_client(&app)?;
        let mut request = client
            .get("/v1/conversations/search")
            .header("X-Workspace-ID", &workspace_id)
            .query(&[("q", query_trimmed), ("limit", limit.as_str())]);
        if let Some(status) = status {
            request = request.query(&[("status", status)]);
        }
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        let value = read_json(
            request
                .send()
                .map_err(|_| "Local Conversation search is unavailable".to_owned())?,
        )?;
        let items = value
            .get("items")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "Local Runtime returned an invalid Conversation search response".to_owned())?;
        if items.iter().any(|item| {
            item.get("conversation")
                .and_then(|c| c.get("workspace_id"))
                .and_then(serde_json::Value::as_str)
                != Some(workspace_id.as_str())
        }) {
            return Err(
                "Local Runtime returned a Conversation outside the selected Workspace".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Conversation search request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_pending_conversation_creates(
    app: AppHandle,
) -> Result<Vec<super::conversation_create_journal::PendingConversationCreate>, String> {
    tauri::async_runtime::spawn_blocking(move || conversation_create_journal(&app)?.list())
        .await
        .map_err(|_| "Pending Conversation requests could not be loaded".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_pending_conversation_sends(
    app: AppHandle,
) -> Result<Vec<super::conversation_create_journal::PendingConversationSend>, String> {
    tauri::async_runtime::spawn_blocking(move || conversation_create_journal(&app)?.list_sends())
        .await
        .map_err(|_| "Pending Conversation sends could not be loaded".to_owned())?
}

#[tauri::command]
pub(crate) async fn acknowledge_conversation_create(
    app: AppHandle,
    workspace_id: String,
    request_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        conversation_create_journal(&app)?.acknowledge(&workspace_id, &request_id)
    })
    .await
    .map_err(|_| "Conversation creation acknowledgement did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn acknowledge_conversation_send(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    request_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        conversation_create_journal(&app)?.acknowledge_send(
            &workspace_id,
            &conversation_id,
            &request_id,
        )
    })
    .await
    .map_err(|_| "Conversation send acknowledgement did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn create_conversation(
    app: AppHandle,
    workspace_id: String,
    title: Option<String>,
    request_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let title = super::conversation_create_journal::normalize_title(title)?;
        if !valid_id(&workspace_id)
            || !super::conversation_create_journal::valid_request_id(&request_id)
        {
            return Err("Conversation creation request is invalid".to_owned());
        }
        let journal = conversation_create_journal(&app)?;
        journal.record(
            super::conversation_create_journal::PendingConversationCreate {
                workspace_id: workspace_id.clone(),
                title: title.clone(),
                request_id: request_id.clone(),
                first_turn: None,
            },
        )?;
        let (client, _) = initialize_create_client(&journal, &workspace_id, &request_id, || {
            operator_client(&app)
        })?;
        let response = client
            .post("/v1/conversations")
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .json(&serde_json::json!({"workspace_id":workspace_id,"title":title}))
            .send()
            .map_err(|_| "Local Conversation service is unavailable".to_owned())?;
        let value = read_create_response(response, &journal, &workspace_id, &request_id)?;
        if value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            != Some(workspace_id.as_str())
            || value
                .get("conversation_id")
                .and_then(serde_json::Value::as_str)
                .is_none()
        {
            return Err(
                "Local Runtime returned a Conversation outside the selected Workspace".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Conversation creation request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn create_conversation_with_first_turn(
    app: AppHandle,
    workspace_id: String,
    title: Option<String>,
    request_id: String,
    first_turn: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let title = super::conversation_create_journal::normalize_title(title)?;
        if !valid_id(&workspace_id)
            || !super::conversation_create_journal::valid_request_id(&request_id)
        {
            return Err("First Conversation turn request is invalid".to_owned());
        }
        let journal = conversation_create_journal(&app)?;
        let pending = super::conversation_create_journal::PendingConversationCreate {
            workspace_id: workspace_id.clone(),
            title: title.clone(),
            request_id: request_id.clone(),
            first_turn: Some(first_turn.clone()),
        };
        journal.record(pending)?;

        let content = first_turn
            .get("content")
            .cloned()
            .ok_or_else(|| "First Conversation turn content is invalid".to_owned())?;
        let refs = first_turn
            .get("resourceRefs")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "First Conversation turn Resources are invalid".to_owned())?;
        let resource_refs = refs
            .iter()
            .map(first_turn_resource_ref_to_wire)
            .collect::<Result<Vec<_>, _>>()?;
        let content = content
            .as_array()
            .ok_or_else(|| "First Conversation turn content is invalid".to_owned())?
            .iter()
            .map(|block| {
                if block.get("kind").and_then(serde_json::Value::as_str) == Some("RESOURCE") {
                    let mut block = block.clone();
                    let reference = block.get("resourceRef").cloned().ok_or_else(|| {
                        "First Conversation turn Resource block is invalid".to_owned()
                    })?;
                    block
                        .as_object_mut()
                        .ok_or_else(|| {
                            "First Conversation turn Resource block is invalid".to_owned()
                        })?
                        .remove("resourceRef");
                    block["resource_ref"] = first_turn_resource_ref_to_wire(&reference)?;
                    Ok(block)
                } else {
                    Ok(block.clone())
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        let agent_binding_id = first_turn
            .get("agentBindingId")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let presentation_preference = first_turn
            .get("presentationPreference")
            .cloned()
            .unwrap_or_else(|| serde_json::json!("AUTO"));
        let payload = serde_json::json!({
            "workspace_id": workspace_id,
            "title": title,
            "content": content,
            "resource_refs": resource_refs,
            "agent_binding_id": agent_binding_id,
            "presentation_preference": presentation_preference,
        });
        // Keep the exact message in the private journal when the local Operator is
        // unavailable before dispatch; the user can retry after daemon recovery.
        let (client, _) = operator_client(&app)?;
        let response = client
            .post("/v1/conversations/first-turn")
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .json(&payload)
            .send()
            .map_err(|_| "Local Conversation service is unavailable".to_owned())?;
        let value = read_create_response(response, &journal, &workspace_id, &request_id)?;
        let conversation = value.get("conversation");
        let turn = value.get("turn");
        let conversation_id = conversation
            .and_then(|record| record.get("conversation_id"))
            .and_then(serde_json::Value::as_str);
        if conversation
            .and_then(|record| record.get("workspace_id"))
            .and_then(serde_json::Value::as_str)
            != Some(workspace_id.as_str())
            || conversation_id.is_none()
            || conversation
                .and_then(|record| record.get("version"))
                .and_then(serde_json::Value::as_u64)
                != Some(2)
            || turn
                .and_then(|receipt| receipt.get("conversation_id"))
                .and_then(serde_json::Value::as_str)
                != conversation_id
            || turn
                .and_then(|receipt| receipt.get("turn_id"))
                .and_then(serde_json::Value::as_str)
                .is_none()
            || turn
                .and_then(|receipt| receipt.get("user_message_id"))
                .and_then(serde_json::Value::as_str)
                .is_none()
            || turn
                .and_then(|receipt| receipt.get("correlation_id"))
                .and_then(serde_json::Value::as_str)
                .is_none()
        {
            return Err("Local Runtime returned an invalid first-turn receipt".to_owned());
        }
        Ok(value)
    })
    .await
    .map_err(|_| "First Conversation turn request did not complete".to_owned())?
}

fn first_turn_resource_ref_to_wire(value: &serde_json::Value) -> Result<serde_json::Value, String> {
    let workspace_id = value
        .get("workspaceId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "First Conversation turn Resource reference is invalid".to_owned())?;
    let resource_id = value
        .get("resourceId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "First Conversation turn Resource reference is invalid".to_owned())?;
    let revision_id = value
        .get("revisionId")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    Ok(
        serde_json::json!({"workspace_id":workspace_id,"resource_id":resource_id,"revision_id":revision_id}),
    )
}

#[tauri::command]
pub(crate) async fn get_conversation(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&conversation_id) {
            return Err("Conversation selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .get(format!("/v1/conversations/{conversation_id}"))
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Local Conversation service is unavailable".to_owned())?,
        )?;
        if value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            != Some(workspace_id.as_str())
            || value
                .get("conversation_id")
                .and_then(serde_json::Value::as_str)
                != Some(conversation_id.as_str())
        {
            return Err(
                "Local Runtime returned a Conversation outside the selected Workspace".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Conversation read request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn set_conversation_agent_binding(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    agent_binding_id: Option<String>,
    expected_version: u64,
    request_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || agent_binding_id.as_ref().is_some_and(|id| !valid_id(id))
            || expected_version == 0
            || expected_version > i64::MAX as u64
            || !super::conversation_create_journal::valid_request_id(&request_id)
        {
            return Err("Conversation AgentBinding request is invalid".to_owned());
        }
        let expected_next_version = expected_version
            .checked_add(1)
            .ok_or_else(|| "Conversation version is exhausted".to_owned())?;
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .patch(format!("/v1/conversations/{conversation_id}/agent-binding"))
                .header("X-Workspace-ID", &workspace_id)
                .header("If-Match", expected_version.to_string())
                .header("Idempotency-Key", &request_id)
                .json(&serde_json::json!({"agent_binding_id":agent_binding_id}))
                .send()
                .map_err(|_| "Local Conversation service is unavailable".to_owned())?,
        )?;
        let selected_binding_matches = match agent_binding_id.as_deref() {
            Some(binding_id) => {
                value
                    .get("active_agent_binding_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(binding_id)
            }
            None => value
                .get("active_agent_binding_id")
                .is_some_and(serde_json::Value::is_null),
        };
        if value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            != Some(workspace_id.as_str())
            || value
                .get("conversation_id")
                .and_then(serde_json::Value::as_str)
                != Some(conversation_id.as_str())
            || value.get("version").and_then(serde_json::Value::as_u64)
                != Some(expected_next_version)
            || !selected_binding_matches
        {
            return Err("Local Runtime returned an unexpected Conversation selection".to_owned());
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Conversation AgentBinding request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn submit_conversation_turn(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    request_id: String,
    content: serde_json::Value,
    resource_refs: Option<serde_json::Value>,
    agent_binding_id: Option<String>,
    presentation_preference: Option<String>,
    attachment_labels: Option<Vec<String>>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || !super::conversation_create_journal::valid_request_id(&request_id)
        {
            return Err("Conversation turn request parameters are invalid".to_owned());
        }
        let journal = conversation_create_journal(&app)?;
        let resource_refs = resource_refs.unwrap_or_else(|| serde_json::json!([]));
        let presentation_preference = presentation_preference.unwrap_or_else(|| "AUTO".to_owned());
        let pending = super::conversation_create_journal::PendingConversationSend {
            workspace_id: workspace_id.clone(),
            conversation_id: conversation_id.clone(),
            request_id: request_id.clone(),
            content: content.clone(),
            resource_refs: resource_refs.clone(),
            agent_binding_id: agent_binding_id.clone(),
            presentation_preference: Some(presentation_preference.clone()),
            attachment_labels: attachment_labels.unwrap_or_default(),
        };
        // Durably pin the exact operation before any HTTP dispatch. Any failure below
        // leaves this request available for same-key replay after reconnect/restart.
        record_send_before_dispatch(&journal, pending, || {
            let (client, _) = operator_client(&app)?;
            let mut payload = serde_json::json!({
                "content": content,
                "resource_refs": resource_refs,
                "presentation_preference": presentation_preference,
            });
            if let Some(binding) = agent_binding_id {
                payload["agent_binding_id"] = serde_json::json!(binding);
            }
            let response = client
                .post(format!("/v1/conversations/{conversation_id}/turns"))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .json(&payload)
                .send()
                .map_err(|_| "Local Conversation service is unavailable".to_owned())?;
            let value = read_send_response(response)?;
            if value.get("kind").and_then(serde_json::Value::as_str) == Some("REFUSED") {
                // Keep the row until the UI receives this typed result and explicitly
                // acknowledges it. A lost Tauri command response must remain recoverable.
                return Ok(value);
            }
            admitted_send_outcome(value, &conversation_id, &presentation_preference)
        })
    })
    .await
    .map_err(|_| "Conversation turn submission did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn retry_conversation_turn(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || !valid_id(&turn_id)
            || !super::conversation_create_journal::valid_request_id(&request_id)
        {
            return Err("Retry turn parameters are invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .post(format!(
                    "/v1/conversations/{conversation_id}/turns/{turn_id}/retry"
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("If-Match", expected_version.to_string())
                .header("Idempotency-Key", &request_id)
                .send()
                .map_err(|_| "Local Conversation service is unavailable".to_owned())?,
        )?;
        Ok(value)
    })
    .await
    .map_err(|_| "Turn retry did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn cancel_conversation_turn(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || !valid_id(&turn_id)
            || !super::conversation_create_journal::valid_request_id(&request_id)
        {
            return Err("Cancel turn parameters are invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .post(format!(
                    "/v1/conversations/{conversation_id}/turns/{turn_id}/cancel"
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("If-Match", expected_version.to_string())
                .header("Idempotency-Key", &request_id)
                .send()
                .map_err(|_| "Local Conversation service is unavailable".to_owned())?,
        )?;
        Ok(value)
    })
    .await
    .map_err(|_| "Turn cancel did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_conversation_turn_activity(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    retry_ordinal: u32,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&conversation_id) || !valid_id(&turn_id) {
            return Err("Turn activity selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .get(format!(
                    "/v1/conversations/{conversation_id}/turns/{turn_id}/activity"
                ))
                .header("X-Workspace-ID", &workspace_id)
                .query(&[("retry_ordinal", retry_ordinal.to_string())])
                .send()
                .map_err(|_| "Local turn activity is unavailable".to_owned())?,
        )?;
        if value.get("turn_id").and_then(serde_json::Value::as_str) != Some(turn_id.as_str())
            || value.get("attribution").and_then(serde_json::Value::as_str) != Some("REPORTED")
            || !value.get("items").is_some_and(serde_json::Value::is_array)
        {
            return Err("Local Runtime returned activity outside the selected turn".to_owned());
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Turn activity request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_conversation_turn_permissions(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&conversation_id) || !valid_id(&turn_id) {
            return Err("Permission prompt selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .get(format!(
                    "/v1/conversations/{conversation_id}/turns/{turn_id}/permissions"
                ))
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Local permission prompts are unavailable".to_owned())?,
        )?;
        if !valid_conversation_permission_snapshot(
            &value,
            &workspace_id,
            &conversation_id,
            &turn_id,
        ) {
            return Err(
                "Local Runtime returned permission prompts outside the selected attempt".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Permission prompt request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_workspace_live_conversation_permissions(
    app: AppHandle,
    workspace_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) {
            return Err("Workspace selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .get("/v1/conversation-permissions")
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Workspace permission prompts are unavailable".to_owned())?,
        )?;
        if !valid_workspace_permission_snapshot(&value, &workspace_id) {
            return Err("Local Runtime returned invalid Workspace permission prompts".to_owned());
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Workspace permission prompt request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn reply_conversation_permission(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    prompt_token: String,
    decision: String,
    idempotency_key: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || !valid_id(&turn_id)
            || !(32..=128).contains(&prompt_token.len())
            || !prompt_token.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            || !matches!(decision.as_str(), "ALLOW_ONCE" | "REJECT_SESSION_PENDING")
            || !valid_id(&idempotency_key)
        {
            return Err("Permission reply selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .post(format!("/v1/conversations/{conversation_id}/turns/{turn_id}/permissions/{prompt_token}/reply"))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &idempotency_key)
                .json(&serde_json::json!({ "decision": decision }))
                .send()
                .map_err(|_| "Permission reply outcome could not be confirmed".to_owned())?,
        )?;
        if !valid_native_permission_reply_receipt(&value, &prompt_token) {
            return Err("Local Runtime returned an invalid permission reply receipt".to_owned());
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Permission reply request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn get_conversation_turn_context_used(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&conversation_id) || !valid_id(&turn_id) {
            return Err("Context used selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .get(format!(
                    "/v1/conversations/{conversation_id}/turns/{turn_id}/context-used"
                ))
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Local Context Used is unavailable".to_owned())?,
        )?;
        let receipt_ok = match value.get("receipt") {
            None | Some(serde_json::Value::Null) => true,
            Some(receipt) => {
                receipt.get("turn_id").and_then(serde_json::Value::as_str)
                    == Some(turn_id.as_str())
                    && receipt.get("conversation_id").and_then(serde_json::Value::as_str)
                        == Some(conversation_id.as_str())
            }
        };
        let attachments_ok = value
            .get("attachments")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items.iter().all(|item| {
                    item.get("turn_id").and_then(serde_json::Value::as_str)
                        == Some(turn_id.as_str())
                        && item.get("conversation_id").and_then(serde_json::Value::as_str)
                            == Some(conversation_id.as_str())
                })
            });
        if !receipt_ok || !attachments_ok {
            return Err(
                "Local Runtime returned Context Used outside the selected turn".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Context Used request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn get_conversation_presentation(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    cursor: Option<String>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || cursor.as_ref().is_some_and(|value| !valid_id(value))
        {
            return Err("Conversation selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let mut request = client
            .get(format!("/v1/conversations/{conversation_id}/presentation"))
            .header("X-Workspace-ID", &workspace_id)
            .query(&[("limit", "50")]);
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        let value = read_json(
            request
                .send()
                .map_err(|_| "Local Conversation history is unavailable".to_owned())?,
        )?;
        if value
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            != Some(workspace_id.as_str())
            || value
                .get("conversation_id")
                .and_then(serde_json::Value::as_str)
                != Some(conversation_id.as_str())
            || !value.get("items").is_some_and(serde_json::Value::is_array)
        {
            return Err(
                "Local Runtime returned history outside the selected Conversation".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "Conversation history request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn get_rich_presentation(
    app: AppHandle,
    workspace_id: String,
    conversation_id: String,
    message_id: String,
    presentation_id: String,
    semantic_content_digest: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&conversation_id)
            || !valid_id(&message_id)
            || !valid_id(&presentation_id)
            || !valid_digest(&semantic_content_digest)
        {
            return Err("Rich presentation selection is invalid".to_owned());
        }
        let (client, _) = operator_client(&app)?;
        let value = read_json(
            client
                .get(format!("/v1/rich-presentations/{presentation_id}"))
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Local RichPresentation is unavailable".to_owned())?,
        )?;
        if !valid_rich_presentation_response(
            &value,
            &workspace_id,
            &conversation_id,
            &message_id,
            &presentation_id,
            &semantic_content_digest,
        ) {
            return Err(
                "Local Runtime returned a RichPresentation outside the selected Message".to_owned(),
            );
        }
        Ok(value)
    })
    .await
    .map_err(|_| "RichPresentation request did not complete".to_owned())?
}

include!("conversation_bridge_tests.rs");
