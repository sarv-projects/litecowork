#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskPlanningReadinessView {
    task_id: String,
    task_version: u64,
    task_spec_revision: u64,
    task_status: String,
    observed_at: String,
    dispatch_available: bool,
    planning_started: bool,
    agent_session_started: bool,
    plan_created: bool,
    blockers: Vec<TaskPlanningBlocker>,
}

impl TryFrom<TaskPlanningReadinessWire> for TaskPlanningReadinessView {
    type Error = String;

    fn try_from(value: TaskPlanningReadinessWire) -> Result<Self, Self::Error> {
        let valid_status = matches!(
            value.task_status.as_str(),
            "READY"
                | "RUNNING"
                | "WAITING_USER"
                | "BLOCKED"
                | "VERIFYING"
                | "NEEDS_USER"
                | "INCOMPLETE"
                | "PAUSE_REQUESTED"
                | "PAUSED"
                | "COMPLETED"
                | "FAILED"
                | "CANCEL_REQUESTED"
                | "CANCELLED"
        );
        let known_timestamp = value.observed_at.len() <= 128
            && value.observed_at.contains('T')
            && (value.observed_at.ends_with('Z') || value.observed_at.contains('+'));
        if value.task_id.is_empty()
            || value.task_id.len() > 200
            || value.task_version == 0
            || value.task_spec_revision == 0
            || !valid_status
            || !known_timestamp
            || value.dispatch_available
            || value.planning_started
            || value.agent_session_started
            || value.plan_created
            || value.blockers.len() > 11
        {
            return Err(
                "Local Runtime returned an unsupported planning readiness response".to_owned(),
            );
        }
        let mut seen = std::collections::HashSet::new();
        if value.blockers.iter().any(|blocker| !seen.insert(*blocker)) {
            return Err("Local Runtime returned duplicate planning readiness blockers".to_owned());
        }
        Ok(Self {
            task_id: value.task_id,
            task_version: value.task_version,
            task_spec_revision: value.task_spec_revision,
            task_status: value.task_status,
            observed_at: value.observed_at,
            dispatch_available: false,
            planning_started: false,
            agent_session_started: false,
            plan_created: false,
            blockers: value.blockers,
        })
    }
}

fn validate_task_planning_readiness_identity(
    view: TaskPlanningReadinessView,
    expected_task_id: &str,
    expected_task_version: u64,
) -> Result<TaskPlanningReadinessView, String> {
    if view.task_id != expected_task_id || view.task_version != expected_task_version {
        return Err(
            "Task changed; reload the latest Task before checking planning readiness".to_owned(),
        );
    }
    Ok(view)
}

