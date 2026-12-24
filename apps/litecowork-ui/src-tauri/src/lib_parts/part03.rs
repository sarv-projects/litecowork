#[tauri::command]
async fn set_context_document_status(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
    expected_version: u64,
    request_id: String,
    target_status: String,
) -> Result<ResourceDetailView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_resource_selection(&workspace_id, &resource_id)?;
        if expected_version == 0 || expected_version == u64::MAX
            || !valid_idempotency_key(&request_id)
            || !matches!(target_status.as_str(), "ACTIVE" | "REVOKED")
        {
            return Err("ContextDocument status request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .patch(format!("{}/resources/{}/context-document/status", workspace_url.trim_end_matches("/workspaces"), resource_id))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({ "status": target_status }))
            .send()
            .map_err(|_| "ContextDocument status could not be updated. Retry to resolve the same request.".to_owned())?;
        if response.status() != 200 {
            let body = read_bounded_response(response)?;
            let code = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|value| value.pointer("/error/code").and_then(serde_json::Value::as_str).map(str::to_owned));
            return Err(match code.as_deref() {
                Some("RESOURCE_CONFLICT") => "RESOURCE_CONFLICT: Resource changed. Refresh its current status before trying again.".to_owned(),
                Some("WORKSPACE_ARCHIVED") => "WORKSPACE_ARCHIVED: Archived Workspaces are read-only.".to_owned(),
                Some("NOT_FOUND") => "ContextDocument is unavailable in this Workspace.".to_owned(),
                _ => "ContextDocument status could not be updated.".to_owned(),
            });
        }
        let body = read_bounded_response(response)?;
        let wire: ResourceDetailWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported ContextDocument metadata".to_owned())?;
        if wire.resource_id != resource_id || wire.workspace_id != workspace_id
            || wire.context_document.as_ref().and_then(|value| value.get("status")).and_then(serde_json::Value::as_str) != Some(target_status.as_str())
            || wire.version != expected_version + 1
        {
            return Err("Local Runtime returned a different ContextDocument status".to_owned());
        }
        Ok(ResourceDetailView {
            resource_id: wire.resource_id,
            workspace_id: wire.workspace_id,
            kind: wire.kind,
            display_name: wire.display_name,
            current_revision_id: wire.current_revision_id,
            version: wire.version,
            context_document: wire.context_document,
        })
    }).await.map_err(|_| "ContextDocument status request did not complete".to_owned())?
}

