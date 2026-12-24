#[tauri::command]
async fn resume_workspace_root(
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
        "resume",
        "PAUSED",
        "ACTIVE",
    )
    .await
}

async fn change_workspace_root_status(
    app: AppHandle,
    workspace_id: String,
    workspace_root_id: String,
    expected_version: u64,
    request_id: String,
    action: &'static str,
    expected_status: &'static str,
    committed_status: &'static str,
) -> Result<WorkspaceRootView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let valid_id = |value: &str| {
            !value.is_empty()
                && value.len() <= 200
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        };
        if !valid_id(&workspace_id)
            || !valid_id(&workspace_root_id)
            || expected_version == 0
            || expected_version == u64::MAX
            || !valid_idempotency_key(&request_id)
        {
            return Err("Persistent folder status request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base = format!("{}/workspace-roots", workspace_url.trim_end_matches("/workspaces"));
        let response = client
            .post(format!("{base}/{workspace_root_id}/{action}"))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .send()
            .map_err(|_| "Persistent folder status could not be updated".to_owned())?;
        if response.status() != 200 {
            return match read_bounded_response(response) {
                Err(error) => Err(error),
                Ok(_) => Err("Local Runtime returned an unexpected folder status response".to_owned()),
            };
        }
        let body = read_bounded_response(response)?;
        let root: WorkspaceRootWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported folder status".to_owned())?;
        if root.workspace_id != workspace_id
            || root.workspace_root_id != workspace_root_id
            || root.status != committed_status
            || root.version != expected_version + 1
            || root.resource_id.trim().is_empty()
            || root.display_name.trim().is_empty()
        {
            return Err(format!(
                "Local Runtime did not confirm that this folder changed from {expected_status} to {committed_status}"
            ));
        }
        Ok(WorkspaceRootView::from(root))
    })
    .await
    .map_err(|_| "Persistent folder status request did not complete".to_owned())?
}

#[tauri::command]
async fn list_tasks(
    app: AppHandle,
    workspace_id: String,
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<u16>,
) -> Result<TaskPageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        const STATUSES: &[&str] = &[
            "READY",
            "RUNNING",
            "WAITING_USER",
            "BLOCKED",
            "VERIFYING",
            "NEEDS_USER",
            "INCOMPLETE",
            "PAUSE_REQUESTED",
            "PAUSED",
            "COMPLETED",
            "FAILED",
            "CANCEL_REQUESTED",
            "CANCELLED",
        ];
        if workspace_id.trim().is_empty()
            || status
                .as_deref()
                .is_some_and(|value| !STATUSES.contains(&value))
            || cursor
                .as_deref()
                .is_some_and(|value| value.is_empty() || value.len() > 2048)
            || limit.is_some_and(|value| !(1..=100).contains(&value))
        {
            return Err("Task list request is invalid".to_owned());
        }
        let limit = limit.unwrap_or(50).to_string();
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let mut request = client
            .get(format!("{base_url}/tasks"))
            .header("X-Workspace-ID", &workspace_id)
            .query(&[("limit", limit.as_str())]);
        if let Some(status) = status.as_deref() {
            request = request.query(&[("status", status)]);
        }
        if let Some(cursor) = cursor.as_deref() {
            request = request.query(&[("cursor", cursor)]);
        }
        let response = request
            .send()
            .map_err(|_| "Local Task list is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: TaskPageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported Task list".to_owned())?;
        Ok(TaskPageView {
            items: page.items.into_iter().map(TaskSummaryView::from).collect(),
            next_cursor: page.next_cursor,
        })
    })
    .await
    .map_err(|_| "Task list request did not complete".to_owned())?
}

