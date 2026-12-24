fn validate_plan_proposal(steps: &[ProposedStep], step_ids: &[String]) -> Result<(), StoreError> {
    if steps.is_empty() || steps.len() > 100 || steps.len() != step_ids.len() {
        return Err(StoreError::Invalid(
            "a plan must contain 1 to 100 steps with allocated IDs".to_owned(),
        ));
    }
    let mut keys = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    let mut serialized_bytes = 16_usize;
    for (step, id) in steps.iter().zip(step_ids) {
        if step.logical_key.is_empty()
            || step.logical_key.len() > 128
            || !step
                .logical_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            || !keys.insert(step.logical_key.as_str())
            || id.trim().is_empty()
            || id.len() > 200
            || id.chars().any(char::is_control)
            || !ids.insert(id.as_str())
            || step.title.trim().is_empty()
            || step.title.len() > 512
            || step.objective.trim().is_empty()
            || step.objective.len() > 16 * 1024
            || step.title.chars().any(char::is_control)
            || step.objective.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "plan step identity or acceptance criteria are invalid".to_owned(),
            ));
        }
        planning::validate_plan_step_content(step)?;
        serialized_bytes = serialized_bytes
            .checked_add(planning::plan_step_serialized_size(step)?)
            .ok_or_else(|| StoreError::Invalid("plan exceeds its total size limit".to_owned()))?;
        if serialized_bytes > 256 * 1024 {
            return Err(StoreError::Invalid(
                "plan exceeds its total size limit".to_owned(),
            ));
        }
    }
    let key_set = steps
        .iter()
        .map(|step| step.logical_key.as_str())
        .collect::<std::collections::HashSet<_>>();
    for step in steps {
        let mut deps = std::collections::HashSet::new();
        if step.depends_on_logical_keys.iter().any(|key| {
            key == &step.logical_key
                || !key_set.contains(key.as_str())
                || !deps.insert(key.as_str())
        }) {
            return Err(StoreError::Invalid(
                "plan dependencies must be unique, present, and non-self-referential".to_owned(),
            ));
        }
    }
    let by_key = steps
        .iter()
        .map(|step| (step.logical_key.as_str(), step))
        .collect::<std::collections::HashMap<_, _>>();
    fn visit<'a>(
        key: &'a str,
        by_key: &std::collections::HashMap<&'a str, &'a ProposedStep>,
        visiting: &mut std::collections::HashSet<&'a str>,
        visited: &mut std::collections::HashSet<&'a str>,
    ) -> bool {
        if visited.contains(key) {
            return true;
        }
        if !visiting.insert(key) {
            return false;
        }
        let acyclic = by_key.get(key).is_some_and(|step| {
            step.depends_on_logical_keys
                .iter()
                .all(|dependency| visit(dependency, by_key, visiting, visited))
        });
        visiting.remove(key);
        if acyclic {
            visited.insert(key);
        }
        acyclic
    }
    let mut visiting = std::collections::HashSet::new();
    let mut visited = std::collections::HashSet::new();
    if !steps
        .iter()
        .all(|step| visit(&step.logical_key, &by_key, &mut visiting, &mut visited))
    {
        return Err(StoreError::Invalid(
            "plan dependency graph contains a cycle".to_owned(),
        ));
    }
    Ok(())
}

fn validate_task_text_list(name: &str, values: &[String]) -> Result<(), StoreError> {
    if values.len() > 100
        || values
            .iter()
            .any(|value| value.len() > 8192 || value.chars().any(char::is_control))
    {
        return Err(StoreError::Invalid(format!(
            "Task {name} contains an invalid or oversized value"
        )));
    }
    Ok(())
}

fn validate_json_list(name: &str, values: &[Value], maximum: usize) -> Result<(), StoreError> {
    if values.len() > maximum
        || values
            .iter()
            .any(|value| value.is_null() || !value.is_object())
    {
        return Err(StoreError::Invalid(format!(
            "Task {name} contains an invalid or oversized value"
        )));
    }
    Ok(())
}