#[tauri::command]
async fn list_resource_revisions(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
    cursor: Option<String>,
) -> Result<ResourceRevisionPageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_resource_selection(&workspace_id, &resource_id)?;
        if cursor
            .as_deref()
            .is_some_and(|value| value.is_empty() || value.len() > 4096)
        {
            return Err("Resource revision cursor is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let mut request = client
            .get(format!(
                "{}/resources/{}/revisions",
                workspace_url.trim_end_matches("/workspaces"),
                resource_id
            ))
            .header("X-Workspace-ID", &workspace_id)
            .query(&[("limit", "100")]);
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        let response = request
            .send()
            .map_err(|_| "Resource revision history is unavailable".to_owned())?;
        if !response.is_success() {
            return Err("Resource revision history is unavailable".to_owned());
        }
        let body = read_bounded_response(response)?;
        let wire: ResourceRevisionPageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported Resource history".to_owned())?;
        let items = wire
            .items
            .into_iter()
            .map(|item| {
                if item.revision.resource_id != resource_id
                    || item.revision.resource_revision_id.is_empty()
                {
                    return Err(
                        "Local Runtime returned history for a different Resource".to_owned()
                    );
                }
                Ok(ResourceRevisionView {
                    resource_revision_id: item.revision.resource_revision_id,
                    resource_id: item.revision.resource_id,
                    parent_revision_ids: item.revision.parent_revision_ids,
                    content_digest: item.revision.content_digest,
                    size_bytes: item.revision.size_bytes,
                    media_type: item.revision.media_type,
                    observed_at: item.revision.observed_at,
                    is_head: item.is_head,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(ResourceRevisionPageView {
            items,
            next_cursor: wire.next_cursor,
        })
    })
    .await
    .map_err(|_| "Resource revision history request did not complete".to_owned())?
}

#[tauri::command]
async fn create_resource_revision_upload(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
    expected_resource_version: u64,
    parent_revision_ids: Vec<String>,
    media_type: String,
    size_bytes: u64,
    expected_digest: String,
    request_id: String,
) -> Result<ResourceUploadView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_resource_selection(&workspace_id, &resource_id)?;
        if expected_resource_version == 0 || parent_revision_ids.is_empty() || parent_revision_ids.len() > 16
            || parent_revision_ids.iter().any(|id| id.is_empty() || id.len() > 200)
            || parent_revision_ids.iter().collect::<std::collections::HashSet<_>>().len() != parent_revision_ids.len()
            || media_type.is_empty() || media_type.len() > 160 || size_bytes > 100 * 1024 * 1024
            || expected_digest.len() != 71 || !expected_digest.starts_with("sha256:")
            || !expected_digest[7..].bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || !valid_idempotency_key(&request_id)
        {
            return Err("Resource revision selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client.post(format!("{}/resources/{}/revision-uploads", workspace_url.trim_end_matches("/workspaces"), resource_id))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_resource_version.to_string())
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({
                "media_type": media_type,
                "size_bytes": size_bytes,
                "expected_digest": expected_digest,
                "parent_revision_ids": parent_revision_ids,
            }))
            .send().map_err(|_| "Resource revision upload could not be started".to_owned())?;
        if response.status() == 409 {
            return Err("RESOURCE_CONFLICT: Resource changed. Reload its current revision and history, then choose the file again to start a new upload.".to_owned());
        }
        if !response.is_success() { return Err("Resource revision upload could not be started".to_owned()); }
        let body = read_bounded_response(response)?;
        let wire: ResourceUploadWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported revision upload session".to_owned())?;
        if wire.workspace_id != workspace_id || wire.resource_id.as_deref() != Some(resource_id.as_str())
            || wire.expected_resource_version != Some(expected_resource_version)
            || wire.parent_revision_ids != parent_revision_ids || wire.media_type != media_type
            || wire.expected_size_bytes != size_bytes || wire.expected_digest.as_deref() != Some(expected_digest.as_str())
        {
            return Err("Local Runtime returned an upload session for a different revision request".to_owned());
        }
        Ok(ResourceUploadView::from(wire))
    }).await.map_err(|_| "Resource revision upload request did not complete".to_owned())?
}

#[tauri::command]
async fn commit_resource_revision_upload(
    app: AppHandle,
    workspace_id: String,
    upload_id: String,
    request_id: String,
) -> Result<ResourceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_upload_scope(&workspace_id, &upload_id)?;
        if !valid_idempotency_key(&request_id) { return Err("Resource commit identity is invalid".to_owned()); }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client.post(format!("{}/resources/uploads/{}/commit", workspace_url.trim_end_matches("/workspaces"), upload_id))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", request_id)
            .send().map_err(|_| "Resource revision could not be committed".to_owned())?;
        if response.status() == 409 {
            return Err("RESOURCE_CONFLICT: The Resource changed while this upload was in progress. No revision was committed. Reload history and explicitly choose the content to retry.".to_owned());
        }
        if !response.is_success() { return Err("Resource revision could not be committed".to_owned()); }
        let body = read_bounded_response(response)?;
        let committed: CommittedResourceWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported committed revision".to_owned())?;
        if committed.resource.workspace_id != workspace_id { return Err("Resource revision committed to a different Workspace".to_owned()); }
        Ok(ResourceView {
            resource_id: committed.resource.resource_id,
            workspace_id: committed.resource.workspace_id,
            resource_revision_id: committed.revision.resource_revision_id,
            display_name: committed.resource.display_name,
            media_type: committed.revision.media_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
            content_digest: committed.revision.content_digest.unwrap_or_default(),
            size_bytes: committed.revision.size_bytes.unwrap_or_default(),
        })
    }).await.map_err(|_| "Resource revision commit request did not complete".to_owned())?
}

fn validate_resource_selection(workspace_id: &str, resource_id: &str) -> Result<(), String> {
    if workspace_id.is_empty()
        || resource_id.is_empty()
        || resource_id.len() > 160
        || !resource_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err("Resource selection is invalid".to_owned());
    }
    Ok(())
}

#[tauri::command]
async fn import_resource(
    app: AppHandle,
    workspace_id: String,
    display_name: String,
    media_type: String,
    content_base64: String,
    request_id: String,
) -> Result<ResourceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let display_name = display_name.trim();
        if workspace_id.is_empty() || display_name.is_empty() || display_name.len() > 240 {
            return Err("Resource selection is invalid".to_owned());
        }
        if !valid_idempotency_key(&request_id) {
            return Err("Resource intake request identity is invalid".to_owned());
        }
        if content_base64.len() > 14 * 1024 * 1024 {
            return Err("Resource exceeds the 10 MiB local intake limit".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(workspace_url.replace("/v1/workspaces", "/v1/resources/quick-import"))
            .header("X-Workspace-ID", workspace_id)
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({
                "display_name": display_name,
                "media_type": media_type,
                "content_base64": content_base64,
            }))
            .send()
            .map_err(|_| "Local Resource intake did not complete".to_owned())?;
        let body = read_bounded_response(response)?;
        serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported Resource response".to_owned())
    })
    .await
    .map_err(|_| "Resource intake did not complete".to_owned())?
}

