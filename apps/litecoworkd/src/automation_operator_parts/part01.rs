/// Owner Run now is a one-shot ManualTrigger. It does not enable the Automation or
/// start planning; storage commits occurrence claim, READY Task, event, and receipt
/// in the same transaction.
async fn run_automation_now(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let workspace = ensure_workspace_owner(&state, &workspace_id)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    let body: RunAutomationBody = parse_body(&body)?;
    if body.automation_revision == 0 || !body.inputs.is_object() {
        return Err(operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Manual Automation inputs or revision are invalid",
        ));
    }
    let expected_automation_version = expected_version(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let scope = format!("automation.run.{}.{}", workspace.workspace_id, id);
    let task_id = idempotent_id("tsk", &state.principal_id, &request_id, &scope);
    let correlation = idempotent_id(
        "cor",
        &state.principal_id,
        &request_id,
        &format!("{scope}.correlation"),
    );
    let mut event = event_context(&state.runtime_id, &correlation).map_err(|_| unavailable())?;
    event.event_id = idempotent_id(
        "ev",
        &state.principal_id,
        &request_id,
        &format!("{scope}.event"),
    );

    let automation_store = adapter(&state, &correlation)?;
    let automation_revision = automation_store
        .get_automation_revision(
            &state.principal_id,
            &workspace.workspace_id,
            &id,
            body.automation_revision,
        )
        .map_err(domain_error)?
        .ok_or_else(|| domain_error(DomainError::NotFound))?;
    if automation_revision.automation_id != id
        || automation_revision.revision != body.automation_revision
    {
        return Err(unavailable());
    }
    let mut manual_triggers = automation_revision
        .definition
        .triggers
        .iter()
        .filter(|trigger| matches!(trigger.trigger, TriggerDefinition::Manual));
    let trigger = manual_triggers.next().ok_or_else(|| {
        operator_error(
            StatusCode::CONFLICT,
            "INVALID_TRIGGER",
            "This Automation has no Manual trigger",
        )
    })?;
    if manual_triggers.next().is_some() {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "INVALID_TRIGGER",
            "This Automation has multiple Manual triggers; choose a definition with one unambiguous local trigger",
        ));
    }
    match &trigger.placement {
        domain_responsibility::TriggerPlacement::Hub => {
            return Err(operator_error(
                StatusCode::CONFLICT,
                "TRIGGER_HOST_UNAVAILABLE",
                "This Manual trigger is assigned to a Hub Runtime",
            ));
        }
        domain_responsibility::TriggerPlacement::SpecificRuntime
            if trigger.runtime_id.as_deref() != Some(state.runtime_id.as_str()) =>
        {
            return Err(operator_error(
                StatusCode::CONFLICT,
                "TRIGGER_HOST_UNAVAILABLE",
                "This Manual trigger is assigned to another Runtime",
            ));
        }
        _ => {}
    }

    // Resolve an exact replay before consulting mutable Coworker, Resource, Runtime
    // binding, or Automation-head state. The TaskStore receipt is owner/request scoped
    // and compares the canonical command payload; a changed payload conflicts.
    let occurrence_id = idempotent_id(
        "occ",
        &state.principal_id,
        &request_id,
        &format!("{scope}.{}", trigger.trigger_id),
    );
    let idempotency_payload = json!({
        "workspace_id": workspace.workspace_id,
        "automation_id": id,
        "automation_revision": body.automation_revision,
        "expected_automation_version": expected_automation_version,
        "trigger_id": trigger.trigger_id,
        "inputs": body.inputs,
    });
    let replay_store = state.store.clone();
    let principal_id = state.principal_id.clone();
    let replay_request_id = request_id.clone();
    let replay_payload = idempotency_payload.clone();
    let replay = tokio::task::spawn_blocking(move || {
        replay_store.get_task_create_receipt(&principal_id, &replay_request_id, &replay_payload)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|error| match error {
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Idempotency key was already used for a different command",
        ),
        _ => unavailable(),
    })?;
    if let Some(committed) = replay {
        if committed.view.task.workspace_id != workspace.workspace_id
            || committed.view.task.status != "READY"
            || committed.view.task.automation_id.as_deref() != Some(id.as_str())
            || committed.view.task.routine_revision
                != Some(automation_revision.definition.routine_revision)
            || committed.view.task.automation_occurrence_id.as_deref()
                != Some(occurrence_id.as_str())
            || committed.event.entity_type != "Task"
            || committed.event.entity_id != committed.view.task.task_id
            || committed
                .event
                .payload
                .get("automation_id")
                .and_then(serde_json::Value::as_str)
                != Some(id.as_str())
            || committed
                .event
                .payload
                .get("automation_occurrence_id")
                .and_then(serde_json::Value::as_str)
                != Some(occurrence_id.as_str())
        {
            return Err(unavailable());
        }
        let mut response = (
            StatusCode::OK,
            Json(ManualAutomationRunResponse {
                automation_id: id,
                automation_revision: body.automation_revision,
                trigger_id: trigger.trigger_id.clone(),
                occurrence_id,
                occurrence_version: 3,
                occurrence_status: "STARTED",
                task: committed.view,
            }),
        )
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
            response
                .headers_mut()
                .insert(header::HeaderName::from_static("x-correlation-id"), value);
        }
        return Ok(response);
    }

    if workspace.status != "ACTIVE" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces cannot accept new Tasks",
        ));
    }
    let binding = state
        .store
        .get_current_local_binding(storage_core::LocalRuntimeWorkspaceBindingLookup {
            owner_principal_id: state.principal_id.clone(),
            workspace_id: workspace.workspace_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        })
        .map_err(|_| unavailable())?;
    // A same-key retry must reach TaskStore's dedupe-first transaction even if the
    // local host binding changed after the original commit. A new admission is still
    // rejected atomically unless this exact binding/incarnation is active with role.
    let trigger_host_binding_version = binding
        .as_ref()
        .filter(|binding| {
            binding.status == "ACTIVE" && binding.roles.iter().any(|role| role == "TRIGGER_HOST")
        })
        .map(|binding| binding.version)
        .unwrap_or(1);

    let routine_context = RoutineEventContext {
        event_id: event.event_id.clone(),
        origin_runtime_id: event.origin_runtime_id.clone(),
        hlc_timestamp: event.hlc_timestamp.clone(),
        correlation_id: event.correlation_id.clone(),
        causation_id: event.causation_id.clone(),
        recorded_at: event.recorded_at.clone(),
    };
    let routine_store =
        SqliteRoutineStore::new(state.store.clone(), routine_context).map_err(|_| unavailable())?;
    let routine_revision = routine_store
        .get_revision(
            &state.principal_id,
            &workspace.workspace_id,
            &automation_revision.definition.routine_id,
            automation_revision.definition.routine_revision,
        )
        .map_err(|_| unavailable())?
        .ok_or_else(|| {
            operator_error(
                StatusCode::CONFLICT,
                "ROUTINE_REVISION_NOT_FOUND",
                "The pinned Routine revision is unavailable",
            )
        })?;
    let materialized =
        materialize_routine_inputs(&routine_revision, &body.inputs, &workspace.workspace_id)
            .map_err(|_| {
                operator_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "INVALID_ARGUMENT",
                    "Inputs do not match the pinned Routine schema and bindings",
                )
            })?;

    let coworker_ref = automation_revision.definition.coworker_ref.as_ref();
    let coworker_data = if let Some(pin) = coworker_ref {
        let store = adapter(&state, &correlation)?;
        let revision = store
            .get_revision(
                &state.principal_id,
                &workspace.workspace_id,
                &pin.coworker_id,
                pin.revision,
            )
            .map_err(domain_error)?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::CONFLICT,
                    "NOT_FOUND",
                    "The pinned Coworker revision is unavailable",
                )
            })?;
        if revision.revision != pin.revision || revision.coworker_id != pin.coworker_id {
            return Err(unavailable());
        }
        Some((pin.coworker_id.clone(), pin.revision, revision))
    } else {
        None
    };
    let lead_binding_id = coworker_data
        .as_ref()
        .and_then(|(_, _, revision)| revision.definition.default_lead_agent_binding_id.clone())
        .or_else(|| {
            routine_revision
                .definition
                .preferred_agent_binding_id
                .clone()
        })
        .or_else(|| workspace.default_agent_binding_id.clone())
        .ok_or_else(|| {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "AGENT_UNAVAILABLE",
                "Choose an enabled lead Agent before running this Automation",
            )
        })?;

    let occurrence_identity = OccurrenceIdentity::Manual {
        trigger_id: trigger.trigger_id.clone(),
        principal_id: state.principal_id.clone(),
        request_id: request_id.clone(),
        automation_id: id.clone(),
    };
    let occurrence_key = occurrence_identity.key().map_err(|_| invalid())?;
    let request_payload = json!({
        "workspace_id": workspace.workspace_id,
        "conversation_id": null,
        "source_message_refs": [],
        "objective": materialized.objective,
        "constraints": materialized.constraints,
        "non_goals": materialized.non_goals,
        "input_refs": materialized.input_refs,
        "required_outputs": materialized.required_outputs,
        "acceptance_criteria": materialized.acceptance_criteria,
        "approvals_required": materialized.approvals_required,
        "budget": materialized.budget_ceiling,
        "placement_preference": materialized.placement_preference,
        "preferred_lead_agent_binding_id": lead_binding_id,
        "coworker_id": coworker_ref.map(|pin| pin.coworker_id.clone()),
        "routine_id": automation_revision.definition.routine_id,
        "routine_revision": automation_revision.definition.routine_revision,
        "routine_inputs": body.inputs.clone(),
        "automation_id": id.clone(),
        "automation_revision": body.automation_revision,
        "expected_automation_version": expected_automation_version,
        "trigger_id": trigger.trigger_id.clone(),
        "occurrence_id": occurrence_id.clone(),
    });
    let command = CreateStandaloneTask {
        task_id: task_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        workspace_instruction_revision: workspace.current_instruction_revision,
        lead_agent_binding_id: lead_binding_id,
        origin_coworker_id: coworker_data.as_ref().map(|(id, _, _)| id.clone()),
        origin_coworker_revision: coworker_data.as_ref().map(|(_, revision, _)| *revision),
        expected_coworker_version: None,
        coworker_default_lead_failover_policy: coworker_data
            .as_ref()
            .and_then(|(_, _, revision)| revision.definition.lead_failover_policy.as_ref())
            .map(|policy| serde_json::Value::Object(policy.clone().into_iter().collect())),
        principal_id: state.principal_id.clone(),
        request_id: request_id.clone(),
        request_payload,
        event: EventContext {
            event_id: event.event_id.clone(),
            origin_runtime_id: event.origin_runtime_id.clone(),
            hlc_timestamp: event.hlc_timestamp.clone(),
            correlation_id: event.correlation_id.clone(),
            causation_id: event.causation_id.clone(),
            recorded_at: event.recorded_at.clone(),
        },
    };
    let mut commit = TaskService::new(state.store.clone())
        .prepare_standalone(command)
        .map_err(|_| {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_ARGUMENT",
                "The pinned Routine could not be materialized as a Task",
            )
        })?;
    let claim_expires_at = time::OffsetDateTime::parse(
        &event.recorded_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| unavailable())?
    .checked_add(time::Duration::minutes(2))
    .ok_or_else(unavailable)?
    .format(&time::format_description::well_known::Rfc3339)
    .map_err(|_| unavailable())?;
    commit.idempotency_payload = Some(idempotency_payload);
    commit.task.routine_id = Some(automation_revision.definition.routine_id.clone());
    commit.task.routine_revision = Some(automation_revision.definition.routine_revision);
    commit.task.automation_id = Some(id.clone());
    commit.task.automation_occurrence_id = Some(occurrence_id.clone());
    commit.routine_admission = Some(RoutineTaskAdmission {
        routine_id: automation_revision.definition.routine_id.clone(),
        routine_revision: automation_revision.definition.routine_revision,
        inputs: body.inputs.clone(),
    });
    commit.automation_admission = Some(AutomationTaskAdmission {
        automation_id: id.clone(),
        automation_revision: body.automation_revision,
        expected_automation_version,
        routine_id: automation_revision.definition.routine_id.clone(),
        routine_revision: automation_revision.definition.routine_revision,
        trigger_id: trigger.trigger_id.clone(),
        trigger_host_runtime_id: state.runtime_id.clone(),
        trigger_host_runtime_incarnation_id: state.local_incarnation_id.clone(),
        trigger_host_binding_version,
        occurrence_id: occurrence_id.clone(),
        occurrence_key,
        claim_expires_at,
        trigger_kind: "MANUAL".to_owned(),
        scheduled_epoch_ms: None,
        covered_misfire_range: None,
    });
    commit.event.payload["routine_id"] = json!(automation_revision.definition.routine_id);
    commit.event.payload["routine_revision"] =
        json!(automation_revision.definition.routine_revision);
    commit.event.payload["automation_id"] = json!(id);
    commit.event.payload["automation_occurrence_id"] = json!(occurrence_id);

    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || store.create_task(commit)).await
        .map_err(|_| operator_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "Manual Automation admission did not complete"))?
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(_) => operator_error(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_ARGUMENT", "Manual trigger, pinned dependencies, inputs, or local host are no longer eligible"),
            storage_core::StoreError::Conflict { .. } => operator_error(StatusCode::CONFLICT, "CONFLICT", "Automation or its dependencies changed while the run was being admitted; refresh and retry"),
            storage_core::StoreError::NotFound => operator_error(StatusCode::UNPROCESSABLE_ENTITY, "INVALID_ARGUMENT", "A pinned Resource or lead binding is unavailable"),
            _ => unavailable(),
        })?;
    if committed.view.task.workspace_id != workspace.workspace_id
        || committed.view.task.status != "READY"
        || committed.view.task.automation_id.as_deref() != Some(id.as_str())
        || committed.view.task.automation_occurrence_id.as_deref() != Some(occurrence_id.as_str())
        || committed.view.task.routine_revision
            != Some(automation_revision.definition.routine_revision)
    {
        return Err(unavailable());
    }
    let response = ManualAutomationRunResponse {
        automation_id: id,
        automation_revision: body.automation_revision,
        trigger_id: trigger.trigger_id.clone(),
        occurrence_id,
        occurrence_version: 3,
        occurrence_status: "STARTED",
        task: committed.view,
    };
    let mut response = (StatusCode::CREATED, Json(response)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&correlation) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

