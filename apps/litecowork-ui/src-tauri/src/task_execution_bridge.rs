//! Narrow Task execution transport for Feature 005-T10 (plan/Attempt/Effect/cancel/recover).
//!
//! The WebView selects a finite operation and identifiers only. It cannot supply a
//! method, URL, header, host path, or attestation payload. Native Operator IPC
//! authenticates the daemon peer; every request is Workspace-scoped.

use super::{
    AppHandle, LocalOperatorResponse, bounded_json_bytes, operator_client, read_bounded_response,
    valid_idempotency_key,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::Serialize;

const MAX_ID_BYTES: usize = 200;
const MAX_PLAN_BODY_BYTES: usize = 256 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskExecutionResponse {
    status: u16,
    content_type: String,
    body_base64: String,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn encode_path_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

fn operator_base(workspace_url: &str) -> String {
    workspace_url.trim_end_matches("/workspaces").to_owned()
}

fn response_from(response: LocalOperatorResponse) -> Result<TaskExecutionResponse, String> {
    let status = response.status();
    let content_type = response
        .header("content-type")
        .unwrap_or("application/json")
        .to_owned();
    let body = read_bounded_response(response)?;
    Ok(TaskExecutionResponse {
        status,
        content_type,
        body_base64: BASE64_STANDARD.encode(body),
    })
}

/// Accept an owner Task plan through authenticated Operator `submitTaskPlan`.
#[tauri::command]
pub(crate) async fn accept_task_plan(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
    plan_body: serde_json::Value,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
            || bounded_json_bytes(&plan_body, MAX_PLAN_BODY_BYTES).is_err()
        {
            return Err("Task plan accept request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/plan-revisions",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .json(&plan_body)
            .send()
            .map_err(|_| "Local Task plan service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task plan accept did not complete".to_owned())?
}

/// Start/admit a Task Attempt. Daemon fail-closes without IsolationAttestation.
#[tauri::command]
pub(crate) async fn start_task_planning(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task planning request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/planning-sessions",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .send()
            .map_err(|_| "Local Task planning service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task planning request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn start_task_attempt(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
    plan_revision: u64,
    step_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || !valid_id(&step_id)
            || expected_task_version == 0
            || plan_revision == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task Attempt start request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/attempts",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .json(&serde_json::json!({
                "plan_revision": plan_revision,
                "step_id": step_id,
            }))
            .send()
            .map_err(|_| "Local Task Attempt service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task Attempt start did not complete".to_owned())?
}

/// Prepare Attempt isolation (held Bubblewrap). Hosts without systemd user manager
/// receive an honest daemon 503; this bridge invents no attestation.
#[tauri::command]
pub(crate) async fn prepare_task_attempt_isolation(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    request_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&task_id) || !valid_idempotency_key(&request_id)
        {
            return Err("Task Attempt isolation prepare request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/attempts/prepare-isolation",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .send()
            .map_err(|_| "Local Task Attempt isolation service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task Attempt isolation prepare did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_task_attempts(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&task_id) {
            return Err("Task Attempt list request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/tasks/{}/attempts",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local Task Attempt list is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task Attempt list did not complete".to_owned())?
}

/// Read-only pending proposed plan for Accept. Empty items when none staged.
#[tauri::command]
pub(crate) async fn get_task_proposed_plan(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&task_id) {
            return Err("Task proposed plan request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/tasks/{}/proposed-plan",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local Task proposed plan is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task proposed plan did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn list_task_effects(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&task_id) {
            return Err("Task Effect list request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/tasks/{}/effects",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local Task Effect list is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task Effect list did not complete".to_owned())?
}

/// Read-only VerificationRun projection. Never starts or settles a run.
#[tauri::command]
pub(crate) async fn list_task_verification_runs(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id) || !valid_id(&task_id) {
            return Err("Task VerificationRun list request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/tasks/{}/verification-runs",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local Task VerificationRun list is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task VerificationRun list did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn cancel_task(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task cancel request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/cancel",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .send()
            .map_err(|_| "Local Task cancel service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task cancel did not complete".to_owned())?
}


#[tauri::command]
pub(crate) async fn pause_task(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task pause request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/pause",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .header("Content-Type", "application/json")
            .body(b"{}".to_vec())
            .send()
            .map_err(|_| "Local Task pause service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task pause did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn resume_task(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task resume request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/resume",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .send()
            .map_err(|_| "Local Task resume service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task resume did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn steer_task(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    request_id: String,
    classification: String,
    message: String,
    expected_task_spec_revision: Option<u64>,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let classification_ok = matches!(
            classification.as_str(),
            "CHAT_ONLY" | "TASK_SPEC_CHANGE" | "PLAN_HINT" | "URGENT_INTERRUPT" | "CANCEL"
        );
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
            || !classification_ok
            || message.trim().is_empty()
            || message.len() > 16384
            || (classification == "TASK_SPEC_CHANGE"
                && expected_task_spec_revision.unwrap_or(0) == 0)
        {
            return Err("Task steering request is invalid".to_owned());
        }
        let mut body = serde_json::json!({
            "classification": classification,
            "message": message,
        });
        if let Some(revision) = expected_task_spec_revision {
            body["expected_task_spec_revision"] = serde_json::json!(revision);
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/steering",
                operator_base(&workspace_url),
                encode_path_component(&task_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .header("Content-Type", "application/json")
            .body(body.to_string().into_bytes())
            .send()
            .map_err(|_| "Local Task steering service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task steering did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn recover_task_step(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    step_id: String,
    expected_task_version: u64,
    request_id: String,
) -> Result<TaskExecutionResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_id(&workspace_id)
            || !valid_id(&task_id)
            || !valid_id(&step_id)
            || expected_task_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task step recover request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/tasks/{}/steps/{}/recover",
                operator_base(&workspace_url),
                encode_path_component(&task_id),
                encode_path_component(&step_id)
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .send()
            .map_err(|_| "Local Task step recover service is unavailable".to_owned())?;
        response_from(response)
    })
    .await
    .map_err(|_| "Task step recover did not complete".to_owned())?
}

#[cfg(test)]
mod task_execution_bridge_tests {
    use super::{encode_path_component, valid_id};

    #[test]
    fn task_execution_ids_reject_paths_and_empty() {
        assert!(valid_id("task-1"));
        assert!(valid_id("step_prepare"));
        assert!(!valid_id(""));
        assert!(!valid_id("../etc"));
        assert!(!valid_id("task/1"));
        assert!(!valid_id(&"x".repeat(201)));
    }

    #[test]
    fn path_components_are_percent_encoded() {
        assert_eq!(encode_path_component("task-1"), "task-1");
        assert_eq!(encode_path_component("step:1"), "step%3A1");
    }
}