#[tauri::command]
async fn create_resource_upload(
    app: AppHandle,
    workspace_id: String,
    display_name: String,
    media_type: String,
    size_bytes: u64,
    expected_digest: String,
    folder_relative_path: Option<String>,
    context_document: Option<serde_json::Value>,
    request_id: String,
) -> Result<ResourceUploadView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let name = display_name.trim();
        if workspace_id.is_empty() || name.is_empty() || name.len() > 240 {
            return Err("Resource selection is invalid".to_owned());
        }
        if size_bytes > 100 * 1024 * 1024 {
            return Err("A Resource upload cannot exceed 100 MiB".to_owned());
        }
        if expected_digest.len() != 71
            || !expected_digest.starts_with("sha256:")
            || !expected_digest[7..].bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("Resource upload requires a lowercase SHA-256 content digest".to_owned());
        }
        if folder_relative_path.as_deref().is_some_and(|path| path != name) {
            return Err("Folder import path must match the selected Resource display name".to_owned());
        }
        if let Some(metadata) = &context_document {
            let valid_workspace_notes = metadata.as_object().is_some_and(|object| {
                object.len() == 2
                    && metadata.get("kind").and_then(serde_json::Value::as_str) == Some("WORKSPACE_NOTES")
                    && metadata.get("owner_ref").and_then(serde_json::Value::as_object).is_some_and(|owner| {
                        owner.len() == 2
                            && owner.get("kind").and_then(serde_json::Value::as_str) == Some("WORKSPACE")
                            && owner.get("workspace_id").and_then(serde_json::Value::as_str) == Some(workspace_id.as_str())
                    })
            });
            if !valid_workspace_notes || folder_relative_path.is_some() {
                return Err("Only Workspace notes can be created here; choose Workspace notes without folder-import metadata".to_owned());
            }
        }
        if !valid_idempotency_key(&request_id) {
            return Err("Resource upload request identity is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let expected_folder_relative_path = folder_relative_path.clone();
        let expected_media_type = media_type.clone();
        let expected_digest = expected_digest.clone();
        let expected_context_document = context_document.clone();
        let mut upload_request = serde_json::json!({
            "workspace_id": workspace_id,
            "display_name": name,
            "media_type": media_type,
            "size_bytes": size_bytes,
            "expected_digest": expected_digest,
            "folder_import": folder_relative_path.map(|relative_path| serde_json::json!({ "relative_path": relative_path })),
        });
        if let Some(metadata) = &context_document {
            upload_request["context_document"] = metadata.clone();
        }
        let response = client
            .post(workspace_url.replace("/v1/workspaces", "/v1/resources/uploads"))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", request_id)
            .json(&upload_request)
            .send()
            .map_err(|_| "Local Resource upload could not be started".to_owned())?;
        let body = read_bounded_response(response)?;
        let wire: ResourceUploadWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported upload session".to_owned())?;
        if wire.workspace_id != workspace_id
            || wire.display_name != name
            || wire.media_type != expected_media_type
            || wire.expected_size_bytes != size_bytes
            || wire.expected_digest.as_deref() != Some(expected_digest.as_str())
            || wire.folder_import.as_ref().map(|origin| origin.relative_path.as_str()) != expected_folder_relative_path.as_deref()
            || !resource_upload_context_metadata_matches(wire.context_document.as_ref(), expected_context_document.as_ref())
        {
            return Err("Local Runtime returned an upload session for a different request".to_owned());
        }
        Ok(ResourceUploadView::from(wire))
    })
    .await
    .map_err(|_| "Resource upload session request did not complete".to_owned())?
}

fn resource_upload_context_metadata_matches(
    actual: Option<&serde_json::Value>,
    expected: Option<&serde_json::Value>,
) -> bool {
    match (actual, expected) {
        (None, None) => true,
        (Some(actual), Some(expected)) => {
            actual.as_object().is_some_and(|object| {
                object.len() == 2 && object.contains_key("kind") && object.contains_key("owner_ref")
            }) && expected.as_object().is_some_and(|object| {
                object.len() == 2 && object.contains_key("kind") && object.contains_key("owner_ref")
            }) && actual.get("kind") == expected.get("kind")
                && actual.get("owner_ref") == expected.get("owner_ref")
        }
        _ => false,
    }
}

#[tauri::command]
async fn get_resource_upload(
    app: AppHandle,
    workspace_id: String,
    upload_id: String,
) -> Result<ResourceUploadView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_upload_scope(&workspace_id, &upload_id)?;
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/resources/uploads/{}",
                workspace_url.trim_end_matches("/workspaces"),
                upload_id
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local Resource upload progress is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let wire: ResourceUploadWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported upload progress".to_owned())?;
        if wire.workspace_id != workspace_id || wire.upload_id != upload_id {
            return Err(
                "Local Runtime returned upload progress for a different request".to_owned(),
            );
        }
        Ok(ResourceUploadView::from(wire))
    })
    .await
    .map_err(|_| "Resource upload progress request did not complete".to_owned())?
}

