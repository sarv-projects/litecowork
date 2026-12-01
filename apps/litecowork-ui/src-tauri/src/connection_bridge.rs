//! Tauri bridge for Feature 006 Connection Operator routes (006-T12).
//!
//! Fail-closed: invalid Workspace/Connection/AuthAttempt IDs never reach the
//! Operator. Responses are opaque status + body_base64 only; the WebView cannot
//! supply URLs, tokens, or SecretRef locators.

use super::{AppHandle, operator_client, read_bounded_response};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::Serialize;

const MAX_ID_BYTES: usize = 200;
const MAX_IDEMPOTENCY_BYTES: usize = 200;
const MAX_BODY_BYTES: usize = 65_536;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectionBridgeResponse {
    status: u16,
    content_type: String,
    body_base64: String,
}

fn valid_workspace_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_connection_id(value: &str) -> bool {
    valid_workspace_id(value)
}

fn valid_idempotency_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDEMPOTENCY_BYTES
        && value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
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

fn map_response(
    response: Result<super::LocalOperatorResponse, String>,
) -> Result<ConnectionBridgeResponse, String> {
    let response = response?;
    let status = response.status();
    let content_type = response
        .header("content-type")
        .unwrap_or("application/json")
        .to_owned();
    if response.header("cache-control") != Some("no-store") {
        return Err("Local Runtime returned Connection data without no-store protection".to_owned());
    }
    let body = read_bounded_response(response)?;
    if body.windows(7).any(|window| window == b"secret_")
        || body.windows(12).any(|window| window == b"access_token")
        || body.windows(13).any(|window| window == b"refresh_token")
        || body.windows(11).any(|window| window == b"device_code")
    {
        return Err("Local Runtime returned credential material in a Connection response".to_owned());
    }
    Ok(ConnectionBridgeResponse {
        status,
        content_type,
        body_base64: BASE64_STANDARD.encode(body),
    })
}