/// Saves a standalone Task envelope. This command deliberately does not start an
/// AgentSession or imply that planning or execution has begun.
#[tauri::command]
async fn create_task(
    app: AppHandle,
    workspace_id: String,
    conversation_id: Option<String>,
    source_message_refs: Vec<String>,
    objective: String,
    preferred_lead_agent_binding_id: String,
    coworker_id: Option<String>,
    expected_coworker_version: Option<u64>,
    input_refs: Vec<PinnedResourceRefInput>,
    request_id: String,
) -> Result<TaskDetailView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let objective = objective.trim();
        let valid_origin = match conversation_id.as_deref() {
            None => source_message_refs.is_empty(),
            Some(id) => {
                !id.trim().is_empty()
                    && id.len() <= 256
                    && !id.chars().any(char::is_control)
                    && source_message_refs.len() == 2
                    && source_message_refs[0] != source_message_refs[1]
                    && source_message_refs.iter().all(|source_id| {
                        !source_id.trim().is_empty()
                            && source_id.len() <= 256
                            && !source_id.chars().any(char::is_control)
                    })
            }
        };
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 200
            || !workspace_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || objective.is_empty()
            || objective.len() > 32 * 1024
            || !valid_origin
            || preferred_lead_agent_binding_id.trim().is_empty()
            || preferred_lead_agent_binding_id.len() > 200
            || !preferred_lead_agent_binding_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || coworker_id.as_deref().is_some_and(|id| {
                id.trim().is_empty()
                    || id.len() > 200
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            })
            || (coworker_id.is_none() && expected_coworker_version.is_some())
            || expected_coworker_version.is_some_and(|version| version == 0)
            || input_refs.iter().any(|input| {
                input.workspace_id != workspace_id
                    || input.resource_id.trim().is_empty()
                    || input.resource_id.len() > 200
                    || !input
                        .resource_id
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic())
                    || input.revision_id.trim().is_empty()
                    || input.revision_id.len() > 200
                    || !input
                        .revision_id
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic())
            })
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task request is invalid".to_owned());
        }
        if input_refs.len() > MAX_TASK_INPUT_REFS {
            return Err(format!(
                "A Task can include at most {MAX_TASK_INPUT_REFS} pinned Resource inputs"
            ));
        }

        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let response = client
            .post(format!("{base_url}/tasks"))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", request_id)
            .json(&task_create_request_payload(
                &workspace_id,
                conversation_id.as_deref(),
                &source_message_refs,
                objective,
                &input_refs,
                &preferred_lead_agent_binding_id,
                coworker_id.as_deref(),
                expected_coworker_version,
            ))
            .send()
            .map_err(|_| {
                "Local Task service is unavailable; retry this save to reconcile it".to_owned()
            })?;
        let body = read_bounded_response(response)?;
        let view: TaskViewWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported Task details".to_owned())?;
        if view.task.workspace_id != workspace_id
            || view.task.conversation_id != conversation_id
            || view.current_spec_revision.source_message_refs != source_message_refs
            || view.task.origin_coworker_id != coworker_id
            || (view.task.origin_coworker_id.is_some()
                != view.task.origin_coworker_revision.is_some())
            || view.task.current_spec_revision != 1
            || view.current_spec_revision.task_id != view.task.task_id
            || view.current_spec_revision.revision != view.task.current_spec_revision
            || view.current_spec_revision.objective != objective
            || view
                .current_spec_revision
                .delegation_policy_snapshot
                .is_none()
            || view.current_spec_revision.input_refs
                != input_refs
                    .iter()
                    .map(|input| PinnedResourceRefWire {
                        workspace_id: input.workspace_id.clone(),
                        resource_id: input.resource_id.clone(),
                        revision_id: input.revision_id.clone(),
                    })
                    .collect::<Vec<_>>()
        {
            return Err(
                "Local Runtime returned a Task that does not match this save request".to_owned(),
            );
        }
        Ok(TaskDetailView::from(view))
    })
    .await
    .map_err(|_| "Task save request did not complete".to_owned())?
}