#[tauri::command]
async fn upload_resource_chunk(
    app: AppHandle,
    workspace_id: String,
    upload_id: String,
    chunk_index: u64,
    content_range: String,
    chunk_sha256: String,
    content_base64: String,
    request_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_upload_scope(&workspace_id, &upload_id)?;
        if !valid_idempotency_key(&request_id) {
            return Err("Resource chunk request identity is invalid".to_owned());
        }
        if chunk_sha256.len() != 64
            || !chunk_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("Resource chunk digest is invalid".to_owned());
        }
        if content_base64.len() > 5_592_408 {
            return Err("Resource chunk encoding exceeds the 4 MiB transfer limit".to_owned());
        }
        let bytes = BASE64_STANDARD
            .decode(content_base64.as_bytes())
            .map_err(|_| "Resource chunk encoding is invalid".to_owned())?;
        if bytes.is_empty() || bytes.len() > 4 * 1024 * 1024 {
            return Err("Resource chunk must contain between 1 byte and 4 MiB".to_owned());
        }
        validate_content_range(&content_range, bytes.len())?;
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .put(format!(
                "{}/resources/uploads/{}/chunks/{}",
                workspace_url.trim_end_matches("/workspaces"),
                upload_id,
                chunk_index
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", request_id)
            .header("Content-Range", content_range)
            .header("X-Chunk-SHA256", chunk_sha256.to_ascii_lowercase())
            .header("Content-Type", "application/octet-stream")
            .body(bytes)
            .send()
            .map_err(|_| "Resource chunk transfer did not complete".to_owned())?;
        if !response.is_success() {
            return Err(
                "Local Runtime rejected this Resource chunk; progress is safe to resume".to_owned(),
            );
        }
        Ok(())
    })
    .await
    .map_err(|_| "Resource chunk transfer did not complete".to_owned())?
}

#[tauri::command]
async fn commit_resource_upload(
    app: AppHandle,
    workspace_id: String,
    upload_id: String,
    request_id: String,
) -> Result<ResourceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_upload_scope(&workspace_id, &upload_id)?;
        if !valid_idempotency_key(&request_id) {
            return Err("Resource commit request identity is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{}/resources/uploads/{}/commit",
                workspace_url.trim_end_matches("/workspaces"),
                upload_id
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", request_id)
            .send()
            .map_err(|_| "Resource upload could not be committed".to_owned())?;
        let body = read_bounded_response(response)?;
        let committed: CommittedResourceWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported committed Resource".to_owned())?;
        if committed.resource.workspace_id != workspace_id {
            return Err("Local Runtime committed a Resource to a different Workspace".to_owned());
        }
        Ok(ResourceView {
            resource_id: committed.resource.resource_id,
            workspace_id: committed.resource.workspace_id,
            resource_revision_id: committed.revision.resource_revision_id,
            display_name: committed.resource.display_name,
            media_type: committed
                .revision
                .media_type
                .unwrap_or_else(|| "application/octet-stream".to_owned()),
            content_digest: committed.revision.content_digest.unwrap_or_default(),
            size_bytes: committed.revision.size_bytes.unwrap_or_default(),
        })
    })
    .await
    .map_err(|_| "Resource upload commit request did not complete".to_owned())?
}

fn validate_upload_scope(workspace_id: &str, upload_id: &str) -> Result<(), String> {
    if workspace_id.is_empty()
        || upload_id.is_empty()
        || upload_id.len() > 160
        || !upload_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err("Resource upload selection is invalid".to_owned());
    }
    Ok(())
}

fn validate_content_range(value: &str, body_size: usize) -> Result<(), String> {
    if value.len() > 128 {
        return Err("Resource chunk range is invalid".to_owned());
    }
    let Some(range) = value.strip_prefix("bytes ") else {
        return Err("Resource chunk range is invalid".to_owned());
    };
    let Some((offsets, total)) = range.split_once('/') else {
        return Err("Resource chunk range is invalid".to_owned());
    };
    let Some((start, end)) = offsets.split_once('-') else {
        return Err("Resource chunk range is invalid".to_owned());
    };
    let start = start
        .parse::<u64>()
        .map_err(|_| "Resource chunk range is invalid".to_owned())?;
    let end = end
        .parse::<u64>()
        .map_err(|_| "Resource chunk range is invalid".to_owned())?;
    let total = total
        .parse::<u64>()
        .map_err(|_| "Resource chunk range is invalid".to_owned())?;
    if end < start
        || end.saturating_sub(start).saturating_add(1) != body_size as u64
        || end >= total
        || total > 100 * 1024 * 1024
    {
        return Err("Resource chunk range does not match its bounded body".to_owned());
    }
    Ok(())
}

#[tauri::command]
async fn list_resources(
    app: AppHandle,
    workspace_id: String,
    cursor: Option<String>,
) -> Result<ResourcePageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, workspace_url) = operator_client(&app)?;
        let url = workspace_url.replace("/v1/workspaces", "/v1/resources");
        let mut request = client
            .get(&url)
            .header("X-Workspace-ID", workspace_id)
            .query(&[("limit", "100")]);
        if let Some(cursor) = cursor {
            if cursor.is_empty() || cursor.len() > 2048 {
                return Err("Resource page cursor is invalid".to_owned());
            }
            request = request.query(&[("cursor", cursor)]);
        }
        let response = request
            .send()
            .map_err(|_| "Local Resource list is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: ResourceListWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported Resource list".to_owned())?;
        Ok(ResourcePageView {
            items: page.items,
            next_cursor: page.next_cursor,
        })
    })
    .await
    .map_err(|_| "Resource list request did not complete".to_owned())?
}

