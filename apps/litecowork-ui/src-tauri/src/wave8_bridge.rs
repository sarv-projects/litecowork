use super::*;

#[tauri::command]
pub(crate) async fn wave8_get_status(app: AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .get("/v1/wave8/status".to_owned())
            .send()
            .map_err(|_| "Wave 8 status is unavailable from the local Runtime".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid Wave 8 status payload".to_owned())
    })
    .await
    .map_err(|_| "Wave 8 status request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn wave8_cua_observe(app: AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .get("/v1/wave8/cua/observe".to_owned())
            .send()
            .map_err(|_| "Desktop CUA observation failed".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid CUA observation payload".to_owned())
    })
    .await
    .map_err(|_| "Desktop CUA request did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn wave8_cua_takeover(
    app: AppHandle,
    mode: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .post("/v1/wave8/cua/takeover".to_owned())
            .json(&serde_json::json!({ "mode": mode }))
            .send()
            .map_err(|_| "Live View takeover toggle failed".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid takeover payload".to_owned())
    })
    .await
    .map_err(|_| "Live View takeover did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn wave8_cdp_discover(
    app: AppHandle,
    debug_port: Option<u16>,
    validate_url: Option<String>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .post("/v1/wave8/cdp/discover".to_owned())
            .json(&serde_json::json!({
                "debug_port": debug_port,
                "validate_url": validate_url,
            }))
            .send()
            .map_err(|_| "Direct-CDP discovery failed".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid CDP discovery payload".to_owned())
    })
    .await
    .map_err(|_| "Direct-CDP discovery did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn wave8_brain_get(app: AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .get("/v1/wave8/brain".to_owned())
            .send()
            .map_err(|_| "Knowledge Brain load failed".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid Knowledge Brain payload".to_owned())
    })
    .await
    .map_err(|_| "Knowledge Brain load did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn wave8_brain_put(
    app: AppHandle,
    filename: String,
    content: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .post("/v1/wave8/brain".to_owned())
            .json(&serde_json::json!({ "filename": filename, "content": content }))
            .send()
            .map_err(|_| "Knowledge Brain save failed".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid Knowledge Brain save payload".to_owned())
    })
    .await
    .map_err(|_| "Knowledge Brain save did not complete".to_owned())?
}

#[tauri::command]
pub(crate) async fn wave8_terminal_exec(
    app: AppHandle,
    command: String,
    cwd: Option<String>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, _) = operator_client(&app)?;
        let response = client
            .post("/v1/wave8/terminal/exec".to_owned())
            .json(&serde_json::json!({ "command": command, "cwd": cwd }))
            .send()
            .map_err(|_| "Terminal execution request failed".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body).map_err(|_| "Invalid terminal execution payload".to_owned())
    })
    .await
    .map_err(|_| "Terminal execution did not complete".to_owned())?
}