#[tauri::command]
async fn get_task(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
) -> Result<TaskDetailView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || task_id.trim().is_empty()
            || task_id.len() > 200
            || !task_id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err("Task selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let response = client
            .get(format!("{base_url}/tasks/{task_id}"))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local Task details are unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let view: TaskViewWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported Task details".to_owned())?;
        if view.task.workspace_id != workspace_id || view.task.task_id != task_id {
            return Err("Local Runtime returned Task details outside the selected Workspace".to_owned());
        }
        if view.task.origin_coworker_id.is_some() != view.task.origin_coworker_revision.is_some() {
            return Err("Local Runtime returned Task details with an incomplete Coworker origin".to_owned());
        }
        if view.current_spec_revision.task_id != view.task.task_id
            || view.current_spec_revision.revision != view.task.current_spec_revision
            || view.current_spec_revision.input_refs.iter().any(|input| input.workspace_id != workspace_id)
        {
            return Err("Local Runtime returned Task details with inconsistent specification ownership or revision".to_owned());
        }
        let mut detail = TaskDetailView::from(view);
        if let Some(plan_revision) = detail.current_plan_revision {
            let plan_response = client
                .get(format!("{base_url}/tasks/{task_id}/plan-revisions"))
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Task plan history is unavailable".to_owned())?;
            let plan_body = read_bounded_response(plan_response)?;
            let plan_revisions: Vec<TaskPlanRevisionWire> = serde_json::from_slice(&plan_body)
                .map_err(|_| "Local Runtime returned unsupported Task plan history".to_owned())?;
            if plan_revisions.iter().any(|plan| plan.task_id != task_id) {
                return Err("Local Runtime returned plan history outside the selected Task".to_owned());
            }
            let mut matching_plans: Vec<TaskPlanRevisionWire> = plan_revisions.into_iter()
                .filter(|plan| plan.revision == plan_revision)
                .collect();
            if matching_plans.len() != 1 {
                return Err("Local Runtime did not return exactly one current Task plan revision".to_owned());
            }
            let current_plan = matching_plans.remove(0);
            if current_plan.steps.is_empty()
                || current_plan.task_spec_revision == 0
                || current_plan.task_spec_revision > detail.current_spec_revision
                || current_plan.steps.iter().enumerate().any(|(index, planned)| {
                    current_plan.steps[..index].iter().any(|previous| previous.logical_key == planned.logical_key)
                })
            {
                return Err("Local Runtime returned an invalid current plan revision".to_owned());
            }

            let steps_response = client
                .get(format!("{base_url}/tasks/{task_id}/steps"))
                .header("X-Workspace-ID", &workspace_id)
                .send()
                .map_err(|_| "Task Steps are unavailable".to_owned())?;
            let steps_body = read_bounded_response(steps_response)?;
            let step_rows: Vec<TaskStepWire> = serde_json::from_slice(&steps_body)
                .map_err(|_| "Local Runtime returned unsupported Task Steps".to_owned())?;
            if step_rows.iter().any(|step| step.task_id != task_id) {
                return Err("Local Runtime returned Steps outside the selected Task".to_owned());
            }
            let mut current_steps: Vec<TaskStepWire> = step_rows.into_iter()
                .filter(|step| step.plan_revision == plan_revision)
                .collect();
            if current_steps.len() != current_plan.steps.len() {
                return Err("Local Runtime returned an incomplete current Task plan".to_owned());
            }
            if current_steps.iter().enumerate().any(|(index, step)| {
                !matches!(step.status.as_str(), "PENDING" | "READY" | "RUNNING" | "WAITING_USER" | "BLOCKED" | "VERIFYING" | "COMPLETED" | "FAILED" | "CANCEL_REQUESTED" | "CANCELLED" | "SUPERSEDED")
                    || step.logical_key.as_ref().is_none_or(|logical_key| {
                    current_steps[..index].iter().any(|previous| {
                        previous.step_id == step.step_id
                            || previous.logical_key.as_ref() == Some(logical_key)
                    })
                })
            }) {
                return Err("Local Runtime returned duplicate or unkeyed Steps for the current plan".to_owned());
            }
            let mut planned_steps = Vec::with_capacity(current_plan.steps.len());
            for planned in current_plan.steps {
                let Some(index) = current_steps.iter().position(|step| {
                    step.logical_key.as_deref() == Some(planned.logical_key.as_str())
                }) else {
                    return Err("Local Runtime returned Task plan Steps with inconsistent identities".to_owned());
                };
                let step = current_steps.remove(index);
                if step.title != planned.title || step.objective != planned.objective {
                    return Err("Local Runtime returned Task plan content with inconsistent Step identities".to_owned());
                }
                planned_steps.push(PlannedStepView {
                    step_id: step.step_id,
                    logical_key: planned.logical_key,
                    title: step.title,
                    objective: step.objective,
                    status: step.status,
                });
            }
            if !current_steps.is_empty() {
                return Err("Local Runtime returned unexpected Steps for the current plan".to_owned());
            }
            detail.plan_spec_revision = Some(current_plan.task_spec_revision);
            detail.plan_is_stale = current_plan.task_spec_revision != detail.current_spec_revision;
            detail.planned_steps = planned_steps;
        }
        Ok(detail)
    })
    .await
    .map_err(|_| "Task detail request did not complete".to_owned())?
}