/// Admits one ordinary READY Task pinned to an exact saved AutomationRevision.
/// A test run is not an occurrence: it requires no trigger identity or trigger-host
/// binding, creates no AutomationOccurrence, and never advances a trigger cursor.
async fn run_automation_test(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let workspace = ensure_workspace_owner(&state, &workspace_id)?;
    if !valid_id(&id) {
        return Err(invalid());
    }
    let body: RunAutomationTestBody = parse_body(&body)?;
    if body.automation_revision == 0 || !body.inputs.is_object() {
        return Err(operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Automation test inputs or revision are invalid",
        ));
    }
    let expected_automation_version = expected_version(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let scope = format!("automation.test_run.{}.{}", workspace.workspace_id, id);
    let task_id = idempotent_id("tsk", &state.principal_id, &request_id, &scope);
    let test_run_id = idempotent_id("trn", &state.principal_id, &request_id, &scope);
    let correlation = idempotent_id(
        "cor",
        &state.principal_id,
        &request_id,
        &format!("{scope}.correlation"),
    );
    let command_key = TestRunIdentity {
        automation_id: id.clone(),
        automation_revision: body.automation_revision,
        principal_id: state.principal_id.clone(),
        request_id: request_id.clone(),
    }
    .key()
    .map_err(|_| invalid())?;
    let mut event = event_context(&state.runtime_id, &correlation).map_err(|_| unavailable())?;
    event.event_id = idempotent_id(
        "ev",
        &state.principal_id,
        &request_id,
        &format!("{scope}.event"),
    );

    let automation_store = adapter(&state, &correlation)?;
    // The exact revision is immutable and is resolved before receipt replay. Mutable
    // head status/version/revision checks happen only after the receipt lookup.
    let automation_revision = automation_store
        .get_automation_revision(
            &state.principal_id,
            &workspace.workspace_id,
            &id,
            body.automation_revision,
        )
        .map_err(domain_error)?
        .ok_or_else(|| domain_error(DomainError::NotFound))?;
    if automation_revision.automation_id != id
        || automation_revision.revision != body.automation_revision
    {
        return Err(unavailable());
    }

    let idempotency_payload = json!({
        "operation": "automation.test_run.v1",
        "workspace_id": workspace.workspace_id,
        "automation_id": id,
        "automation_revision": body.automation_revision,
        "expected_automation_version": expected_automation_version,
        "routine_id": automation_revision.definition.routine_id,
        "routine_revision": automation_revision.definition.routine_revision,
        "inputs": body.inputs,
        "test_run_id": test_run_id,
    });
    let replay_store = state.store.clone();
    let principal_id = state.principal_id.clone();
    let replay_request_id = request_id.clone();
    let replay_payload = idempotency_payload.clone();
    let replay = tokio::task::spawn_blocking(move || {
        replay_store.get_task_create_receipt(&principal_id, &replay_request_id, &replay_payload)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|error| match error {
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Idempotency key was already used for a different command",
        ),
        _ => unavailable(),
    })?;
    if let Some(committed) = replay {
        if committed.view.task.workspace_id != workspace.workspace_id
            || committed.view.task.status != "READY"
            || committed.view.task.automation_id.is_some()
            || committed.view.task.automation_occurrence_id.is_some()
            || committed.view.task.automation_test_run_id.as_deref() != Some(test_run_id.as_str())
            || committed.view.task.routine_id.as_deref()
                != Some(automation_revision.definition.routine_id.as_str())
            || committed.view.task.routine_revision
                != Some(automation_revision.definition.routine_revision)
            || committed.event.entity_type != "Task"
            || committed.event.entity_id != committed.view.task.task_id
            || committed
                .event
                .payload
                .get("automation_test_run_id")
                .and_then(serde_json::Value::as_str)
                != Some(test_run_id.as_str())
        {
            return Err(unavailable());
        }
        return Ok(no_store(
            Json(AutomationTestRunResponse {
                test_run_id,
                automation_id: id,
                automation_revision: body.automation_revision,
                task: committed.view,
            })
            .into_response(),
        ));
    }

    if workspace.status != "ACTIVE" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "WORKSPACE_ARCHIVED",
            "Archived Workspaces cannot accept new Tasks",
        ));
    }
    let (automation, current_revision) = automation_store
        .get_automation(&state.principal_id, &workspace.workspace_id, &id)
        .map_err(domain_error)?
        .ok_or_else(|| domain_error(DomainError::NotFound))?;
    if automation.automation_id != id
        || current_revision.automation_id != id
        || current_revision.revision != automation.current_revision
    {
        return Err(unavailable());
    }
    if current_revision.revision != body.automation_revision {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "STALE_VERSION",
            "The Automation revision is not the current saved revision",
        ));
    }
    if automation.status == AutomationStatus::Disabled {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "AUTOMATION_DISABLED",
            "A disabled Automation cannot accept a test run",
        ));
    }
    if automation.version != expected_automation_version
        || automation.current_revision != body.automation_revision
    {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "STALE_VERSION",
            "The Automation changed while the test run was being prepared",
        ));
    }

    let routine_context = RoutineEventContext {
        event_id: event.event_id.clone(),
        origin_runtime_id: event.origin_runtime_id.clone(),
        hlc_timestamp: event.hlc_timestamp.clone(),
        correlation_id: event.correlation_id.clone(),
        causation_id: event.causation_id.clone(),
        recorded_at: event.recorded_at.clone(),
    };
    let routine_store =
        SqliteRoutineStore::new(state.store.clone(), routine_context).map_err(|_| unavailable())?;
    let routine_revision = routine_store
        .get_revision(
            &state.principal_id,
            &workspace.workspace_id,
            &automation_revision.definition.routine_id,
            automation_revision.definition.routine_revision,
        )
        .map_err(|_| unavailable())?
        .ok_or_else(|| {
            operator_error(
                StatusCode::CONFLICT,
                "ROUTINE_REVISION_NOT_FOUND",
                "The pinned Routine revision is unavailable",
            )
        })?;
    let materialized =
        materialize_routine_inputs(&routine_revision, &body.inputs, &workspace.workspace_id)
            .map_err(|_| {
                operator_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "INVALID_ARGUMENT",
                    "Inputs do not match the pinned Routine schema and bindings",
                )
            })?;

    let coworker_ref = automation_revision.definition.coworker_ref.as_ref();
    let coworker_data = if let Some(pin) = coworker_ref {
        let store = adapter(&state, &correlation)?;
        let revision = store
            .get_revision(
                &state.principal_id,
                &workspace.workspace_id,
                &pin.coworker_id,
                pin.revision,
            )
            .map_err(domain_error)?
            .ok_or_else(|| {
                operator_error(
                    StatusCode::CONFLICT,
                    "NOT_FOUND",
                    "The pinned Coworker revision is unavailable",
                )
            })?;
        if revision.revision != pin.revision || revision.coworker_id != pin.coworker_id {
            return Err(unavailable());
        }
        Some((pin.coworker_id.clone(), pin.revision, revision))
    } else {
        None
    };
    let lead_binding_id = coworker_data
        .as_ref()
        .and_then(|(_, _, revision)| revision.definition.default_lead_agent_binding_id.clone())
        .or_else(|| {
            routine_revision
                .definition
                .preferred_agent_binding_id
                .clone()
        })
        .or_else(|| workspace.default_agent_binding_id.clone())
        .ok_or_else(|| {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "AGENT_UNAVAILABLE",
                "Choose an enabled lead Agent before testing this Automation",
            )
        })?;

    let request_payload = json!({
        "workspace_id": workspace.workspace_id,
        "conversation_id": null,
        "source_message_refs": [],
        "objective": materialized.objective,
        "constraints": materialized.constraints,
        "non_goals": materialized.non_goals,
        "input_refs": materialized.input_refs,
        "required_outputs": materialized.required_outputs,
        "acceptance_criteria": materialized.acceptance_criteria,
        "approvals_required": materialized.approvals_required,
        "budget": materialized.budget_ceiling,
        "placement_preference": materialized.placement_preference,
        "preferred_lead_agent_binding_id": lead_binding_id,
        "coworker_id": coworker_ref.map(|pin| pin.coworker_id.clone()),
        "routine_id": automation_revision.definition.routine_id,
        "routine_revision": automation_revision.definition.routine_revision,
        "routine_inputs": body.inputs.clone(),
        "automation_id": id.clone(),
        "automation_revision": body.automation_revision,
        "expected_automation_version": expected_automation_version,
        "automation_test_run_id": test_run_id,
    });
    let command = CreateStandaloneTask {
        task_id: task_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        workspace_instruction_revision: workspace.current_instruction_revision,
        lead_agent_binding_id: lead_binding_id,
        origin_coworker_id: coworker_data.as_ref().map(|(id, _, _)| id.clone()),
        origin_coworker_revision: coworker_data.as_ref().map(|(_, revision, _)| *revision),
        expected_coworker_version: None,
        coworker_default_lead_failover_policy: coworker_data
            .as_ref()
            .and_then(|(_, _, revision)| revision.definition.lead_failover_policy.as_ref())
            .map(|policy| serde_json::Value::Object(policy.clone().into_iter().collect())),
        principal_id: state.principal_id.clone(),
        request_id: request_id.clone(),
        request_payload,
        event: EventContext {
            event_id: event.event_id.clone(),
            origin_runtime_id: event.origin_runtime_id.clone(),
            hlc_timestamp: event.hlc_timestamp.clone(),
            correlation_id: event.correlation_id.clone(),
            causation_id: event.causation_id.clone(),
            recorded_at: event.recorded_at.clone(),
        },
    };
    let mut commit = TaskService::new(state.store.clone())
        .prepare_standalone(command)
        .map_err(|_| {
            operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_ARGUMENT",
                "The pinned Routine could not be materialized as a Task",
            )
        })?;
    commit.idempotency_payload = Some(idempotency_payload);
    commit.task.routine_id = Some(automation_revision.definition.routine_id.clone());
    commit.task.routine_revision = Some(automation_revision.definition.routine_revision);
    commit.task.automation_id = None;
    commit.task.automation_occurrence_id = None;
    commit.task.automation_test_run_id = Some(test_run_id.clone());
    commit.routine_admission = Some(RoutineTaskAdmission {
        routine_id: automation_revision.definition.routine_id.clone(),
        routine_revision: automation_revision.definition.routine_revision,
        inputs: body.inputs.clone(),
    });
    commit.automation_admission = None;
    commit.automation_test_admission = Some(AutomationTestAdmission {
        test_run_id: test_run_id.clone(),
        command_key,
        automation_id: id.clone(),
        automation_revision: body.automation_revision,
        expected_automation_version,
        routine_id: automation_revision.definition.routine_id.clone(),
        routine_revision: automation_revision.definition.routine_revision,
        inputs: body.inputs.clone(),
    });
    commit.event.payload["routine_id"] = json!(automation_revision.definition.routine_id);
    commit.event.payload["routine_revision"] =
        json!(automation_revision.definition.routine_revision);
    commit.event.payload["automation_test_run_id"] = json!(test_run_id);

    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || store.create_task(commit))
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Automation test-run admission did not complete",
            )
        })?
        .map_err(|error| match error {
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_ARGUMENT",
                "The Automation, pinned dependencies, or inputs are no longer eligible",
            ),
            storage_core::StoreError::Conflict { .. } => operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Automation or its dependencies changed while the test run was being admitted; refresh and retry",
            ),
            storage_core::StoreError::NotFound => operator_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "INVALID_ARGUMENT",
                "A pinned Resource or lead binding is unavailable",
            ),
            _ => unavailable(),
        })?;
    if committed.view.task.workspace_id != workspace.workspace_id
        || committed.view.task.status != "READY"
        || committed.view.task.automation_id.is_some()
        || committed.view.task.automation_occurrence_id.is_some()
        || committed.view.task.automation_test_run_id.as_deref() != Some(test_run_id.as_str())
        || committed.view.task.routine_id.as_deref()
            != Some(automation_revision.definition.routine_id.as_str())
        || committed.view.task.routine_revision
            != Some(automation_revision.definition.routine_revision)
    {
        return Err(unavailable());
    }
    let response = AutomationTestRunResponse {
        test_run_id,
        automation_id: id,
        automation_revision: body.automation_revision,
        task: committed.view,
    };
    let mut response = (StatusCode::CREATED, Json(response)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&correlation) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(response)
}

