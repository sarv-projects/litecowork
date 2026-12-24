/// Materializes one due slot into an ordinary READY Task.
///
/// The Task, its TaskSpecRevision, the occurrence claim, the occurrence
/// events, and the idempotency receipt commit in one storage transaction. A
/// repeated pass for the same slot finds the committed occurrence and returns
/// the original Task instead of creating a second one.
#[allow(
    clippy::too_many_arguments,
    reason = "a parameter struct would only rename the covered-slot fields its single caller destructures"
)]
fn materialize_scheduled_slot(
    context: &TriggerHostContext,
    workspace: &TriggerHostWorkspace,
    host: &SqliteAutomationHostStore,
    due: &DueSchedule,
    instant: i64,
    covered_from: Option<i64>,
    covered_to: Option<i64>,
    covered_count: u32,
    recorded_at: &str,
) -> Result<AutomationHostMaterialization, String> {
    let trigger_id = due.trigger.trigger_id.clone();
    let occurrence_key = domain_responsibility::OccurrenceIdentity::Schedule {
        trigger_id: trigger_id.clone(),
        scheduled_epoch_ms: instant,
    }
    .key()
    .map_err(|_| "OCCURRENCE_IDENTITY_INVALID".to_owned())?;
    if let Some(existing) = host
        .occurrence_for_slot(
            &due.workspace_id,
            &due.automation_id,
            &trigger_id,
            &occurrence_key,
        )
        .map_err(|_| "OCCURRENCE_LOOKUP_FAILED".to_owned())?
    {
        // The slot was already settled. A materialized occurrence returns its
        // original Task; a skipped occurrence stays skipped.
        if existing.status == domain_responsibility::OccurrenceStatus::Skipped {
            return Err("OCCURRENCE_ALREADY_SKIPPED".to_owned());
        }
        let task_id = existing
            .task_id
            .ok_or_else(|| "OCCURRENCE_TASK_MISSING".to_owned())?;
        return Ok(AutomationHostMaterialization {
            occurrence_id: existing.occurrence_id,
            scheduled_for: format_slot_instant(instant),
            task_id,
            task_status: "READY",
        });
    }
    let routine_store = SqliteRoutineStore::new(
        context.store.clone(),
        RoutineEventContext {
            event_id: format!("automation-host:routine:{}", due.automation_id),
            origin_runtime_id: context.runtime_id.clone(),
            hlc_timestamp: recorded_at.to_owned(),
            correlation_id: format!("automation-host:{}", due.automation_id),
            causation_id: None,
            recorded_at: recorded_at.to_owned(),
        },
    )
    .map_err(|_| "ROUTINE_STORE_UNAVAILABLE".to_owned())?;
    let routine_revision = routine_store
        .get_revision(
            &context.principal_id,
            &workspace.workspace_id,
            &due.routine_id,
            due.routine_revision,
        )
        .map_err(|_| "ROUTINE_LOOKUP_FAILED".to_owned())?
        .ok_or_else(|| "ROUTINE_REVISION_UNAVAILABLE".to_owned())?;
    let inputs = serde_json::json!({});
    let materialized =
        match materialize_routine_inputs(&routine_revision, &inputs, &workspace.workspace_id) {
            Ok(materialized) => materialized,
            Err(_) => {
                // A schedule trigger carries no inputs. A Routine that requires one
                // cannot be materialized by a slot, and the contract records the
                // occurrence as skipped with a typed diagnostic.
                if routine_requires_input(&routine_revision) {
                    return Err("MISSING_REQUIRED_INPUT".to_owned());
                }
                return Err("INPUT_MATERIALIZATION_FAILED".to_owned());
            }
        };
    let coworker_store = SqliteCoworkerStore::new(
        context.store.clone(),
        CoworkerEventContext {
            event_id: format!("automation-host:coworker:{}", due.automation_id),
            origin_runtime_id: context.runtime_id.clone(),
            hlc_timestamp: recorded_at.to_owned(),
            correlation_id: format!("automation-host:{}", due.automation_id),
            causation_id: None,
            recorded_at: recorded_at.to_owned(),
        },
    )
    .map_err(|_| "COWORKER_STORE_UNAVAILABLE".to_owned())?;
    let coworker_revision = match due.coworker_ref.as_ref() {
        Some(pin) => {
            // C10 / A-22: Enforce the Coworker PAUSED/ARCHIVED admission fence before
            // attempting scheduled Task creation so paused Coworkers never admit proactive work.
            let (coworker, _) = coworker_store
                .get(&context.principal_id, &workspace.workspace_id, &pin.coworker_id)
                .map_err(|_| "COWORKER_LOOKUP_FAILED".to_owned())?
                .ok_or_else(|| "COWORKER_REVISION_UNAVAILABLE".to_owned())?;
            match coworker.status {
                domain_responsibility::CoworkerStatus::Paused => {
                    return Err("COWORKER_PAUSED".to_owned());
                }
                domain_responsibility::CoworkerStatus::Archived => {
                    return Err("COWORKER_ARCHIVED".to_owned());
                }
                domain_responsibility::CoworkerStatus::Active => {}
            }
            coworker_store
                .get_revision(
                    &context.principal_id,
                    &workspace.workspace_id,
                    &pin.coworker_id,
                    pin.revision,
                )
                .map_err(|_| "COWORKER_LOOKUP_FAILED".to_owned())?
                .ok_or_else(|| "COWORKER_REVISION_UNAVAILABLE".to_owned())?
        }
        None => return Err("COWORKER_PIN_MISSING".to_owned()),
    };
    let lead_binding_id = coworker_revision
        .definition
        .default_lead_agent_binding_id
        .clone()
        .or_else(|| {
            routine_revision
                .definition
                .preferred_agent_binding_id
                .clone()
        })
        .or_else(|| workspace.default_agent_binding_id.clone())
        .ok_or_else(|| "AGENT_UNAVAILABLE".to_owned())?;
    let scope = format!("automation.host.{}.{}", due.workspace_id, due.automation_id);
    let slot_request_id = format!("automation-host:{occurrence_key}");
    let task_id = idempotent_id("tsk", &context.principal_id, &slot_request_id, &scope);
    let occurrence_id = idempotent_id(
        "occ",
        &context.principal_id,
        &slot_request_id,
        &format!("{scope}.{trigger_id}"),
    );
    let binding = context
        .store
        .get_current_local_binding(LocalRuntimeWorkspaceBindingLookup {
            owner_principal_id: context.principal_id.clone(),
            workspace_id: workspace.workspace_id.clone(),
            runtime_id: context.runtime_id.clone(),
            runtime_incarnation_id: context.local_incarnation_id.clone(),
        })
        .map_err(|_| "TRIGGER_HOST_BINDING_UNAVAILABLE".to_owned())?
        .ok_or_else(|| "TRIGGER_HOST_BINDING_UNAVAILABLE".to_owned())?;
    let trigger_host_binding_version = binding.version;
    let claim_expires_at =
        time::OffsetDateTime::parse(recorded_at, &time::format_description::well_known::Rfc3339)
            .map_err(|_| "CLAIM_WINDOW_UNAVAILABLE".to_owned())?
            .checked_add(time::Duration::minutes(2))
            .ok_or_else(|| "CLAIM_WINDOW_UNAVAILABLE".to_owned())?
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| "CLAIM_WINDOW_UNAVAILABLE".to_owned())?;
    let scheduled_for = format_slot_instant(instant);
    let covered_misfire_range = if covered_count > 1 || covered_from.is_some() {
        Some(json!({
            "from": covered_from.map(format_slot_instant),
            "to": covered_to.map(format_slot_instant),
            "count": covered_count,
        }))
    } else {
        None
    };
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
        "coworker_id": due.coworker_ref.as_ref().map(|pin| pin.coworker_id.clone()),
        "routine_id": due.routine_id,
        "routine_revision": due.routine_revision,
        "routine_inputs": inputs,
        "automation_id": due.automation_id,
        "automation_revision": due.automation_revision,
        "expected_automation_version": due.automation_version,
        "trigger_id": trigger_id,
        "occurrence_id": occurrence_id,
    });
    let idempotency_payload = json!({
        "workspace_id": workspace.workspace_id,
        "automation_id": due.automation_id,
        "automation_revision": due.automation_revision,
        "expected_automation_version": due.automation_version,
        "trigger_id": trigger_id,
        "scheduled_for": scheduled_for,
        "inputs": inputs,
    });
    let command = CreateStandaloneTask {
        task_id: task_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        workspace_instruction_revision: workspace.current_instruction_revision,
        lead_agent_binding_id: lead_binding_id,
        origin_coworker_id: due.coworker_ref.as_ref().map(|pin| pin.coworker_id.clone()),
        origin_coworker_revision: due.coworker_ref.as_ref().map(|pin| pin.revision),
        expected_coworker_version: None,
        coworker_default_lead_failover_policy: coworker_revision
            .definition
            .lead_failover_policy
            .as_ref()
            .map(|policy| serde_json::Value::Object(policy.clone().into_iter().collect())),
        principal_id: context.principal_id.clone(),
        request_id: slot_request_id.clone(),
        request_payload,
        event: EventContext {
            event_id: idempotent_id(
                "ev",
                &context.principal_id,
                &slot_request_id,
                &format!("{scope}.event"),
            ),
            origin_runtime_id: context.runtime_id.clone(),
            hlc_timestamp: recorded_at.to_owned(),
            correlation_id: format!("automation-host:{}", due.automation_id),
            causation_id: None,
            recorded_at: recorded_at.to_owned(),
        },
    };
    let mut commit = TaskService::new(context.store.clone())
        .prepare_standalone(command)
        .map_err(|_| "TASK_ADMISSION_REJECTED".to_owned())?;
    commit.idempotency_payload = Some(idempotency_payload);
    commit.task.routine_id = Some(due.routine_id.clone());
    commit.task.routine_revision = Some(due.routine_revision);
    commit.task.automation_id = Some(due.automation_id.clone());
    commit.task.automation_occurrence_id = Some(occurrence_id.clone());
    commit.routine_admission = Some(RoutineTaskAdmission {
        routine_id: due.routine_id.clone(),
        routine_revision: due.routine_revision,
        inputs: inputs.clone(),
    });
    commit.automation_admission = Some(AutomationTaskAdmission {
        automation_id: due.automation_id.clone(),
        automation_revision: due.automation_revision,
        expected_automation_version: due.automation_version,
        routine_id: due.routine_id.clone(),
        routine_revision: due.routine_revision,
        trigger_id: trigger_id.clone(),
        trigger_host_runtime_id: context.runtime_id.clone(),
        trigger_host_runtime_incarnation_id: context.local_incarnation_id.clone(),
        trigger_host_binding_version,
        occurrence_id: occurrence_id.clone(),
        occurrence_key: occurrence_key.clone(),
        claim_expires_at,
        trigger_kind: "SCHEDULE".to_owned(),
        scheduled_epoch_ms: Some(instant),
        covered_misfire_range,
    });
    commit.event.payload["routine_id"] = json!(due.routine_id);
    commit.event.payload["routine_revision"] = json!(due.routine_revision);
    commit.event.payload["automation_id"] = json!(due.automation_id);
    commit.event.payload["automation_occurrence_id"] = json!(occurrence_id);
    let committed = context
        .store
        .create_task(commit)
        .map_err(|error| match error {
            storage_core::StoreError::Conflict { .. } => {
                "AUTOMATION_OR_DEPENDENCY_CHANGED".to_owned()
            }
            storage_core::StoreError::Invalid(_) => "AUTOMATION_ADMISSION_REJECTED".to_owned(),
            storage_core::StoreError::NotFound => "PINNED_DEPENDENCY_UNAVAILABLE".to_owned(),
            _ => "TASK_ADMISSION_FAILED".to_owned(),
        })?;
    if committed.view.task.automation_occurrence_id.as_deref() != Some(occurrence_id.as_str())
        || committed.view.task.automation_id.as_deref() != Some(due.automation_id.as_str())
    {
        return Err("TASK_PROVENANCE_MISMATCH".to_owned());
    }
    Ok(AutomationHostMaterialization {
        occurrence_id,
        scheduled_for: format_slot_instant(instant),
        task_id: committed.view.task.task_id,
        task_status: "READY",
    })
}