/// Returns immutable TaskSpec history through the authenticated, Workspace-scoped
/// Operator route. This command exposes history only; it cannot restore or revise it.
#[tauri::command]
async fn list_task_spec_revisions(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
) -> Result<Vec<TaskSpecHistoryRevisionView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let valid_id = |value: &str| {
            !value.trim().is_empty()
                && value.len() <= 200
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        };
        if !valid_id(&workspace_id) || !valid_id(&task_id) {
            return Err("Task specification history selection is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let response = client
            .get(format!("{base_url}/tasks/{task_id}/spec-revisions"))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Task specification history is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let revisions: Vec<TaskSpecHistoryRevisionWire> =
            serde_json::from_slice(&body).map_err(|_| {
                "Local Runtime returned unsupported Task specification history".to_owned()
            })?;
        if revisions.is_empty() {
            return Err("Local Runtime returned no initial Task specification revision".to_owned());
        }
        let mut previous_revision = 0;
        let mut views = Vec::with_capacity(revisions.len());
        for revision in revisions {
            if revision.task_id != task_id
                || revision
                    .workspace_id
                    .as_deref()
                    .is_some_and(|revision_workspace| revision_workspace != workspace_id)
                || revision.revision <= previous_revision
                || revision.revision == 0
                || revision
                    .parent_revisions
                    .iter()
                    .any(|parent| *parent >= revision.revision)
                || revision.objective.trim().is_empty()
                || revision.created_at.trim().is_empty()
                || revision.authored_by.principal_id.trim().is_empty()
                || !matches!(
                    revision.authored_by.kind.as_str(),
                    "USER" | "SERVICE" | "RUNTIME" | "AGENT" | "CHANNEL_IDENTITY"
                )
            {
                return Err(
                    "Local Runtime returned inconsistent Task specification history".to_owned(),
                );
            }
            previous_revision = revision.revision;
            views.push(TaskSpecHistoryRevisionView::from_wire(
                revision,
                workspace_id.clone(),
            ));
        }
        Ok(views)
    })
    .await
    .map_err(|_| "Task specification history request did not complete".to_owned())?
}

/// Fetches only the daemon's sanitized, read-only planning preflight. This command
/// cannot reserve a planner, start an agent, or create Task execution state.
#[tauri::command]
async fn get_task_planning_readiness(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
) -> Result<TaskPlanningReadinessView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 200
            || !workspace_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || task_id.trim().is_empty()
            || task_id.len() > 200
            || !task_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || expected_task_version == 0
        {
            return Err("Planning readiness request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let response = client
            .get(format!("{base_url}/tasks/{task_id}/planning-readiness"))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", format!("\"{expected_task_version}\""))
            .send()
            .map_err(|_| "Local planning readiness is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let wire: TaskPlanningReadinessWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Runtime returned an unsupported planning readiness response".to_owned()
        })?;
        let view = TaskPlanningReadinessView::try_from(wire)?;
        validate_task_planning_readiness_identity(view, &task_id, expected_task_version)
    })
    .await
    .map_err(|_| "Planning readiness request did not complete".to_owned())?
}

/// Revises only the objective of a saved Task through the authenticated Operator.
/// The durable API preserves every omitted TaskSpec field and appends an immutable
/// revision; this command does not launch a planner or execution session.
#[tauri::command]
async fn revise_task_spec(
    app: AppHandle,
    workspace_id: String,
    task_id: String,
    expected_task_version: u64,
    parent_revision: u64,
    objective: String,
    request_id: String,
) -> Result<TaskSpecRevisionReceiptView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let objective = objective.trim();
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 200
            || !workspace_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || task_id.trim().is_empty()
            || task_id.len() > 200
            || !task_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || expected_task_version == 0
            || parent_revision == 0
            || objective.is_empty()
            || objective.len() > 32 * 1024
            || !valid_idempotency_key(&request_id)
        {
            return Err("Task edit request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base_url = workspace_url.trim_end_matches("/workspaces");
        let response = client
            .post(format!("{base_url}/tasks/{task_id}/spec-revisions"))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", &request_id)
            .header("If-Match", expected_task_version.to_string())
            .json(&serde_json::json!({
                "parent_revisions": [parent_revision],
                "objective": objective,
            }))
            .send()
            .map_err(|_| {
                "Task edit response is unknown; retry the unchanged edit to reconcile it".to_owned()
            })?;
        let body = read_bounded_response(response)?;
        let revision: TaskSpecDetailWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Runtime returned an unsupported Task specification revision".to_owned()
        })?;
        if revision.task_id != task_id
            || revision.revision != parent_revision.saturating_add(1)
            || revision.objective != objective
            || revision.delegation_policy_snapshot.is_none()
            || revision
                .input_refs
                .iter()
                .any(|input| input.workspace_id != workspace_id)
        {
            return Err(
                "Local Runtime returned a Task revision that does not match this edit".to_owned(),
            );
        }
        Ok(TaskSpecRevisionReceiptView {
            task_id: revision.task_id,
            revision: revision.revision,
            objective: revision.objective,
            delegation_policy_snapshot: revision.delegation_policy_snapshot,
        })
    })
    .await
    .map_err(|_| "Task edit request did not complete".to_owned())?
}

