fn resolve_lead_endpoint_id(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    agent_binding_id: &str,
    now: &str,
) -> Result<String, Response> {
    use storage_core::AgentCatalogStore;
    let binding = store
        .get_agent_binding(principal_id, workspace_id, agent_binding_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt admission could not read the Task lead AgentBinding",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt admission requires an enabled Task lead AgentBinding",
            )
        })?;
    if !binding.enabled || !binding.lead_eligible {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires an enabled lead-eligible AgentBinding",
        ));
    }
    let profiles = store
        .list_agent_profiles(principal_id, workspace_id, now)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt admission could not read Agent profiles for the lead binding",
            )
        })?;
    let profile = profiles
        .into_iter()
        .find(|profile| profile.profile.agent_profile_id == binding.agent_profile_id)
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt admission requires the lead Agent profile and endpoint catalog",
            )
        })?;
    let policy = &binding.endpoint_selection_policy;
    let mode = policy
        .get("mode")
        .and_then(|value| value.as_str())
        .unwrap_or("AUTO_COMPATIBLE");
    let selected = match mode {
        "PINNED_ENDPOINT" => {
            let pinned = policy
                .get("endpoint_id")
                .and_then(|value| value.as_str())
                .ok_or_else(|| {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Attempt admission lead binding has a malformed pinned endpoint policy",
                    )
                })?;
            profile
                .endpoints
                .iter()
                .find(|endpoint| endpoint.endpoint.endpoint_id == pinned)
                .map(|endpoint| endpoint.endpoint.endpoint_id.clone())
        }
        "AUTO_COMPATIBLE" | "" => profile
            .endpoints
            .first()
            .map(|endpoint| endpoint.endpoint.endpoint_id.clone()),
        _ => {
            return Err(operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt admission lead binding has an unsupported endpoint selection policy",
            ));
        }
    };
    selected.ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires a catalog AgentEndpoint for the Task lead",
        )
    })
}

fn map_attempt_store_error(error: storage_core::StoreError) -> Response {
    match error {
        storage_core::StoreError::NotFound => operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Task or Step was not found for Attempt admission",
        ),
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Attempt admission conflicted with durable Task or Step state",
        ),
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Attempt admission request is invalid for the durable Task state",
        ),
        _ => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission snapshot could not be read",
        ),
    }
}

fn map_attempt_service_error(error: crate::task_attempt_service::TaskAttemptError) -> Response {
    match error {
        crate::task_attempt_service::TaskAttemptError::Isolation(_) => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires a current IsolationAttestation for the Environment",
        ),
        crate::task_attempt_service::TaskAttemptError::Storage(detail)
            if detail.contains("Conflict") || detail.contains("conflict") =>
        {
            operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt admission conflicted with durable state",
            )
        }
        crate::task_attempt_service::TaskAttemptError::Storage(_) => operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Attempt admission was refused by durable storage",
        ),
        _ => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission could not complete",
        ),
    }
}

#[path = "../task_attempt_operator_tests/mod.rs"]
#[cfg(test)]
mod task_attempt_operator_tests;
include!("../task_attempt_operator_tail_tests.rs");