/// One scheduled occurrence that was materialized into an ordinary READY Task.
#[derive(Serialize)]
struct AutomationHostMaterialization {
    occurrence_id: String,
    scheduled_for: String,
    task_id: String,
    task_status: &'static str,
}

/// One due slot that was recorded as a bounded skipped occurrence.
#[derive(Serialize)]
struct AutomationHostSkip {
    scheduled_for: String,
    reason: String,
    occurrence_recorded: bool,
}

/// One due slot that stays due because a dependency or a prior run is not
/// settled yet.
#[derive(Serialize)]
struct AutomationHostDeferral {
    scheduled_for: String,
    reason: String,
}

/// The settlement result of one Automation trigger.
#[derive(Serialize)]
struct AutomationHostTriggerSettlement {
    automation_id: String,
    automation_revision: u64,
    trigger_id: String,
    next_scheduled_at: Option<String>,
    materialized: Vec<AutomationHostMaterialization>,
    skipped: Vec<AutomationHostSkip>,
    deferred: Vec<AutomationHostDeferral>,
    blockers: Vec<String>,
}

/// The result of one bounded local trigger-host settlement pass.
#[derive(Serialize)]
struct AutomationHostSettlementResponse {
    runtime_id: String,
    checked_at: String,
    triggers: Vec<AutomationHostTriggerSettlement>,
}