#[tauri::command]
async fn list_agent_installations(app: AppHandle) -> Result<Vec<AgentInstallationView>, String> {
    tauri::async_runtime::spawn_blocking(move || fetch_agent_installations(&app))
        .await
        .map_err(|_| "Agent inventory request failed".to_owned())?
}

fn fetch_agent_installations(app: &AppHandle) -> Result<Vec<AgentInstallationView>, String> {
    let (client, workspace_url) = operator_client(app)?;
    let url = workspace_url.replace("/v1/workspaces", "/v1/agent-installations");
    let response = client
        .get(url)
        .send()
        .map_err(|_| "Local agent inventory is unavailable".to_owned())?;
    let body = read_bounded_response(response)
        .map_err(|_| "Local Operator returned an invalid agent inventory".to_owned())?;
    let wire: AgentInstallationListWire = serde_json::from_slice(&body)
        .map_err(|_| "Local Operator returned an unsupported agent inventory".to_owned())?;
    Ok(wire
        .items
        .into_iter()
        .map(AgentInstallationView::from)
        .collect())
}

#[tauri::command]
async fn list_agent_profiles(
    app: AppHandle,
    workspace_id: String,
) -> Result<AgentProfilePageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty() {
            return Err("Workspace selection is required".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(workspace_url.replace("/v1/workspaces", "/v1/agent-profiles"))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Local agent profiles are unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: AgentProfilePageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported agent profiles".to_owned())?;
        Ok(AgentProfilePageView {
            items: page.items.into_iter().map(AgentProfileView::from).collect(),
            next_cursor: page.next_cursor,
        })
    })
    .await
    .map_err(|_| "Agent profile request did not complete".to_owned())?
}

#[tauri::command]
async fn probe_agent_profile(
    app: AppHandle,
    workspace_id: String,
    provider_key: String,
) -> Result<AgentProfileView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 200
            || !workspace_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err("Workspace selection is invalid".to_owned());
        }
        if !matches!(provider_key.as_str(), "CODEX" | "OPENCODE") {
            return Err("This agent profile probe is not available".to_owned());
        }
        let provider_name = if provider_key == "CODEX" {
            "Codex"
        } else {
            "OpenCode"
        };
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(workspace_url.replace("/v1/workspaces", "/v1/agent-profiles/probe"))
            .header("X-Workspace-ID", &workspace_id)
            .json(&serde_json::json!({"provider_key": provider_key}))
            .send()
            .map_err(|_| format!("{provider_name} profile probe is unavailable"))?;
        let body = read_bounded_response(response)?;
        let profile: AgentProfileWire = serde_json::from_slice(&body).map_err(|_| {
            format!("Local Runtime returned an unsupported {provider_name} profile")
        })?;
        if profile.provider_key != provider_key {
            return Err(
                "Local Runtime returned a different agent profile than requested".to_owned(),
            );
        }
        Ok(AgentProfileView::from(profile))
    })
    .await
    .map_err(|_| "Agent profile probe did not complete".to_owned())?
}

#[tauri::command]
async fn list_agent_bindings(
    app: AppHandle,
    workspace_id: String,
) -> Result<AgentBindingPageView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty() {
            return Err("Workspace selection is required".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(workspace_url.replace("/v1/workspaces", "/v1/agent-bindings"))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Workspace agent bindings are unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: AgentBindingPageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported agent bindings".to_owned())?;
        Ok(AgentBindingPageView {
            items: page.items.into_iter().map(AgentBindingView::from).collect(),
            next_cursor: page.next_cursor,
        })
    })
    .await
    .map_err(|_| "Agent binding request did not complete".to_owned())?
}