/// Narrow Connection list/get transport. The WebView cannot supply a method or URL.
#[tauri::command]
pub(crate) async fn list_connections(
    app: AppHandle,
    workspace_id: String,
    status: Option<String>,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id) {
            return Err("Connection list request is invalid".to_owned());
        }
        if status.as_deref().is_some_and(|value| {
            !matches!(
                value,
                "CONNECTED"
                    | "CONNECTING"
                    | "DEGRADED"
                    | "REAUTH_REQUIRED"
                    | "REVOKED"
                    | "DISCONNECTED"
            )
        }) {
            return Err("Connection status filter is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let mut request = client
            .get(format!("{base_url}/connections"))
            .header("X-Workspace-ID", &workspace_id);
        if let Some(status) = status.as_deref() {
            request = request.query(&[("status", status)]);
        }
        map_response(request.send())
    })
    .await
    .map_err(|_| "Connection list did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn get_connection(
    app: AppHandle,
    workspace_id: String,
    connection_id: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id) || !valid_connection_id(&connection_id) {
            return Err("Connection selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        map_response(
            client
                .get(format!(
                    "{base_url}/connections/{}",
                    encode_path_component(&connection_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .send(),
        )
    })
    .await
    .map_err(|_| "Connection get did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn disconnect_connection(
    app: AppHandle,
    workspace_id: String,
    connection_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id)
            || !valid_connection_id(&connection_id)
            || expected_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Connection disconnect request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        map_response(
            client
                .post(format!(
                    "{base_url}/connections/{}/disconnect",
                    encode_path_component(&connection_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .header("If-Match", expected_version)
                .send(),
        )
    })
    .await
    .map_err(|_| "Connection disconnect did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn begin_connection(
    app: AppHandle,
    workspace_id: String,
    request_id: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id) || !valid_idempotency_key(&request_id) {
            return Err("Connection begin request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let payload = serde_json::json!({
            "workspace_id": workspace_id,
            "provider_ref": "github.app",
        });
        map_response(
            client
                .post(format!("{base_url}/connections/device-authorization"))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .json(&payload)
                .send(),
        )
    })
    .await
    .map_err(|_| "Connection begin did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn probe_connection_device_authorization_availability(
    app: AppHandle,
    workspace_id: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id) {
            return Err("Connection availability probe is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        map_response(
            client
                .get(format!("{base_url}/connections/device-authorization/availability"))
                .header("X-Workspace-ID", &workspace_id)
                .send(),
        )
    })
    .await
    .map_err(|_| "Connection availability probe did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn poll_connection_device_authorization(
    app: AppHandle,
    workspace_id: String,
    auth_attempt_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id)
            || !valid_connection_id(&auth_attempt_id)
            || expected_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Connection device-authorization poll is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        map_response(
            client
                .post(format!(
                    "{base_url}/connections/device-authorization/{}/poll",
                    encode_path_component(&auth_attempt_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .header("If-Match", expected_version.to_string())
                .send(),
        )
    })
    .await
    .map_err(|_| "Connection device-authorization poll did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn cancel_connection_device_authorization(
    app: AppHandle,
    workspace_id: String,
    auth_attempt_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id)
            || !valid_connection_id(&auth_attempt_id)
            || expected_version == 0
            || !valid_idempotency_key(&request_id)
        {
            return Err("Connection device-authorization cancel is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        map_response(
            client
                .post(format!(
                    "{base_url}/connections/device-authorization/{}/cancel",
                    encode_path_component(&auth_attempt_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .header("If-Match", expected_version.to_string())
                .send(),
        )
    })
    .await
    .map_err(|_| "Connection device-authorization cancel did not complete".to_owned())?
}

/// Opens only the fixed GitHub device verification URI in the system browser.
/// Any WebView-supplied URI is ignored so the shell cannot open an attacker URL.
#[tauri::command]
pub(crate) async fn open_github_device_verification_uri(
    verification_uri: Option<String>,
) -> Result<(), String> {
    const FIXED_URI: &str = "https://github.com/login/device";
    let _ = verification_uri;
    tauri::async_runtime::spawn_blocking(move || open_fixed_verification_uri(FIXED_URI))
        .await
        .map_err(|_| "Opening the verification URI did not complete".to_owned())?
}

fn open_fixed_verification_uri(uri: &str) -> Result<(), String> {
    if uri != "https://github.com/login/device" {
        return Err("Verification URI is not allowlisted".to_owned());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", uri])
            .spawn()
            .map_err(|_| "Could not open the system browser".to_owned())?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(uri)
            .spawn()
            .map_err(|_| "Could not open the system browser".to_owned())?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(uri)
            .spawn()
            .map_err(|_| "Could not open the system browser".to_owned())?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = uri;
        Err("Opening a system browser is unsupported on this platform".to_owned())
    }
}

#[tauri::command]
pub(crate) async fn issue_connector_read_grant(
    app: AppHandle,
    workspace_id: String,
    connection_id: String,
    request_id: String,
    conversation_id: String,
    repository_owner: String,
    repository_name: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id)
            || !valid_connection_id(&connection_id)
            || !valid_idempotency_key(&request_id)
            || !valid_workspace_id(&conversation_id)
            || !valid_workspace_id(&repository_owner)
            || !valid_workspace_id(&repository_name)
        {
            return Err("Connector read grant request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let payload = serde_json::json!({
            "conversation_id": conversation_id,
            "repository_owner": repository_owner,
            "repository_name": repository_name,
        });
        map_response(
            client
                .post(format!(
                    "{base_url}/connections/{}/grants",
                    encode_path_component(&connection_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .json(&payload)
                .send(),
        )
    })
    .await
    .map_err(|_| "Connector read grant did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn request_golden_read(
    app: AppHandle,
    workspace_id: String,
    connection_id: String,
    request_id: String,
    repository_owner: String,
    repository_name: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id)
            || !valid_connection_id(&connection_id)
            || !valid_idempotency_key(&request_id)
            || !valid_workspace_id(&repository_owner)
            || !valid_workspace_id(&repository_name)
        {
            return Err("Golden read request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let payload = serde_json::json!({
            "repository_owner": repository_owner,
            "repository_name": repository_name,
        });
        map_response(
            client
                .post(format!(
                    "{base_url}/connections/{}/golden-read",
                    encode_path_component(&connection_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .json(&payload)
                .send(),
        )
    })
    .await
    .map_err(|_| "Golden read did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn request_golden_write(
    app: AppHandle,
    workspace_id: String,
    connection_id: String,
    request_id: String,
    repository_owner: String,
    repository_name: String,
    issue_number: u64,
    body: String,
) -> Result<ConnectionBridgeResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !valid_workspace_id(&workspace_id)
            || !valid_connection_id(&connection_id)
            || !valid_idempotency_key(&request_id)
            || !valid_workspace_id(&repository_owner)
            || !valid_workspace_id(&repository_name)
            || issue_number == 0
            || body.len() > MAX_BODY_BYTES
            || body.chars().any(|ch| ch == '\0')
        {
            return Err("Golden write request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let payload = serde_json::json!({
            "repository_owner": repository_owner,
            "repository_name": repository_name,
            "issue_number": issue_number,
            "body": body,
        });
        map_response(
            client
                .post(format!(
                    "{base_url}/connections/{}/golden-write",
                    encode_path_component(&connection_id)
                ))
                .header("X-Workspace-ID", &workspace_id)
                .header("Idempotency-Key", &request_id)
                .json(&payload)
                .send(),
        )
    })
    .await
    .map_err(|_| "Golden write did not complete".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_bridge_rejects_invalid_ids_before_operator() {
        assert!(!valid_workspace_id(""));
        assert!(!valid_workspace_id("bad id"));
        assert!(!valid_workspace_id(&"x".repeat(MAX_ID_BYTES + 1)));
        assert!(valid_workspace_id("workspace-1"));
        assert!(!valid_connection_id("../escape"));
        assert!(!valid_connection_id("auth attempt"));
        assert!(!valid_idempotency_key(""));
        assert!(!valid_idempotency_key("has\nnewline"));
        assert!(valid_idempotency_key("idem-1"));
    }

    #[test]
    fn connection_path_segment_is_encoded_without_interpreting_path_controls() {
        assert_eq!(
            encode_path_component("connection/with spaces"),
            "connection%2Fwith%20spaces"
        );
    }

    #[test]
    fn open_fixed_verification_uri_refuses_non_allowlisted_destinations() {
        assert!(open_fixed_verification_uri("https://evil.example/device").is_err());
        assert!(open_fixed_verification_uri("http://github.com/login/device").is_err());
        assert!(open_fixed_verification_uri("https://github.com/login/device?x=1").is_err());
    }
}
