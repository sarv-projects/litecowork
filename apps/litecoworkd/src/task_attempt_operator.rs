//! Attempt list/admit Operator mounts for Feature 005 (005-T10 partial).
//!
//! Admit fails closed until a current-incarnation IsolationAttestation is present in
//! the Runtime-local store. Full Environment preparation, receipt handoff and native
//! harness launch remain later T04/T08/T10 work. List returns an empty page until the
//! Attempt projection reader is wired.

#![allow(clippy::result_large_err)]

use super::*;
use storage_core::{
    ActivateAttemptExecutionSession, AgentHostInstanceRecord, AgentHostStore, AgentSessionStore,
    AttemptState, EnvironmentStore, EventDraft, LocalAgentEndpointBindingInput, StepAttemptStore,
};

#[derive(Clone)]
struct TaskAttemptApiState {
    store: SqliteWorkspaceStore,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    runtime_identity: Arc<storage_sqlite::RuntimeOsPrincipalIdentity>,
    isolation_store: Option<Arc<crate::environment_isolation::RuntimeLocalIsolationStore>>,
    preparation_journal: Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
}

impl FromRef<ApiState> for TaskAttemptApiState {
    fn from_ref(state: &ApiState) -> Self {
        Self {
            store: state.store.clone(),
            principal_id: state.principal_id.clone(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            runtime_identity: state.runtime_identity.clone(),
            isolation_store: state.isolation_store.clone(),
            preparation_journal: state.preparation_journal.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdmitTaskAttemptBody {
    plan_revision: u64,
    step_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubmitTaskPlanBody {
    task_spec_revision: u64,
    proposal_digest: String,
    steps: Vec<SubmitTaskPlanStep>,
    #[serde(default)]
    reason_for_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitTaskPlanStep {
    logical_key: String,
    title: String,
    objective: String,
    depends_on_logical_keys: Vec<String>,
    required_capabilities: Vec<serde_json::Value>,
    acceptance_criteria: Vec<serde_json::Value>,
}

fn valid_proposal_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Compare every owner-reviewable field and the immutable proposal digest. A digest
/// alone is insufficient: altered request steps must not be accepted with a copied hash.
/// Retained for the JSON-store compatibility tests; production Accept uses
/// `submitted_plan_matches_record` against the SQLite v41 row.
#[allow(dead_code)]
fn submitted_plan_matches_proposal(
    proposal: &crate::plan_proposal_store::PendingPlanProposal,
    body: &SubmitTaskPlanBody,
) -> bool {
    let digest = match proposal.digest() {
        Ok(digest) => digest,
        Err(_) => return false,
    };
    body.task_spec_revision == proposal.task_spec_revision
        && body.proposal_digest == digest
        && body.steps.len() == proposal.steps.len()
        && body
            .steps
            .iter()
            .zip(&proposal.steps)
            .all(|(submitted, staged)| {
                staged.logical_key.as_deref() == Some(submitted.logical_key.as_str())
                    && submitted.title == staged.title
                    && submitted.objective == staged.objective
                    && submitted.depends_on_logical_keys == staged.dependencies
                    && submitted.required_capabilities == staged.required_capabilities
                    && submitted.acceptance_criteria == staged.acceptance_criteria
            })
}

/// SQLite-record variant of the review match (P0-06): the stored digest is
/// producer-computed identity; every submitted Step field must still match
/// the staged record exactly. The acceptance transaction revalidates all of
/// this again at commit time (compare-and-consume).
fn submitted_plan_matches_record(
    proposal: &storage_core::PendingPlanProposalRecord,
    body: &SubmitTaskPlanBody,
) -> bool {
    body.task_spec_revision == proposal.task_spec_revision
        && body.proposal_digest == proposal.proposal_digest
        && body.steps.len() == proposal.steps.len()
        && body
            .steps
            .iter()
            .zip(&proposal.steps)
            .all(|(submitted, staged)| {
                submitted.logical_key == staged.logical_key
                    && submitted.title == staged.title
                    && submitted.objective == staged.objective
                    && submitted.depends_on_logical_keys == staged.depends_on_logical_keys
                    && submitted.required_capabilities == staged.required_capabilities
                    && submitted.acceptance_criteria == staged.acceptance_criteria
            })
}

/// Start one qualified native planning turn and stage its proposal (005-T05).
///
/// Owner-authenticated, `If-Match` pins the Task version, `Idempotency-Key`
/// bounds the session-start request. The supervisor arm revalidates proof,
/// preflight blockers, producer selection and isolation before STARTING;
/// refused dispatch writes no session row. Success returns the staged
/// proposal projection (same shape as `GET proposed-plan`) with 201.
pub(super) async fn start_task_planning(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return response;
    }
    let request_id = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expected_task_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let attestation = match state.isolation_store.as_ref() {
        Some(isolation_store) => {
            let isolation_store = Arc::clone(isolation_store);
            let workspace_for_lookup = workspace_id.clone();
            let task_for_lookup = task_id.clone();
            match tokio::task::spawn_blocking(move || {
                isolation_store.find_current_for_task(
                    &workspace_for_lookup,
                    &task_for_lookup,
                    now_ms,
                )
            })
            .await
            {
                Ok(Ok(attestation)) => attestation,
                _ => None,
            }
        }
        None => None,
    };
    match state
        .supervisor
        .dispatch_task_planning_turn(
            &state.local_incarnation_id,
            &state.principal_id,
            &workspace_id,
            &task_id,
            expected_task_version,
            &request_id,
            attestation,
        )
        .await
    {
        Ok(record) => (
            StatusCode::CREATED,
            Json(crate::operator::ProposedPlanResponse {
                items: record
                    .steps
                    .into_iter()
                    .map(|step| crate::operator::ProposedPlanStepView {
                        title: step.title,
                        objective: step.objective,
                        logical_key: Some(step.logical_key),
                        dependencies: step.depends_on_logical_keys,
                        required_capabilities: step.required_capabilities,
                        acceptance_criteria: step.acceptance_criteria,
                    })
                    .collect(),
                task_spec_revision: Some(record.task_spec_revision),
                agent_session_id: Some(record.agent_session_id.clone()),
                proposal_digest: Some(record.proposal_digest),
                proposal_state: Some("PRESENT"),
            }),
        )
            .into_response(),
        Err(error) if error.contains("TASK_PLANNING_ISOLATION_UNAVAILABLE") => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Planning requires a current ENFORCED IsolationAttestation for this Task",
        ),
        Err(error) if error.contains("native Task planning dispatch is unavailable") => {
            operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Planning dispatch is blocked; check planning readiness for the blockers",
            )
        }
        Err(error) if error.contains("NotFound") => {
            operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
        }
        Err(_) => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Planning dispatch is unavailable",
        ),
    }
}

pub(super) fn routes() -> Router<ApiState> {
    routes_with_state::<ApiState>()
}

fn routes_with_state<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    TaskAttemptApiState: FromRef<S>,
{
    Router::new()
        .route(
            "/v1/tasks/{task_id}/attempts",
            get(list_task_attempts).post(admit_task_attempt),
        )
        .route(
            "/v1/tasks/{task_id}/attempts/prepare-isolation",
            post(prepare_task_attempt_isolation),
        )
        .route("/v1/tasks/{task_id}/effects", get(list_task_effects))
        .route("/v1/tasks/{task_id}/cancel", post(cancel_task))
        .route(
            "/v1/tasks/{task_id}/steps/{step_id}/recover",
            post(recover_task_step),
        )
        .route_layer(middleware::from_fn(authenticate))
        .route_layer(middleware::from_fn(no_store_middleware))
}

async fn no_store_middleware(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn valid_task_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

async fn prepare_task_attempt_isolation(
    State(state): State<TaskAttemptApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(workspace_id) => workspace_id,
        Err(response) => return response,
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return response;
    }
    let idempotency = match idempotency_key(&headers) {
        Ok(key) => key,
        Err(response) => return response,
    };
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    if state.isolation_store.is_none() || state.preparation_journal.is_none() {
        return operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt isolation preparation requires Runtime-local journal and attestation stores",
        );
    }
    #[cfg(target_os = "windows")]
    {
        // B-35 Windows branch: stage Attempt-private inputs with protected
        // DACLs and persist only what the live probe observed on this host.
        // Any unobserved dimension refuses before journal/attestation writes.
        let probe = crate::windows_environment_provider::probe_windows_isolation_provider();
        if !(probe.job_object_available
            && probe.dacl_restriction_available
            && probe.filesystem_enforced
            && probe.appcontainer_network_enforced)
        {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt isolation preparation requires full OS containment (B-35 Windows AppContainer boundary is not yet observed on this host)",
                Some(serde_json::json!({
                    "provider_kind": crate::windows_environment_provider::WINDOWS_PROVIDER_KIND,
                    "job_object_available": probe.job_object_available,
                    "dacl_restriction_available": probe.dacl_restriction_available,
                    "appcontainer_network_enforced": probe.appcontainer_network_enforced,
                    "filesystem_enforced": probe.filesystem_enforced,
                    "reasons": probe.reasons,
                })),
            );
        }
        let seed = format!("{workspace_id}\0{task_id}\0{idempotency}");
        let digest = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(seed.as_bytes()))
        };
        let attempt_id = format!("attempt-{}", &digest[..32]);
        let environment_id = format!("environment-{}", &digest[32..64]);
        let staging_parent = std::env::temp_dir()
            .join("litecowork-attempt-prep")
            .join(&attempt_id);
        if let Err(error) = std::fs::create_dir_all(&staging_parent) {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt isolation preparation could not create the Attempt-private staging parent",
                Some(serde_json::json!({
                    "staging_parent": staging_parent,
                    "create_dir": error.to_string()
                })),
            );
        }
        let identity = crate::environment_isolation::IsolationIdentity {
            environment_id: environment_id.clone(),
            workspace_id: workspace_id.clone(),
            task_id: task_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
            normalized_policy_digest: crate::environment_isolation::normalized_policy_digest(&[
                "windows-appcontainer-job-v1".to_owned(),
                "filesystem:appcontainer".to_owned(),
                "process:job-object".to_owned(),
                "network:appcontainer-zero-capability".to_owned(),
                "resources:job-limits".to_owned(),
            ]),
        };
        let prepared = match crate::windows_environment_provider::prepare_windows_attempt_staging(
            &crate::windows_environment_provider::WindowsAttemptStagingRequest {
                identity: identity.clone(),
                staging_parent,
                inputs: &[],
                limits: local_environment_staging::StagingLimits {
                    max_files: 64,
                    max_file_bytes: 1024 * 1024,
                    max_total_input_bytes: 4 * 1024 * 1024,
                    max_path_bytes: 256,
                },
            },
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                return operator_error_with_details(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt isolation preparation could not stage the Windows Attempt-private Environment",
                    Some(serde_json::json!({ "windows_staging": error })),
                );
            }
        };
        let journal = state
            .preparation_journal
            .as_ref()
            .expect("checked preparation journal");
        let isolation_store = state
            .isolation_store
            .as_ref()
            .expect("checked isolation store");
        let request_digest = format!("sha256:{digest}");
        let intent = crate::environment_isolation::PreparationJournalIntent {
            attempt_id: attempt_id.clone(),
            environment_id: environment_id.clone(),
            workspace_id: workspace_id.clone(),
            task_id: task_id.clone(),
            step_id: "step-prepare-isolation".to_owned(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
            provider_scope_id: digest[..32].to_owned(),
            admission_idempotency_key: idempotency.clone(),
            request_digest: request_digest.clone(),
            normalized_policy_digest: identity.normalized_policy_digest.clone(),
            pinned_input_set_digest: prepared.root_digests.pinned_input_set_digest.clone(),
            readable_root_set_digest: prepared.root_digests.readable_root_set_digest.clone(),
            writable_root_set_digest: prepared.root_digests.writable_root_set_digest.clone(),
        };
        if let Err(error) = journal.begin(intent) {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt isolation preparation could not write the preparation journal intent",
                Some(serde_json::json!({ "preparation_journal": error.to_string() })),
            );
        }
        let attestation = prepared.attestation.clone();
        if let Err(error) = isolation_store.store(&attestation) {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt isolation preparation could not persist IsolationAttestation",
                Some(serde_json::json!({
                    "attempt_id": attempt_id,
                    "environment_id": environment_id,
                    "attestation_store": error.to_string()
                })),
            );
        }
        let body = serde_json::json!({
            "attempt_id": attempt_id,
            "environment_id": attestation.environment_id,
            "workspace_id": attestation.workspace_id,
            "task_id": attestation.task_id,
            "runtime_id": attestation.runtime_id,
            "runtime_incarnation_id": attestation.runtime_incarnation_id,
            "provider_kind": attestation.provider_kind,
            "normalized_policy_digest": attestation.normalized_policy_digest,
            "pinned_input_set_digest": attestation.pinned_input_set_digest,
            "readable_root_set_digest": attestation.readable_root_set_digest,
            "writable_root_set_digest": attestation.writable_root_set_digest,
            "filesystem_enforcement": attestation.filesystem_enforcement,
            "process_tree_enforcement": attestation.process_tree_enforcement,
            "network_enforcement": attestation.network_enforcement,
            "resource_limit_enforcement": attestation.resource_limit_enforcement,
            "observed_at_ms": attestation.observed_at_ms,
            "expires_at_ms": attestation.expires_at_ms,
            "idempotency_key": idempotency,
            "request_digest": request_digest,
            "attempt_private_environment_persisted": false,
            "attempt_private_environment_persist_error": "windows staging does not insert an Environment row; admit recovers the prepared identity from the preparation journal",
        });
        return (StatusCode::OK, Json(body)).into_response();
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (workspace_id, idempotency);
        let probe = crate::windows_environment_provider::probe_windows_isolation_provider();
        return operator_error_with_details(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt isolation preparation requires full OS containment (B-35 Windows AppContainer/WFP boundary is not yet active)",
            Some(serde_json::json!({
                "provider_kind": crate::windows_environment_provider::WINDOWS_PROVIDER_KIND,
                "job_object_available": probe.job_object_available,
                "dacl_restriction_available": probe.dacl_restriction_available,
                "appcontainer_network_enforced": probe.appcontainer_network_enforced,
                "filesystem_enforced": probe.filesystem_enforced,
                "reasons": probe.reasons,
            })),
        );
    }
    #[cfg(target_os = "linux")]
    {
        // Host probe + packaged scope-gate must pass before any held launch. Plan an
        // Attempt-private CandidateLaunchPlan, then spawn; fail closed without inventing
        // IsolationAttestation when observation/attestation is not yet complete.
        let (commands, bubblewrap) =
            match crate::linux_environment_provider::held_scope_prerequisite_status() {
                crate::linux_environment_provider::HeldScopePrerequisiteStatus::Unavailable(
                    reason,
                ) => {
                    return operator_error_with_details(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Attempt isolation preparation requires a live held Bubblewrap Environment scope",
                        Some(serde_json::json!({ "held_scope_prerequisite": reason })),
                    );
                }
                crate::linux_environment_provider::HeldScopePrerequisiteStatus::Ready {
                    commands,
                    bubblewrap,
                } => (commands, bubblewrap),
            };
        // Stable Attempt/Environment ids from Workspace + Task + Idempotency-Key so a
        // later admit can reuse the same ATTEMPT_PRIVATE identity.
        let seed = format!("{workspace_id}\0{task_id}\0{idempotency}");
        let digest = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(seed.as_bytes()))
        };
        let attempt_id = format!("attempt-{}", &digest[..32]);
        let environment_id = format!("environment-{}", &digest[32..64]);
        let step_id = "step-prepare-isolation".to_owned();
        let staging_parent = std::env::temp_dir()
            .join("litecowork-attempt-prep")
            .join(&attempt_id);
        if let Err(error) = std::fs::create_dir_all(&staging_parent) {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt isolation preparation could not create the Attempt-private staging parent",
                Some(serde_json::json!({
                    "staging_parent": staging_parent,
                    "create_dir": error.to_string()
                })),
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(&staging_parent, std::fs::Permissions::from_mode(0o700));
        }
        let plan_request = crate::linux_environment_provider::AttemptHeldLaunchPlanRequest {
            workspace_id: workspace_id.clone(),
            task_id: task_id.clone(),
            attempt_id: attempt_id.clone(),
            environment_id: environment_id.clone(),
            runtime_id: state.runtime_id.clone(),
            runtime_incarnation_id: state.local_incarnation_id.clone(),
            step_id,
            staging_parent,
            bubblewrap,
            // Idle observation placeholder until Feature 002 supplies the Task lead executable.
            executable: std::path::PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            runtime_mounts: {
                let mut mounts = vec![linux_process_scope::ReadOnlyRuntimeMount {
                    source: std::path::PathBuf::from("/usr"),
                    target: std::path::PathBuf::from("/usr"),
                }];
                for path in ["/lib", "/lib64"] {
                    let source = std::path::PathBuf::from(path);
                    if source.is_dir() {
                        mounts.push(linux_process_scope::ReadOnlyRuntimeMount {
                            source: source.clone(),
                            target: source,
                        });
                    }
                }
                mounts
            },
            candidate_limit_bytes: 4_096,
        };
        let (environment, _prepared, plan) =
            match crate::linux_environment_provider::plan_attempt_private_held_launch(plan_request)
            {
                Ok(planned) => planned,
                Err(error) => {
                    return operator_error_with_details(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Attempt isolation preparation could not build an Attempt-private CandidateLaunchPlan",
                        Some(serde_json::json!({ "held_scope_plan": error.to_string() })),
                    );
                }
            };
        let journal = state
            .preparation_journal
            .as_ref()
            .expect("checked preparation journal");
        let isolation_store = state
            .isolation_store
            .as_ref()
            .expect("checked isolation store");
        let request_digest = format!("sha256:{digest}");
        let provider_scope_id =
            crate::linux_environment_provider::provider_scope_id_from_launch(&plan);
        let intent = crate::environment_isolation::PreparationJournalIntent {
            attempt_id: attempt_id.clone(),
            environment_id: plan.identity.environment_id.clone(),
            workspace_id: plan.identity.workspace_id.clone(),
            task_id: plan.identity.task_id.clone(),
            step_id: plan.step_id.clone(),
            runtime_id: plan.identity.runtime_id.clone(),
            runtime_incarnation_id: plan.identity.runtime_incarnation_id.clone(),
            provider_scope_id,
            admission_idempotency_key: idempotency.clone(),
            request_digest: request_digest.clone(),
            normalized_policy_digest: plan.identity.normalized_policy_digest.clone(),
            pinned_input_set_digest: plan.roots.pinned_input_set_digest.clone(),
            readable_root_set_digest: plan.roots.readable_root_set_digest.clone(),
            writable_root_set_digest: plan.roots.writable_root_set_digest.clone(),
        };
        if let Err(error) = journal.begin(intent) {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt isolation preparation could not write the held-scope journal intent",
                Some(serde_json::json!({ "preparation_journal": error.to_string() })),
            );
        }
        let held = match crate::linux_environment_provider::spawn_held_environment_scope(
            &commands,
            plan.launch.clone(),
        ) {
            Ok(held) => held,
            Err(error) => {
                return operator_error_with_details(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt isolation preparation could not start a held Bubblewrap Environment scope",
                    Some(serde_json::json!({ "held_scope_spawn": error.to_string() })),
                );
            }
        };
        let resource_limits_matched = match held.limits_are_enforced() {
            Ok(matched) => matched,
            Err(error) => {
                return operator_error_with_details(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt isolation preparation could not observe held-scope resource limits",
                    Some(serde_json::json!({ "held_scope_limits": error.to_string() })),
                );
            }
        };
        let observed_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let attestation = match crate::linux_environment_provider::attest_held_candidate_launch(
            journal,
            isolation_store,
            &held,
            &plan,
            &attempt_id,
            resource_limits_matched,
            observed_at_ms,
            60_000,
        ) {
            Ok(attestation) => attestation,
            Err(error) => {
                return operator_error_with_details(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt isolation preparation held Bubblewrap scope but could not persist IsolationAttestation",
                    Some(serde_json::json!({
                        "attempt_id": attempt_id,
                        "environment_id": environment_id,
                        "held_scope_attest": format!("{error:?}")
                    })),
                );
            }
        };
        // IsolationAttestation is the admit gate. Persisting READY ATTEMPT_PRIVATE for
        // reuse shares deferred FKs with Attempt rows that admit inserts in the same
        // transaction; a solo Environment write can be rejected by SQLite. Keep the
        // held attest receipt even when that optional reuse row cannot land yet.
        let environment_persist_error =
            match storage_sqlite::SqliteEnvironmentStore::new(state.store.clone())
                .persist_prepared_attempt_private(environment)
            {
                Ok(()) => None,
                Err(error) => Some(error.to_string()),
            };
        // Keep the held scope alive for the response construction window; drop ends
        // ownership without claiming Attempt admission or native harness start.
        drop(held);
        let mut body = serde_json::json!({
            "attempt_id": attempt_id,
            "environment_id": attestation.environment_id,
            "workspace_id": attestation.workspace_id,
            "task_id": attestation.task_id,
            "runtime_id": attestation.runtime_id,
            "runtime_incarnation_id": attestation.runtime_incarnation_id,
            "normalized_policy_digest": attestation.normalized_policy_digest,
            "pinned_input_set_digest": attestation.pinned_input_set_digest,
            "readable_root_set_digest": attestation.readable_root_set_digest,
            "writable_root_set_digest": attestation.writable_root_set_digest,
            "filesystem_enforcement": attestation.filesystem_enforcement,
            "process_tree_enforcement": attestation.process_tree_enforcement,
            "network_enforcement": attestation.network_enforcement,
            "resource_limit_enforcement": attestation.resource_limit_enforcement,
            "observed_at_ms": attestation.observed_at_ms,
            "expires_at_ms": attestation.expires_at_ms,
            "idempotency_key": idempotency,
            "request_digest": request_digest,
            "attempt_private_environment_persisted": environment_persist_error.is_none(),
        });
        if let Some(detail) = environment_persist_error {
            body["attempt_private_environment_persist_error"] = serde_json::json!(detail);
        }
        return (StatusCode::OK, Json(body)).into_response();
    }
}