#[tauri::command]
async fn create_agent_binding(
    app: AppHandle,
    workspace_id: String,
    agent_profile_id: String,
    lead_eligible: bool,
    runtime_id: Option<String>,
    request_id: String,
) -> Result<AgentBindingView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty() || agent_profile_id.trim().is_empty() || !valid_idempotency_key(&request_id) {
            return Err("Agent binding request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client.post(workspace_url.replace("/v1/workspaces", "/v1/agent-bindings"))
            .header("X-Workspace-ID", &workspace_id)
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({
                "workspace_id": workspace_id,
                "agent_profile_id": agent_profile_id,
                "lead_eligible": lead_eligible,
                "runtime_id": runtime_id,
                "endpoint_selection_policy": {"mode":"AUTO_COMPATIBLE","required_features":[],"preferred_topologies":[]},
                "auth_ref": null,
                "configuration": {},
            }))
            .send().map_err(|_| "Workspace agent binding could not be created".to_owned())?;
        let body = read_bounded_response(response)?;
        let binding: AgentBindingWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported agent binding".to_owned())?;
        Ok(AgentBindingView::from(binding))
    }).await.map_err(|_| "Agent binding creation did not complete".to_owned())?
}

#[tauri::command]
async fn enable_agent_binding(
    app: AppHandle,
    workspace_id: String,
    agent_binding_id: String,
    expected_version: u64,
    request_id: String,
    descriptor_revision: Option<String>,
) -> Result<AgentBindingView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (path, headers) = agent_binding_enable_command_plan(
            &workspace_id,
            &agent_binding_id,
            expected_version,
            &request_id,
            descriptor_revision.as_deref(),
        )?;
        let (client, _) = operator_client(&app)?;
        let mut request = client.post(path);
        for header in headers {
            request = request.header(header.name, header.value);
        }
        let response = request
            .send()
            .map_err(|_| "Workspace agent binding could not be enabled".to_owned())?;
        let body = read_bounded_response(response)?;
        let binding: AgentBindingWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported agent binding".to_owned())?;
        Ok(AgentBindingView::from(binding))
    })
    .await
    .map_err(|_| "Agent binding enable request did not complete".to_owned())?
}

fn agent_binding_enable_command_plan(
    workspace_id: &str,
    agent_binding_id: &str,
    expected_version: u64,
    request_id: &str,
    descriptor_revision: Option<&str>,
) -> Result<(String, Vec<LogicalHeader>), String> {
    let valid_binding_id = !agent_binding_id.is_empty()
        && agent_binding_id.len() <= 200
        && agent_binding_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    let valid_descriptor_revision = descriptor_revision.is_none_or(|revision| {
        revision.strip_prefix("sha256:").is_some_and(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    });
    if workspace_id.trim().is_empty()
        || !valid_binding_id
        || !valid_idempotency_key(request_id)
        || !valid_descriptor_revision
    {
        return Err("Agent binding enable request is invalid".to_owned());
    }

    let mut headers = vec![
        LogicalHeader {
            name: "X-Workspace-ID".to_owned(),
            value: workspace_id.to_owned(),
        },
        LogicalHeader {
            name: "If-Match".to_owned(),
            value: expected_version.to_string(),
        },
        LogicalHeader {
            name: "Idempotency-Key".to_owned(),
            value: request_id.to_owned(),
        },
    ];
    if let Some(revision) = descriptor_revision {
        headers.push(LogicalHeader {
            name: "X-Agent-Descriptor-Revision".to_owned(),
            value: revision.to_owned(),
        });
    }

    Ok((
        format!("/v1/agent-bindings/{agent_binding_id}/enable"),
        headers,
    ))
}

#[tauri::command]
async fn disable_agent_binding(
    app: AppHandle,
    workspace_id: String,
    agent_binding_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<AgentBindingView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || agent_binding_id.trim().is_empty()
            || !valid_idempotency_key(&request_id)
        {
            return Err("Agent binding disable request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let base = workspace_url.replace("/v1/workspaces", "/v1/agent-bindings");
        let response = client
            .post(format!("{base}/{agent_binding_id}/disable"))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .send()
            .map_err(|_| "Workspace agent binding could not be disabled".to_owned())?;
        let body = read_bounded_response(response)?;
        let binding: AgentBindingWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned an unsupported agent binding".to_owned())?;
        Ok(AgentBindingView::from(binding))
    })
    .await
    .map_err(|_| "Agent binding disable request did not complete".to_owned())?
}

#[tauri::command]
async fn list_workspace_runtime_bindings(
    app: AppHandle,
    workspace_id: String,
) -> Result<Vec<RuntimeWorkspaceBindingView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty() {
            return Err("Workspace selection is required".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{workspace_url}/{workspace_id}/runtime-bindings/current-local"
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Workspace Runtime enrollment is unavailable".to_owned())?;
        let body = read_bounded_response(response)?;
        let page: RuntimeWorkspaceBindingPageWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported Workspace enrollment".to_owned())?;
        Ok(page
            .items
            .into_iter()
            .map(RuntimeWorkspaceBindingView::from)
            .collect())
    })
    .await
    .map_err(|_| "Workspace Runtime enrollment request did not complete".to_owned())?
}