/// True when the Routine revision declares at least one required input.
fn routine_requires_input(revision: &domain_responsibility::RoutineRevision) -> bool {
    revision
        .definition
        .input_schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|required| !required.is_empty())
}

/// How often the local trigger host polls its persisted cursors.
pub(crate) const TRIGGER_HOST_POLL_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(30);

/// The supervised local trigger-host worker.
///
/// The worker is the single recurring scheduler for local Automations. It polls
/// the persisted cursors, asks the domain which slots are due, and commits the
/// decision the domain handed it. It never becomes a second scheduler: it owns
/// no queue, no delivery guarantee, and no separate authority. A Workspace it
/// no longer hosts is dropped before the next pass, so a revoked binding never
/// keeps firing.
pub(crate) struct AutomationTriggerHostWorker {
    stop: std::sync::mpsc::SyncSender<()>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl AutomationTriggerHostWorker {
    /// Starts the supervised worker thread.
    pub(crate) fn start(context: TriggerHostContext) -> std::io::Result<Self> {
        let (stop, receiver) = std::sync::mpsc::sync_channel(1);
        let join = std::thread::Builder::new()
            .name("litecowork-automation-trigger-host".to_owned())
            .spawn(move || run_trigger_host_loop(receiver, context))?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }

    /// Stops the worker and joins its thread.
    pub(crate) fn stop(mut self) -> Result<(), String> {
        self.request_stop();
        self.join
            .take()
            .ok_or_else(|| "Automation trigger host worker was already stopped".to_owned())?
            .join()
            .map_err(|_| "Automation trigger host worker terminated unexpectedly".to_owned())
    }

    fn request_stop(&self) {
        let _ = self.stop.try_send(());
    }
}

impl Drop for AutomationTriggerHostWorker {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// The supervised settlement loop.
///
/// One pass settles every Automation trigger this Runtime hosts. A failing
/// trigger never stops the others: its slot stays due and the next pass
/// retries it.
fn run_trigger_host_loop(stop: std::sync::mpsc::Receiver<()>, context: TriggerHostContext) {
    run_worker_loop(stop, TRIGGER_HOST_POLL_INTERVAL, || {
        let recorded_at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        if recorded_at.is_empty() {
            return Err("TRIGGER_HOST_CLOCK_UNAVAILABLE".to_owned());
        }
        let host = SqliteAutomationHostStore::new(
            context.store.clone(),
            AutomationHostContext {
                origin_runtime_id: context.runtime_id.clone(),
                recorded_at: recorded_at.clone(),
            },
        )
        .map_err(|_| "TRIGGER_HOST_STORE_UNAVAILABLE".to_owned())?;
        let workspaces = host
            .list_trigger_host_workspaces(&context.runtime_id)
            .map_err(|_| "TRIGGER_HOST_LOOKUP_FAILED".to_owned())?;
        settle_hosted_triggers(&context, &workspaces, &recorded_at).map(|_| ())
    });
}

/// The supervised worker loop.
///
/// The loop stops on the first stop signal and never blocks the Runtime for
/// longer than the poll interval.
fn run_worker_loop(
    stop: std::sync::mpsc::Receiver<()>,
    idle_poll: std::time::Duration,
    mut settle_once: impl FnMut() -> Result<(), String>,
) {
    loop {
        match stop.try_recv() {
            Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        let _ = settle_once();
        match stop.recv_timeout(idle_poll) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

include!("../automation_operator_tests.rs");