fn same_task_spec_content(left: &TaskSpecRevisionRecord, right: &TaskSpecRevisionRecord) -> bool {
    left.objective == right.objective
        && left.task_category == right.task_category
        && left.constraints == right.constraints
        && left.non_goals == right.non_goals
        && left.input_refs == right.input_refs
        && left.workspace_instruction_revision == right.workspace_instruction_revision
        && left.required_outputs == right.required_outputs
        && left.acceptance_criteria == right.acceptance_criteria
        && left.approvals_required == right.approvals_required
        && left.budget == right.budget
        && left.delegation_budget_policy == right.delegation_budget_policy
        && left.lead_failover_policy == right.lead_failover_policy
        && left.deadline == right.deadline
        && left.source_message_refs == right.source_message_refs
        && left.placement_preference == right.placement_preference
        && left.preferred_lead_agent_binding_id == right.preferred_lead_agent_binding_id
}

fn new_step_id() -> Result<String, StoreError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| StoreError::Integrity("Step ID generation failed".to_owned()))?;
    Ok(format!("stp_{}", hex::encode(bytes)))
}

impl<S: TaskStore + AgentCatalogStore> TaskService<S> {
    /// Resolves the current Task lead to one fresh compatible endpoint on the exact
    /// local Runtime incarnation. Storage repeats all mutable admission checks later.
    pub fn prepare_planning_assignment(
        &self,
        request: PreparePlanningAssignment,
    ) -> Result<PlanningAssignment, StoreError> {
        if request.owner_principal_id.trim().is_empty()
            || request.workspace_id.trim().is_empty()
            || request.task_id.trim().is_empty()
            || request.runtime_id.trim().is_empty()
            || request.runtime_incarnation_id.trim().is_empty()
            || request.expected_task_version == 0
        {
            return Err(StoreError::Invalid(
                "planning assignment identity is invalid".to_owned(),
            ));
        }
        let task = self
            .store
            .get_task(&request.workspace_id, &request.task_id)?
            .ok_or(StoreError::NotFound)?;
        if task.task.version != request.expected_task_version
            || task.task.current_plan_revision.is_some()
            || !matches!(task.task.status.as_str(), "READY" | "RUNNING")
        {
            return Err(StoreError::Conflict {
                expected: Some(request.expected_task_version),
                actual: Some(task.task.version),
            });
        }
        let binding = self
            .store
            .get_agent_binding(
                &request.owner_principal_id,
                &request.workspace_id,
                &task.task.lead_agent_binding_id,
            )?
            .ok_or(StoreError::NotFound)?;
        if !binding.enabled
            || !binding.lead_eligible
            || binding
                .runtime_id
                .as_deref()
                .is_some_and(|runtime| runtime != request.runtime_id)
        {
            return Err(StoreError::Invalid(
                "Task lead binding is not eligible on this Runtime".to_owned(),
            ));
        }
        let profile = self
            .store
            .list_agent_profiles(
                &request.owner_principal_id,
                &request.workspace_id,
                &request.now,
            )?
            .into_iter()
            .find(|profile| profile.profile.agent_profile_id == binding.agent_profile_id)
            .ok_or(StoreError::NotFound)?;
        let policy = &binding.endpoint_selection_policy;
        let mode = policy.get("mode").and_then(Value::as_str).unwrap_or("");
        let pinned_endpoint = match mode {
            "AUTO_COMPATIBLE" => None,
            "PINNED_ENDPOINT" => Some(
                policy
                    .get("endpoint_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        StoreError::Integrity("pinned endpoint policy is malformed".to_owned())
                    })?,
            ),
            _ => {
                return Err(StoreError::Integrity(
                    "AgentBinding endpoint policy is malformed".to_owned(),
                ));
            }
        };
        let required_features = policy
            .get("required_features")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                StoreError::Integrity("AgentBinding required features are malformed".to_owned())
            })?;
        let preferred_topologies = policy
            .get("preferred_topologies")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                StoreError::Integrity("AgentBinding topology preferences are malformed".to_owned())
            })?;
        let mut candidates = Vec::new();
        for view in profile.endpoints {
            let endpoint = view.endpoint;
            if endpoint.agent_profile_id != binding.agent_profile_id
                || pinned_endpoint.is_some_and(|pinned| pinned != endpoint.endpoint_id)
                || !capability_enabled(&endpoint.capabilities, "input.text")
                || !required_features.iter().all(|feature| {
                    feature
                        .as_str()
                        .is_some_and(|feature| capability_enabled(&endpoint.capabilities, feature))
                })
            {
                continue;
            }
            let topology_rank = preferred_topologies
                .iter()
                .position(|topology| topology.as_str() == Some(endpoint.topology.as_str()))
                .unwrap_or(usize::MAX);
            for offer in view.offers {
                if offer.runtime_id != request.runtime_id
                    || offer.runtime_incarnation_id != request.runtime_incarnation_id
                    || !offer.compatible
                    || !matches!(offer.readiness.as_str(), "READY" | "STARTABLE")
                {
                    continue;
                }
                candidates.push((
                    offer.readiness != "READY",
                    topology_rank,
                    std::cmp::Reverse(offer.observed_at),
                    endpoint.clone(),
                ));
            }
        }
        candidates.sort_by(|left, right| {
            (left.0, left.1, &left.2)
                .cmp(&(right.0, right.1, &right.2))
                .then_with(|| left.3.endpoint_id.cmp(&right.3.endpoint_id))
        });
        let endpoint = candidates
            .into_iter()
            .next()
            .map(|candidate| candidate.3)
            .ok_or_else(|| {
                StoreError::Invalid(
                    "no fresh compatible planning endpoint is available on the current Runtime"
                        .to_owned(),
                )
            })?;
        Ok(PlanningAssignment {
            task,
            binding,
            endpoint,
            runtime_id: request.runtime_id,
            runtime_incarnation_id: request.runtime_incarnation_id,
        })
    }
}