#[tauri::command]
async fn enroll_local_runtime(
    app: AppHandle,
    workspace_id: String,
    expected_workspace_version: u64,
    request_id: String,
) -> Result<RuntimeWorkspaceBindingView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty() || !valid_idempotency_key(&request_id) {
            return Err("Local Runtime enrollment request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{workspace_url}/{workspace_id}/runtime-bindings/local-enrollment"
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_workspace_version.to_string())
            .header("Idempotency-Key", request_id)
            .send()
            .map_err(|_| "Local Runtime could not be enrolled in this Workspace".to_owned())?;
        let body = read_bounded_response(response)?;
        let binding: RuntimeWorkspaceBindingWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported enrollment state".to_owned())?;
        Ok(RuntimeWorkspaceBindingView::from(binding))
    })
    .await
    .map_err(|_| "Local Runtime enrollment request did not complete".to_owned())?
}

#[tauri::command]
async fn create_workspace(
    app: AppHandle,
    name: String,
    request_id: String,
) -> Result<WorkspaceView, String> {
    tauri::async_runtime::spawn_blocking(move || create_workspace_request(&app, name, request_id))
        .await
        .map_err(|_| "Workspace creation did not complete".to_owned())?
}

fn validate_workspace_policy_request(
    workspace_id: &str,
    replication_policy: &str,
    request_id: &str,
) -> Result<(), String> {
    if workspace_id.is_empty()
        || !matches!(
            replication_policy,
            "LOCAL_ONLY" | "METADATA_ONLY" | "ACTIVE_TASK_INPUTS" | "FULL_WORKSPACE"
        )
        || !valid_idempotency_key(request_id)
    {
        return Err("Workspace policy request is invalid".to_owned());
    }
    Ok(())
}

fn operator_error_code(error: &str) -> Option<&str> {
    let diagnostic = error.rsplit_once('[')?.1.strip_suffix(']')?;
    let (code, _) = diagnostic.split_once(';')?;
    if code.is_empty()
        || !code
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return None;
    }
    Some(code)
}

fn workspace_policy_error(response: LocalOperatorResponse) -> String {
    let status = response.status();
    let detail = read_bounded_response(response).err().unwrap_or_default();
    if status == 409 && operator_error_code(&detail) == Some("STALE_WORKSPACE_VERSION") {
        "STALE_WORKSPACE_VERSION".to_owned()
    } else {
        "Workspace policy could not be updated; refresh and retry".to_owned()
    }
}

#[tauri::command]
async fn update_workspace_policy(
    app: AppHandle,
    workspace_id: String,
    replication_policy: String,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_workspace_policy_request(&workspace_id, &replication_policy, &request_id)?;
        let (client, url) = operator_client(&app)?;
        let response = client
            .patch(format!("{}/{}", url, workspace_id))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({ "replication_policy": replication_policy }))
            .send()
            .map_err(|_| "Workspace policy update did not complete".to_owned())?;
        if !response.is_success() {
            return Err(workspace_policy_error(response));
        }
        let body = read_bounded_response(response)?;
        let response: WorkspaceWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Operator API returned an unsupported Workspace response".to_owned()
        })?;
        Ok(WorkspaceView::from(response))
    })
    .await
    .map_err(|_| "Workspace policy update did not complete".to_owned())?
}

fn validate_workspace_archive_request(workspace_id: &str, request_id: &str) -> Result<(), String> {
    if workspace_id.is_empty()
        || workspace_id.len() > 256
        || !workspace_id
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'/' | b'?' | b'#'))
        || !valid_idempotency_key(request_id)
    {
        return Err("Workspace archive request is invalid".to_owned());
    }
    Ok(())
}

#[tauri::command]
async fn archive_workspace(
    app: AppHandle,
    workspace_id: String,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_workspace_archive_request(&workspace_id, &request_id)?;
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .post(format!(
                "{workspace_url}/{workspace_id}/archive"
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .send()
            .map_err(|_| "Workspace archive request did not complete".to_owned())?;
        let body = read_bounded_response(response)?;
        let response: WorkspaceWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Operator API returned an unsupported Workspace response".to_owned()
        })?;
        Ok(WorkspaceView::from(response))
    })
    .await
    .map_err(|_| "Workspace archive request did not complete".to_owned())?
}