async fn list_task_effects(
    State(state): State<TaskAttemptApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(workspace_id) => workspace_id,
        Err(response) => return response,
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return response;
    }
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    let effects = match tokio::task::spawn_blocking(move || {
        use storage_core::EffectEvidenceStore;
        storage_sqlite::SqliteEffectEvidenceStore::new(state.store).list_effects(
            &workspace_id,
            &task_id,
            50,
        )
    })
    .await
    {
        Ok(Ok(effects)) => effects,
        // Absent Task: honest empty page (no fabricated Effect rows). Distinct from
        // a storage fault, which stays unavailable.
        Ok(Err(storage_core::StoreError::NotFound)) => Vec::new(),
        Ok(Err(_)) => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Effect list could not be read",
            );
        }
        Err(_) => {
            return operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Effect list worker failed",
            );
        }
    };
    Json(effects).into_response()
}

async fn cancel_task(
    State(state): State<TaskAttemptApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let workspace_id = match selected_workspace(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) =
        ensure_workspace_owner_for(&state.store, &state.principal_id, &workspace_id)
    {
        return response;
    }
    let request_id = match idempotency_key(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let expected_version = match parse_if_match(&headers) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    // Fence the Task to CANCEL_REQUESTED under If-Match before Effect reconcile.
    // Live Attempt/process quiescence remains fail-closed until T11.
    let cancel_store = state.store.clone();
    let cancel_workspace = workspace_id.clone();
    let cancel_id = task_id.clone();
    let fenced = match tokio::task::spawn_blocking(move || {
        cancel_store.request_task_cancellation(&cancel_workspace, &cancel_id, expected_version)
    })
    .await
    {
        Ok(Ok((status, version))) => (status, version),
        Ok(Err(storage_core::StoreError::NotFound)) => {
            return operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable");
        }
        Ok(Err(storage_core::StoreError::Conflict { .. })) => {
            return operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "Task version does not match If-Match",
            );
        }
        Ok(Err(storage_core::StoreError::Invalid(_))) => {
            return operator_error(
                StatusCode::CONFLICT,
                "INVALID_ARGUMENT",
                "Task cannot be cancelled in its current state",
            );
        }
        Ok(Err(_)) | Err(_) => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Task cancel could not fence the Task",
            );
        }
    };
    // Reconcile unsettled Effects with Unavailable observation (same fence as recover).
    // Live Attempt/process quiescence remains fail-closed until T11 Attempt cancel
    // settlement is wired; empty Tasks with no Effects return an honest cancel receipt.
    let runtime_id = state.runtime_id.clone();
    let incarnation_id = state.local_incarnation_id.clone();
    let settle_workspace = workspace_id.clone();
    let settle_store = state.store.clone();
    let settle_principal = state.principal_id.clone();
    let settle_runtime = state.runtime_id.clone();
    let cancel_task_id = task_id.clone();
    let cancel_request_id = request_id.clone();
    let recovered = match tokio::task::spawn_blocking(move || {
        use crate::task_effect_reconciler::{
            FileWriteDigestObservation, FileWriteReconcileStoreContext,
            effect_awaits_digest_reconcile, reconcile_file_write_effect_in_store,
        };
        use storage_core::EffectEvidenceStore;
        let store = storage_sqlite::SqliteEffectEvidenceStore::new(state.store);
        let effects = match store.list_effects(&workspace_id, &cancel_task_id, 50) {
            Ok(effects) => effects,
            Err(storage_core::StoreError::NotFound) => Vec::new(),
            Err(error) => {
                return Err(format!("Effect list could not be read: {error}"));
            }
        };
        let recorded_at = {
            let now = time::OffsetDateTime::now_utc();
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
                now.year(),
                u8::from(now.month()),
                now.day(),
                now.hour(),
                now.minute(),
                now.second(),
                now.nanosecond(),
            )
        };
        let mut recovered = Vec::new();
        for effect in effects {
            if !effect_awaits_digest_reconcile(effect.state) {
                continue;
            }
            let prior_state = effect.state.as_str().to_owned();
            let ctx = FileWriteReconcileStoreContext {
                workspace_id: &workspace_id,
                runtime_id: &runtime_id,
                runtime_incarnation_id: &incarnation_id,
                request_id_prefix: &cancel_request_id,
                effect_id: &effect.effect_id,
                at: &recorded_at,
                correlation_id: &cancel_request_id,
                observation_evidence_id: None,
            };
            match reconcile_file_write_effect_in_store(
                &store,
                &ctx,
                FileWriteDigestObservation::Unavailable,
                None,
            ) {
                Ok(updated) => {
                    recovered.push(json!({
                        "effect_id": updated.effect_id,
                        "prior_state": prior_state,
                        "state": updated.state.as_str(),
                    }));
                }
                Err(error) => {
                    return Err(format!(
                        "Effect {} reconcile refused: {error}",
                        effect.effect_id
                    ));
                }
            }
        }
        Ok(recovered)
    })
    .await
    {
        Ok(Ok(recovered)) => recovered,
        Ok(Err(message)) => {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Task cancel could not reconcile unsettled Effects",
                Some(json!({ "reason": message })),
            );
        }
        Err(_) => {
            return operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Task cancel worker failed",
            );
        }
    };
    let (task_status_text, task_version, attempt_settlement) = {
        let service = crate::task_control_service::TaskControlService::new(settle_store);
        match service.settle_cancelled(&settle_principal, &settle_workspace, &task_id, fenced.1, &request_id, &settle_runtime, &request_id).await {
            Ok(Some(settled)) => (settled.task_status.as_storage_str().to_owned(), settled.task_version, "SETTLED"),
            _ => (fenced.0.clone(), fenced.1, "PENDING"),
        }
    };
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "command_id": request_id.clone(),
            "entity_ref": format!("task:{task_id}"),
            "accepted_at": time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned()),
            "correlation_id": request_id,
            "task_id": task_id,
            "task_status": task_status_text,
            "task_version": task_version,
            "attempt_settlement": attempt_settlement,
            "recovered_effects": recovered,
            "observation": "UNAVAILABLE",
        })),
    )
        .into_response()
}