fn capability_enabled(capabilities: &Value, feature: &str) -> bool {
    let mut current = capabilities;
    for segment in feature.split('.') {
        let Some(next) = current.get(segment) else {
            return false;
        };
        current = next;
    }
    current.as_bool() == Some(true)
}

impl<S: TaskStore + AgentSessionStore> TaskService<S> {
    /// Commits a native planner's observed readiness. The storage adapter repeats
    /// version/state checks inside one transaction with the session and Task writes.
    pub fn activate_planning_session(
        &self,
        command: ActivateTaskPlanningSessionCommand,
    ) -> Result<CommittedPlanningActivation, StoreError> {
        if command.expected_session_version == 0
            || command.expected_task_version == 0
            || command.workspace_id.trim().is_empty()
            || command.agent_session_id.trim().is_empty()
            || command.host_instance_id.trim().is_empty()
            || command
                .native_session_ref
                .as_ref()
                .is_some_and(|value| value.is_empty() || value.len() > 4096)
        {
            return Err(StoreError::Invalid(
                "planning session activation command is invalid".to_owned(),
            ));
        }
        let session = self
            .store
            .get_agent_session(&command.workspace_id, &command.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        if session.scope_kind != "TASK_PLANNING"
            || session.status != "STARTING"
            || session.version != command.expected_session_version
            || session.task_id.is_none()
        {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_session_version),
                actual: Some(session.version),
            });
        }
        let task_id = session.task_id.as_deref().expect("checked above");
        let task = self
            .store
            .get_task(&command.workspace_id, task_id)?
            .ok_or(StoreError::NotFound)?;
        if task.task.version != command.expected_task_version
            || task.task.current_spec_revision != session.task_spec_revision.unwrap_or_default()
            || task.task.lead_agent_binding_id != session.agent_binding_id
            || !matches!(task.task.status.as_str(), "READY" | "RUNNING")
        {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_task_version),
                actual: Some(task.task.version),
            });
        }
        let event = command.session_event;
        let occurred_at = event.recorded_at.clone();
        let next_session_version = session
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("AgentSession version exhausted".to_owned()))?;
        let next_task_version = task
            .task
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
        let task_status_event = if task.task.status == "READY" {
            let task_event = command.task_status_event.ok_or_else(|| {
                StoreError::Invalid(
                    "Task status event is required for first planner activation".to_owned(),
                )
            })?;
            Some(EventDraft {
                event_id: task_event.event_id,
                workspace_id: command.workspace_id.clone(),
                entity_type: "Task".to_owned(),
                entity_id: task.task.task_id.clone(),
                origin_runtime_id: task_event.origin_runtime_id,
                entity_revision: next_task_version,
                hlc_timestamp: task_event.hlc_timestamp,
                correlation_id: event.correlation_id.clone(),
                causation_id: Some(event.event_id.clone()),
                schema_version: 1,
                event_type: "task.status.changed.v1".to_owned(),
                payload: json!({
                    "task_id": task.task.task_id,
                    "from": "READY",
                    "to": "RUNNING",
                    "reason_code": "LEAD_PLANNING_SESSION_READY",
                    "actor": {"service_id":"PlanningCoordinator"},
                    "aggregate_version": next_task_version,
                    "blocking_conditions": task.task.blocking_conditions,
                }),
                recorded_at: occurred_at.clone(),
            })
        } else {
            if command.task_status_event.is_some() {
                return Err(StoreError::Invalid(
                    "Task already RUNNING; status event must be absent".to_owned(),
                ));
            }
            None
        };
        let session_event = EventDraft {
            event_id: event.event_id,
            workspace_id: command.workspace_id.clone(),
            entity_type: "AgentSession".to_owned(),
            entity_id: session.agent_session_id.clone(),
            origin_runtime_id: event.origin_runtime_id,
            entity_revision: next_session_version,
            hlc_timestamp: event.hlc_timestamp,
            correlation_id: event.correlation_id,
            causation_id: event.causation_id,
            schema_version: 1,
            event_type: "agent.session.started.v1".to_owned(),
            payload: json!({
                "agent_session_id": session.agent_session_id,
                "scope": {"kind":"TASK_PLANNING", "task_id":task.task.task_id},
                "agent_binding_id": session.agent_binding_id,
                "endpoint_id": session.endpoint_id,
                "runtime_id": session.runtime_id,
                "runtime_incarnation_id": session.runtime_incarnation_id,
                "task_spec_revision": session.task_spec_revision,
                "session_state": "ACTIVE",
                "reported_at": occurred_at,
            }),
            recorded_at: occurred_at.clone(),
        };
        self.store
            .activate_task_planning_session(ActivatePlanningSessionCommit {
                workspace_id: command.workspace_id,
                agent_session_id: command.agent_session_id,
                expected_session_version: command.expected_session_version,
                expected_task_version: command.expected_task_version,
                occurred_at,
                host_instance_id: command.host_instance_id,
                native_session_ref: command.native_session_ref,
                session_event,
                task_status_event,
                isolation_admission: command.isolation_admission,
            })
    }
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str, StoreError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Invalid(format!("Task field {key} must be a string")))
}

fn optional_string<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>, StoreError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(StoreError::Invalid(format!(
            "Task field {key} must be a string or null"
        ))),
    }
}

fn string_array(value: &Value, key: &str) -> Result<Vec<String>, StoreError> {
    let Some(value) = value.get(key) else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or_else(|| StoreError::Invalid(format!("Task field {key} must be an array")))?;
    values
        .iter()
        .map(|item| {
            item.as_str().map(str::to_owned).ok_or_else(|| {
                StoreError::Invalid(format!("Task field {key} must contain only strings"))
            })
        })
        .collect()
}

fn value_array(value: &Value, key: &str) -> Result<Vec<Value>, StoreError> {
    let Some(value) = value.get(key) else {
        return Ok(Vec::new());
    };
    value
        .as_array()
        .cloned()
        .ok_or_else(|| StoreError::Invalid(format!("Task field {key} must be an array")))
}

fn optional_value(value: &Value, key: &str) -> Option<Value> {
    value.get(key).filter(|value| !value.is_null()).cloned()
}