fn validate_workspace_rename_request(
    workspace_id: &str,
    name: &str,
    request_id: &str,
) -> Result<(), String> {
    let trimmed = name.trim();
    if workspace_id.is_empty()
        || workspace_id.len() > 256
        || !workspace_id
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'/' | b'?' | b'#'))
        || !valid_idempotency_key(request_id)
        || trimmed.is_empty()
        || trimmed.chars().count() > 200
        || trimmed.chars().any(char::is_control)
    {
        return Err("Workspace rename request is invalid".to_owned());
    }
    Ok(())
}

/// Renames a Workspace through the authenticated Operator. Refusals surface as
/// `message [CODE; ...]` strings so the shell can branch on STALE_WORKSPACE_VERSION,
/// WORKSPACE_ARCHIVED and WORKSPACE_NAME_INVALID.
#[tauri::command]
async fn rename_workspace(
    app: AppHandle,
    workspace_id: String,
    name: String,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_workspace_rename_request(&workspace_id, &name, &request_id)?;
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .put(format!(
                "{workspace_url}/{workspace_id}/name"
            ))
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({ "name": name.trim() }))
            .send()
            .map_err(|_| "Workspace rename request did not complete".to_owned())?;
        let body = read_bounded_response(response)?;
        let workspace: WorkspaceWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Operator API returned an unsupported Workspace response".to_owned()
        })?;
        Ok(WorkspaceView::from(workspace))
    })
    .await
    .map_err(|_| "Workspace rename request did not complete".to_owned())?
}

#[tauri::command]
async fn set_workspace_default_agent_binding(
    app: AppHandle,
    workspace_id: String,
    agent_binding_id: Option<String>,
    expected_version: u64,
    request_id: String,
) -> Result<WorkspaceView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if workspace_id.trim().is_empty()
            || !valid_idempotency_key(&request_id)
            || agent_binding_id
                .as_ref()
                .is_some_and(|id| id.trim().is_empty())
        {
            return Err("Workspace default agent request is invalid".to_owned());
        }
        let (client, workspace_url) = operator_client(&app)?;
        let url = format!("{workspace_url}/{workspace_id}/default-agent-binding");
        let response = client
            .patch(url)
            .header("X-Workspace-ID", &workspace_id)
            .header("If-Match", expected_version.to_string())
            .header("Idempotency-Key", request_id)
            .json(&serde_json::json!({ "agent_binding_id": agent_binding_id }))
            .send()
            .map_err(|_| "Workspace default agent update did not complete".to_owned())?;
        if !response.is_success() {
            return Err(
                "Workspace default agent could not be updated; refresh and retry".to_owned(),
            );
        }
        let body = read_bounded_response(response)?;
        let workspace: WorkspaceWire = serde_json::from_slice(&body).map_err(|_| {
            "Local Operator API returned an unsupported Workspace response".to_owned()
        })?;
        Ok(WorkspaceView::from(workspace))
    })
    .await
    .map_err(|_| "Workspace default agent update did not complete".to_owned())?
}

#[tauri::command]
async fn get_resource_detail(
    app: AppHandle,
    workspace_id: String,
    resource_id: String,
) -> Result<ResourceDetailView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_resource_selection(&workspace_id, &resource_id)?;
        let (client, workspace_url) = operator_client(&app)?;
        let response = client
            .get(format!(
                "{}/resources/{}",
                workspace_url.trim_end_matches("/workspaces"),
                resource_id
            ))
            .header("X-Workspace-ID", &workspace_id)
            .send()
            .map_err(|_| "Resource metadata is unavailable".to_owned())?;
        if response.status() == 404 {
            return Err("Resource is unavailable in this Workspace".to_owned());
        }
        if !response.is_success() {
            return Err("Resource metadata is unavailable".to_owned());
        }
        let body = read_bounded_response(response)?;
        let wire: ResourceDetailWire = serde_json::from_slice(&body)
            .map_err(|_| "Local Runtime returned unsupported Resource metadata".to_owned())?;
        if wire.resource_id != resource_id || wire.workspace_id != workspace_id {
            return Err("Local Runtime returned metadata for a different Resource".to_owned());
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
    })
    .await
    .map_err(|_| "Resource metadata request did not complete".to_owned())?
}