/// Open a confined FILE_REPLACEMENT target after Runtime WorkspaceRoot identity check.
///
/// Returns `None` when the Effect is not a closed file replacement, the root binding is
/// absent/stale, or reopen/identity fails. Callers must treat `None` as Unavailable and
/// must not invent OBSERVED/VERIFIED.
fn try_open_confined_file_replacement_target(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    runtime_identity: &storage_sqlite::RuntimeOsPrincipalIdentity,
    effect: &domain_effects::EffectRecord,
) -> Option<(
    local_environment_staging::WorkspaceConfinedPath,
    crate::task_effect_reconciler::ParsedFileReplacementTarget,
)> {
    use crate::local_filesystem::reopen_saved_directory;
    use crate::task_effect_reconciler::parse_file_replacement_target;
    use storage_core::{WorkspaceRootRevalidationBindings, WorkspaceRootStore};

    let parsed = parse_file_replacement_target(&effect.target)?;
    let candidate = store
        .get_workspace_root_scan_candidate(
            principal_id,
            workspace_id,
            &parsed.workspace_root_id,
            runtime_id,
            runtime_incarnation_id,
        )
        .ok()
        .flatten()?;
    let (locator, file_identity) = match candidate.bindings {
        WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        } if locator.runtime_id == runtime_id
            && locator.runtime_incarnation_id == runtime_incarnation_id
            && file_identity.runtime_id == runtime_id
            && file_identity.runtime_incarnation_id == runtime_incarnation_id =>
        {
            (locator, file_identity)
        }
        _ => return None,
    };
    if locator.location_id != candidate.root.location_id
        || file_identity.location_id != candidate.root.location_id
        || locator.locator_ref_id != candidate.location.locator_ref_id
    {
        return None;
    }
    if candidate
        .resource
        .provider_identity
        .get("provider_instance_id")
        .and_then(serde_json::Value::as_str)
        != Some("litecowork.local_filesystem")
    {
        return None;
    }
    let selection =
        reopen_saved_directory(&locator.private_locator, &candidate.root.display_name).ok()?;
    let live = selection.identity();
    let (identity_digest, keyed_identity) = live.keyed_projection(runtime_identity);
    if !live.matches_binding(&file_identity)
        || candidate.resource.identity_digest.as_deref() != Some(identity_digest.as_str())
        || candidate.resource.provider_identity.get("file_identity") != Some(&keyed_identity)
        || selection.revalidate().is_err()
    {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let handle = selection.into_linux_directory_fd();
        let root =
            local_environment_staging::WorkspaceRootHandle::from_runtime_verified_linux_directory(
                handle,
            )
            .ok()?;
        let confined = local_environment_staging::WorkspaceConfinedPath::new(
            root,
            &parsed.target_relative_path,
            &effect.effect_id,
        )
        .ok()?;
        return Some((confined, parsed));
    }
    #[cfg(target_os = "windows")]
    {
        let handle = selection.into_windows_verified_directory();
        let root =
            local_environment_staging::WorkspaceRootHandle::from_runtime_verified_windows_directory(
                handle,
            );
        let confined = local_environment_staging::WorkspaceConfinedPath::new(
            root,
            &parsed.target_relative_path,
            &effect.effect_id,
        )
        .ok()?;
        return Some((confined, parsed));
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (selection, parsed, effect);
        None
    }
}

include!("task_attempt_operator_parts/part01.rs");
include!("task_attempt_operator_parts/part02.rs");
include!("task_attempt_operator_parts/part03.rs");