const MAX_RESOURCE_INDEX_MATCHES: usize = 32;
const MAX_INDEXED_RESOURCE_BYTES: u64 = 1_048_576;

fn valid_resource_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn indexed_query_terms(query: &str) -> Result<Vec<String>, String> {
    let mut terms = std::collections::BTreeSet::new();
    let mut current = String::new();
    for character in query.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            current.push(character);
            if current.chars().count() > 128 {
                return Err("Resource search query contains an overlong indexed term".to_owned());
            }
        } else if !current.is_empty() {
            terms.insert(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        terms.insert(current);
    }
    if terms.is_empty() || terms.len() > MAX_RESOURCE_INDEX_MATCHES {
        return Err("Resource search query has an invalid indexed term count".to_owned());
    }
    Ok(terms.into_iter().collect())
}

fn map_resource_search_page(
    selected_workspace_id: &str,
    requested_mode: &str,
    query: &str,
    page: ResourceSearchPageWire,
) -> Result<ResourceSearchPageView, String> {
    if page.mode != requested_mode {
        return Err("Local Runtime returned a Resource search mode mismatch".to_owned());
    }
    let expected_terms = if requested_mode == "INDEXED_CONTENT" {
        Some(indexed_query_terms(query)?)
    } else {
        None
    };
    let items = page
        .items
        .into_iter()
        .map(|item| {
            if item.resource_ref.workspace_id != selected_workspace_id
                || item.resource_ref.resource_id.trim().is_empty()
            {
                return Err("Local Runtime returned a Resource search result outside the selected Workspace".to_owned());
            }
            let resource_revision_id = item
                .resource_ref
                .revision_id
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| "Local Runtime returned an unpinned Resource search result".to_owned())?;
            if !valid_resource_sha256(&item.source_content_digest) {
                return Err("Local Runtime returned an invalid Resource source digest".to_owned());
            }
            if item.source_matches.len() > MAX_RESOURCE_INDEX_MATCHES {
                return Err("Local Runtime returned too many Resource source matches".to_owned());
            }
            if let Some(expected_terms) = expected_terms.as_ref() {
                if !item.match_reasons.iter().any(|reason| reason == "CONTENT_INDEXED")
                    || item.source_matches.len() != expected_terms.len()
                {
                    return Err("Local Runtime returned incomplete indexed Resource source matches".to_owned());
                }
                let mut returned_terms = std::collections::BTreeSet::new();
                let mut ranges = Vec::with_capacity(item.source_matches.len());
                for source_match in &item.source_matches {
                    let term_chars = source_match.term.chars().count();
                    if term_chars == 0
                        || term_chars > 128
                        || !source_match.term.chars().all(char::is_alphanumeric)
                        || source_match.term.chars().flat_map(char::to_lowercase).collect::<String>() != source_match.term
                        || !returned_terms.insert(source_match.term.as_str())
                        || source_match.start_utf8_byte >= source_match.end_utf8_byte_exclusive
                        || source_match.end_utf8_byte_exclusive > MAX_INDEXED_RESOURCE_BYTES
                    {
                        return Err("Local Runtime returned an invalid or duplicate Resource source span".to_owned());
                    }
                    ranges.push((source_match.start_utf8_byte, source_match.end_utf8_byte_exclusive));
                }
                ranges.sort_unstable();
                if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0)
                    || returned_terms.iter().copied().ne(expected_terms.iter().map(String::as_str))
                {
                    return Err("Local Runtime returned overlapping or query-mismatched Resource source spans".to_owned());
                }
            } else if !item.source_matches.is_empty() {
                return Err("Local Runtime returned indexed source spans for a non-indexed Resource search".to_owned());
            }
            Ok(ResourceSearchResultView {
                resource_id: item.resource_ref.resource_id,
                resource_revision_id,
                source_content_digest: item.source_content_digest,
                source_matches: item
                    .source_matches
                    .into_iter()
                    .map(|source_match| ResourceTextMatchView {
                        term: source_match.term,
                        start_utf8_byte: source_match.start_utf8_byte,
                        end_utf8_byte_exclusive: source_match.end_utf8_byte_exclusive,
                    })
                    .collect(),
                display_name: item.display_name,
                freshness: item.freshness,
                match_reasons: item.match_reasons,
                snippet: item.snippet,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(ResourceSearchPageView {
        items,
        next_cursor: page.next_cursor,
        mode: page.mode,
        content_scan: page.content_scan.map(|scan| ResourceContentScanView {
            candidates_scanned: scan.candidates_scanned,
            text_resources_checked: scan.text_resources_checked,
            skipped_unsupported_type: scan.skipped_unsupported_type,
            skipped_over_file_limit: scan.skipped_over_file_limit,
            skipped_revision_changed: scan.skipped_revision_changed,
            byte_budget_exhausted: scan.byte_budget_exhausted,
            candidate_budget_exhausted: scan.candidate_budget_exhausted,
            max_candidates: scan.max_candidates,
            max_file_bytes: scan.max_file_bytes,
            max_total_bytes: scan.max_total_bytes,
        }),
    })
}

#[tauri::command]
async fn search_resources(
    app: AppHandle,
    workspace_id: String,
    query: String,
    mode: String,
    kind: Option<String>,
    freshness: Option<String>,
    cursor: Option<String>,
) -> Result<ResourceSearchPageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.is_empty()
            || query.len() > 256
            || query.contains('\0')
            || !matches!(
                mode.as_str(),
                "METADATA" | "ON_DEMAND_CONTENT" | "INDEXED_CONTENT"
            )
            || kind.as_deref().is_some_and(|value| {
                !matches!(
                    value,
                    "FILE" | "FOLDER" | "ARTIFACT" | "CONNECTOR_OBJECT" | "WEB_RESOURCE" | "OTHER"
                )
            })
            || freshness.as_deref().is_some_and(|value| {
                !matches!(value, "CURRENT" | "STALE" | "UNKNOWN" | "UNAVAILABLE")
            })
        {
            return Err("Resource search query is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let url = workspace_url.replace("/v1/workspaces", "/v1/resources/search");
        let mut request = client
            .get(&url)
            .header("X-Workspace-ID", &workspace_id)
            .query(&[
                ("q", query.as_str()),
                ("mode", mode.as_str()),
                ("limit", "100"),
            ]);
        if let Some(kind) = kind.as_deref() {
            request = request.query(&[("kind", kind)]);
        }
        if let Some(freshness) = freshness.as_deref() {
            request = request.query(&[("freshness", freshness)]);
        }
        if let Some(cursor) = cursor {
            if cursor.is_empty() || cursor.len() > 4096 {
                return Err("Resource search cursor is invalid".to_owned());
            }
            request = request.query(&[("cursor", cursor)]);
        }
        let response = request
            .send()
            .map_err(|_| "Local Resource search is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: ResourceSearchPageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported Resource search page".to_owned())?;
        map_resource_search_page(&workspace_id, &mode, &query, page)
    })
    .await
    .map_err(|_| "Resource search request did not complete".to_owned())?
}

#[tauri::command]
async fn rebuild_resource_text_index(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
    resource_revision_id: String,
    content_digest: String,
    request_id: String,
) -> Result<ResourceTextIndexRebuildView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let valid_id = |value: &str| {
            !value.is_empty()
                && value.len() <= 160
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        };
        if workspace_id.is_empty()
            || !valid_id(&resource_id)
            || !valid_id(&resource_revision_id)
            || content_digest.len() != 71
            || !content_digest.starts_with("sha256:")
            || !content_digest[7..].bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !valid_idempotency_key(&request_id)
        {
            return Err("Resource index rebuild selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let url = workspace_url.replace(
            "/v1/workspaces",
            &format!("/v1/resources/{resource_id}/text-index/rebuild"),
        );
        let response = client
            .post(&url)
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .json(&serde_json::json!({
                "resource_revision_id": resource_revision_id,
                "content_digest": content_digest,
            }))
            .send()
            .map_err(|_| "Local Resource index rebuild is unavailable".to_owned())?;
        let body = read_bounded_response(response).map_err(|error| {
            if error.contains("[CONFLICT;") {
                "The Resource head, index eligibility, or request ID changed. Reload the Library before retrying the index rebuild.".to_owned()
            } else {
                error
            }
        })?;
        let wire: ResourceTextIndexRebuildWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported Resource index result".to_owned())?;
        let valid_result = wire.request_id == request_id
            && wire.workspace_id == workspace_id
            && wire.resource_id == resource_id
            && wire.resource_revision_id == resource_revision_id
            && wire.content_digest == content_digest
            && !wire.correlation_id.is_empty()
            && wire.correlation_id.len() <= 128
            && wire.correlation_id.bytes().all(|byte| byte.is_ascii_graphic())
            && match (wire.outcome.as_str(), wire.reason.as_deref()) {
                ("INDEXED", None) => true,
                ("NOT_INDEXABLE", Some(reason)) => matches!(
                    reason,
                    "UNSUPPORTED_TYPE" | "OVER_SIZE_LIMIT" | "INVALID_UTF8"
                        | "CONTROL_CHARACTERS" | "TERM_LIMIT_EXCEEDED"
                ),
                _ => false,
            };
        if !valid_result {
            return Err("Local Runtime returned an invalid Resource index result".to_owned());
        }
        Ok(ResourceTextIndexRebuildView {
            request_id: wire.request_id,
            correlation_id: wire.correlation_id,
            workspace_id: wire.workspace_id,
            resource_id: wire.resource_id,
            resource_revision_id: wire.resource_revision_id,
            content_digest: wire.content_digest,
            outcome: wire.outcome,
            reason: wire.reason,
        })
    })
    .await
    .map_err(|_| "Resource index rebuild request did not complete".to_owned())?
}