/// The bounded local trigger host context.
///
/// It carries the durable store and the authenticated local identity. The
/// background trigger host and the authenticated settlement route share it so
/// both observe the same durable decisions.
#[derive(Clone)]
pub(crate) struct TriggerHostContext {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
}

impl TriggerHostContext {
    fn from_state(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
        }
    }
}

/// The trigger-host context of the local Runtime.
pub(crate) fn trigger_host_context(state: &ApiState) -> TriggerHostContext {
    TriggerHostContext::from_state(state)
}

/// The local Runtime must hold an active `TRIGGER_HOST` Workspace binding
/// before it may claim a recurring slot.
fn authorized_trigger_host(state: &ApiState, headers: &HeaderMap) -> Result<Workspace, Response> {
    let workspace = authorized_workspace(state, headers)?;
    let binding = state
        .store
        .get_current_local_binding(LocalRuntimeWorkspaceBindingLookup {
            owner_principal_id: state.principal_id.clone(),
            workspace_id: workspace.workspace_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
        })
        .map_err(|_| unavailable())?;
    if !binding.is_some_and(|binding| {
        binding.status == "ACTIVE" && binding.roles.iter().any(|role| role == "TRIGGER_HOST")
    }) {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "TRIGGER_HOST_UNAVAILABLE",
            "This Runtime is not an active trigger host for the selected Workspace",
        ));
    }
    Ok(workspace)
}

