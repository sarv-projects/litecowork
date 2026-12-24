fn project_task_progress(
    snapshot: TaskPresentationReadModel,
) -> Result<TaskProgressProjection, Response> {
    if snapshot.task.task.blocking_conditions.len() > 100 {
        return Err(presentation_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Task has too many blockers for one progress projection",
        ));
    }
    let task_id = snapshot.task.task.task_id.clone();
    let blockers = snapshot.task.task.blocking_conditions.clone();
    let last_evidence_at = snapshot.last_evidence_at.clone();
    let current_step_ids: std::collections::HashSet<&str> = snapshot
        .steps
        .iter()
        .map(|step| step.step_id.as_str())
        .collect();
    let latest_event = snapshot.activity_events.iter()
        .filter(|event| event.entity_type == "Task"
            || (event.entity_type == "Step" && current_step_ids.contains(event.entity_id.as_str()))
            // Current terminal Attempts remain valid historical activity sources.
            // Workstream admission below independently filters to nonterminal Attempts.
            || (event.entity_type == "Attempt" && snapshot.current_attempts.iter().any(|attempt| attempt.attempt_id == event.entity_id)))
        .max_by(|left, right| left.recorded_at.cmp(&right.recorded_at)
            .then_with(|| left.entity_type.cmp(&right.entity_type))
            .then_with(|| left.entity_id.cmp(&right.entity_id)));

    let last_activity_at = latest_event.map(|event| event.recorded_at.clone());
    let last_activity_source = latest_event.and_then(|event| match event.entity_type.as_str() {
        "Task" => Some("TASK_EVENT"),
        "Step" => Some("STEP_EVENT"),
        "Attempt" => Some("ATTEMPT_EVENT"),
        _ => None,
    });
    let activity_summary = latest_event.and_then(safe_activity_summary);

    let mut active_workstreams = Vec::new();
    for step in &snapshot.steps {
        let active: Vec<_> = snapshot
            .current_attempts
            .iter()
            .filter(|attempt| {
                attempt.step_id == step.step_id && is_nonterminal_attempt_status(&attempt.status)
            })
            .collect();
        if active.is_empty() {
            continue;
        }
        let mut attempt_ids = Vec::with_capacity(active.len());
        let mut worker_labels = Vec::with_capacity(active.len());
        let mut last_activity_at: Option<&str> = None;
        for attempt in active {
            attempt_ids.push(attempt.attempt_id.clone());
            if let Some(label) = attempt.worker_label.as_deref()
                && !worker_labels.contains(&label.to_owned())
            {
                worker_labels.push(label.to_owned());
            }
            if let Some(event_at) = attempt
                .last_event
                .as_ref()
                .map(|event| event.recorded_at.as_str())
                && last_activity_at.is_none_or(|current| event_at > current)
            {
                last_activity_at = Some(event_at);
            }
        }
        active_workstreams.push(TaskWorkstreamProjection {
            step_id: step.step_id.clone(),
            title: step.title.clone(),
            step_status: step.status.clone(),
            active_attempt_ids: attempt_ids,
            worker_labels,
            last_activity_at: last_activity_at.map(str::to_owned),
        });
    }

    let newest_artifact = snapshot
        .artifacts
        .iter()
        .max_by(|left, right| {
            left.version
                .created_at
                .cmp(&right.version.created_at)
                .then_with(|| left.artifact.artifact_id.cmp(&right.artifact.artifact_id))
        })
        .filter(|artifact| artifact.version.version <= 9_007_199_254_740_991)
        .map(|artifact| ArtifactVersionRef {
            workspace_id: artifact.artifact.workspace_id.clone(),
            artifact_id: artifact.artifact.artifact_id.clone(),
            version: artifact.version.version,
        });

    let computed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            presentation_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task progress is unavailable",
            )
        })?;
    Ok(TaskProgressProjection {
        task_id,
        computed_at,
        last_activity_at,
        last_activity_source,
        last_evidence_at,
        activity_summary,
        active_workstreams,
        blockers,
        newest_artifact,
    })
}

fn is_nonterminal_attempt_status(status: &str) -> bool {
    matches!(
        status,
        "CREATED"
            | "PREPARING"
            | "RUNNING"
            | "WAITING_APPROVAL"
            | "WAITING_RESOURCE"
            | "CHECKPOINTING"
            | "CANCEL_REQUESTED"
    )
}

fn safe_activity_summary(event: &TaskPresentationActivityEvent) -> Option<String> {
    match (event.entity_type.as_str(), event.event_type.as_str()) {
        ("Task", "task.created.v1") => Some("Task saved".to_owned()),
        ("Task", "task.status.changed.v1") => Some("Task status changed".to_owned()),
        ("Task", "task.spec.revised.v1") => Some("Task details updated".to_owned()),
        ("Task", "task.plan.revised.v1") => Some("Plan updated".to_owned()),
        ("Step", "step.status.changed.v1") => Some("Step status changed".to_owned()),
        ("Attempt", "attempt.created.v1") => Some("Work attempt started".to_owned()),
        ("Attempt", "attempt.status.changed.v1") => Some("Work attempt status changed".to_owned()),
        _ => None,
    }
}

fn task_presentation_status(task_status: &str) -> &'static str {
    match task_status {
        "RUNNING" | "VERIFYING" | "PAUSE_REQUESTED" | "CANCEL_REQUESTED" => "IN_PROGRESS",
        "WAITING_USER" | "NEEDS_USER" => "NEEDS_USER",
        "BLOCKED" | "PAUSED" | "READY" => "WAITING",
        "COMPLETED" => "COMPLETE",
        "FAILED" => "FAILED",
        "INCOMPLETE" | "CANCELLED" => "INCOMPLETE",
        _ => "UNKNOWN",
    }
}

fn step_presentation_status(step_status: &str) -> &'static str {
    match step_status {
        "RUNNING" | "VERIFYING" | "CANCEL_REQUESTED" => "IN_PROGRESS",
        "WAITING_USER" => "NEEDS_USER",
        "PENDING" | "READY" | "BLOCKED" => "WAITING",
        "COMPLETED" => "COMPLETE",
        "FAILED" => "FAILED",
        "CANCELLED" | "SUPERSEDED" => "INCOMPLETE",
        _ => "UNKNOWN",
    }
}

fn presentation_label(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn presentation_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    operator_error(status, code, message)
}

include!("../presentation_operator_tests.rs");