#[tauri::command]
async fn preview_resource_text(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
    revision_id: String,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.is_empty()
            || resource_id.is_empty()
            || resource_id.len() > 160
            || !resource_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || revision_id.is_empty()
            || revision_id.len() > 160
            || !revision_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err("Resource selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/resources/{}/content",
                workspace_url.trim_end_matches("/workspaces"),
                resource_id
            ))
            .header("X-Workspace-ID", workspace_id)
            .query(&[
                ("revision_id", revision_id.as_str()),
                ("max_bytes", "1048576"),
            ])
            .send()
            .map_err(|_| "Local Resource content is unavailable".to_owned())?;
        if !response.is_success() {
            return Err(read_bounded_response(response).err().unwrap_or_else(|| {
                "Local Runtime could not read this Resource revision".to_owned()
            }));
        }
        if response.header("x-resource-revision-id") != Some(revision_id.as_str()) {
            return Err(
                "Local Runtime returned content for a different Resource revision".to_owned(),
            );
        }
        let media_type = response.header("x-resource-media-type").unwrap_or("");
        let normalized_media_type = media_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let is_text = normalized_media_type.starts_with("text/")
            || matches!(
                normalized_media_type.as_str(),
                "application/json"
                    | "application/xml"
                    | "application/yaml"
                    | "application/x-yaml"
                    | "application/javascript"
            );
        if !is_text {
            return Err("Preview is available for text files only".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|length| length > 1024 * 1024)
        {
            return Err("Text preview is limited to 1 MiB".to_owned());
        }
        let mut bytes = Vec::new();
        response
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Resource text preview could not be read".to_owned())?;
        if bytes.len() > 1024 * 1024 {
            return Err("Text preview is limited to 1 MiB".to_owned());
        }
        String::from_utf8(bytes).map_err(|_| "This text file is not valid UTF-8".to_owned())
    })
    .await
    .map_err(|_| "Resource preview request did not complete".to_owned())?
}