/// Runs one bounded settlement pass over the schedule slots this Runtime owns.
///
/// The pass materializes the due slots the concurrency policy allows, records
/// every missed slot as a bounded skipped occurrence, and advances the persisted
/// cursor. It creates no Plan, Step, AgentSession, Attempt, lease, Environment,
/// Effect, or capability grant: every materialized occurrence is an ordinary
/// READY Task.
async fn settle_automation_triggers(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace = authorized_trigger_host(&state, &headers)?;
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| unavailable())?;
    let context = TriggerHostContext::from_state(&state);
    let hosted = TriggerHostWorkspace {
        workspace_id: workspace.workspace_id.clone(),
        current_instruction_revision: workspace.current_instruction_revision,
        default_agent_binding_id: workspace.default_agent_binding_id.clone(),
    };
    let triggers = tokio::task::spawn_blocking({
        let recorded_at = recorded_at.clone();
        move || settle_hosted_triggers(&context, &[hosted], &recorded_at)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    let mut response = (
        StatusCode::OK,
        Json(AutomationHostSettlementResponse {
            runtime_id: state.runtime_id.clone(),
            checked_at: recorded_at,
            triggers,
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Settles every trigger of the supplied hosted Workspaces.
///
/// The function is synchronous on purpose: the background trigger host runs it
/// on a supervised thread and the authenticated route runs it inside
/// `spawn_blocking`. Both callers observe the same durable decisions.
fn settle_hosted_triggers(
    context: &TriggerHostContext,
    workspaces: &[TriggerHostWorkspace],
    recorded_at: &str,
) -> Result<Vec<AutomationHostTriggerSettlement>, String> {
    let now_epoch_ms = domain_responsibility::parse_instant(recorded_at)
        .ok_or_else(|| "TRIGGER_HOST_CLOCK_UNAVAILABLE".to_owned())?;
    let host = SqliteAutomationHostStore::new(
        context.store.clone(),
        AutomationHostContext {
            origin_runtime_id: context.runtime_id.clone(),
            recorded_at: recorded_at.to_owned(),
        },
    )
    .map_err(|_| "TRIGGER_HOST_STORE_UNAVAILABLE".to_owned())?;
    let mut settlements = Vec::new();
    // First settle the occurrences whose Task already reached a terminal status.
    // This runs before the concurrency count, so a run that finished frees its
    // slot in the same pass that would otherwise defer the next due slot. A Task
    // that is not terminal leaves its occurrence at STARTED and keeps holding the
    // slot, which is what prevents a second concurrent run of the same Automation.
    for workspace in workspaces {
        host.settle_started_occurrences_from_task_outcomes(&workspace.workspace_id, now_epoch_ms)
            .map_err(|_| "OCCURRENCE_SETTLEMENT_UNAVAILABLE".to_owned())?;
    }
    let due = host
        .list_due_schedules(&context.runtime_id, now_epoch_ms)
        .map_err(|_| "TRIGGER_HOST_LOOKUP_FAILED".to_owned())?;
    for workspace in workspaces {
        for schedule in due
            .iter()
            .filter(|schedule| schedule.workspace_id == workspace.workspace_id)
        {
            settlements.push(settle_one_trigger(
                context,
                workspace,
                &host,
                schedule,
                now_epoch_ms,
                recorded_at,
            ));
        }
    }
    Ok(settlements)
}

/// Settles one Automation trigger. A failure of one trigger never stops the
/// others: the failure is reported as a blocker and the slot stays due.
fn settle_one_trigger(
    context: &TriggerHostContext,
    workspace: &TriggerHostWorkspace,
    host: &SqliteAutomationHostStore,
    due: &DueSchedule,
    now_epoch_ms: i64,
    recorded_at: &str,
) -> AutomationHostTriggerSettlement {
    let trigger_id = due.trigger.trigger_id.clone();
    let mut settlement = AutomationHostTriggerSettlement {
        automation_id: due.automation_id.clone(),
        automation_revision: due.automation_revision,
        trigger_id: trigger_id.clone(),
        next_scheduled_at: None,
        materialized: Vec::new(),
        skipped: Vec::new(),
        deferred: Vec::new(),
        blockers: Vec::new(),
    };
    let Some(cursor) = due.cursor.as_ref() else {
        settlement
            .blockers
            .push("TRIGGER_CURSOR_MISSING".to_owned());
        return settlement;
    };
    let nonterminal = match host.nonterminal_occurrence_count(&due.workspace_id, &due.automation_id)
    {
        Ok(count) => count,
        Err(_) => {
            settlement
                .blockers
                .push("OCCURRENCE_COUNT_UNAVAILABLE".to_owned());
            return settlement;
        }
    };
    let plan = match plan_host_settlement(
        &due.schedule,
        cursor.next_scheduled_at,
        SettlementWindow {
            now: now_epoch_ms,
            grace_ms: TRIGGER_HOST_GRACE_MS,
        },
        HostConcurrencyFacts {
            nonterminal_occurrences: nonterminal,
            max_concurrent_occurrences: due.execution_policy.max_concurrent_occurrences,
            overlap_policy: due.execution_policy.overlap_policy,
        },
    ) {
        Ok(plan) => plan,
        Err(_) => {
            settlement
                .blockers
                .push("SCHEDULE_PLAN_UNAVAILABLE".to_owned());
            return settlement;
        }
    };
    let mut earliest_deferred: Option<i64> = None;
    for decision in plan.decisions.iter() {
        match decision {
            HostSlotDecision::Materialize {
                instant,
                covered_from,
                covered_to,
                covered_count,
            } => {
                // A-29: Enforce WakePolicy on overdue slots (RequireRuntimeAwake skips
                // slots missed while the runtime/host was asleep).
                let overdue_ms = now_epoch_ms.saturating_sub(*instant);
                if matches!(
                    domain_responsibility::evaluate_wake_policy(
                        due.execution_policy.wake_policy,
                        overdue_ms,
                        TRIGGER_HOST_GRACE_MS,
                    ),
                    domain_responsibility::WakePolicyDecision::SkipRuntimeWasAsleep
                ) {
                    let reason = "WAKE_POLICY_RUNTIME_ASLEEP".to_owned();
                    let recorded = record_skipped_slot(context, host, due, *instant, &reason);
                    settlement.skipped.push(AutomationHostSkip {
                        scheduled_for: format_slot_instant(*instant),
                        reason,
                        occurrence_recorded: recorded,
                    });
                    continue;
                }
                match materialize_scheduled_slot(
                    context,
                    workspace,
                    host,
                    due,
                    *instant,
                    *covered_from,
                    *covered_to,
                    *covered_count,
                    recorded_at,
                ) {
                    Ok(materialization) => settlement.materialized.push(materialization),
                    Err(reason)
                        if matches!(
                            reason.as_str(),
                            "MISSING_REQUIRED_INPUT"
                                | "COWORKER_PIN_MISSING"
                                | "COWORKER_PAUSED"
                                | "COWORKER_ARCHIVED"
                                | "INPUT_MATERIALIZATION_FAILED"
                        ) =>
                    {
                        // Permanent or Coworker-paused slot-ineligible errors cannot succeed
                        // on a 30s retry; record the occurrence as skipped so the cursor advances.
                        let recorded = record_skipped_slot(context, host, due, *instant, &reason);
                        settlement.blockers.push(reason.clone());
                        settlement.skipped.push(AutomationHostSkip {
                            scheduled_for: format_slot_instant(*instant),
                            reason,
                            occurrence_recorded: recorded,
                        });
                    }
                    Err(reason) => {
                        // A-29: Evaluate RetryPolicy to determine backoff or non-retryable skip.
                        let retry_decision = domain_responsibility::evaluate_retry_policy(
                            &due.execution_policy.retry_policy,
                            1,
                            &reason,
                            now_epoch_ms,
                        );
                        match retry_decision {
                            domain_responsibility::RetryPolicyDecision::GiveUp {
                                reason: "ERROR_CODE_NOT_RETRYABLE",
                            } => {
                                let recorded =
                                    record_skipped_slot(context, host, due, *instant, &reason);
                                settlement.blockers.push(reason.clone());
                                settlement.skipped.push(AutomationHostSkip {
                                    scheduled_for: format_slot_instant(*instant),
                                    reason,
                                    occurrence_recorded: recorded,
                                });
                            }
                            domain_responsibility::RetryPolicyDecision::RetryAfter {
                                next_attempt_epoch_ms,
                                ..
                            } => {
                                let retry_at = next_attempt_epoch_ms.max(*instant);
                                settlement.deferred.push(AutomationHostDeferral {
                                    scheduled_for: format_slot_instant(retry_at),
                                    reason: reason.clone(),
                                });
                                settlement.blockers.push(reason);
                                earliest_deferred = Some(match earliest_deferred {
                                    Some(current) => current.min(retry_at),
                                    None => retry_at,
                                });
                                break;
                            }
                            domain_responsibility::RetryPolicyDecision::GiveUp { .. } => {
                                settlement.deferred.push(AutomationHostDeferral {
                                    scheduled_for: format_slot_instant(*instant),
                                    reason: reason.clone(),
                                });
                                settlement.blockers.push(reason);
                                earliest_deferred = Some(match earliest_deferred {
                                    Some(current) => current.min(*instant),
                                    None => *instant,
                                });
                                break;
                            }
                        }
                    }
                }
            }
            HostSlotDecision::Skip { instant, reason } => {
                let reason_token = skip_reason_token(*reason);
                let recorded = record_skipped_slot(context, host, due, *instant, &reason_token);
                settlement.skipped.push(AutomationHostSkip {
                    scheduled_for: format_slot_instant(*instant),
                    reason: reason_token,
                    occurrence_recorded: recorded,
                });
            }
            HostSlotDecision::Defer { instant, reason } => {
                settlement.deferred.push(AutomationHostDeferral {
                    scheduled_for: format_slot_instant(*instant),
                    reason: defer_reason_token(*reason).to_owned(),
                });
                earliest_deferred = Some(match earliest_deferred {
                    Some(current) => current.min(*instant),
                    None => *instant,
                });
                break;
            }
        }
    }
    // A deferred slot was not materialized. The cursor keeps naming it so a
    // later pass can still create its occurrence.
    let next_scheduled_at = match (earliest_deferred, plan.next_scheduled_at) {
        (Some(deferred), Some(next)) => Some(deferred.min(next)),
        (Some(deferred), None) => Some(deferred),
        (None, next) => next,
    };
    match host.advance_cursor(
        &due.workspace_id,
        &due.automation_id,
        &trigger_id,
        next_scheduled_at,
        now_epoch_ms,
        plan.misfired,
    ) {
        Ok(advanced) => {
            settlement.next_scheduled_at = advanced.next_scheduled_at.map(format_slot_instant);
        }
        Err(_) => settlement
            .blockers
            .push("TRIGGER_CURSOR_ADVANCE_FAILED".to_owned()),
    }
    settlement
}

/// The stable diagnostic token of a skipped slot.
fn skip_reason_token(reason: SlotOutcomeReason) -> String {
    match reason {
        SlotOutcomeReason::Missed(_) => "MISFIRED_SLOT_SKIPPED".to_owned(),
        SlotOutcomeReason::OverlapSkipped => "OVERLAP_SKIPPED".to_owned(),
        SlotOutcomeReason::OverlapQueued => "OVERLAP_QUEUED".to_owned(),
        SlotOutcomeReason::OverlapCancelOld => "OVERLAP_CANCEL_OLD".to_owned(),
    }
}

/// The stable diagnostic token of a deferred slot.
fn defer_reason_token(reason: SlotOutcomeReason) -> &'static str {
    match reason {
        SlotOutcomeReason::Missed(_) => "MISFIRED_SLOT_DEFERRED",
        SlotOutcomeReason::OverlapSkipped => "OVERLAP_SKIPPED",
        SlotOutcomeReason::OverlapQueued => "OVERLAP_QUEUED",
        SlotOutcomeReason::OverlapCancelOld => "OVERLAP_CANCEL_OLD",
    }
}

/// Formats a slot instant as the canonical UTC timestamp.
fn format_slot_instant(instant: i64) -> String {
    domain_responsibility::format_instant(instant).unwrap_or_else(|_| instant.to_string())
}

/// Records one bounded skipped occurrence for a due slot.
fn record_skipped_slot(
    context: &TriggerHostContext,
    host: &SqliteAutomationHostStore,
    due: &DueSchedule,
    instant: i64,
    reason: &str,
) -> bool {
    let trigger_id = due.trigger.trigger_id.clone();
    let occurrence_key = domain_responsibility::OccurrenceIdentity::Schedule {
        trigger_id: trigger_id.clone(),
        scheduled_epoch_ms: instant,
    }
    .key()
    .unwrap_or_default();
    if occurrence_key.is_empty() {
        return false;
    }
    let scope = format!("automation.host.{}.{}", due.workspace_id, due.automation_id);
    let slot_request_id = format!("automation-host:{occurrence_key}");
    let occurrence_id = idempotent_id(
        "occ",
        &context.principal_id,
        &slot_request_id,
        &format!("{scope}.{trigger_id}"),
    );
    host.record_skipped_occurrence(
        &due.workspace_id,
        &due.automation_id,
        due.automation_revision,
        &due.routine_id,
        due.routine_revision,
        &trigger_id,
        &context.runtime_id,
        &occurrence_id,
        &occurrence_key,
        instant,
        reason,
    )
    .unwrap_or(false)
}