impl From<TaskViewWire> for TaskDetailView {
    fn from(view: TaskViewWire) -> Self {
        Self {
            task_id: view.task.task_id,
            workspace_id: view.task.workspace_id,
            conversation_id: view.task.conversation_id,
            source_message_refs: view.current_spec_revision.source_message_refs,
            origin_coworker_id: view.task.origin_coworker_id,
            origin_coworker_revision: view.task.origin_coworker_revision,
            current_spec_revision: view.task.current_spec_revision,
            current_plan_revision: view.task.current_plan_revision,
            status: view.task.status,
            task_version: view.task.version,
            objective: view.current_spec_revision.objective,
            input_refs: view
                .current_spec_revision
                .input_refs
                .into_iter()
                .map(|input| PinnedResourceRefView {
                    workspace_id: input.workspace_id,
                    resource_id: input.resource_id,
                    revision_id: input.revision_id,
                })
                .collect(),
            delegation_policy_snapshot: view.current_spec_revision.delegation_policy_snapshot,
            allowed_commands: view.allowed_commands,
            plan_spec_revision: None,
            plan_is_stale: false,
            planned_steps: Vec::new(),
            created_at: view.task.created_at,
            updated_at: view.task.updated_at,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
struct OperatorReadinessWire {
    operator_state: String,
    runtime_id: String,
    local_incarnation_id: String,
    api_contract_version: u32,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceView {
    resource_id: String,
    workspace_id: String,
    resource_revision_id: String,
    display_name: String,
    media_type: String,
    content_digest: String,
    size_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceDetailView {
    resource_id: String,
    workspace_id: String,
    kind: String,
    display_name: String,
    current_revision_id: Option<String>,
    version: u64,
    context_document: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct ResourceDetailWire {
    resource_id: String,
    workspace_id: String,
    kind: String,
    display_name: String,
    current_revision_id: Option<String>,
    version: u64,
    context_document: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceRevisionView {
    resource_revision_id: String,
    resource_id: String,
    parent_revision_ids: Vec<String>,
    content_digest: Option<String>,
    size_bytes: Option<u64>,
    media_type: Option<String>,
    observed_at: String,
    is_head: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceRevisionPageView {
    items: Vec<ResourceRevisionView>,
    next_cursor: Option<String>,
}

#[derive(serde::Deserialize)]
struct ResourceRevisionPageWire {
    items: Vec<ResourceRevisionViewWire>,
    next_cursor: Option<String>,
}

#[derive(serde::Deserialize)]
struct ResourceRevisionViewWire {
    revision: ResourceRevisionWire,
    is_head: bool,
}

#[derive(serde::Deserialize)]
struct ResourceRevisionWire {
    resource_revision_id: String,
    resource_id: String,
    parent_revision_ids: Vec<String>,
    content_digest: Option<String>,
    size_bytes: Option<u64>,
    media_type: Option<String>,
    observed_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourcePageView {
    items: Vec<ResourceView>,
    next_cursor: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceListWire {
    items: Vec<ResourceView>,
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceSearchResultView {
    resource_id: String,
    resource_revision_id: String,
    source_content_digest: String,
    source_matches: Vec<ResourceTextMatchView>,
    display_name: String,
    freshness: String,
    match_reasons: Vec<String>,
    snippet: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceTextMatchView {
    term: String,
    start_utf8_byte: u64,
    end_utf8_byte_exclusive: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceTextPreviewWithProvenanceView {
    text: String,
    resource_revision_id: String,
    content_digest: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceSearchPageView {
    items: Vec<ResourceSearchResultView>,
    next_cursor: Option<String>,
    mode: String,
    content_scan: Option<ResourceContentScanView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceTextIndexRebuildView {
    request_id: String,
    correlation_id: String,
    workspace_id: String,
    resource_id: String,
    resource_revision_id: String,
    content_digest: String,
    outcome: String,
    reason: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceTextIndexRebuildWire {
    request_id: String,
    correlation_id: String,
    workspace_id: String,
    resource_id: String,
    resource_revision_id: String,
    content_digest: String,
    outcome: String,
    reason: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceContentScanView {
    candidates_scanned: usize,
    text_resources_checked: usize,
    skipped_unsupported_type: usize,
    skipped_over_file_limit: usize,
    skipped_revision_changed: usize,
    byte_budget_exhausted: bool,
    candidate_budget_exhausted: bool,
    max_candidates: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
}

#[derive(serde::Deserialize)]
struct ResourceContentScanWire {
    candidates_scanned: usize,
    text_resources_checked: usize,
    skipped_unsupported_type: usize,
    skipped_over_file_limit: usize,
    skipped_revision_changed: usize,
    byte_budget_exhausted: bool,
    candidate_budget_exhausted: bool,
    max_candidates: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
}

#[derive(serde::Deserialize)]
struct ResourceSearchPageWire {
    items: Vec<ResourceSearchResultWire>,
    next_cursor: Option<String>,
    mode: String,
    content_scan: Option<ResourceContentScanWire>,
}

#[derive(serde::Deserialize)]
struct ResourceSearchResultWire {
    resource_ref: ResourceSearchRefWire,
    source_content_digest: String,
    source_matches: Vec<ResourceTextMatchWire>,
    display_name: String,
    freshness: String,
    match_reasons: Vec<String>,
    snippet: Option<String>,
}

#[derive(serde::Deserialize)]
struct ResourceSearchRefWire {
    workspace_id: String,
    resource_id: String,
    revision_id: Option<String>,
}

#[derive(serde::Deserialize)]
struct ResourceTextMatchWire {
    term: String,
    start_utf8_byte: u64,
    end_utf8_byte_exclusive: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadRangeView {
    start_offset: u64,
    end_offset_inclusive: u64,
    sha256: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceUploadView {
    upload_id: String,
    workspace_id: String,
    display_name: String,
    media_type: String,
    expected_size_bytes: u64,
    expected_digest: Option<String>,
    context_document: Option<serde_json::Value>,
    folder_relative_path: Option<String>,
    resource_id: Option<String>,
    committed_resource_id: Option<String>,
    expected_resource_version: Option<u64>,
    parent_revision_ids: Vec<String>,
    chunk_size_bytes: u64,
    received_ranges: Vec<UploadRangeView>,
    next_missing_offset: u64,
    state: String,
    expires_at: String,
}

#[derive(serde::Deserialize)]
struct ResourceUploadWire {
    upload_id: String,
    workspace_id: String,
    display_name: String,
    media_type: String,
    expected_size_bytes: u64,
    expected_digest: Option<String>,
    context_document: Option<serde_json::Value>,
    folder_import: Option<FolderImportWire>,
    resource_id: Option<String>,
    committed_resource_id: Option<String>,
    expected_resource_version: Option<u64>,
    parent_revision_ids: Vec<String>,
    chunk_size_bytes: u64,
    received_ranges: Vec<UploadRangeWire>,
    next_missing_offset: u64,
    state: String,
    expires_at: String,
}

#[derive(serde::Deserialize)]
struct FolderImportWire {
    relative_path: String,
}

#[derive(serde::Deserialize)]
struct UploadRangeWire {
    start_offset: u64,
    end_offset_inclusive: u64,
    sha256: String,
}

impl From<ResourceUploadWire> for ResourceUploadView {
    fn from(wire: ResourceUploadWire) -> Self {
        Self {
            upload_id: wire.upload_id,
            workspace_id: wire.workspace_id,
            display_name: wire.display_name,
            media_type: wire.media_type,
            expected_size_bytes: wire.expected_size_bytes,
            expected_digest: wire.expected_digest,
            context_document: wire.context_document,
            folder_relative_path: wire.folder_import.map(|origin| origin.relative_path),
            resource_id: wire.resource_id,
            committed_resource_id: wire.committed_resource_id,
            expected_resource_version: wire.expected_resource_version,
            parent_revision_ids: wire.parent_revision_ids,
            chunk_size_bytes: wire.chunk_size_bytes,
            received_ranges: wire
                .received_ranges
                .into_iter()
                .map(|range| UploadRangeView {
                    start_offset: range.start_offset,
                    end_offset_inclusive: range.end_offset_inclusive,
                    sha256: range.sha256,
                })
                .collect(),
            next_missing_offset: wire.next_missing_offset,
            state: wire.state,
            expires_at: wire.expires_at,
        }
    }
}

#[derive(serde::Deserialize)]
struct CommittedResourceWire {
    resource: CommittedResourceMetadataWire,
    revision: CommittedResourceRevisionWire,
}

#[derive(serde::Deserialize)]
struct CommittedResourceMetadataWire {
    resource_id: String,
    workspace_id: String,
    display_name: String,
}

#[derive(serde::Deserialize)]
struct CommittedResourceRevisionWire {
    resource_revision_id: String,
    content_digest: Option<String>,
    size_bytes: Option<u64>,
    media_type: Option<String>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceInstructionView {
    workspace_id: String,
    revision: u64,
    parent_revisions: Vec<u64>,
    content_ref: serde_json::Value,
    content_digest: String,
    authored_by: serde_json::Value,
    created_at: String,
}

#[derive(serde::Deserialize)]
struct WorkspaceInstructionWire {
    workspace_id: String,
    revision: u64,
    parent_revisions: Vec<u64>,
    content_ref: serde_json::Value,
    content_digest: String,
    authored_by: serde_json::Value,
    created_at: String,
}

#[derive(serde::Deserialize)]
struct WorkspaceInstructionPageWire {
    items: Vec<WorkspaceInstructionWire>,
    next_cursor: Option<String>,
}

struct WorkspaceInstructionCreateInput {
    workspace_id: String,
    expected_version: u64,
    parent_revisions: Vec<u64>,
    resource_id: String,
    resource_revision_id: String,
    content_digest: String,
    request_id: String,
}

impl From<WorkspaceInstructionWire> for WorkspaceInstructionView {
    fn from(revision: WorkspaceInstructionWire) -> Self {
        Self {
            workspace_id: revision.workspace_id,
            revision: revision.revision,
            parent_revisions: revision.parent_revisions,
            content_ref: revision.content_ref,
            content_digest: revision.content_digest,
            authored_by: revision.authored_by,
            created_at: revision.created_at,
        }
    }
}

#[tauri::command]
async fn list_workspace_instructions(
    app: AppHandle,
    workspace_id: String,
) -> Result<Vec<WorkspaceInstructionView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, workspace_url) = operator_client(&app)?;
        list_workspace_instructions_with_client(&client, &workspace_url, &workspace_id)
    })
    .await
    .map_err(|_| "Workspace instruction history request did not complete".to_owned())?
}

fn list_workspace_instructions_with_client(
    client: &LocalOperatorClient,
    workspace_url: &str,
    workspace_id: &str,
) -> Result<Vec<WorkspaceInstructionView>, String> {
    if workspace_id.is_empty() {
        return Err("Workspace selection is invalid".to_owned());
    }
    let url = workspace_instruction_revisions_path(workspace_url, workspace_id)?;
    let mut cursor: Option<String> = None;
    let mut seen_cursors = std::collections::HashSet::new();
    let mut revisions = Vec::new();
    for _ in 0..1000 {
        let mut request = client
            .get(&url)
            .header("X-Workspace-ID", workspace_id)
            .query(&[("limit", "200")]);
        if let Some(value) = cursor.as_deref() {
            request = request.query(&[("cursor", value)]);
        }
        let response = request
            .send()
            .map_err(|_| "Workspace instruction history is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let mut page: WorkspaceInstructionPageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported instruction history".to_owned())?;
        revisions.append(&mut page.items);
        match page.next_cursor {
            Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
            Some(_) => {
                return Err("Workspace instruction pagination repeated a cursor".to_owned());
            }
            None => {
                cursor = None;
                break;
            }
        }
    }
    if cursor.is_some() {
        return Err("Workspace instruction history exceeds the desktop loading limit".to_owned());
    }
    Ok(revisions
        .into_iter()
        .map(WorkspaceInstructionView::from)
        .collect())
}

fn workspace_instruction_revisions_path(
    workspace_url: &str,
    workspace_id: &str,
) -> Result<String, String> {
    if workspace_id.is_empty()
        || matches!(workspace_id, "." | "..")
        || workspace_id
            .bytes()
            .any(|byte| matches!(byte, b'/' | b'\\'))
    {
        return Err("Workspace selection is invalid".to_owned());
    }
    let mut encoded_id = String::with_capacity(workspace_id.len());
    for byte in workspace_id.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded_id.push(char::from(byte));
            }
            _ => {
                use std::fmt::Write as _;
                write!(encoded_id, "%{byte:02X}").expect("writing into a String cannot fail");
            }
        }
    }
    Ok(format!(
        "{}/workspaces/{encoded_id}/instructions/revisions",
        workspace_url.trim_end_matches("/workspaces")
    ))
}

pub(crate) fn valid_idempotency_key(value: &str) -> bool {
    !value.is_empty() && value.len() <= 200 && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn validate_workspace_instruction_request(
    workspace_id: &str,
    parent_revisions: &[u64],
    resource_id: &str,
    resource_revision_id: &str,
    content_digest: &str,
    request_id: &str,
) -> Result<(), String> {
    if workspace_id.is_empty()
        || workspace_id.len() > 200
        || resource_id.is_empty()
        || resource_id.len() > 200
        || resource_revision_id.is_empty()
        || resource_revision_id.len() > 200
        || parent_revisions.len() > MAX_INSTRUCTION_PARENTS
        || parent_revisions.contains(&0)
        || content_digest.len() > 71
        || !valid_idempotency_key(request_id)
    {
        return Err("Workspace instruction request is invalid".to_owned());
    }
    Ok(())
}

#[tauri::command]
async fn create_workspace_instruction_revision(
    app: AppHandle,
    workspace_id: String,
    expected_version: u64,
    parent_revisions: Vec<u64>,
    resource_id: String,
    resource_revision_id: String,
    content_digest: String,
    request_id: String,
) -> Result<WorkspaceInstructionView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (client, workspace_url) = operator_client(&app)?;
        create_workspace_instruction_revision_with_client(
            &client,
            &workspace_url,
            WorkspaceInstructionCreateInput {
                workspace_id,
                expected_version,
                parent_revisions,
                resource_id,
                resource_revision_id,
                content_digest,
                request_id,
            },
        )
    })
    .await
    .map_err(|_| "Workspace instruction update did not complete".to_owned())?
}

fn create_workspace_instruction_revision_with_client(
    client: &LocalOperatorClient,
    workspace_url: &str,
    input: WorkspaceInstructionCreateInput,
) -> Result<WorkspaceInstructionView, String> {
    validate_workspace_instruction_request(
        &input.workspace_id,
        &input.parent_revisions,
        &input.resource_id,
        &input.resource_revision_id,
        &input.content_digest,
        &input.request_id,
    )?;
    let workspace_id = input.workspace_id;
    let path = workspace_instruction_revisions_path(workspace_url, &workspace_id)?;
    let response = client
        .post(path)
        .header("X-Workspace-ID", &workspace_id)
        .header("If-Match", input.expected_version.to_string())
        .header("Idempotency-Key", input.request_id)
        .json(&serde_json::json!({
            "parent_revisions": input.parent_revisions,
            "content_ref": {
                "workspace_id": workspace_id,
                "resource_id": input.resource_id,
                "revision_id": input.resource_revision_id,
            },
            "content_digest": input.content_digest,
        }))
        .send()
        .map_err(|_| "Workspace instructions could not be saved".to_owned())?;
    if !response.is_success() {
        let mut body = Vec::new();
        response
            .take(8193)
            .read_to_end(&mut body)
            .map_err(|_| "Workspace instruction error response could not be read".to_owned())?;
        if body.len() > 8192 {
            return Err("Workspace instructions could not be saved".to_owned());
        }
        let code = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/code")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            });
        return Err(match code.as_deref() {
            Some("STALE_WORKSPACE_VERSION") => "STALE_WORKSPACE_VERSION".to_owned(),
            Some("INVALID_ARGUMENT") => {
                "Workspace instructions are invalid; check the text and Resource size.".to_owned()
            }
            _ => "Workspace instructions could not be saved.".to_owned(),
        });
    }
    let body = read_bounded_response(response)?;
    let revision: WorkspaceInstructionWire = serde_json::from_slice(&body)
        .map_err(|_| "Local Runtime returned an unsupported instruction revision".to_owned())?;
    Ok(WorkspaceInstructionView::from(revision))
}

#[tauri::command]
async fn list_workspaces(app: AppHandle) -> Result<Vec<WorkspaceView>, String> {
    tauri::async_runtime::spawn_blocking(move || fetch_workspaces(&app))
        .await
        .map_err(|_| "Workspace request did not complete".to_owned())?
}

#[tauri::command]
async fn list_workspace_roots(
    app: AppHandle,
    workspace_id: String,
    cursor: Option<String>,
) -> Result<WorkspaceRootPageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || cursor
                .as_deref()
                .is_some_and(|value| value.is_empty() || value.len() > 2048)
        {
            return Err("Persistent folder list request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let mut request = client
            .get(format!(
                "{}/workspace-roots",
                workspace_url.trim_end_matches("/workspaces")
            ))
            .header("X-Workspace-ID", &workspace_id)
            .query(&[("limit", "100")]);
        if let Some(cursor) = cursor.as_deref() {
            request = request.query(&[("cursor", cursor)]);
        }
        let response = request
            .send()
            .map_err(|_| "Persistent folders are unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: WorkspaceRootPageWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Runtime returned an unsupported persistent folder list".to_owned()
        })?;
        if page.items.len() > 100
            || page
                .next_cursor
                .as_deref()
                .is_some_and(|value| value.is_empty() || value.len() > 2048)
        {
            return Err("Local Runtime returned an invalid persistent folder page".to_owned());
        }
        let items: Vec<WorkspaceRootView> = page
            .items
            .into_iter()
            .map(WorkspaceRootView::from)
            .collect();
        if items.iter().any(|item| item.workspace_id != workspace_id) {
            return Err("Local Runtime returned a folder from a different Workspace".to_owned());
        }
        Ok(WorkspaceRootPageView {
            items,
            next_cursor: page.next_cursor,
        })
    })
    .await
    .map_err(|_| "Persistent folder list request did not complete".to_owned())?
}

fn parse_workspace_root_scan_response(
    body: &[u8],
    workspace_id: &str,
    workspace_root_id: &str,
    request_id: &str,
    expected_version: u64,
) -> Result<WorkspaceRootScanView, String> {
    let wire: WorkspaceRootScanWire = serde_json::from_slice(body)
        .map_err(|_| "Local Runtime returned an unsupported folder scan summary".to_owned())?;
    if wire.workspace_id != workspace_id
        || wire.workspace_root_id != workspace_root_id
        || wire.request_id != request_id
        || wire.root_version != expected_version
    {
        return Err(
            "Local Runtime returned a folder scan summary for a different request".to_owned(),
        );
    }
    if wire.entries_examined > 1_000 || wire.files_observed > wire.entries_examined {
        return Err("Local Runtime returned invalid folder scan counts".to_owned());
    }
    if !is_rfc3339_timestamp(&wire.completed_at) {
        return Err("Local Runtime returned an invalid folder scan timestamp".to_owned());
    }
    let status = match (wire.status.as_str(), wire.partial_reason.as_deref()) {
        ("COMPLETE", None) => WorkspaceRootScanStatus::Complete,
        (
            "PARTIAL",
            Some(
                "TIME_LIMIT_REACHED"
                | "SCAN_BUDGET_REACHED"
                | "ENTRY_CHANGED_OR_UNREADABLE"
                | "MOUNT_BOUNDARY_REACHED",
            ),
        ) => WorkspaceRootScanStatus::Partial,
        _ => return Err("Local Runtime returned an invalid folder scan status".to_owned()),
    };
    Ok(WorkspaceRootScanView {
        workspace_id: wire.workspace_id,
        workspace_root_id: wire.workspace_root_id,
        request_id: wire.request_id,
        root_version: wire.root_version,
        status,
        entries_examined: wire.entries_examined,
        files_observed: wire.files_observed,
        partial_reason: wire.partial_reason,
        completed_at: wire.completed_at,
    })
}

fn workspace_root_scan_operator_error(error: String) -> String {
    let Some(code) = operator_error_code(&error) else {
        return error;
    };
    if matches!(
        code,
        "STALE_WORKSPACE_VERSION"
            | "SCAN_UNSUPPORTED_PLATFORM"
            | "INVALID_ARGUMENT"
            | "RESOURCE_IDENTITY_UNAVAILABLE"
            | "NOT_FOUND"
            | "CONFLICT"
            | "SCAN_UNAVAILABLE"
            | "INTERNAL"
    ) {
        code.to_owned()
    } else {
        error
    }
}

fn valid_workspace_root_scan_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn is_rfc3339_timestamp(value: &str) -> bool {
    fn two_digits(bytes: &[u8], start: usize) -> Option<u8> {
        let tens = bytes.get(start)?.checked_sub(b'0')?;
        let ones = bytes.get(start + 1)?.checked_sub(b'0')?;
        if tens > 9 || ones > 9 {
            return None;
        }
        Some(tens * 10 + ones)
    }
    fn digits(bytes: &[u8], range: std::ops::Range<usize>) -> bool {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    }

    let bytes = value.as_bytes();
    if bytes.len() < 20
        || !digits(bytes, 0..4)
        || bytes.get(4) != Some(&b'-')
        || !digits(bytes, 5..7)
        || bytes.get(7) != Some(&b'-')
        || !digits(bytes, 8..10)
        || !matches!(bytes.get(10), Some(b'T' | b't'))
        || !digits(bytes, 11..13)
        || bytes.get(13) != Some(&b':')
        || !digits(bytes, 14..16)
        || bytes.get(16) != Some(&b':')
        || !digits(bytes, 17..19)
    {
        return false;
    }

    let year = std::str::from_utf8(&bytes[0..4])
        .ok()
        .and_then(|part| part.parse::<u16>().ok());
    let Some(year) = year else { return false };
    let Some(month) = two_digits(bytes, 5) else {
        return false;
    };
    let Some(day) = two_digits(bytes, 8) else {
        return false;
    };
    let Some(hour) = two_digits(bytes, 11) else {
        return false;
    };
    let Some(minute) = two_digits(bytes, 14) else {
        return false;
    };
    let Some(second) = two_digits(bytes, 17) else {
        return false;
    };
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 60 {
        return false;
    }
    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap_year => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > days_in_month {
        return false;
    }

    let mut index = 19;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == fraction_start {
            return false;
        }
    }
    match bytes.get(index) {
        Some(b'Z' | b'z') => index += 1,
        Some(b'+' | b'-') => {
            let Some(offset_hour) = two_digits(bytes, index + 1) else {
                return false;
            };
            if bytes.get(index + 3) != Some(&b':') {
                return false;
            }
            let Some(offset_minute) = two_digits(bytes, index + 4) else {
                return false;
            };
            if offset_hour > 23 || offset_minute > 59 {
                return false;
            }
            index += 6;
        }
        _ => return false,
    }
    index == bytes.len()
}

#[tauri::command]
async fn scan_workspace_root(
    app: AppHandle,
    workspace_id: String,
    workspace_root_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceRootScanView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
        if !valid_workspace_root_scan_id(&workspace_id)
            || !valid_workspace_root_scan_id(&workspace_root_id)
            || expected_version == 0
            || expected_version > MAX_SAFE_INTEGER
            || !valid_idempotency_key(&request_id)
        {
            return Err("Persistent folder scan request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base = format!(
            "{}/workspace-roots",
            workspace_url.trim_end_matches("/workspaces")
        );
        let response = client
            .post(format!("{base}/{workspace_root_id}/scan"))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", &request_id)
            .json(&serde_json::json!({}))
            .send()
            .map_err(|_| "Persistent folder scan could not be completed".to_owned())?;
        if response.status() != 200 {
            return match read_bounded_response(response) {
                Err(error) => Err(workspace_root_scan_operator_error(error)),
                Ok(_) => {
                    Err("Local Runtime returned an unexpected folder scan response".to_owned())
                }
            };
        }
        let body = read_bounded_response(response)?;
        parse_workspace_root_scan_response(
            &body,
            &workspace_id,
            &workspace_root_id,
            &request_id,
            expected_version,
        )
    })
    .await
    .map_err(|_| "Persistent folder scan request did not complete".to_owned())?
}

fn derive_workspace_root_add_idempotency_key(
    key: &[u8; 32],
    request_seed: &str,
    workspace_id: &str,
    expected_workspace_version: u64,
    watch_policy: &str,
    replication_policy: &str,
    selected_path: &[u8],
) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let version = expected_workspace_version.to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    for value in [
        b"litecowork.workspace-root.add.v1".as_slice(),
        request_seed.as_bytes(),
        workspace_id.as_bytes(),
        version.as_bytes(),
        watch_policy.as_bytes(),
        replication_policy.as_bytes(),
        selected_path,
    ] {
        mac.update(&(value.len() as u64).to_be_bytes());
        mac.update(value);
    }
    format!("{:x}", mac.finalize().into_bytes())
}

fn workspace_root_request_key() -> Result<&'static [u8; 32], String> {
    WORKSPACE_ROOT_REQUEST_KEY
        .get_or_init(|| {
            let mut key = [0; 32];
            getrandom::fill(&mut key)
                .map_err(|_| "Persistent folder request identity is unavailable".to_owned())?;
            Ok(key)
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[tauri::command]
async fn add_workspace_root(
    app: AppHandle,
    workspace_id: String,
    expected_workspace_version: u64,
    watch_policy: String,
    replication_policy: String,
    request_id: String,
) -> Result<Option<WorkspaceRootView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 200
            || !workspace_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || !matches!(
                watch_policy.as_str(),
                "METADATA" | "CONTENT_DIGESTS" | "SELECTED_TEXT_EXTRACTION"
            )
            || !matches!(
                replication_policy.as_str(),
                "NONE" | "ACTIVE_TASKS" | "SELECTED_WORKSPACE_POLICY"
            )
            || !valid_idempotency_key(&request_id)
        {
            return Err("Persistent folder request is invalid".to_owned());
        }
        let Some(selected_path) = rfd::FileDialog::new()
            .set_title("Add a persistent folder to this Workspace")
            .pick_folder()
        else {
            return Ok(None);
        };
        #[cfg(unix)]
        let (selected_path_base64, request_id) = {
            use std::os::unix::ffi::OsStrExt;
            let selected_path_bytes = selected_path.as_os_str().as_bytes();
            let request_key = workspace_root_request_key()?;
            let scoped_request_id = derive_workspace_root_add_idempotency_key(
                request_key,
                &request_id,
                &workspace_id,
                expected_workspace_version,
                &watch_policy,
                &replication_policy,
                selected_path_bytes,
            );
            (
                URL_SAFE_NO_PAD.encode(selected_path_bytes),
                scoped_request_id,
            )
        };
        #[cfg(windows)]
        let (selected_path_base64, request_id) = {
            let selected_path_str = selected_path
                .to_str()
                .ok_or_else(|| "Invalid UTF-8 in folder path".to_owned())?;
            let selected_path_bytes = selected_path_str.as_bytes();
            let request_key = workspace_root_request_key()?;
            let scoped_request_id = derive_workspace_root_add_idempotency_key(
                request_key,
                &request_id,
                &workspace_id,
                expected_workspace_version,
                &watch_policy,
                &replication_policy,
                selected_path_bytes,
            );
            (
                URL_SAFE_NO_PAD.encode(selected_path_bytes),
                scoped_request_id,
            )
        };
        let (client, _) = operator_client(&app)?;
        let response = client
            .post(operator_ipc::PRIVATE_LOCAL_ROOT_SELECTION_PATH)
            .header("Idempotency-Key", &request_id)
            .json(&serde_json::json!({
                "workspace_id": workspace_id,
                "expected_workspace_version": expected_workspace_version,
                "selected_path_base64": selected_path_base64,
                "watch_policy": watch_policy,
                "replication_policy": replication_policy,
            }))
            .send()
            .map_err(|_| "Persistent folder could not be added".to_owned())?;
        let body = read_bounded_response(response)?;
        let root: WorkspaceRootWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported persistent folder".to_owned())?;
        if root.workspace_id != workspace_id
            || root.display_name.trim().is_empty()
            || root.status != "ACTIVE"
        {
            return Err(
                "Local Runtime returned a persistent folder for a different request".to_owned(),
            );
        }
        Ok(Some(WorkspaceRootView::from(root)))
    })
    .await
    .map_err(|_| "Persistent folder selection did not complete".to_owned())?
}

#[tauri::command]
async fn revoke_workspace_root(
    app: AppHandle,
    workspace_id: String,
    workspace_root_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceRootView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let valid_id = |value: &str| {
            !value.is_empty()
                && value.len() <= 200
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        };
        if !valid_id(&workspace_id)
            || !valid_id(&workspace_root_id)
            || !valid_idempotency_key(&request_id)
        {
            return Err("Persistent folder removal request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base = format!(
            "{}/workspace-roots",
            workspace_url.trim_end_matches("/workspaces")
        );
        let response = client
            .post(format!("{base}/{workspace_root_id}/revoke"))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .send()
            .map_err(|_| "Persistent folder access could not be removed".to_owned())?;
        let body = read_bounded_response(response)?;
        let root: WorkspaceRootWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported folder status".to_owned())?;
        if root.workspace_id != workspace_id
            || root.workspace_root_id != workspace_root_id
            || root.status != "REVOKED"
        {
            return Err("Local Runtime returned a different folder status".to_owned());
        }
        Ok(WorkspaceRootView::from(root))
    })
    .await
    .map_err(|_| "Persistent folder removal did not complete".to_owned())?
}

#[tauri::command]
async fn pause_workspace_root(
    app: AppHandle,
    workspace_id: String,
    workspace_root_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceRootView, String> {
    change_workspace_root_status(
        app,
        workspace_id,
        workspace_root_id,
        expected_version,
        request_id,
        "pause",
        "ACTIVE",
        "PAUSED",
    )
    .await
}