fn verify_resource_preview_bytes(
    bytes: Vec<u8>,
    response_revision_id: Option<&str>,
    expected_revision_id: &str,
    expected_content_digest: &str,
) -> Result<ResourceTextPreviewWithProvenanceView, String> {
    if response_revision_id != Some(expected_revision_id) {
        return Err("Local Runtime returned content for a different Resource revision".to_owned());
    }
    if !valid_resource_sha256(expected_content_digest) {
        return Err("The indexed Resource content digest is invalid".to_owned());
    }
    use sha2::{Digest, Sha256};
    let actual_digest = format!("sha256:{:x}", Sha256::digest(&bytes));
    if actual_digest != expected_content_digest {
        return Err("Resource content no longer matches the indexed search result".to_owned());
    }
    let text =
        String::from_utf8(bytes).map_err(|_| "This text file is not valid UTF-8".to_owned())?;
    Ok(ResourceTextPreviewWithProvenanceView {
        text,
        resource_revision_id: expected_revision_id.to_owned(),
        content_digest: actual_digest,
    })
}

/// Search-derived spans must use this exact-revision, digest-verified preview path.
/// Ordinary Library previews continue to use `preview_resource_text` above.
#[tauri::command]
async fn preview_resource_text_with_provenance(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
    revision_id: String,
    expected_content_digest: String,
) -> Result<ResourceTextPreviewWithProvenanceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.is_empty()
            || resource_id.is_empty()
            || resource_id.len() > 160
            || !resource_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || revision_id.is_empty()
            || revision_id.len() > 160
            || !revision_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || !valid_resource_sha256(&expected_content_digest)
        {
            return Err("Resource search preview selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/resources/{}/content",
                workspace_url.trim_end_matches("/workspaces"),
                resource_id
            ))
            .header("X-Workspace-ID", &workspace_id)
            .query(&[
                ("revision_id", revision_id.as_str()),
                ("max_bytes", "1048576"),
            ])
            .send()
            .map_err(|_| "Local Resource content is unavailable".to_owned())?;
        if !response.is_success() {
            return Err(read_bounded_response(response).err().unwrap_or_else(|| {
                "Local Runtime could not read this Resource revision".to_owned()
            }));
        }
        let response_revision_id = response.header("x-resource-revision-id").map(str::to_owned);
        if response_revision_id.as_deref() != Some(revision_id.as_str()) {
            return Err(
                "Local Runtime returned content for a different Resource revision".to_owned(),
            );
        }
        let media_type = response.header("x-resource-media-type").unwrap_or("");
        let normalized_media_type = media_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let is_text = normalized_media_type.starts_with("text/")
            || matches!(
                normalized_media_type.as_str(),
                "application/json"
                    | "application/xml"
                    | "application/yaml"
                    | "application/x-yaml"
                    | "application/javascript"
            );
        if !is_text {
            return Err("Preview is available for text files only".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|length| length > 1024 * 1024)
        {
            return Err("Text preview is limited to 1 MiB".to_owned());
        }
        let mut bytes = Vec::new();
        response
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Resource text preview could not be read".to_owned())?;
        if bytes.len() > 1024 * 1024 {
            return Err("Text preview is limited to 1 MiB".to_owned());
        }
        verify_resource_preview_bytes(
            bytes,
            response_revision_id.as_deref(),
            &revision_id,
            &expected_content_digest,
        )
    })
    .await
    .map_err(|_| "Resource preview request did not complete".to_owned())?
}

fn fetch_workspaces(app: &AppHandle) -> Result<Vec<WorkspaceView>, String> {
    let (client, url) = operator_client(app)?;
    let response = client
        .get(url)
        .send()
        .map_err(|_| "Local Operator API is not responding".to_owned())?;
    let body = read_bounded_response(response)?;
    let response: WorkspaceListWire = serde_json::from_slice(&body)
        .map_err(|_| "Local Operator API returned an unsupported Workspace response".to_owned())?;
    Ok(response
        .items
        .into_iter()
        .map(WorkspaceView::from)
        .collect())
}

fn create_workspace_request(
    app: &AppHandle,
    name: String,
    request_id: String,
) -> Result<WorkspaceView, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 160 {
        return Err("Workspace name must contain 1 to 160 bytes".to_owned());
    }
    if !valid_idempotency_key(&request_id) {
        return Err("Workspace request identifier is invalid".to_owned());
    }
    let (client, url) = operator_client(app)?;
    let response = client
        .post(url)
        .header("Idempotency-Key", request_id)
        .json(&serde_json::json!({ "name": name }))
        .send()
        .map_err(|_| "Local Operator API is not responding".to_owned())?;
    if !response.is_success() {
        return Err("Workspace could not be created by the local Runtime".to_owned());
    }
    let body = read_bounded_response(response)?;
    let response: WorkspaceWire = serde_json::from_slice(&body)
        .map_err(|_| "Local Operator API returned an unsupported Workspace response".to_owned())?;
    Ok(WorkspaceView::from(response))
}

fn operator_client(app: &AppHandle) -> Result<(LocalOperatorClient, String), String> {
    let (client, _) = validated_operator_connection(app, None, None)?;
    Ok((client, "/v1/workspaces".to_owned()))
}

fn validated_operator_connection(
    app: &AppHandle,
    expected_runtime_id: Option<&str>,
    expected_incarnation_id: Option<&str>,
) -> Result<(LocalOperatorClient, OperatorReadinessWire), String> {
    validated_operator_connection_until(
        app,
        expected_runtime_id,
        expected_incarnation_id,
        Instant::now() + OPERATOR_READINESS_PROBE_TIMEOUT,
    )
}

fn validated_operator_connection_until(
    app: &AppHandle,
    expected_runtime_id: Option<&str>,
    expected_incarnation_id: Option<&str>,
    deadline: Instant,
) -> Result<(LocalOperatorClient, OperatorReadinessWire), String> {
    let client = LocalOperatorClient::new(app)?;
    validate_operator_client_until(
        client,
        expected_runtime_id,
        expected_incarnation_id,
        deadline,
    )
}

fn validate_operator_client_until(
    client: LocalOperatorClient,
    expected_runtime_id: Option<&str>,
    expected_incarnation_id: Option<&str>,
    deadline: Instant,
) -> Result<(LocalOperatorClient, OperatorReadinessWire), String> {
    let response = client
        .get("/v1/operator/readiness")
        .send_with_deadline(deadline.min(Instant::now() + OPERATOR_READINESS_PROBE_TIMEOUT))
        .map_err(|_| "Local Operator API is not ready".to_owned())?;
    let body = read_bounded_response(response)?;
    let readiness: OperatorReadinessWire = serde_json::from_slice(&body)
        .map_err(|_| "Local Operator API returned an unsupported readiness response".to_owned())?;
    if readiness.operator_state != "SERVING" || readiness.api_contract_version != 1 {
        return Err("Local Operator API is not ready".to_owned());
    }
    if expected_runtime_id.is_some_and(|id| id != readiness.runtime_id)
        || expected_incarnation_id.is_some_and(|id| id != readiness.local_incarnation_id)
    {
        return Err(
            "Local Operator connection does not match the current daemon status".to_owned(),
        );
    }
    Ok((client, readiness))
}

/// Native-only Operator client. It derives the endpoint from Tauri's trusted data
/// directory, authenticates the daemon through the platform's OS IPC boundary,
/// and performs one framed request per connection. No endpoint or handle crosses
/// into the WebView.
struct LocalOperatorClient {
    #[cfg(unix)]
    endpoint: UnixEndpoint,
    #[cfg(unix)]
    expected_peer_uid: u32,
    #[cfg(windows)]
    endpoint: WindowsEndpoint,
}

