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

/// Attempt Runtime call site: load live SQLite pins → request Approval → poll once →
/// park PENDING for the expiry-tick resume. No Operator file-write POST.
pub(super) fn begin_mediated_file_write_approval(
    state: &ApiState,
    load: &crate::task_attempt_service::AttemptFileWriteLivePinLoad,
    effect_target: &serde_json::Value,
    effect_id: &str,
    envelope: crate::trust::ApprovalRequestEnvelope,
    scope_digest: &str,
    propose: storage_core::ProposeEffectCommit,
    admit: storage_core::AdmitCapabilityDispatchCommit,
    target: &local_environment_staging::WorkspaceConfinedPath,
    base: &local_environment_staging::ContentDigest,
    new_content: &local_environment_staging::BoundedBlob,
) -> Result<
    (
        storage_core::ApprovalRecord,
        Option<(
            storage_core::ApprovalRecord,
            storage_core::CommittedEffect,
            storage_core::CommittedCapabilityDispatch,
            local_environment_staging::ReplaceOutcome,
        )>,
    ),
    crate::task_attempt_service::TaskAttemptError,
> {
    use crate::task_attempt_service::request_poll_and_park_approved_file_write_from_live_stores;
    use storage_sqlite::{
        SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
        SqliteStepAttemptStore,
    };

    let park = state.file_write_handoff_park.as_ref().ok_or_else(|| {
        crate::task_attempt_service::TaskAttemptError::Storage(
            "File-write handoff park is unavailable on this Runtime".to_owned(),
        )
    })?;
    let sessions = &state.store;
    let attempts = SqliteStepAttemptStore::new(state.store.clone());
    let grants = SqliteApprovalStore::new(state.store.clone());
    let approval_store = SqliteApprovalStore::new(state.store.clone());
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    request_poll_and_park_approved_file_write_from_live_stores(
        park.as_ref(),
        sessions,
        &attempts,
        &grants,
        &approval_store,
        &effect_store,
        &dispatch_store,
        &crate::trust::PolicyEngine::core_v1(),
        load,
        effect_target,
        effect_id,
        envelope,
        &load.workspace_owner_principal_id,
        scope_digest,
        time::OffsetDateTime::now_utc(),
        propose,
        admit,
        target,
        base,
        new_content,
    )
}

/// Producer: build candidate + Trust/dispatch digests from a committed proposal,
/// activate→ensure→create Invocation, then `begin_mediated_file_write_approval`.
/// No Operator file-write POST; refuses before activate when park is absent.
pub(super) fn activate_create_then_begin_mediated_file_write_from_candidate(
    state: &ApiState,
    activation: storage_core::ActivateAttemptExecutionSession,
    ensure: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
    create: storage_core::CreateAttemptCapabilityInvocationCommit,
    load: crate::task_attempt_service::AttemptFileWriteLivePinLoad,
    request: &crate::task_file_proposal::FileProposalRequest,
    task_id: &str,
    trust_policy: &crate::task_attempt_service::FileWriteTrustPolicyBinding,
    propose_ids: &crate::task_attempt_service::FileWriteProposeEffectIds,
    dispatch_ids: &crate::task_attempt_service::FileWriteDispatchCommitIds,
    envelope: crate::trust::ApprovalRequestEnvelope,
    target: &local_environment_staging::WorkspaceConfinedPath,
    base: &local_environment_staging::ContentDigest,
) -> Result<
    (
        storage_core::CommittedAttemptExecutionActivation,
        storage_core::CommittedCapabilityActivation,
        storage_core::CommittedCapabilityInvocation,
        storage_core::ApprovalRecord,
        Option<(
            storage_core::ApprovalRecord,
            storage_core::CommittedEffect,
            storage_core::CommittedCapabilityDispatch,
            local_environment_staging::ReplaceOutcome,
        )>,
    ),
    crate::task_attempt_service::TaskAttemptError,
> {
    use crate::task_attempt_service::{
        activate_then_create_file_write_invocation,
        attempt_file_write_live_pin_load_with_invocation,
        build_mediated_file_write_candidate_digests,
    };
    use storage_sqlite::SqliteCapabilityDispatchStore;

    if state.file_write_handoff_park.is_none() {
        return Err(crate::task_attempt_service::TaskAttemptError::Storage(
            "File-write handoff park is unavailable on this Runtime".to_owned(),
        ));
    }
    let digests = build_mediated_file_write_candidate_digests(
        request,
        task_id,
        trust_policy,
        propose_ids,
        dispatch_ids,
    )?;
    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    let (session, capability_activation, invocation) = activate_then_create_file_write_invocation(
        &state.store,
        &dispatch_store,
        activation,
        ensure,
        create,
    )?;
    let load = attempt_file_write_live_pin_load_with_invocation(
        load,
        &capability_activation,
        &invocation,
    )?;
    let (pending, progress) = begin_mediated_file_write_approval(
        state,
        &load,
        &digests.effect_target,
        &digests.effect_id,
        envelope,
        &digests.scope_digest,
        digests.propose,
        digests.admit,
        target,
        base,
        &digests.content,
    )?;
    Ok((
        session,
        capability_activation,
        invocation,
        pending,
        progress,
    ))
}

/// Runtime tick: for each parked PENDING file-write handoff, reopen the confined
/// target and poll Approval → propose→admit→replace when APPROVED.
/// Fail-closed on reopen/store errors; leaves the park row for a later tick.
pub(super) fn resume_parked_file_write_handoffs(state: &ApiState) {
    use crate::task_attempt_service::resume_parked_file_write_handoff;
    use storage_sqlite::{
        SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
    };

    let Some(park) = state.file_write_handoff_park.clone() else {
        return;
    };
    let Ok(approval_ids) = park.pending_approval_ids() else {
        return;
    };
    if approval_ids.is_empty() {
        return;
    }
    let approval_store = SqliteApprovalStore::new(state.store.clone());
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    let dispatch_store = SqliteCapabilityDispatchStore::new(state.store.clone());
    let now = time::OffsetDateTime::now_utc();
    for approval_id in approval_ids {
        let Ok(Some(parked)) = park.get(&approval_id) else {
            continue;
        };
        let Some((confined, _)) = try_open_confined_file_replacement_target(
            &state.store,
            &parked.owner_principal_id,
            &parked.workspace_id,
            &state.runtime_id,
            &state.local_incarnation_id,
            state.runtime_identity.as_ref(),
            &parked.propose.effect,
        ) else {
            continue;
        };
        if let Ok(Some((_, committed_effect, _, _))) = resume_parked_file_write_handoff(
            park.as_ref(),
            &approval_store,
            &effect_store,
            &dispatch_store,
            &approval_id,
            now,
            &confined,
        ) {
            // The mediated write landed: complete the Attempt, enter VERIFYING,
            // then create and settle one VerificationRun per accepted criterion.
            // Best-effort like the tick itself; every step is idempotent by
            // approval-derived request ids and retries on the next tick.
            let _ = begin_and_settle_step_verification(
                state,
                &parked,
                &committed_effect.effect,
                &confined,
            );
        }
    }
}


/// Post-replace verification entry: complete the Attempt and move Step/Task
/// to VERIFYING, then start and settle one VerificationRun per accepted
/// criterion against the confined target that was just replaced.
fn begin_and_settle_step_verification(
    state: &ApiState,
    parked: &crate::task_attempt_service::ParkedFileWriteHandoff,
    effect: &domain_effects::EffectRecord,
    confined: &local_environment_staging::WorkspaceConfinedPath,
) -> Result<(), String> {
    use crate::task_effect_reconciler::{
        FileWriteReconcileStoreContext, FileWriteVerificationOutcome,
        FileWriteVerificationRunContext, parse_file_replacement_target,
        settle_file_write_verification_run_in_store, verify_confined_file_write,
    };
    use sha2::{Digest, Sha256};
    use storage_core::{
        EffectEvidenceStore as _, StepAttemptStore as _, TaskStore as _,
        VerificationRunStore as _,
    };
    use storage_sqlite::{SqliteEffectEvidenceStore, SqliteStepAttemptStore};

    let workspace_id = parked.workspace_id.clone();
    let task_id = parked.task_id.clone();
    let attempt_id = parked.attempt_id.clone();
    let attempts_store = SqliteStepAttemptStore::new(state.store.clone());
    let attempt = attempts_store
        .get_step_attempt(&workspace_id, &task_id, &attempt_id)
        .map_err(|error| format!("attempt reload failed: {error:?}"))?
        .ok_or_else(|| "attempt missing for verification entry".to_owned())?;
    let task_view = state
        .store
        .get_task(&workspace_id, &task_id)
        .map_err(|error| format!("task reload failed: {error:?}"))?
        .ok_or_else(|| "task missing for verification entry".to_owned())?;
    let plan_revision = task_view.task.current_plan_revision.ok_or_else(|| {
        "task has no accepted plan revision for verification entry".to_owned()
    })?;
    let steps = state
        .store
        .list_steps(&workspace_id, &task_id, Some(plan_revision))
        .map_err(|error| format!("step reload failed: {error:?}"))?;
    let step = steps
        .iter()
        .find(|candidate| candidate.step_id == attempt.step_id)
        .ok_or_else(|| "step missing for verification entry".to_owned())?;
    let step_id = step.step_id.clone();
    let task_transitioned = steps.iter().all(|candidate| {
        candidate.step_id == step_id
            || matches!(candidate.status.as_str(), "VERIFYING" | "COMPLETED")
    });
    let occurred_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| "verification entry timestamp failed".to_owned())?;
    let correlation_id = format!("begin-verify-{}", parked.approval_id);
    let event = |suffix: &str, entity_type: &str, entity_id: &str, revision: u64| {
        EventDraft {
            event_id: format!("ev-begin-verify-{}-{suffix}", parked.approval_id),
            workspace_id: workspace_id.clone(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_owned(),
            origin_runtime_id: state.runtime_id.clone(),
            entity_revision: revision,
            hlc_timestamp: occurred_at.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: match entity_type {
                "Attempt" => "attempt.status.changed.v1".to_owned(),
                "Step" => "step.status.changed.v1".to_owned(),
                _ => "task.status.changed.v1".to_owned(),
            },
            payload: serde_json::json!({}),
            recorded_at: occurred_at.clone(),
        }
    };
    let mut attempt_event = event("attempt", "Attempt", &attempt_id, attempt.version + 1);
    attempt_event.payload = serde_json::json!({
        "attempt_id": attempt_id,
        "from": "RUNNING",
        "to": "COMPLETED",
        "reason_code": "EXECUTION_COMPLETED",
        "aggregate_version": attempt.version + 1,
    });
    let mut step_event = event("step", "Step", &step_id, step.version + 1);
    step_event.payload = serde_json::json!({
        "step_id": step_id,
        "task_id": task_id,
        "from": "RUNNING",
        "to": "VERIFYING",
        "reason_code": "ATTEMPT_COMPLETED",
        "aggregate_version": step.version + 1,
    });
    let task_event = if task_transitioned {
        let mut task_event = event(
            "task",
            "Task",
            &task_id,
            task_view.task.version + 1,
        );
        task_event.payload = serde_json::json!({
            "task_id": task_id,
            "from": "RUNNING",
            "to": "VERIFYING",
            "reason_code": "ALL_STEPS_VERIFYING",
            "aggregate_version": task_view.task.version + 1,
        });
        Some(task_event)
    } else {
        None
    };
    attempts_store
        .begin_step_verification(storage_core::BeginStepVerificationCommit {
            workspace_id: workspace_id.clone(),
            principal_id: parked.owner_principal_id.clone(),
            request_id: format!("begin-verify-{}", parked.approval_id),
            request_payload: serde_json::json!({ "effect_id": effect.effect_id }),
            task_id: task_id.clone(),
            step_id: step_id.clone(),
            attempt_id: attempt_id.clone(),
            expected_task_version: task_view.task.version,
            expected_step_version: step.version,
            expected_attempt_version: attempt.version,
            occurred_at: occurred_at.clone(),
            attempt_event,
            step_event,
            task_event,
        })
        .map_err(|error| format!("begin verification failed: {error:?}"))?;

    let spec = state
        .store
        .list_task_spec_revisions(&workspace_id, &task_id)
        .map_err(|error| format!("spec reload failed: {error:?}"))?
        .into_iter()
        .find(|spec| spec.revision == task_view.task.current_spec_revision)
        .ok_or_else(|| "pinned TaskSpec revision missing".to_owned())?;
    let parsed = parse_file_replacement_target(&effect.target)
        .ok_or_else(|| "effect target is not a file replacement".to_owned())?;
    let content_ref = effect
        .target
        .get("content")
        .ok_or_else(|| "effect target content ref missing".to_owned())?;
    let subject_ref = domain_effects::VerificationResourceRef {
        workspace_id: content_ref
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "effect content workspace missing".to_owned())?
            .to_owned(),
        resource_id: content_ref
            .get("resource_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "effect content resource missing".to_owned())?
            .to_owned(),
        revision_id: content_ref
            .get("revision_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "effect content revision missing".to_owned())?
            .to_owned(),
    };
    let effect_store = SqliteEffectEvidenceStore::new(state.store.clone());
    for criterion in &step.acceptance_criteria {
        let criterion_id = criterion
            .get("criterion_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "step criterion id missing".to_owned())?
            .to_owned();
        let spec_criterion = spec
            .acceptance_criteria
            .iter()
            .find(|candidate| {
                candidate.get("criterion_id").and_then(serde_json::Value::as_str)
                    == Some(criterion_id.as_str())
            })
            .ok_or_else(|| "step criterion missing from pinned TaskSpec".to_owned())?;
        let criterion_digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(
                serde_json_canonicalizer::to_vec(spec_criterion)
                    .map_err(|_| "criterion canonicalization failed".to_owned())?
            ))
        );
        let run_id = format!("run-{}-{criterion_id}", parked.approval_id);
        let started = state
            .store
            .start_verification_run(storage_core::StartVerificationRunCommit {
                workspace_id: workspace_id.clone(),
                actor: storage_core::VerificationRunActor {
                    owner_principal_id: parked.owner_principal_id.clone(),
                    verifier_service_id: "ConfinedFileWriteVerifier".to_owned(),
                },
                request_id: format!("{run_id}-start"),
                run: domain_effects::VerificationRunRecord {
                    verification_run_id: run_id.clone(),
                    task_id: task_id.clone(),
                    criterion_id: criterion_id.clone(),
                    task_spec_revision: spec.revision,
                    criterion_digest,
                    verifier_kind: "ConfinedFileWriteVerifier".to_owned(),
                    verifier_version: "1".to_owned(),
                    subject_refs: vec![subject_ref.clone()],
                    inputs: Vec::new(),
                    status: domain_effects::VerificationRunStatus::Pending,
                    evidence_refs: Vec::new(),
                    started_at: None,
                    completed_at: None,
                    version: 1,
                    failure_code: None,
                },
                event: storage_core::VerificationRunEventContext {
                    event_id: format!("ev-{run_id}-start"),
                    origin_runtime_id: state.runtime_id.clone(),
                    origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                    hlc_timestamp: occurred_at.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: occurred_at.clone(),
                },
            })
            .map_err(|error| format!("verification run start failed: {error:?}"))?;
        let (outcome, evidence) =
            verify_confined_file_write(confined, &parsed.content_digest, &occurred_at);
        let verified_evidence = match (outcome, evidence) {
            (FileWriteVerificationOutcome::Passed, Some(evidence)) => {
                vec![crate::task_effect_reconciler::file_write_verified_evidence(
                    &format!("{run_id}:evidence"),
                    &task_id,
                    &effect.effect_id,
                    &run_id,
                    &evidence.content_digest,
                    &occurred_at,
                    "ConfinedFileWriteVerifier",
                )]
            }
            _ => Vec::new(),
        };
        let run_ctx = FileWriteVerificationRunContext {
            workspace_id: workspace_id.clone(),
            actor: storage_core::VerificationRunActor {
                owner_principal_id: parked.owner_principal_id.clone(),
                verifier_service_id: "ConfinedFileWriteVerifier".to_owned(),
            },
            request_id: format!("{run_id}-settle"),
            verification_run_id: run_id.clone(),
            expected_version: started.run.version,
            event: storage_core::VerificationRunEventContext {
                event_id: format!("ev-{run_id}-settle"),
                origin_runtime_id: state.runtime_id.clone(),
                origin_runtime_incarnation_id: state.local_incarnation_id.clone(),
                hlc_timestamp: occurred_at.clone(),
                correlation_id: correlation_id.clone(),
                causation_id: None,
                recorded_at: occurred_at.clone(),
            },
        };
        let effect_ctx = FileWriteReconcileStoreContext {
            workspace_id: &workspace_id,
            runtime_id: &state.runtime_id,
            runtime_incarnation_id: &state.local_incarnation_id,
            request_id_prefix: &format!("begin-verify-{}", parked.approval_id),
            effect_id: &effect.effect_id,
            at: &occurred_at,
            correlation_id: &correlation_id,
            observation_evidence_id: None,
        };
        settle_file_write_verification_run_in_store(
            &state.store,
            &effect_store,
            &run_ctx,
            &effect_ctx,
            outcome,
            verified_evidence,
        )
        .map_err(|error| format!("verification settle failed: {error:?}"))?;
    }

    // Completion finalization: the tx itself re-checks every mandatory
    // criterion Passed, no nonterminal Attempts/Effects, and no pending
    // Approvals before completing VERIFYING steps and the Task.
    let task_after = state
        .store
        .get_task(&workspace_id, &task_id)
        .map_err(|error| format!("task reload for completion failed: {error:?}"))?
        .ok_or_else(|| "task missing for completion".to_owned())?;
    let mut steps_after = state
        .store
        .list_steps(&workspace_id, &task_id, Some(plan_revision))
        .map_err(|error| format!("step reload for completion failed: {error:?}"))?;
    steps_after.sort_by(|left, right| left.step_id.cmp(&right.step_id));
    let step_events: Vec<EventDraft> = steps_after
        .iter()
        .filter(|step| step.status == "VERIFYING")
        .map(|step| {
            let mut event =
                event("complete-step", "Step", &step.step_id, step.version + 1);
            event.payload = serde_json::json!({
                "step_id": step.step_id,
                "task_id": task_id,
                "from": "VERIFYING",
                "to": "COMPLETED",
                "reason_code": "CRITERIA_VERIFIED",
                "aggregate_version": step.version + 1,
            });
            event
        })
        .collect();
    let mut task_completion_event = event(
        "complete-task",
        "Task",
        &task_id,
        task_after.task.version + 1,
    );
    task_completion_event.payload = serde_json::json!({
        "task_id": task_id,
        "from": "VERIFYING",
        "to": "COMPLETED",
        "reason_code": "ALL_CRITERIA_VERIFIED",
        "aggregate_version": task_after.task.version + 1,
    });
    attempts_store
        .complete_verifying_task(storage_core::CompleteVerifyingTaskCommit {
            workspace_id: workspace_id.clone(),
            principal_id: parked.owner_principal_id.clone(),
            request_id: format!("complete-verify-{}", parked.approval_id),
            request_payload: serde_json::json!({ "effect_id": effect.effect_id }),
            task_id: task_id.clone(),
            expected_task_version: task_after.task.version,
            occurred_at: occurred_at.clone(),
            step_events,
            task_event: task_completion_event,
        })
        .map_err(|error| format!("complete verifying task failed: {error:?}"))?;
    Ok(())
}

async fn recover_task_step(
    State(state): State<TaskAttemptApiState>,
    Path((task_id, step_id)): Path<(String, String)>,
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
    if !valid_task_id(&task_id) || !valid_task_id(&step_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task or Step identifier is invalid",
        );
    }
    // Fence on Task version before reconcile; step_id scopes Effect selection.
    match state.store.read_task_version(&workspace_id, &task_id) {
        Ok(Some(version)) if version == expected_version => {}
        Ok(Some(_)) => {
            return operator_error(
                StatusCode::PRECONDITION_FAILED,
                "STALE_VERSION",
                "Task version does not match If-Match",
            );
        }
        Ok(None) => {
            return operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable");
        }
        Err(_) => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Task is unavailable",
            );
        }
    }
    // Prefer confined WorkspaceRoot re-observe + FileWriteVerifier when the Runtime
    // can reopen an identity-checked root. Missing/stale roots stay Unavailable →
    // AMBIGUOUS / INCONCLUSIVE (never invent OBSERVED/VERIFIED).
    let runtime_id = state.runtime_id.clone();
    let incarnation_id = state.local_incarnation_id.clone();
    let owner_principal_id = state.principal_id.clone();
    let runtime_identity = state.runtime_identity.clone();
    let recover_task_id = task_id.clone();
    let recover_step_id = step_id.clone();
    let recovered = match tokio::task::spawn_blocking(move || {
        use crate::task_effect_reconciler::{
            FileWriteDigestObservation, FileWriteReconcileStoreContext,
            FileWriteVerificationOutcome, FileWriteVerificationRunContext,
            effect_awaits_digest_reconcile, file_write_verified_evidence,
            observe_confined_file_write, reconcile_file_write_effect_in_store,
            settle_commit_for_file_write_outcome, settle_file_write_verification_run_in_store,
            verify_confined_file_write,
        };
        use domain_effects::{EffectState, VerificationRunStatus};
        use storage_core::{
            EffectEvidenceStore, StepAttemptStore, VerificationRunActor,
            VerificationRunEventContext, VerificationRunStore,
        };
        let effect_store = storage_sqlite::SqliteEffectEvidenceStore::new(state.store.clone());
        let verification_store = state.store.clone();
        let step_attempt_ids: std::collections::HashSet<String> =
            match storage_sqlite::SqliteStepAttemptStore::new(state.store.clone())
                .list_step_attempts(&workspace_id, &recover_task_id, 50)
            {
                Ok(attempts) => attempts
                    .into_iter()
                    .filter(|attempt| attempt.step_id == recover_step_id)
                    .map(|attempt| attempt.attempt_id)
                    .collect(),
                Err(storage_core::StoreError::NotFound) => std::collections::HashSet::new(),
                Err(error) => {
                    return Err(format!("Attempt list could not be read: {error}"));
                }
            };
        let effects = match effect_store.list_effects(&workspace_id, &recover_task_id, 50) {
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
        let mut any_confined = false;
        for effect in effects {
            // Path `{step_id}` scopes recovery to Attempts for that Step only.
            if !step_attempt_ids.contains(&effect.attempt_id) {
                continue;
            }
            if !effect_awaits_digest_reconcile(effect.state) {
                continue;
            }
            let prior_state = effect.state.as_str().to_owned();
            let (observation, observed_digest) = match try_open_confined_file_replacement_target(
                &state.store,
                &owner_principal_id,
                &workspace_id,
                &runtime_id,
                &incarnation_id,
                runtime_identity.as_ref(),
                &effect,
            ) {
                Some((confined, parsed)) => {
                    any_confined = true;
                    let (observation, digest) = observe_confined_file_write(
                        &confined,
                        &parsed.content_digest,
                        &parsed.base_revision_digest,
                    );
                    (observation, digest)
                }
                None => (FileWriteDigestObservation::Unavailable, None),
            };
            let ctx = FileWriteReconcileStoreContext {
                workspace_id: &workspace_id,
                runtime_id: &runtime_id,
                runtime_incarnation_id: &incarnation_id,
                request_id_prefix: &request_id,
                effect_id: &effect.effect_id,
                at: &recorded_at,
                correlation_id: &request_id,
                observation_evidence_id: None,
            };
            match reconcile_file_write_effect_in_store(
                &effect_store,
                &ctx,
                observation,
                observed_digest.as_deref(),
            ) {
                Ok(updated) => {
                    recovered.push(json!({
                        "effect_id": updated.effect_id,
                        "prior_state": prior_state,
                        "state": updated.state.as_str(),
                        "observation": match observation {
                            FileWriteDigestObservation::MatchApproved => "MATCH_APPROVED",
                            FileWriteDigestObservation::MatchBase => "MATCH_BASE",
                            FileWriteDigestObservation::Other => "OTHER",
                            FileWriteDigestObservation::Unavailable => "UNAVAILABLE",
                        },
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
        // Settle RUNNING VerificationRuns. With a confined root + OBSERVED Effect,
        // ConfinedFileWriteVerifier may Pass→VERIFIED; otherwise INCONCLUSIVE.
        let runs = match verification_store.list_verification_runs(
            &owner_principal_id,
            &workspace_id,
            &recover_task_id,
            None,
            None,
            50,
        ) {
            Ok(runs) => runs,
            Err(storage_core::StoreError::NotFound) => Vec::new(),
            Err(error) => {
                return Err(format!("VerificationRun list could not be read: {error}"));
            }
        };
        let mut settled_runs = Vec::new();
        for run in runs {
            if run.status != VerificationRunStatus::Running {
                continue;
            }
            let run_ctx = FileWriteVerificationRunContext {
                workspace_id: workspace_id.clone(),
                actor: VerificationRunActor {
                    owner_principal_id: owner_principal_id.clone(),
                    verifier_service_id: run.verifier_kind.clone(),
                },
                request_id: format!("{}:verification:{}", request_id, run.verification_run_id),
                verification_run_id: run.verification_run_id.clone(),
                expected_version: run.version,
                event: VerificationRunEventContext {
                    event_id: format!("{}:verification:{}", request_id, run.verification_run_id),
                    origin_runtime_id: runtime_id.clone(),
                    origin_runtime_incarnation_id: incarnation_id.clone(),
                    hlc_timestamp: recorded_at.clone(),
                    correlation_id: request_id.clone(),
                    causation_id: None,
                    recorded_at: recorded_at.clone(),
                },
            };
            let observed = effect_store
                .list_effects(&workspace_id, &recover_task_id, 50)
                .unwrap_or_default()
                .into_iter()
                .find(|effect| matches!(effect.state, EffectState::Observed));
            let Some(observed) = observed else {
                let commit = settle_commit_for_file_write_outcome(
                    &run_ctx,
                    FileWriteVerificationOutcome::InconclusiveInputUnavailable,
                    Vec::new(),
                )
                .map_err(|error| format!("VerificationRun settle commit refused: {error}"))?;
                let settled = verification_store
                    .settle_verification_run(commit)
                    .map_err(|error| format!("VerificationRun settle refused: {error}"))?;
                settled_runs.push(json!({
                    "verification_run_id": settled.run.verification_run_id,
                    "status": settled.run.status.as_str(),
                    "failure_code": "INPUT_UNAVAILABLE",
                }));
                continue;
            };
            let (outcome, verified_evidence) = match try_open_confined_file_replacement_target(
                &state.store,
                &owner_principal_id,
                &workspace_id,
                &runtime_id,
                &incarnation_id,
                runtime_identity.as_ref(),
                &observed,
            ) {
                Some((confined, parsed)) => {
                    any_confined = true;
                    let (outcome, evidence) =
                        verify_confined_file_write(&confined, &parsed.content_digest, &recorded_at);
                    let evidence_rows = match (outcome, evidence) {
                        (FileWriteVerificationOutcome::Passed, Some(evidence)) => {
                            vec![file_write_verified_evidence(
                                &format!("{}:evidence:{}", request_id, run.verification_run_id),
                                &recover_task_id,
                                &observed.effect_id,
                                &run.verification_run_id,
                                &evidence.content_digest,
                                &recorded_at,
                                &run.verifier_kind,
                            )]
                        }
                        _ => Vec::new(),
                    };
                    (outcome, evidence_rows)
                }
                None => (
                    FileWriteVerificationOutcome::InconclusiveInputUnavailable,
                    Vec::new(),
                ),
            };
            let effect_ctx = FileWriteReconcileStoreContext {
                workspace_id: &workspace_id,
                runtime_id: &runtime_id,
                runtime_incarnation_id: &incarnation_id,
                request_id_prefix: &request_id,
                effect_id: &observed.effect_id,
                at: &recorded_at,
                correlation_id: &request_id,
                observation_evidence_id: None,
            };
            match settle_file_write_verification_run_in_store(
                &verification_store,
                &effect_store,
                &run_ctx,
                &effect_ctx,
                outcome,
                verified_evidence,
            ) {
                Ok((settled, effect)) => {
                    let failure_code = match outcome {
                        FileWriteVerificationOutcome::Passed => None,
                        FileWriteVerificationOutcome::FailedIntegrity => Some("INTEGRITY_FAILURE"),
                        FileWriteVerificationOutcome::InconclusiveInputUnavailable => {
                            Some("INPUT_UNAVAILABLE")
                        }
                        FileWriteVerificationOutcome::InconclusiveTimeout => Some("TIMEOUT"),
                    };
                    settled_runs.push(json!({
                        "verification_run_id": settled.run.verification_run_id,
                        "status": settled.run.status.as_str(),
                        "failure_code": failure_code,
                        "effect_id": effect.effect_id,
                        "effect_state": effect.state.as_str(),
                    }));
                }
                Err(error) => {
                    return Err(format!(
                        "VerificationRun {} settle refused: {error}",
                        run.verification_run_id
                    ));
                }
            }
        }
        // Completion finalization: when every mandatory criterion passed and
        // nothing nonterminal remains, complete VERIFYING steps and the Task.
        // Best-effort: failures leave the Task VERIFYING for the next pass and
        // never mask the reconcile results above.
        {
            use storage_core::{StepAttemptStore as _, TaskStore as _};
            let attempts_store =
                storage_sqlite::SqliteStepAttemptStore::new(verification_store.clone());
            if let Ok(Some(task_now)) =
                verification_store.get_task(&workspace_id, &recover_task_id)
            {
                if task_now.task.status == "VERIFYING" {
                    if let Some(plan_revision) = task_now.task.current_plan_revision {
                        if let Ok(mut steps_now) = verification_store.list_steps(
                            &workspace_id,
                            &recover_task_id,
                            Some(plan_revision),
                        ) {
                            steps_now.sort_by(|left, right| left.step_id.cmp(&right.step_id));
                            let step_events: Vec<EventDraft> = steps_now
                                .iter()
                                .filter(|step| step.status == "VERIFYING")
                                .map(|step| EventDraft {
                                    event_id: format!(
                                        "ev-complete-verify-{request_id}-{}",
                                        step.step_id
                                    ),
                                    workspace_id: workspace_id.clone(),
                                    entity_type: "Step".to_owned(),
                                    entity_id: step.step_id.clone(),
                                    origin_runtime_id: runtime_id.clone(),
                                    entity_revision: step.version + 1,
                                    hlc_timestamp: recorded_at.clone(),
                                    correlation_id: request_id.clone(),
                                    causation_id: None,
                                    schema_version: 1,
                                    event_type: "step.status.changed.v1".to_owned(),
                                    payload: json!({
                                        "step_id": step.step_id,
                                        "task_id": recover_task_id,
                                        "from": "VERIFYING",
                                        "to": "COMPLETED",
                                        "reason_code": "CRITERIA_VERIFIED",
                                        "aggregate_version": step.version + 1,
                                    }),
                                    recorded_at: recorded_at.clone(),
                                })
                                .collect();
                            let task_event = EventDraft {
                                event_id: format!("ev-complete-verify-{request_id}-task"),
                                workspace_id: workspace_id.clone(),
                                entity_type: "Task".to_owned(),
                                entity_id: recover_task_id.clone(),
                                origin_runtime_id: runtime_id.clone(),
                                entity_revision: task_now.task.version + 1,
                                hlc_timestamp: recorded_at.clone(),
                                correlation_id: request_id.clone(),
                                causation_id: None,
                                schema_version: 1,
                                event_type: "task.status.changed.v1".to_owned(),
                                payload: json!({
                                    "task_id": recover_task_id,
                                    "from": "VERIFYING",
                                    "to": "COMPLETED",
                                    "reason_code": "ALL_CRITERIA_VERIFIED",
                                    "aggregate_version": task_now.task.version + 1,
                                }),
                                recorded_at: recorded_at.clone(),
                            };
                            let _ = attempts_store.complete_verifying_task(
                                storage_core::CompleteVerifyingTaskCommit {
                                    workspace_id: workspace_id.clone(),
                                    principal_id: owner_principal_id.clone(),
                                    request_id: format!("complete-verify-{request_id}"),
                                    request_payload: json!({ "recovery": true }),
                                    task_id: recover_task_id.clone(),
                                    expected_task_version: task_now.task.version,
                                    occurred_at: recorded_at.clone(),
                                    step_events,
                                    task_event,
                                },
                            );
                        }
                    }
                }
            }
        }
        Ok(json!({
            "effects": recovered,
            "verification_runs": settled_runs,
            "observation": if any_confined { "CONFINED" } else { "UNAVAILABLE" },
        }))
    })
    .await
    {
        Ok(Ok(recovered)) => recovered,
        Ok(Err(message)) => {
            return operator_error_with_details(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Step recovery could not reconcile unsettled Effects",
                Some(json!({ "reason": message })),
            );
        }
        Err(_) => {
            return operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Step recovery worker failed",
            );
        }
    };
    (
        StatusCode::OK,
        Json(json!({
            "task_id": task_id,
            "step_id": step_id,
            "recovered_effects": recovered.get("effects").cloned().unwrap_or_else(|| json!([])),
            "settled_verification_runs": recovered
                .get("verification_runs")
                .cloned()
                .unwrap_or_else(|| json!([])),
            "observation": recovered
                .get("observation")
                .cloned()
                .unwrap_or_else(|| json!("UNAVAILABLE")),
        })),
    )
        .into_response()
}

/// Validate that owner Accept refers to the exact current proposal, then fail closed
/// until trusted planning/isolation admission and atomic acceptance are integrated.
pub(super) async fn submit_task_plan(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<SubmitTaskPlanBody>, axum::extract::rejection::JsonRejection>,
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
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Submit plan body is invalid",
            );
        }
    };
    if body.task_spec_revision == 0
        || !valid_proposal_digest(&body.proposal_digest)
        || body.steps.is_empty()
        || body.steps.len() > 100
        || body
            .reason_for_revision
            .as_ref()
            .is_some_and(|reason| reason.chars().count() > 8192)
    {
        return operator_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_ARGUMENT",
            "Submit plan fields are invalid",
        );
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);

    // P0-06: the authoritative staged proposal is the SQLite v41 row (the
    // former Runtime-local JSON file is no longer read here). Exact replay
    // is resolved inside the acceptance transaction before consume checks.
    let proposal_store = storage_sqlite::SqlitePendingPlanProposalStore::new(state.store.clone());
    let (proposal, require_isolation) = match tokio::task::spawn_blocking({
        let store = proposal_store.clone();
        let workspace_id = workspace_id.clone();
        let task_id = task_id.clone();
        move || {
            use storage_core::PendingPlanProposalStore;
            (
                store.get_pending_plan_proposal(&workspace_id, &task_id, now_ms),
                store.get_staged_plan_proposal_record(&workspace_id, &task_id),
            )
        }
    })
    .await
    {
        Ok((Ok(Some(proposal)), _)) => (proposal, true),
        // Replay fallback: no current STAGED row, but a staged record exists
        // (consumed or expired). Let the acceptance transaction decide: an
        // exact replay returns its receipt before consume checks; anything
        // else conflicts there. Isolation pre-check is skipped only on this
        // path because a replay commits no new state.
        Ok((Ok(None), Ok(Some(record)))) => (record, false),
        Ok((Ok(None), Ok(None))) => {
            return operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Pending plan proposal is missing or expired; refresh it before Accept",
            );
        }
        _ => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Pending plan proposal could not be verified",
            );
        }
    };
    if !submitted_plan_matches_record(&proposal, &body) {
        return operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "The reviewed plan has changed; refresh and review the current proposal before Accept",
        );
    }

    // Isolation admission stays a hard gate (P0-01): a current ENFORCED
    // attestation for this Task on this Runtime incarnation must exist.
    // The acceptance transaction additionally revalidates the producer
    // session, Task/spec versions and ownership at commit time. Skipped
    // only on the consumed/expired-record fallback above (replay can
    // commit nothing new; non-replays conflict inside the transaction).
    let isolation_ready = !require_isolation
        || match state.isolation_store.as_ref() {
            Some(isolation_store) => {
                let lookup_workspace = workspace_id.clone();
                let lookup_task = task_id.clone();
                match tokio::task::spawn_blocking({
                    let isolation_store = Arc::clone(isolation_store);
                    move || {
                        isolation_store.find_current_for_task(
                            &lookup_workspace,
                            &lookup_task,
                            now_ms,
                        )
                    }
                })
                .await
                {
                    Ok(Ok(Some(attestation))) => {
                        attestation.runtime_id == state.runtime_id
                            && attestation.workspace_id == workspace_id
                            && attestation.task_id == task_id
                            && crate::agents::planning_isolation_admission_proof(
                                &attestation,
                                now_ms,
                            )
                            .is_some()
                    }
                    _ => false,
                }
            }
            None => false,
        };
    if !isolation_ready {
        return operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Plan submission requires a current ENFORCED IsolationAttestation for this Task",
        );
    }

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
    let correlation_id = idempotent_id("corr", &state.principal_id, &request_id, "submit-plan");
    let step_ids: Vec<String> = proposal
        .steps
        .iter()
        .map(|step| idempotent_id("step", &state.principal_id, &request_id, &step.logical_key))
        .collect();
    let plan_revision = storage_core::PlanRevisionRecord {
        task_id: task_id.clone(),
        revision: 1,
        task_spec_revision: body.task_spec_revision,
        produced_by_agent_session_id: proposal.agent_session_id.clone(),
        produced_by_attempt_id: None,
        steps: proposal.steps.clone(),
        reason_for_revision: body.reason_for_revision.clone(),
        created_at: recorded_at.clone(),
    };
    let materialized_steps: Vec<storage_core::StepRecord> = proposal
        .steps
        .iter()
        .zip(&step_ids)
        .map(|(step, step_id)| storage_core::StepRecord {
            step_id: step_id.clone(),
            task_id: task_id.clone(),
            plan_revision: 1,
            logical_key: Some(step.logical_key.clone()),
            title: step.title.clone(),
            objective: step.objective.clone(),
            dependencies: step.depends_on_logical_keys.clone(),
            required_capabilities: step.required_capabilities.clone(),
            acceptance_criteria: step.acceptance_criteria.clone(),
            status: "READY".to_owned(),
            current_attempt_id: None,
            created_at: recorded_at.clone(),
            updated_at: recorded_at.clone(),
            version: 1,
        })
        .collect();
    let draft = |suffix: &str| EventDraft {
        event_id: idempotent_id("event", &state.principal_id, &request_id, suffix),
        workspace_id: workspace_id.clone(),
        entity_type: String::new(),
        entity_id: String::new(),
        origin_runtime_id: state.runtime_id.clone(),
        entity_revision: 0,
        hlc_timestamp: recorded_at.clone(),
        correlation_id: correlation_id.clone(),
        causation_id: None,
        schema_version: 1,
        event_type: String::new(),
        payload: serde_json::json!({}),
        recorded_at: recorded_at.clone(),
    };
    let mut plan_event = draft("plan");
    plan_event.entity_type = "Task".to_owned();
    plan_event.entity_id = task_id.clone();
    plan_event.entity_revision = expected_task_version.saturating_add(1);
    plan_event.event_type = "task.plan.revised.v1".to_owned();
    plan_event.payload = serde_json::json!({
        "task_id": task_id,
        "revision": 1,
        "task_spec_revision": body.task_spec_revision,
        "produced_by_agent_session_id": proposal.agent_session_id,
        "step_ids": step_ids,
        "aggregate_version": expected_task_version.saturating_add(1),
    });
    let step_events: Vec<EventDraft> = materialized_steps
        .iter()
        .zip(&proposal.steps)
        .map(|(step, planned)| {
            let mut event = draft(&format!("step-{}", planned.logical_key));
            event.entity_type = "Step".to_owned();
            event.entity_id = step.step_id.clone();
            event.entity_revision = 1;
            event.event_type = "step.created.v1".to_owned();
            event.payload = serde_json::json!({
                "step_id": step.step_id,
                "task_id": step.task_id,
                "plan_revision": 1,
                "logical_key": planned.logical_key,
                "dependencies": planned.depends_on_logical_keys,
            });
            event
        })
        .collect();
    let request_payload = serde_json::json!({
        "proposal_digest": body.proposal_digest,
        "task_spec_revision": body.task_spec_revision,
        "steps": serde_json::to_value(&proposal.steps).unwrap_or(serde_json::Value::Null),
        "reason_for_revision": body.reason_for_revision,
    });
    let commit = storage_core::PlanAcceptanceCommit {
        principal_id: state.principal_id.clone(),
        request_id: request_id.clone(),
        request_payload,
        workspace_id: workspace_id.clone(),
        task_id: task_id.clone(),
        expected_task_version,
        expected_task_spec_revision: body.task_spec_revision,
        plan_revision,
        materialized_steps,
        plan_event,
        step_events,
    };
    let consume = storage_core::ConsumePendingPlanProposal {
        proposal_digest: proposal.proposal_digest.clone(),
        task_spec_revision: proposal.task_spec_revision,
        agent_session_id: proposal.agent_session_id.clone(),
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        now_ms,
        request_id: request_id.clone(),
    };
    let producer_session_id = proposal.agent_session_id.clone();
    let settle_workspace = workspace_id.clone();
    let settle_task = task_id.clone();
    let settle_runtime = state.runtime_id.clone();
    let settle_incarnation = state.local_incarnation_id.clone();
    let settle_correlation = correlation_id.clone();
    let settle_recorded_at = recorded_at.clone();
    let settle_request = request_id.clone();
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || {
        use storage_core::TaskStore;
        let accepted = store.accept_initial_plan_with_proposal(commit, consume)?;
        // Best-effort producer settle: acceptance already committed, so a
        // settle failure leaves the session for startup recovery instead of
        // failing the owner's Accept.
        if let Ok(Some(session)) = store.get_agent_session(&settle_workspace, &producer_session_id) {
            let occurred = settle_recorded_at.clone();
            let _ = store.settle_task_planning_session(storage_core::SettleTaskPlanningSession {
                workspace_id: settle_workspace.clone(),
                agent_session_id: producer_session_id.clone(),
                expected_version: session.version,
                occurred_at: occurred.clone(),
                outcome: "CLOSED".to_owned(),
                event: EventDraft {
                    event_id: format!("event-{settle_request}-producer-closed"),
                    workspace_id: settle_workspace.clone(),
                    entity_type: "AgentSession".to_owned(),
                    entity_id: producer_session_id.clone(),
                    origin_runtime_id: settle_runtime.clone(),
                    entity_revision: session.version.saturating_add(1),
                    hlc_timestamp: occurred.clone(),
                    correlation_id: settle_correlation.clone(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "agent.session.closed.v1".to_owned(),
                    payload: serde_json::json!({
                        "agent_session_id": producer_session_id,
                        "scope": {"kind":"TASK_PLANNING", "task_id":settle_task},
                        "agent_binding_id": session.agent_binding_id,
                        "endpoint_id": session.endpoint_id,
                        "runtime_id": settle_runtime,
                        "runtime_incarnation_id": settle_incarnation,
                        "task_spec_revision": session.task_spec_revision,
                        "session_state": "CLOSED",
                        "reported_at": occurred,
                    }),
                    recorded_at: occurred,
                },
            });
        }
        Ok(accepted)
    })
    .await
    {
        Ok(Ok(accepted)) => (
            StatusCode::CREATED,
            axum::Json(serde_json::to_value(&accepted).unwrap_or(serde_json::Value::Null)),
        )
            .into_response(),
        Ok(Err(storage_core::StoreError::Conflict { .. }))
        | Ok(Err(storage_core::StoreError::Invalid(_))) => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Plan could not be accepted against the current proposal; refresh and review before retrying",
        ),
        Ok(Err(storage_core::StoreError::NotFound)) => {
            operator_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Task is unavailable")
        }
        Ok(Err(_)) => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Plan acceptance could not be committed",
        ),
        Err(_) => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Plan acceptance worker failed",
        ),
    }
}

async fn list_task_attempts(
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
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    let attempts = match tokio::task::spawn_blocking(move || {
        use storage_core::StepAttemptStore;
        storage_sqlite::SqliteStepAttemptStore::new(state.store).list_step_attempts(
            &workspace_id,
            &task_id,
            50,
        )
    })
    .await
    {
        Ok(Ok(attempts)) => attempts,
        // Absent Task: honest empty page (no fabricated Attempt rows).
        Ok(Err(storage_core::StoreError::NotFound)) => Vec::new(),
        Ok(Err(_)) => {
            return operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt list could not be read",
            );
        }
        Err(_) => {
            return operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Attempt list worker failed",
            );
        }
    };
    Json(attempts).into_response()
}

async fn admit_task_attempt(
    State(state): State<TaskAttemptApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<AdmitTaskAttemptBody>, axum::extract::rejection::JsonRejection>,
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
    let Json(body) = match body {
        Ok(value) => value,
        Err(_) => {
            return operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Admit Attempt body is invalid",
            );
        }
    };
    if body.plan_revision == 0 || body.step_id.is_empty() || body.step_id.len() > 200 {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Admit Attempt request fields are invalid",
        );
    }
    let Some(isolation_store) = state.isolation_store.as_ref() else {
        return operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires a current IsolationAttestation from a held Environment",
        );
    };
    match tokio::task::spawn_blocking({
        let store = state.store.clone();
        let isolation_store = Arc::clone(isolation_store);
        let preparation_journal = state.preparation_journal.clone();
        let principal_id = state.principal_id.clone();
        let runtime_id = state.runtime_id.clone();
        let local_incarnation_id = state.local_incarnation_id.clone();
        let workspace_id = workspace_id.clone();
        let task_id = task_id.clone();
        let step_id = body.step_id.clone();
        let plan_revision = body.plan_revision;
        move || {
            admit_task_attempt_blocking(
                store,
                isolation_store,
                preparation_journal,
                principal_id,
                runtime_id,
                local_incarnation_id,
                workspace_id,
                task_id,
                step_id,
                plan_revision,
                request_id,
                expected_task_version,
            )
        }
    })
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(response)) => response,
        Err(_) => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Attempt admission worker failed",
        ),
    }
}

fn admit_task_attempt_blocking(
    store: SqliteWorkspaceStore,
    isolation_store: Arc<crate::environment_isolation::RuntimeLocalIsolationStore>,
    preparation_journal: Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
    principal_id: String,
    runtime_id: String,
    local_incarnation_id: String,
    workspace_id: String,
    task_id: String,
    step_id: String,
    plan_revision: u64,
    request_id: String,
    expected_task_version: u64,
) -> Result<Response, Response> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let attestation = isolation_store
        .find_current_for_task(&workspace_id, &task_id, now_ms)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "IsolationAttestation store could not be read for Attempt admission",
            )
        })?;
    let Some(attestation) = attestation else {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt admission requires a prepared ATTEMPT_PRIVATE Environment with a current IsolationAttestation",
        ));
    };
    if attestation.runtime_id != runtime_id {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "IsolationAttestation Runtime does not match this Operator",
        ));
    }
    if attestation.workspace_id != workspace_id || attestation.task_id != task_id {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "IsolationAttestation is not owned by the admitted Task",
        ));
    }
    let environment_store = storage_sqlite::SqliteEnvironmentStore::new(store.clone());
    let environment = environment_store
        .get_environment(&workspace_id, &attestation.environment_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Environment for IsolationAttestation could not be read",
            )
        })?;

    // Prefer the prepared ATTEMPT_PRIVATE Attempt/Environment identity from held-scope
    // preparation so journal, attestation and admit share one Attempt id. Solo prepare may
    // fail to persist Environment (deferred Attempt FK); recover Attempt id from the
    // preparation journal and let admit insert Environment in the same transaction.
    let (attempt_id, prepared_private, environment_durable) = match environment {
        Some(environment) => {
            if environment.status() != domain_environment::environment::EnvironmentStatus::Ready {
                return Err(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt admission requires a READY Environment with a current IsolationAttestation",
                ));
            }
            let owner_task = environment
                .identity()
                .owner
                .task_id
                .as_ref()
                .map(|value| value.as_str());
            if owner_task != Some(task_id.as_str()) {
                return Err(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "IsolationAttestation Environment is not owned by the admitted Task",
                ));
            }
            if environment.identity().runtime_id.as_str() != runtime_id {
                return Err(operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "IsolationAttestation Environment Runtime does not match this Operator",
                ));
            }
            let prepared_private = environment.config().sharing_scope
                == domain_environment::environment::EnvironmentSharingScope::AttemptPrivate
                && environment
                    .identity()
                    .owner
                    .attempt_id
                    .as_ref()
                    .is_some_and(|id| !id.as_str().is_empty());
            let attempt_id = if prepared_private {
                environment
                    .identity()
                    .owner
                    .attempt_id
                    .as_ref()
                    .expect("checked AttemptPrivate owner_attempt_id")
                    .as_str()
                    .to_owned()
            } else {
                idempotent_id("attempt", &principal_id, &request_id, "admit-attempt")
            };
            (attempt_id, prepared_private, true)
        }
        None => {
            let journal = preparation_journal.as_ref().ok_or_else(|| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt admission requires the held-scope preparation journal when the Environment row is not yet durable",
                )
            })?;
            let pending = journal.list_pending().map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt admission could not read the held-scope preparation journal",
                )
            })?;
            let intent = pending
                .into_iter()
                .map(|entry| entry.intent)
                .find(|intent| {
                    intent.environment_id == attestation.environment_id
                        && intent.workspace_id == workspace_id
                        && intent.task_id == task_id
                        && intent.runtime_id == runtime_id
                        && intent.runtime_incarnation_id == local_incarnation_id
                })
                .ok_or_else(|| {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "IsolationAttestation Environment is not durable and no matching preparation journal intent exists",
                    )
                })?;
            (intent.attempt_id, true, false)
        }
    };
    let lease_id = idempotent_id("lease", &principal_id, &request_id, "admit-lease");
    let fencing_token_digest =
        sha256_digest(format!("{attempt_id}\0{lease_id}\0{request_id}\0admit-fence").as_bytes());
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
    let correlation_id = idempotent_id("corr", &principal_id, &request_id, "admit-correlation");
    let event = |suffix: &str| storage_core::ExecutionEventContext {
        event_id: idempotent_id("event", &principal_id, &request_id, suffix),
        origin_runtime_id: runtime_id.clone(),
        hlc_timestamp: recorded_at.clone(),
        correlation_id: correlation_id.clone(),
        causation_id: None,
        recorded_at: recorded_at.clone(),
    };
    let placeholder_digest = format!("sha256:{}", "0".repeat(64));
    // When held-scope prepare attested but could not persist Environment (deferred Attempt
    // FK), admission_snapshot must treat this as PENDING_CREATE. That path is selected when
    // both agent_session_id and endpoint_id are present; real ids replace these after the
    // lead endpoint is resolved.
    let (probe_session_id, probe_endpoint_id) = if environment_durable {
        (None, None)
    } else {
        (
            Some(idempotent_id(
                "session",
                &principal_id,
                &request_id,
                "admit-attempt-session",
            )),
            Some("pending-endpoint".to_owned()),
        )
    };
    let probe = storage_core::AdmitStepAttempt {
        workspace_id: workspace_id.clone(),
        owner_principal_id: principal_id.clone(),
        request_id: request_id.clone(),
        task_id: task_id.clone(),
        step_id: step_id.clone(),
        expected_task_version: 1,
        expected_step_version: 1,
        expected_plan_revision: plan_revision,
        expected_task_spec_revision: 1,
        expected_previous_epoch: 0,
        attempt_id: attempt_id.clone(),
        lease_id: lease_id.clone(),
        parent_attempt_id: None,
        delegation_profile_id: None,
        delegation_profile_revision: None,
        capability_grant_ids: vec![],
        failover_class: "SAFE_PORTABLE".to_owned(),
        agent_binding_id: "pending-lead".to_owned(),
        runtime_id: runtime_id.clone(),
        runtime_incarnation_id: local_incarnation_id.clone(),
        environment_id: attestation.environment_id.clone(),
        agent_session_id: probe_session_id,
        endpoint_id: probe_endpoint_id,
        dependency_plan_digest: placeholder_digest.clone(),
        fencing_token_digest: placeholder_digest,
        issuer_key_version: 1,
        lease_duration_ms: 60_000,
        budget_admission_decision_ref: "budget-unsupported".to_owned(),
        expected_budget_reservation_ids: vec![],
        events: storage_core::AttemptAdmissionEvents {
            attempt: event("attempt"),
            lease: event("lease"),
            step: event("step"),
            task_status: None,
            budget: vec![],
        },
    };
    let attempt_store = storage_sqlite::SqliteStepAttemptStore::new(store.clone());
    let probe_snapshot = attempt_store
        .step_attempt_admission_snapshot(&probe)
        .map_err(map_attempt_store_error)?;
    if probe_snapshot.task.version != expected_task_version {
        return Err(operator_error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Task version does not match If-Match",
        ));
    }
    if probe_snapshot.plan.revision != plan_revision || probe_snapshot.step.step_id != step_id {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Admitted Step or PlanRevision does not match the request",
        ));
    }
    // STARTING ATTEMPT_EXECUTION needs an ATTEMPT_PRIVATE Environment. Reuse the
    // prepared row when IsolationAttestation already bound one; otherwise mint a
    // fresh private Environment in the admit transaction.
    let endpoint_id = resolve_lead_endpoint_id(
        &store,
        &principal_id,
        &workspace_id,
        &probe_snapshot.task.lead_agent_binding_id,
        &recorded_at,
    )?;
    let mut command = probe;
    command.agent_binding_id = probe_snapshot.task.lead_agent_binding_id.clone();
    command.attempt_id = attempt_id.clone();
    command.environment_id = if prepared_private {
        attestation.environment_id.clone()
    } else {
        idempotent_id(
            "environment",
            &principal_id,
            &request_id,
            "admit-attempt-private-environment",
        )
    };
    command.agent_session_id = Some(idempotent_id(
        "session",
        &principal_id,
        &request_id,
        "admit-attempt-session",
    ));
    command.endpoint_id = Some(endpoint_id);
    let snapshot = attempt_store
        .step_attempt_admission_snapshot(&command)
        .map_err(map_attempt_store_error)?;
    command.expected_task_version = snapshot.task.version;
    command.expected_step_version = snapshot.step.version;
    command.expected_plan_revision = snapshot.plan.revision;
    command.expected_task_spec_revision = snapshot.plan.task_spec_revision;
    command.expected_previous_epoch = snapshot.latest_step_epoch;
    command.dependency_plan_digest = snapshot.dependency_plan_digest.clone();
    command.fencing_token_digest = fencing_token_digest;
    if snapshot.task.status == "READY" {
        command.events.task_status = Some(event("task-status"));
    }
    let isolation_request = crate::environment_isolation::IsolationAdmissionRequest {
        environment_id: attestation.environment_id.clone(),
        workspace_id: workspace_id.clone(),
        task_id: task_id.clone(),
        runtime_id: runtime_id.clone(),
        runtime_incarnation_id: local_incarnation_id.clone(),
        normalized_policy_digest: attestation.normalized_policy_digest.clone(),
        pinned_input_set_digest: attestation.pinned_input_set_digest.clone(),
        readable_root_set_digest: attestation.readable_root_set_digest.clone(),
        writable_root_set_digest: attestation.writable_root_set_digest.clone(),
        now_ms,
    };
    let committed = crate::task_attempt_service::admit_step_attempt_from_isolation_store(
        attempt_store,
        isolation_store.as_ref(),
        &isolation_request,
        command,
    )
    .map_err(map_attempt_service_error)?;
    // Admit inserts STARTING/PREPARING only. Activate in the same request once a
    // READY/BUSY host can be ensured for the session endpoint so later Invocation
    // create can clear live_agent_session_invocation_authority. Fail closed (503/409)
    // without claiming ACTIVE when host ensure or activation CAS fails.
    let activated_attempt = activate_admitted_attempt_execution_session(
        &store,
        &principal_id,
        &workspace_id,
        &request_id,
        &runtime_id,
        &correlation_id,
        &committed,
    )?;
    let status = if committed.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    let body = json!({
        "attempt": activated_attempt,
        "receipt": {
            "command_id": request_id,
            "entity_ref": format!("attempt:{}", activated_attempt.attempt_id),
            "accepted_at": activated_attempt.created_at,
            "correlation_id": correlation_id,
        }
    });
    Ok((status, Json(body)).into_response())
}

/// After successful Attempt admit, ensure a READY/BUSY host for the session endpoint
/// and CAS STARTING→ACTIVE + PREPARING→RUNNING. Replay-safe when already ACTIVE.
/// On failure leaves STARTING/PREPARING durable and returns 503/409 (fail-closed).
fn activate_admitted_attempt_execution_session(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    request_id: &str,
    runtime_id: &str,
    correlation_id: &str,
    committed: &storage_core::CommittedStepAttempt,
) -> Result<storage_core::AttemptRecord, Response> {
    let Some(session_id) = committed.attempt.agent_session_id.as_ref() else {
        return Ok(committed.attempt.clone());
    };
    let session = store
        .get_agent_session(workspace_id, session_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Admitted Attempt session could not be read for activation",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Admitted Attempt session is missing for activation",
            )
        })?;
    if session.status == "ACTIVE" {
        // Idempotent admit replay after a prior successful activation.
        let mut attempt = committed.attempt.clone();
        attempt.status = AttemptState::Running;
        if attempt.version < 2 {
            attempt.version = 2;
        }
        return Ok(attempt);
    }
    if session.status != "STARTING" || session.scope_kind != "ATTEMPT_EXECUTION" {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Admitted Attempt session is not STARTING ATTEMPT_EXECUTION for activation",
        ));
    }
    if committed.attempt.status != AttemptState::Preparing {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Admitted Attempt is not PREPARING for session activation",
        ));
    }

    let occurred_at = {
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
    let host_instance_id = ensure_ready_attempt_execution_host(
        store,
        principal_id,
        workspace_id,
        &session,
        &occurred_at,
    )?;

    let task_id = session.task_id.clone().ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session Task is missing for activation",
        )
    })?;
    let attempt_id = session.attempt_id.clone().ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session Attempt is missing for activation",
        )
    })?;
    let task_spec_revision = session.task_spec_revision.ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session TaskSpec revision is missing for activation",
        )
    })?;
    let expected_session_version = session.version;
    let expected_attempt_version = committed.attempt.version;
    let next_session_version = expected_session_version.checked_add(1).ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session version exhausted before activation",
        )
    })?;
    let next_attempt_version = expected_attempt_version.checked_add(1).ok_or_else(|| {
        operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt version exhausted before activation",
        )
    })?;

    let activation = ActivateAttemptExecutionSession {
        workspace_id: workspace_id.to_owned(),
        agent_session_id: session_id.clone(),
        expected_session_version,
        expected_attempt_version,
        occurred_at: occurred_at.clone(),
        host_instance_id,
        native_session_ref: Some(idempotent_id(
            "native",
            principal_id,
            request_id,
            "admit-attempt-native",
        )),
        session_event: EventDraft {
            event_id: idempotent_id("event", principal_id, request_id, "admit-session-started"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "AgentSession".to_owned(),
            entity_id: session_id.clone(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: next_session_version,
            hlc_timestamp: occurred_at.clone(),
            correlation_id: correlation_id.to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "agent.session.started.v1".to_owned(),
            payload: json!({
                "agent_session_id": session_id,
                "scope": {
                    "kind": "ATTEMPT_EXECUTION",
                    "task_id": task_id,
                    "attempt_id": attempt_id,
                },
                "environment_id": committed.attempt.environment_id,
                "agent_binding_id": session.agent_binding_id,
                "endpoint_id": session.endpoint_id,
                "runtime_id": session.runtime_id,
                "runtime_incarnation_id": session.runtime_incarnation_id,
                "task_spec_revision": task_spec_revision,
                "session_state": "ACTIVE",
                "reported_at": occurred_at,
            }),
            recorded_at: occurred_at.clone(),
        },
        attempt_status_event: EventDraft {
            event_id: idempotent_id("event", principal_id, request_id, "admit-attempt-running"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "Attempt".to_owned(),
            entity_id: attempt_id.clone(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: next_attempt_version,
            hlc_timestamp: occurred_at.clone(),
            correlation_id: correlation_id.to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "attempt.status.changed.v1".to_owned(),
            payload: json!({
                "attempt_id": attempt_id,
                "from": "PREPARING",
                "to": "RUNNING",
                "reason_code": "SESSION_READY",
                "aggregate_version": next_attempt_version,
            }),
            recorded_at: occurred_at,
        },
    };

    let activated =
        crate::task_attempt_service::activate_attempt_execution_session(store, activation)
            .map_err(map_attempt_activation_error)?;
    let mut attempt = committed.attempt.clone();
    attempt.status = AttemptState::Running;
    attempt.version = activated.attempt_version;
    Ok(attempt)
}

/// Resolve or create a READY/BUSY AgentHostInstance for the admitted session endpoint
/// on the current Runtime incarnation (LOCAL_PER_SESSION). Also ensures a local
/// endpoint binding so activation host-readiness checks can pass.
fn ensure_ready_attempt_execution_host(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    session: &storage_core::AgentSessionRecord,
    occurred_at: &str,
) -> Result<String, Response> {
    use storage_core::AgentCatalogStore;

    let binding = store
        .get_agent_binding(principal_id, workspace_id, &session.agent_binding_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not read the lead AgentBinding",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation requires the lead AgentBinding",
            )
        })?;

    if store
        .get_local_endpoint_binding(
            &session.runtime_id,
            &session.runtime_incarnation_id,
            &session.endpoint_id,
            occurred_at,
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not read the local endpoint binding",
            )
        })?
        .is_none()
    {
        store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: session.endpoint_id.clone(),
                runtime_id: session.runtime_id.clone(),
                runtime_incarnation_id: session.runtime_incarnation_id.clone(),
                endpoint_ref: format!("local://{}", session.endpoint_id),
                observed_at: occurred_at.to_owned(),
                expires_at: None,
            })
            .map_err(|_| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Attempt session activation could not ensure a local endpoint binding",
                )
            })?;
    }

    let hosts = store
        .list_agent_host_instances(&session.runtime_id, &session.runtime_incarnation_id)
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not list AgentHostInstances",
            )
        })?;
    if let Some(host) = hosts.iter().find(|host| {
        host.endpoint_id == session.endpoint_id
            && matches!(host.state.as_str(), "READY" | "BUSY")
            && host.agent_profile_id == binding.agent_profile_id
    }) {
        return Ok(host.host_instance_id.clone());
    }

    let host_instance_id = format!("host-{}", session.agent_session_id);
    if let Some(existing) = store
        .get_agent_host_instance(
            &session.runtime_id,
            &session.runtime_incarnation_id,
            &host_instance_id,
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not read the session AgentHostInstance",
            )
        })?
    {
        if existing.endpoint_id == session.endpoint_id && existing.state == "STARTING" {
            store
                .transition_agent_host_instance(
                    &session.runtime_id,
                    &session.runtime_incarnation_id,
                    &host_instance_id,
                    "STARTING",
                    "READY",
                    occurred_at,
                    Some("attempt-admit-host"),
                )
                .map_err(|_| {
                    operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Attempt session activation could not mark the AgentHost READY",
                    )
                })?;
            return Ok(host_instance_id);
        }
        if existing.endpoint_id == session.endpoint_id
            && matches!(existing.state.as_str(), "READY" | "BUSY")
        {
            return Ok(host_instance_id);
        }
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session activation found an unusable AgentHostInstance for the session",
        ));
    }

    store
        .create_agent_host_instance(AgentHostInstanceRecord {
            host_instance_id: host_instance_id.clone(),
            runtime_id: session.runtime_id.clone(),
            runtime_incarnation_id: session.runtime_incarnation_id.clone(),
            agent_profile_id: binding.agent_profile_id.clone(),
            endpoint_id: session.endpoint_id.clone(),
            hosting_mode: "LOCAL_PER_SESSION".to_owned(),
            state: "STARTING".to_owned(),
            process_identity_ref: None,
            ownership: "LITECOWORK".to_owned(),
            started_at: occurred_at.to_owned(),
            last_used_at: occurred_at.to_owned(),
            idle_since: None,
        })
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not create an AgentHostInstance",
            )
        })?;
    store
        .transition_agent_host_instance(
            &session.runtime_id,
            &session.runtime_incarnation_id,
            &host_instance_id,
            "STARTING",
            "READY",
            occurred_at,
            Some("attempt-admit-host"),
        )
        .map_err(|_| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DEPENDENCY_UNAVAILABLE",
                "Attempt session activation could not mark the AgentHost READY",
            )
        })?;
    Ok(host_instance_id)
}

fn map_attempt_activation_error(error: crate::task_attempt_service::TaskAttemptError) -> Response {
    match error {
        crate::task_attempt_service::TaskAttemptError::Storage(detail)
            if detail.contains("Conflict") || detail.contains("conflict") =>
        {
            operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Attempt session activation conflicted with durable state",
            )
        }
        _ => operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "Attempt session activation could not complete; session remains STARTING",
        ),
    }
}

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

#[cfg(test)]
mod task_attempt_operator_tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::FromRef;
    use axum::http::{HeaderValue, Request};
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use storage_core::BlobPurpose;
    use storage_sqlite::{FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider};
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    #[derive(Clone)]
    struct TestApiState {
        store: SqliteWorkspaceStore,
        principal_id: String,
        runtime_id: String,
        local_incarnation_id: String,
        runtime_identity: Arc<storage_sqlite::RuntimeOsPrincipalIdentity>,
        isolation_store: Option<Arc<crate::environment_isolation::RuntimeLocalIsolationStore>>,
        preparation_journal:
            Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
    }

    impl FromRef<TestApiState> for TaskAttemptApiState {
        fn from_ref(state: &TestApiState) -> Self {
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

    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([9_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            if version != 1 {
                return Err(storage_core::StoreError::Blob(
                    "unknown Attempt route test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn test_router() -> (Router, tempfile::TempDir, String) {
        let directory = tempfile::tempdir().expect("attempt route fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict attempt fixture directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-attempt-route".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Attempt route".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-attempt-route".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-attempt-route".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store,
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: None,
            preparation_journal: None,
        });
        (router, directory, workspace_id)
    }

    #[test]
    fn sqlite_planning_staging_stages_and_loads_current_proposal() {
        use storage_core::PendingPlanProposalStore;
        let directory = tempfile::tempdir().expect("staging fixture");
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-staging-route".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Staging route".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-staging-route".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-12-13T00:00:00Z".to_owned(),
                    correlation_id: "correlation-staging-route".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-12-13T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        // Seed the Task row the v41 workspace-match trigger requires
        // (prepared-Attempt fixtures seed durable rows the same way).
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection
            .execute_batch("PRAGMA foreign_keys=OFF")
            .expect("seed parent rows without FK seeding chain");
        connection
            .execute(
                "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES('task-staging','workspace-staging-route',1,'READY','binding-staging','NORMAL','{}','2026-12-13T00:00:00Z','2026-12-13T00:00:00Z',1)",
                [],
            )
            .expect("seed task row");
        drop(connection);

        let staging_store = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
        let output = br#"{"steps":[{"logical_key":"draft","title":"Draft","objective":"Write draft","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read source","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"proof","description":"Check output","mandatory":true,"required_evidence":"VERIFIED"}]}]}"#;
        let staged = crate::agents::stage_plan_proposal_from_native_output_sqlite(
            &staging_store,
            &workspace_id,
            "task-staging",
            "runtime-local",
            "incarnation-local",
            "planner-session",
            1,
            5_000,
            output,
        )
        .expect("stage into SQLite v41");
        assert!(staged.proposal_digest.starts_with("sha256:"));
        assert_eq!(staged.steps.len(), 1);
        assert_eq!(staged.steps[0].logical_key, "draft");

        let loaded = staging_store
            .get_pending_plan_proposal(&workspace_id, "task-staging", 6_000)
            .expect("load staged")
            .expect("present and current");
        assert_eq!(loaded, staged);

        // Malformed native output writes nothing and leaves the staged row.
        let malformed = crate::agents::stage_plan_proposal_from_native_output_sqlite(
            &staging_store,
            &workspace_id,
            "task-staging",
            "runtime-local",
            "incarnation-local",
            "planner-session",
            1,
            7_000,
            b"not-json",
        );
        assert!(malformed.is_err(), "malformed output must fail closed");
        let still = staging_store
            .get_pending_plan_proposal(&workspace_id, "task-staging", 8_000)
            .expect("load after malformed")
            .expect("previous proposal untouched");
        assert_eq!(still.proposal_digest, staged.proposal_digest);
    }

    #[tokio::test]
    async fn submit_task_plan_route_accepts_staged_proposal_with_enforced_isolation() {
        use crate::environment_isolation::{
            HeldScopeObservation, IsolationIdentity, PreparedRootDigests,
            RuntimeLocalIsolationStore, persist_attestation_from_held_observation,
        };
        use storage_core::{
            AgentEndpointRecord, AgentProfileRecord, PendingPlanProposalRecord,
            PendingPlanProposalStore, PlannedStepRecord,
        };

        const WS: &str = "accept-route-workspace";
        const OWNER: &str = "accept-route-owner";
        const RUNTIME: &str = "runtime-local";
        const INCARNATION: &str = "incarnation-local";
        const AT: &str = "2026-12-13T00:00:00.000000000Z";

        let directory = tempfile::tempdir().expect("accept route fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict fixture directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("real SQLite store opens");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: WS.to_owned(),
                name: "Accept route Workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "event-accept-route-workspace".to_owned(),
                    origin_runtime_id: RUNTIME.to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-accept-route".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("owner Workspace commits");

        // Producer fixture (raw SQL, FK relaxed for seeding only): ONLINE/READY
        // Runtime, EXECUTOR enrollment, lead binding, RUNNING Task + spec,
        // READY host, ACTIVE TASK_PLANNING session bound to that host.
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk for seed");
        connection
        .execute_batch(&format!(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
             VALUES('{RUNTIME}','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','{INCARNATION}','{{}}','{AT}',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
             VALUES('{INCARNATION}','{RUNTIME}','{AT}','0.1',0,'READY','{AT}',1);
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
             VALUES('rwb-accept','{RUNTIME}','{WS}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
             VALUES('binding-accept','{WS}','profile-accept',NULL,'{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
             VALUES('task-accept','{WS}',1,NULL,'RUNNING','binding-accept','[]','NORMAL','{{\"principal_id\":\"{OWNER}\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
             VALUES('task-accept','{WS}',1,'[]','Accept route','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"{OWNER}\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
             INSERT INTO agent_host_instances(host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,hosting_mode,state,ownership,started_at,last_used_at)
             VALUES('host-accept','{RUNTIME}','{INCARNATION}','profile-accept','endpoint-accept','LOCAL_PER_SESSION','READY','LITECOWORK','{AT}','{AT}');
             INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,created_at,updated_at)
             VALUES('environment-accept','{RUNTIME}','local-bubblewrap','LOCAL_WORKSPACE','TASK_RETAINED','{WS}','task-accept','TASK_SHARED','Accept planner','{INCARNATION}','READY','HEALTHY','REQUIRE_PROVIDER_ENFORCED','PROVIDER_ENFORCED','{{}}','{{}}','{{}}','EXCLUDED','{AT}','{AT}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id)
             VALUES('session-accept','{WS}','TASK_PLANNING','task-accept',1,NULL,'binding-accept','endpoint-accept','{RUNTIME}','{INCARNATION}','ACTIVE','{AT}','{AT}',1,'environment-accept');
             INSERT INTO agent_session_host_bindings(agent_session_id,host_instance_id,bound_at)
             VALUES('session-accept','host-accept','{AT}');"
        ))
        .expect("seed producer fixture");
        drop(connection);
        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-accept".to_owned(),
                    provider_key: "opencode".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-accept".to_owned(),
                    agent_profile_id: "profile-accept".to_owned(),
                    protocol: "ACP".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("1".to_owned()),
                    capabilities: json!({"streaming": true}),
                }],
            )
            .expect("profile+endpoint");
        store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: "endpoint-accept".to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                endpoint_ref: "ipc:///private/accept-route-test".to_owned(),
                observed_at: AT.to_owned(),
                expires_at: Some("2099-10-15T10:02:00Z".to_owned()),
            })
            .expect("endpoint binding");

        let digest = |nibble: char| format!("sha256:{}", nibble.to_string().repeat(64));
        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(directory.path(), RUNTIME, INCARNATION)
                .expect("isolation store"),
        );
        let identity = IsolationIdentity {
            environment_id: "environment-accept".to_owned(),
            workspace_id: WS.to_owned(),
            task_id: "task-accept".to_owned(),
            runtime_id: RUNTIME.to_owned(),
            runtime_incarnation_id: INCARNATION.to_owned(),
            normalized_policy_digest: digest('a'),
        };
        let prepared = PreparedRootDigests {
            pinned_input_set_digest: digest('b'),
            readable_root_set_digest: digest('c'),
            writable_root_set_digest: digest('d'),
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        persist_attestation_from_held_observation(
            isolation_store.as_ref(),
            &identity,
            &prepared,
            &HeldScopeObservation {
                operating_system: "linux".to_owned(),
                operating_system_build: "6.8.0-test".to_owned(),
                filesystem_roots_enforced: true,
                process_tree_identity_rechecked: true,
                network_namespace_denied: true,
                resource_limits_matched: true,
            },
            now_ms,
            60_000,
        )
        .expect("attestation");

        let staging_store = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone());
        let output = br#"{"steps":[{"logical_key":"draft","title":"Draft","objective":"Write draft","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read source","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"proof","description":"Check output","mandatory":true,"required_evidence":"VERIFIED"}]}]}"#;
        let staged = crate::agents::stage_plan_proposal_from_native_output_sqlite(
            &staging_store,
            WS,
            "task-accept",
            RUNTIME,
            INCARNATION,
            "session-accept",
            1,
            now_ms,
            output,
        )
        .expect("stage proposal");

        let router = axum::Router::new()
            .route(
                "/v1/tasks/{task_id}/plan-revisions",
                axum::routing::post(submit_task_plan),
            )
            .with_state(crate::operator::ApiState {
                runtime_stop_sender: None,
                store: store.clone(),
                principal_id: OWNER.to_owned(),
                runtime_id: RUNTIME.to_owned(),
                local_incarnation_id: INCARNATION.to_owned(),
                lifecycle_blockers: Vec::new(),
                runtime_identity: Arc::new(
                    storage_sqlite::RuntimeOsPrincipalIdentity::test_support(RUNTIME)
                        .expect("test OS identity"),
                ),
                stream_admission: Arc::new(tokio::sync::Semaphore::new(2)),
                runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
                stream_shutdown: tokio::sync::watch::channel(false).1,
                supervisor: crate::operator::test_supervisor(&store, RUNTIME),
                connection_service: crate::operator::connection_service_for_store(&store),
                isolation_store: Some(isolation_store.clone()),
                preparation_journal: None,
                plan_proposal_store: None,
                file_write_handoff_park: None,
            });

        let accept_body = serde_json::json!({
            "task_spec_revision": staged.task_spec_revision,
            "proposal_digest": staged.proposal_digest,
            "steps": staged.steps.iter().map(|s| serde_json::json!({
                "logical_key": s.logical_key,
                "title": s.title,
                "objective": s.objective,
                "depends_on_logical_keys": s.depends_on_logical_keys,
                "required_capabilities": s.required_capabilities,
                "acceptance_criteria": s.acceptance_criteria,
            })).collect::<Vec<_>>(),
            "reason_for_revision": null,
        });
        let mut accept = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-accept/plan-revisions")
            .header("x-workspace-id", HeaderValue::from_str(WS).expect("ws header"))
            .header("idempotency-key", "accept-route-1")
            .header("if-match", "1")
            .header("content-type", "application/json")
            .body(Body::from(accept_body.to_string()))
            .expect("accept request");
        accept.extensions_mut().insert(AuthenticatedLocalPeer);
        let accepted = router.oneshot(accept).await.expect("accept responds");
        let accept_status = accepted.status();
        let accept_bytes = axum::body::to_bytes(accepted.into_body(), 64 * 1024)
            .await
            .expect("accept body");
        assert_eq!(
            accept_status,
            StatusCode::CREATED,
            "staged proposal must accept; body={}",
            String::from_utf8_lossy(&accept_bytes)
        );
        let after = staging_store
            .get_pending_plan_proposal(WS, "task-accept", now_ms)
            .expect("load after accept");
        assert!(after.is_none(), "consumed proposal is no longer current");
    }

    fn arm_test_store(directory: &tempfile::TempDir) -> SqliteWorkspaceStore {
        SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens")
    }

    fn enforced_attestation_fixture() -> crate::environment_isolation::IsolationAttestation {
        let digest = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        crate::environment_isolation::IsolationAttestation {
            environment_id: "environment-arm".to_owned(),
            workspace_id: "workspace-arm".to_owned(),
            task_id: "task-arm".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            provider_kind: "local-bubblewrap".to_owned(),
            provider_version: "test".to_owned(),
            operating_system: "linux".to_owned(),
            operating_system_build: "test".to_owned(),
            normalized_policy_digest: digest('a'),
            pinned_input_set_digest: digest('b'),
            readable_root_set_digest: digest('c'),
            writable_root_set_digest: digest('d'),
            filesystem_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
            process_tree_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
            network_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
            resource_limit_enforcement: domain_environment::environment::EnforcementStatus::Enforced,
            observed_at_ms: 1_000,
            expires_at_ms: 9_999_999_999_999,
        }
    }

    fn count_agent_sessions(directory: &tempfile::TempDir) -> i64 {
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection
            .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
            .expect("count agent sessions")
    }

    #[tokio::test]
    async fn contained_acp_dispatch_refuses_before_session_for_unqualified_row() {
        let directory = tempfile::tempdir().expect("acp arm fixture");
        let store = arm_test_store(&directory);
        let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
        let result = supervisor
            .dispatch_contained_acp_planning_turn(
                "incarnation-local",
                "principal-1",
                "workspace-arm",
                "task-arm",
                1,
                "req-acp-gate",
                "CLAUDE_CODE",
                std::path::PathBuf::from("claude.exe"),
                Vec::new(),
                Some(enforced_attestation_fixture()),
            )
            .await;
        let error = result.expect_err("unqualified ACP row must refuse at the conformance gate");
        assert!(
            error.contains("refused before session reservation"),
            "typed gate refusal expected, got: {error}"
        );
        assert_eq!(count_agent_sessions(&directory), 0, "no STARTING row written");
    }

    #[tokio::test]
    async fn attempt_execution_refuses_without_handoff_park() {
        let directory = tempfile::tempdir().expect("attempt exec fixture");
        let store = arm_test_store(&directory);
        let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
        let result = supervisor
            .dispatch_attempt_execution_turn(
                "incarnation-local",
                "principal-1",
                "workspace-arm",
                "task-arm",
                "attempt-arm",
                "session-arm",
                1,
                "root-arm",
                "haiku.txt",
                "req-attempt-nopark",
                None,
                None,
            )
            .await;
        let error = result.expect_err("missing park must refuse before any spawn");
        assert!(error.contains("handoff park"), "park refusal expected, got: {error}");
        assert_eq!(count_agent_sessions(&directory), 0, "no session rows written");
    }

    #[tokio::test]
    async fn attempt_execution_refuses_missing_session() {
        let directory = tempfile::tempdir().expect("attempt exec fixture");
        let store = arm_test_store(&directory);
        let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
        let park = Arc::new(crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new());
        let result = supervisor
            .dispatch_attempt_execution_turn(
                "incarnation-local",
                "principal-1",
                "workspace-arm",
                "task-arm",
                "attempt-arm",
                "session-arm",
                1,
                "root-arm",
                "haiku.txt",
                "req-attempt-nosession",
                Some(enforced_attestation_fixture()),
                Some(park),
            )
            .await;
        let error = result.expect_err("missing session must refuse before spawn");
        assert!(
            error.contains("session not found"),
            "session refusal expected, got: {error}"
        );
    }
    /// Live-only: requires a pinned OpenCode 2.0.32 Linux binary resolvable
    /// (PATH-first candidate `~/oc2032/.../bin/opencode` in the dev fixture),
    /// `LITECOWORK_OPENCODE_MODEL` set for the planner model pin, network
    /// provider auth for that model, and a Ready held Bubblewrap scope.
    /// Not packaged E2E-04 QUALIFIED.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn live_linux_planning_drive_stages_and_accepts_proposal() {
        use crate::environment_isolation::RuntimeLocalIsolationStore;
        use crate::linux_environment_provider::{
            HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
        };
        use rusqlite::Connection;
        use storage_core::{
            AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord,
            LocalAgentEndpointBindingInput, PendingPlanProposalStore, RuntimeOfferRecord,
        };

        match held_scope_prerequisite_status() {
            HeldScopePrerequisiteStatus::Ready { .. } => {}
            HeldScopePrerequisiteStatus::Unavailable(reason) => {
                panic!("live planning drive requires Ready held scope: {reason}");
            }
        }
        const AT: &str = "2026-12-14T00:00:00.000000000Z";
        let directory = tempfile::tempdir().expect("live planning fixture");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict live planning fixture");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-live-plan".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Live planning".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-plan-ws".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-plan".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");

        let exe = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .and_then(|home| {
                [
                    home.join("oc2032/node_modules/@opencode/cli-linux-x64/bin/opencode"),
                    home.join(".opencode/bin/opencode"),
                ]
                .into_iter()
                .find(|candidate| candidate.exists())
            })
            .or_else(crate::agents::resolve_opencode_executable)
            .expect("opencode executable on PATH");
        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-live-plan".to_owned(),
                    provider_key: "OPENCODE".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-live-plan".to_owned(),
                    agent_profile_id: "profile-live-plan".to_owned(),
                    protocol: "API".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: None,
                    capabilities: serde_json::json!({"environment":{"cwd":false,"extra_directories":false},"extension":{"dynamic_attach":false,"mcp_http":false,"mcp_stdio":false,"plugins":false,"skills":false},"input":{"file":false,"image":false,"resources":false,"text":true},"limits":{"max_concurrent_sessions":null,"max_context_hint":null},"protocol":"OPENCODE_SERVER","protocol_version":"2.0.32","reporting":{"approvals":false,"native_subagents":false,"plan":false,"tool_calls":false,"usage":false},"session":{"cancel":false,"fork":false,"interrupt":false,"resume":false,"steer":false}}),
                }],
            )
            .expect("profile+endpoint");
        {
            let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
            connection.pragma_update(None, "foreign_keys", false).expect("relax fk");
            connection.execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1); INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1); INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES('rwb-live-plan','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1); INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-live-plan','{workspace_id}','profile-live-plan',NULL,'{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1); INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version) VALUES ('task-live-plan','{workspace_id}',1,'READY','binding-live-plan','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1); INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-live-plan','{workspace_id}',1,'[]','Write a one-step plan to draft a haiku and verify it has three lines. Return only the structured initial-plan JSON.','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');"
            )).expect("seed producer fixture");
        }
        store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: "endpoint-live-plan".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                endpoint_ref: exe.display().to_string(),
                observed_at: AT.to_owned(),
                expires_at: Some("2099-01-01T00:00:00.000000000Z".to_owned()),
            })
            .expect("endpoint binding");

        let workdir = directory.path().join("workdir");
        std::fs::create_dir_all(&workdir).expect("workdir");
        let opened = crate::local_filesystem::open_selected_directory(&workdir).expect("open workdir");
        opened.revalidate().expect("revalidate workdir");
        let identity = opened.identity();
        let runtime_identity = storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
            .expect("test identity");
        let (identity_digest, file_identity) = identity.keyed_projection(&runtime_identity);
        let recorded_at = "2026-12-14T00:00:00.000000000Z".to_owned();
        let file_identity_binding = identity.binding_record(
            "loc-live-plan".to_owned(),
            "runtime-local".to_owned(),
            "incarnation-local".to_owned(),
            recorded_at.clone(),
        );
        domain_workspace::WorkspaceRootService::new(store.clone())
            .add_root(domain_workspace::AddWorkspaceRoot {
                workspace_id: workspace_id.clone(),
                expected_workspace_version: 1,
                principal_id: "principal-1".to_owned(),
                request_id: "req-live-plan-root".to_owned(),
                resource_id: "res-live-plan".to_owned(),
                identity_digest,
                file_identity,
                location_id: "loc-live-plan".to_owned(),
                locator_ref_id: "lr-live-plan".to_owned(),
                workspace_root_id: "wroot-live-plan".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                private_locator: opened.private_locator().to_owned(),
                file_identity_binding,
                display_name: opened.display_name().to_owned(),
                watch_policy: "METADATA".to_owned(),
                replication_policy: "NONE".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-plan-root".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-plan-root".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace root");

        let descriptor_service = crate::agents::descriptor_service::AgentDescriptorService::shared();
        let manifest = descriptor_service
            .module_for_provider("OPENCODE")
            .expect("opencode module manifest");
        let descriptor = descriptor_service
            .refresh(
                &store,
                &manifest,
                "profile-live-plan",
                "runtime-local",
                "incarnation-local",
                time::OffsetDateTime::now_utc(),
            )
            .expect("descriptor refresh");
        eprintln!("LIVE_PLAN_DESCRIPTOR {}", descriptor.descriptor_digest);
        store
            .publish_runtime_offer(RuntimeOfferRecord {
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                offer_kind: "AGENT_ENDPOINT".to_owned(),
                offer_ref: "endpoint-live-plan".to_owned(),
                compatible: true,
                readiness: "STARTABLE".to_owned(),
                constraints: serde_json::json!({}),
                observed_at: AT.to_owned(),
                expires_at: "2099-01-01T00:00:00.000000000Z".to_owned(),
            })
            .expect("runtime offer publishes");

        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(directory.path(), "runtime-local", "incarnation-local")
                .expect("isolation store"),
        );
        let preparation_journal = Arc::new(
            crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                directory.path(),
                "runtime-local",
            )
            .expect("journal"),
        );
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: Some(isolation_store.clone()),
            preparation_journal: Some(preparation_journal),
        });
        let mut prepare = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-plan/attempts/prepare-isolation")
            .header("idempotency-key", "idem-live-plan-prepare")
            .body(Body::empty())
            .expect("request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepared = router.oneshot(prepare).await.expect("prepare response");
        assert_eq!(prepared.status(), StatusCode::OK, "held prepare must attest");
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let attestation = isolation_store
            .find_current_for_task(&workspace_id, "task-live-plan", now_ms)
            .expect("find attestation")
            .expect("attestation persisted");

        let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
        let record = supervisor
            .dispatch_task_planning_turn(
                "incarnation-local",
                "principal-1",
                &workspace_id,
                "task-live-plan",
                1,
                "req-live-plan-drive",
                Some(attestation),
            )
            .await
            .expect("live planning drive stages a proposal");
        assert!(!record.steps.is_empty(), "planner returned steps");
        eprintln!("LIVE_PLAN_STAGED steps={} digest={}", record.steps.len(), record.proposal_digest);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let loaded = storage_sqlite::SqlitePendingPlanProposalStore::new(store.clone())
            .get_pending_plan_proposal(&workspace_id, "task-live-plan", now_ms)
            .expect("load staged")
            .expect("staged proposal present");
        assert_eq!(loaded.proposal_digest, record.proposal_digest);

        let accept_router = axum::Router::new()
            .route(
                "/v1/tasks/{task_id}/plan-revisions",
                axum::routing::post(submit_task_plan),
            )
            .with_state(crate::operator::ApiState {
                runtime_stop_sender: None,
                store: store.clone(),
                principal_id: "principal-1".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                local_incarnation_id: "incarnation-local".to_owned(),
                lifecycle_blockers: Vec::new(),
                runtime_identity: Arc::new(
                    storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                        .expect("test OS identity"),
                ),
                stream_admission: Arc::new(tokio::sync::Semaphore::new(2)),
                runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
                stream_shutdown: tokio::sync::watch::channel(false).1,
                supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
                connection_service: crate::operator::connection_service_for_store(&store),
                isolation_store: Some(isolation_store.clone()),
                preparation_journal: None,
                plan_proposal_store: None,
                file_write_handoff_park: None,
            });
        let accept_body = serde_json::json!({
            "task_spec_revision": record.task_spec_revision,
            "proposal_digest": record.proposal_digest,
            "steps": record.steps.iter().map(|s| serde_json::json!({
                "logical_key": s.logical_key,
                "title": s.title,
                "objective": s.objective,
                "depends_on_logical_keys": s.depends_on_logical_keys,
                "required_capabilities": s.required_capabilities,
                "acceptance_criteria": s.acceptance_criteria,
            })).collect::<Vec<_>>(),
            "reason_for_revision": null,
        });
        let mut accept = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-plan/plan-revisions")
            .header("x-workspace-id", HeaderValue::from_str(&workspace_id).expect("ws header"))
            .header("idempotency-key", "accept-live-plan-1")
            .header("if-match", "2")
            .header("content-type", "application/json")
            .body(Body::from(accept_body.to_string()))
            .expect("accept request");
        accept.extensions_mut().insert(AuthenticatedLocalPeer);
        let accepted = accept_router.oneshot(accept).await.expect("accept responds");
        let accept_status = accepted.status();
        let accept_bytes = axum::body::to_bytes(accepted.into_body(), 64 * 1024)
            .await
            .expect("accept body");
        assert_eq!(
            accept_status,
            StatusCode::CREATED,
            "live staged proposal must accept; body={}",
            String::from_utf8_lossy(&accept_bytes)
        );
    }

    /// Resume-tick leg without inference: producer parks a mediated file
    /// write, owner approval resolves it, and the Runtime tick executes the
    /// confined replace. Linux-root reopen path; not E2E-04 QUALIFIED.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn live_linux_attempt_resume_tick_executes_approved_write() {
        use crate::environment_isolation::RuntimeLocalIsolationStore;
        use crate::linux_environment_provider::{
            HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
        };
        use rusqlite::Connection;
        use sha2::{Digest, Sha256};
        use storage_core::{
            AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord, ApprovalActor, ApprovalStore as _,
            ApprovalDecision, EffectEvidenceStore as _, LocalAgentEndpointBindingInput,
            ResolveApprovalCommit, VerificationRunStore as _,
        };
        use storage_sqlite::{
            SqliteApprovalStore, SqliteCapabilityDispatchStore, SqliteEffectEvidenceStore,
            SqliteStepAttemptStore,
        };

        match held_scope_prerequisite_status() {
            HeldScopePrerequisiteStatus::Ready { .. } => {}
            HeldScopePrerequisiteStatus::Unavailable(reason) => {
                panic!("live resume requires Ready held scope: {reason}");
            }
        }
        const AT: &str = "2026-12-14T00:00:00.000000000Z";
        const ROOT_ID: &str = "wroot-live-resume";
        const EMPTY_SHA256: &str =
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let directory = tempfile::tempdir().expect("live resume fixture");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict live resume fixture");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-live-resume".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Live resume".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-resume-ws".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-resume".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");

        let exe = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .and_then(|home| {
                [
                    home.join("oc2032/node_modules/@opencode/cli-linux-x64/bin/opencode"),
                    home.join(".opencode/bin/opencode"),
                ]
                .into_iter()
                .find(|candidate| candidate.exists())
            })
            .or_else(crate::agents::resolve_opencode_executable)
            .expect("opencode executable on PATH");
        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-live-resume".to_owned(),
                    provider_key: "OPENCODE".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-live-resume".to_owned(),
                    agent_profile_id: "profile-live-resume".to_owned(),
                    protocol: "ACP".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("1".to_owned()),
                    capabilities: serde_json::json!({ "streaming": true }),
                }],
            )
            .expect("profile+endpoint");

        let capabilities = serde_json::json!([{
            "semantic_requirement": "workspace.file.replace",
            "operation_ids": ["workspace.file.replace"],
            "resource_scope": {
                "operation_ids": ["workspace.file.replace"],
                "resource_refs": [],
                "constraints": {
                    "workspace_root_id": ROOT_ID,
                    "target_relative_path": "haiku.txt",
                    "base_revision_digest": EMPTY_SHA256,
                    "max_bytes": 65536
                }
            }
        }]);
        let planned = serde_json::json!([{
            "logical_key": "write-haiku",
            "title": "Write haiku file",
            "objective": "Write a haiku about autumn leaves as the complete file content.",
            "depends_on_logical_keys": [],
            "required_capabilities": capabilities,
            "acceptance_criteria": [{
                "criterion_id": "haiku-written",
                "description": "haiku.txt contains a haiku",
                "mandatory": true,
                "required_evidence": "VERIFIED"
            }]
        }]);
        let planned_json = serde_json::to_string(&planned).expect("plan json");
        let capabilities_json = serde_json::to_string(&capabilities).expect("capabilities json");
        let acceptance_json =
            serde_json::to_string(&planned[0]["acceptance_criteria"]).expect("acceptance json");
        {
            let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
            connection.pragma_update(None, "foreign_keys", false).expect("relax fk");
            connection
                .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
                .expect("relax preview");
            connection.execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES('rwb-live-resume','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-live-resume','{workspace_id}','profile-live-resume','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version) VALUES ('task-live-resume','{workspace_id}',1,1,'READY','binding-live-resume','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-live-resume','{workspace_id}',1,'[]','Write a haiku file.','[]','[]','[]','[]','[{{\"criterion_id\":\"haiku-written\",\"description\":\"haiku.txt contains a haiku\",\"mandatory\":true,\"required_evidence\":\"VERIFIED\"}}]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id) VALUES('planner-live-resume','{workspace_id}','TASK_PLANNING','task-live-resume',1,NULL,'binding-live-resume','endpoint-live-resume','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1,NULL);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-live-resume',1,1,'planner-live-resume',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-live-resume','task-live-resume',1,'write-haiku','Write haiku file','Write a haiku about autumn leaves as the complete file content.','[]','{capabilities_json}','{acceptance_json}','READY',NULL,'{AT}','{AT}',1);"
            )).expect("seed resume fixture");
        }
        store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: "endpoint-live-resume".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                endpoint_ref: exe.display().to_string(),
                observed_at: AT.to_owned(),
                expires_at: Some("2099-01-01T00:00:00.000000000Z".to_owned()),
            })
            .expect("endpoint binding");

        let workdir = directory.path().join("workdir");
        std::fs::create_dir_all(&workdir).expect("workdir");
        std::fs::write(workdir.join("haiku.txt"), b"").expect("empty base target");
        let opened = crate::local_filesystem::open_selected_directory(&workdir).expect("open workdir");
        opened.revalidate().expect("revalidate workdir");
        let identity = opened.identity();
        let runtime_identity = storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
            .expect("test identity");
        let (identity_digest, file_identity) = identity.keyed_projection(&runtime_identity);
        let recorded_at = "2026-12-14T00:00:00.000000000Z".to_owned();
        let file_identity_binding = identity.binding_record(
            "loc-live-resume".to_owned(),
            "runtime-local".to_owned(),
            "incarnation-local".to_owned(),
            recorded_at.clone(),
        );
        domain_workspace::WorkspaceRootService::new(store.clone())
            .add_root(domain_workspace::AddWorkspaceRoot {
                workspace_id: workspace_id.clone(),
                expected_workspace_version: 1,
                principal_id: "principal-1".to_owned(),
                request_id: "req-live-resume-root".to_owned(),
                resource_id: "res-live-resume".to_owned(),
                identity_digest,
                file_identity,
                location_id: "loc-live-resume".to_owned(),
                locator_ref_id: "lr-live-resume".to_owned(),
                workspace_root_id: ROOT_ID.to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                private_locator: opened.private_locator().to_owned(),
                file_identity_binding,
                display_name: opened.display_name().to_owned(),
                watch_policy: "METADATA".to_owned(),
                replication_policy: "NONE".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-resume-root".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-resume-root".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace root");

        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(directory.path(), "runtime-local", "incarnation-local")
                .expect("isolation store"),
        );
        let preparation_journal = Arc::new(
            crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                directory.path(),
                "runtime-local",
            )
            .expect("journal"),
        );
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: Some(isolation_store.clone()),
            preparation_journal: Some(preparation_journal),
        });
        let mut prepare = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-resume/attempts/prepare-isolation")
            .header("idempotency-key", "idem-live-resume-prepare")
            .body(Body::empty())
            .expect("request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepared = router.clone().oneshot(prepare).await.expect("prepare response");
        assert_eq!(prepared.status(), StatusCode::OK, "held prepare must attest");
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let attestation = isolation_store
            .find_current_for_task(&workspace_id, "task-live-resume", now_ms)
            .expect("find attestation")
            .expect("attestation persisted");

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-resume/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-live-resume-admit")
            .header("if-match", "1")
            .body(Body::from(r#"{"plan_revision":1,"step_id":"step-live-resume"}"#))
            .expect("admit request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admitted = router.oneshot(admit).await.expect("admit responds");
        let admit_status = admitted.status();
        let admit_bytes = axum::body::to_bytes(admitted.into_body(), 64 * 1024)
            .await
            .expect("admit body");
        assert_eq!(
            admit_status,
            StatusCode::CREATED,
            "live admit must create Attempt; body={}",
            String::from_utf8_lossy(&admit_bytes)
        );
        let admit_payload: serde_json::Value = serde_json::from_slice(&admit_bytes).expect("admit json");
        let attempt_id = admit_payload["attempt"]["attempt_id"].as_str().expect("attempt id").to_owned();
        let session_id = admit_payload["attempt"]["agent_session_id"].as_str().expect("session id").to_owned();
        let attempt_version = admit_payload["attempt"]["version"].as_u64().expect("attempt version");
        let _ = attestation;

        // Producer half (no inference): candidate + grant + ensure/create + park.
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| AT.to_owned());
        let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let candidate_bytes = b"autumn leaves drift down\ncrisp air whispers through bare branches\ngolden earth sleeps\n".to_vec();
        let base_revision_digest = EMPTY_SHA256.to_owned();
        let plan_action_digest = {
            let canonical = serde_json_canonicalizer::to_vec(&serde_json::json!({
                "workspace_id": workspace_id,
                "task_id": "task-live-resume",
                "plan_revision": 1,
                "step_id": "step-live-resume",
                "operation": "workspace.file.replace",
                "workspace_root_id": ROOT_ID,
                "target_relative_path": "haiku.txt",
                "base_revision_digest": base_revision_digest,
                "max_bytes": candidate_bytes.len() as u64,
            }))
            .expect("canonical plan action");
            digest_hex(&canonical)
        };
        let capture = crate::task_file_proposal::CandidateCapture {
            attempt_id: attempt_id.clone(),
            bytes: candidate_bytes.clone(),
        };
        let committed_resource = crate::task_file_proposal::commit_attempt_candidate_resource(
            &store,
            &workspace_id,
            "principal-1",
            "runtime-local",
            &attempt_id,
            "res-live-resume-candidate",
            "rev-live-resume-candidate",
            "req-live-resume-candidate",
            "haiku.txt",
            &capture,
            &now,
        )
        .expect("candidate resource");
        let request = crate::task_file_proposal::FileProposalRequest {
            admitted_attempt_id: attempt_id.clone(),
            workspace_id: workspace_id.clone(),
            workspace_root_id: ROOT_ID.to_owned(),
            target_relative_path: "haiku.txt".to_owned(),
            base_revision_digest: base_revision_digest.clone(),
            plan_action_digest,
            content_resource_id: committed_resource.resource_id.clone(),
            content_revision_id: committed_resource.revision_id.clone(),
            capture: capture.clone(),
        };
        let lease = {
            let attempts_pre = SqliteStepAttemptStore::new(store.clone());
            let attempt_pre = attempts_pre
                .get_step_attempt(&workspace_id, "task-live-resume", &attempt_id)
                .expect("load attempt")
                .expect("attempt present");
            attempts_pre
                .get_execution_lease(&workspace_id, "task-live-resume", attempt_pre.execution_lease_id.as_deref().expect("lease id"))
                .expect("load lease")
                .expect("lease present")
        };
        let grants = SqliteApprovalStore::new(store.clone());
        let grant = crate::task_attempt_service::issue_file_write_grant(
            &grants,
            &request,
            "step-live-resume",
            &crate::task_attempt_service::FileWriteGrantIssueIds {
                request_id: "req-live-resume-grant".to_owned(),
                capability_grant_id: "grant-live-resume".to_owned(),
                event_id: "ev-live-resume-grant".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                expires_at: lease.expires_at.clone(),
                recorded_at: now.clone(),
            },
        )
        .expect("grant issue");
        let capability_grant_id = grant.grant.capability_grant_id.clone();

        let dispatch_store = SqliteCapabilityDispatchStore::new(store.clone());
        let request_digest = digest_hex(
            serde_json_canonicalizer::to_vec(&serde_json::json!({
                "operation": "workspace.file.replace",
                "invocation_id": "invocation-live-resume",
                "activation_id": "activation-live-resume",
                "attempt_id": attempt_id,
                "task_id": "task-live-resume",
            }))
            .expect("canonical request digest")
            .as_slice(),
        );
        let cap_activation = crate::task_attempt_service::ensure_core_file_replace_activation(
            &dispatch_store,
            storage_core::EnsureCoreBuiltinAttemptActivationCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                request_id: "req-live-resume-ensure".to_owned(),
                activation_id: "activation-live-resume".to_owned(),
                task_id: "task-live-resume".to_owned(),
                attempt_id: attempt_id.clone(),
                capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
                recorded_at: now.clone(),
            },
        )
        .expect("ensure activation");
        let invocation = crate::task_attempt_service::create_attempt_file_write_invocation(
            &dispatch_store,
            storage_core::CreateAttemptCapabilityInvocationCommit {
                workspace_id: workspace_id.clone(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                request_id: "req-live-resume-create".to_owned(),
                invocation_id: "invocation-live-resume".to_owned(),
                capability_grant_id: capability_grant_id.clone(),
                task_id: "task-live-resume".to_owned(),
                attempt_id: attempt_id.clone(),
                capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
                operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                request_digest: request_digest.clone(),
                execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                event: storage_core::CapabilityInvocationEventContext {
                    event_id: "ev-live-resume-inv".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    origin_runtime_incarnation_id: "incarnation-local".to_owned(),
                    hlc_timestamp: now.clone(),
                    correlation_id: "corr-live-resume".to_owned(),
                    causation_id: None,
                    recorded_at: now.clone(),
                },
            },
        )
        .expect("create invocation");

        let attempts_store = SqliteStepAttemptStore::new(store.clone());
        let attempt_now = attempts_store
            .get_step_attempt(&workspace_id, "task-live-resume", &attempt_id)
            .expect("reload attempt")
            .expect("attempt present");
        let _ = attempt_now;
        let load_pre = crate::task_attempt_service::AttemptFileWriteLivePinLoad {
            workspace_id: workspace_id.clone(),
            task_id: "task-live-resume".to_owned(),
            attempt_id: attempt_id.clone(),
            agent_session_id: session_id.clone(),
            capability_grant_id: capability_grant_id.clone(),
            invocation_id: String::new(),
            activation_id: String::new(),
            workspace_owner_principal_id: "principal-1".to_owned(),
            agent_principal_id: "agent:binding-live-resume".to_owned(),
            workspace_policy_digest: digest_hex(format!("workspace-policy:{workspace_id}").as_bytes()),
            capability_manifest_digest: storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST.to_owned(),
            activation_manifest_digest: digest_hex(
                serde_json_canonicalizer::to_vec(&crate::task_attempt_service::core_file_replace_capability_ref())
                    .unwrap_or_default()
                    .as_slice(),
            ),
            input_digest: request_digest.clone(),
            task_spec_revision_digest: digest_hex(
                format!("task-spec:task-live-resume:1").as_bytes(),
            ),
        };
        let load = crate::task_attempt_service::attempt_file_write_live_pin_load_with_invocation(
            load_pre,
            &cap_activation,
            &invocation,
        )
        .expect("complete pin load");

        let policy_version = crate::trust::PolicyEngine::core_v1().version().expect("policy version");
        let trust_policy = crate::task_attempt_service::FileWriteTrustPolicyBinding {
            decision: "REQUIRE_APPROVAL".to_owned(),
            reason_code: "APPROVAL_REQUIRED".to_owned(),
            policy_id: policy_version.policy_id.clone(),
            policy_revision: policy_version.revision,
            policy_content_digest: policy_version.content_digest.clone(),
            request_digest: request_digest.clone(),
        };
        let propose_ids = crate::task_attempt_service::FileWriteProposeEffectIds {
            request_id: "req-live-resume-propose".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            fence: storage_core::EffectFenceBinding {
                lease_id: lease.lease_id.clone(),
                epoch: lease.epoch,
                fencing_token_digest: lease.fencing_token_digest.clone(),
            },
            event_id: "ev-live-resume-propose".to_owned(),
            correlation_id: "corr-live-resume".to_owned(),
            recorded_at: now.clone(),
            hlc_timestamp: format!("{now}#0@runtime-local"),
        };
        let dispatch_ids = crate::task_attempt_service::FileWriteDispatchCommitIds {
            request_id: "req-live-resume-dispatch".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            invocation_id: "invocation-live-resume".to_owned(),
            expected_invocation_version: 1,
            effect_id: "effect-live-resume".to_owned(),
            expected_effect_version: 1,
            approval_id: "approval-live-resume".to_owned(),
            approval_use_id: "use-live-resume".to_owned(),
            capability_grant_id: capability_grant_id.clone(),
            activation_id: "activation-live-resume".to_owned(),
            correlation_id: "corr-live-resume".to_owned(),
            recorded_at: now.clone(),
            invocation_event_id: "ev-live-resume-invd".to_owned(),
            effect_event_id: "ev-live-resume-eff".to_owned(),
            approval_use_event_id: "ev-live-resume-use".to_owned(),
        };
        let digests = crate::task_attempt_service::build_mediated_file_write_candidate_digests(
            &request,
            "task-live-resume",
            &trust_policy,
            &propose_ids,
            &dispatch_ids,
        )
        .expect("mediated digests");
        let envelope = crate::trust::ApprovalRequestEnvelope {
            approval_id: "approval-live-resume".to_owned(),
            request_id: "req-live-resume-approval".to_owned(),
            event_id: "ev-live-resume-appr".to_owned(),
            hlc_timestamp: now.clone(),
            correlation_id: "corr-live-resume".to_owned(),
            causation_id: None,
            requested_at: now.clone(),
        };
        let confined = {
            use rustix::fs::{Mode, OFlags, open};
            let handle = open(
                &workdir,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .expect("open root");
            let root =
                local_environment_staging::WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
                    .expect("verified root");
            local_environment_staging::WorkspaceConfinedPath::new(root, "haiku.txt", "effect-live-resume")
                .expect("confined")
        };
        let base = local_environment_staging::ContentDigest::from_sha256_bytes(
            Sha256::digest(b"").into(),
        );
        let park =
            Arc::new(crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new());
        let approval_store = SqliteApprovalStore::new(store.clone());
        let effect_store = SqliteEffectEvidenceStore::new(store.clone());
        let policy_engine = crate::trust::PolicyEngine::core_v1();
        let (pending, progress) =
            crate::task_attempt_service::request_poll_and_park_approved_file_write_from_live_stores(
                park.as_ref(),
                &store,
                &attempts_store,
                &grants,
                &approval_store,
                &effect_store,
                &dispatch_store,
                &policy_engine,
                &load,
                &digests.effect_target,
                &digests.effect_id,
                envelope,
                "principal-1",
                &digests.scope_digest,
                time::OffsetDateTime::now_utc(),
                digests.propose,
                digests.admit,
                &confined,
                &base,
                &digests.content,
            )
            .expect("request+poll+park");
        assert_eq!(pending.status, "PENDING");
        assert!(progress.is_none());
        assert_eq!(std::fs::read(workdir.join("haiku.txt")).expect("base read"), b"", "no write before approval");
        eprintln!("LIVE_RESUME_PARKED approval={}", pending.approval_id);

        // Owner approval through the Trust store, then the Runtime tick.
        let resolved = approval_store
            .resolve_approval(ResolveApprovalCommit {
                workspace_id: workspace_id.clone(),
                actor: ApprovalActor {
                    principal_id: "principal-1".to_owned(),
                    principal_kind: "USER".to_owned(),
                    owner_principal_id: "principal-1".to_owned(),
                    assurance_level: "LOCAL_STRONG".to_owned(),
                },
                request_id: "req-live-resume-resolve".to_owned(),
                approval_id: pending.approval_id.clone(),
                expected_version: pending.version,
                decision: ApprovalDecision::Approve,
                confirmation_digest: None,
                event: storage_core::EventDraft {
                    event_id: "ev-live-resume-resolved".to_owned(),
                    workspace_id: workspace_id.clone(),
                    entity_type: "approval".to_owned(),
                    entity_id: pending.approval_id.clone(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    entity_revision: pending.version.saturating_add(1),
                    hlc_timestamp: now.clone(),
                    correlation_id: "corr-live-resume".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "approval.resolved.v1".to_owned(),
                    payload: serde_json::json!({}),
                    recorded_at: now.clone(),
                },
            })
            .expect("resolve approval");
        assert_eq!(resolved.approval.status, "APPROVED");

        let state = ApiState {
                runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: None,
            preparation_journal: None,
            plan_proposal_store: None,
            file_write_handoff_park: Some(park.clone()),
        };
        resume_parked_file_write_handoffs(&state);

        let written = std::fs::read(workdir.join("haiku.txt")).expect("mediated write landed");
        assert_eq!(written, candidate_bytes);
        assert!(
            park.pending_approval_ids().expect("pending ids").is_empty(),
            "park row consumed after execution"
        );
        let effect = effect_store
            .get_effect(&workspace_id, "effect-live-resume")
            .expect("load effect")
            .expect("effect present");
        eprintln!("LIVE_RESUME_EXECUTED effect_state={:?}", effect.state);
        assert_eq!(effect.state, domain_effects::EffectState::Verified);

        // The tick completed the Attempt, entered VERIFYING, and settled
        // the criterion run: effect Verified, run Passed, task VERIFYING.
        let verified_effect = effect_store
            .get_effect(&workspace_id, "effect-live-resume")
            .expect("reload effect")
            .expect("effect present");
        assert_eq!(verified_effect.state, domain_effects::EffectState::Verified);
        let task_after = store
            .get_task(&workspace_id, "task-live-resume")
            .expect("reload task")
            .expect("task present");
        assert_eq!(task_after.task.status, "COMPLETED");
        let runs = store
            .list_verification_runs("principal-1", &workspace_id, "task-live-resume", None, None, 50)
            .expect("list verification runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, domain_effects::VerificationRunStatus::Passed);
        eprintln!("LIVE_RESUME_VERIFIED effect_state=Verified run={}", runs[0].verification_run_id);
    }
    /// Live-only: admitted Attempt executes one step through the supervisor
    /// arm; the mediated file write must park PENDING_APPROVAL (no workspace
    /// write yet). Requires Ready held Bubblewrap, pinned OpenCode 2.0.32
    /// Linux binary, and `LITECOWORK_OPENCODE_MODEL`. Not E2E-04 QUALIFIED.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn live_linux_attempt_execution_parks_approval() {
        use crate::environment_isolation::RuntimeLocalIsolationStore;
        use crate::linux_environment_provider::{
            HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
        };
        use rusqlite::Connection;
        use storage_core::{
            AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord,
            LocalAgentEndpointBindingInput,
        };

        match held_scope_prerequisite_status() {
            HeldScopePrerequisiteStatus::Ready { .. } => {}
            HeldScopePrerequisiteStatus::Unavailable(reason) => {
                panic!("live attempt execution requires Ready held scope: {reason}");
            }
        }
        const AT: &str = "2026-12-14T00:00:00.000000000Z";
        const ROOT_ID: &str = "wroot-live-exec";
        const EMPTY_SHA256: &str =
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let directory = tempfile::tempdir().expect("live execution fixture");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict live execution fixture");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-live-exec".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Live execution".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-exec-ws".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-exec".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");

        let exe = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .and_then(|home| {
                [
                    home.join("oc2032/node_modules/@opencode/cli-linux-x64/bin/opencode"),
                    home.join(".opencode/bin/opencode"),
                ]
                .into_iter()
                .find(|candidate| candidate.exists())
            })
            .or_else(crate::agents::resolve_opencode_executable)
            .expect("opencode executable on PATH");
        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-live-exec".to_owned(),
                    provider_key: "OPENCODE".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-live-exec".to_owned(),
                    agent_profile_id: "profile-live-exec".to_owned(),
                    protocol: "ACP".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("1".to_owned()),
                    capabilities: serde_json::json!({ "streaming": true }),
                }],
            )
            .expect("profile+endpoint");

        let capabilities = serde_json::json!([{
            "semantic_requirement": "workspace.file.replace",
            "operation_ids": ["workspace.file.replace"],
            "resource_scope": {
                "operation_ids": ["workspace.file.replace"],
                "resource_refs": [],
                "constraints": {
                    "workspace_root_id": ROOT_ID,
                    "target_relative_path": "haiku.txt",
                    "base_revision_digest": EMPTY_SHA256,
                    "max_bytes": 65536
                }
            }
        }]);
        let planned = serde_json::json!([{
            "logical_key": "write-haiku",
            "title": "Write haiku file",
            "objective": "Write a haiku about autumn leaves as the complete file content.",
            "depends_on_logical_keys": [],
            "required_capabilities": capabilities,
            "acceptance_criteria": [{
                "criterion_id": "haiku-written",
                "description": "haiku.txt contains a haiku",
                "mandatory": true,
                "required_evidence": "VERIFIED"
            }]
        }]);
        let planned_json = serde_json::to_string(&planned).expect("plan json");
        let capabilities_json = serde_json::to_string(&capabilities).expect("capabilities json");
        let acceptance_json = serde_json::to_string(&planned[0]["acceptance_criteria"]).expect("acceptance json");
        {
            let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
            connection.pragma_update(None, "foreign_keys", false).expect("relax fk");
            connection.execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;").expect("relax preview");
            connection.execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES('rwb-live-exec','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES('binding-live-exec','{workspace_id}','profile-live-exec','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version) VALUES ('task-live-exec','{workspace_id}',1,1,'READY','binding-live-exec','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-live-exec','{workspace_id}',1,'[]','Write a haiku file.','[]','[]','[]','[]','[{{\"criterion_id\":\"haiku-written\",\"description\":\"haiku.txt contains a haiku\",\"mandatory\":true,\"required_evidence\":\"VERIFIED\"}}]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id) VALUES('planner-live-exec','{workspace_id}','TASK_PLANNING','task-live-exec',1,NULL,'binding-live-exec','endpoint-live-exec','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1,NULL);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-live-exec',1,1,'planner-live-exec',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-live-exec','task-live-exec',1,'write-haiku','Write haiku file','Write a haiku about autumn leaves as the complete file content.','[]','{capabilities_json}','{acceptance_json}','READY',NULL,'{AT}','{AT}',1);"
            )).expect("seed execution fixture");
        }
        store
            .register_local_endpoint_binding(LocalAgentEndpointBindingInput {
                endpoint_id: "endpoint-live-exec".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                endpoint_ref: exe.display().to_string(),
                observed_at: AT.to_owned(),
                expires_at: Some("2099-01-01T00:00:00.000000000Z".to_owned()),
            })
            .expect("endpoint binding");

        let workdir = directory.path().join("workdir");
        std::fs::create_dir_all(&workdir).expect("workdir");
        std::fs::write(workdir.join("haiku.txt"), b"").expect("empty base target");
        let opened = crate::local_filesystem::open_selected_directory(&workdir).expect("open workdir");
        opened.revalidate().expect("revalidate workdir");
        let identity = opened.identity();
        let runtime_identity = storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
            .expect("test identity");
        let (identity_digest, file_identity) = identity.keyed_projection(&runtime_identity);
        let recorded_at = "2026-12-14T00:00:00.000000000Z".to_owned();
        let file_identity_binding = identity.binding_record(
            "loc-live-exec".to_owned(),
            "runtime-local".to_owned(),
            "incarnation-local".to_owned(),
            recorded_at.clone(),
        );
        domain_workspace::WorkspaceRootService::new(store.clone())
            .add_root(domain_workspace::AddWorkspaceRoot {
                workspace_id: workspace_id.clone(),
                expected_workspace_version: 1,
                principal_id: "principal-1".to_owned(),
                request_id: "req-live-exec-root".to_owned(),
                resource_id: "res-live-exec".to_owned(),
                identity_digest,
                file_identity,
                location_id: "loc-live-exec".to_owned(),
                locator_ref_id: "lr-live-exec".to_owned(),
                workspace_root_id: ROOT_ID.to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                private_locator: opened.private_locator().to_owned(),
                file_identity_binding,
                display_name: opened.display_name().to_owned(),
                watch_policy: "METADATA".to_owned(),
                replication_policy: "NONE".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-exec-root".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-exec-root".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace root");

        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(directory.path(), "runtime-local", "incarnation-local")
                .expect("isolation store"),
        );
        let preparation_journal = Arc::new(
            crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                directory.path(),
                "runtime-local",
            )
            .expect("journal"),
        );
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: Some(isolation_store.clone()),
            preparation_journal: Some(preparation_journal),
        });
        let mut prepare = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-exec/attempts/prepare-isolation")
            .header("idempotency-key", "idem-live-exec-prepare")
            .body(Body::empty())
            .expect("request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepared = router.clone().oneshot(prepare).await.expect("prepare response");
        let prepared_status = prepared.status();
        let prepared_body = axum::body::to_bytes(prepared.into_body(), 64 * 1024).await.expect("prepare body");
        assert_eq!(prepared_status, StatusCode::OK, "held prepare must attest; body={}", String::from_utf8_lossy(&prepared_body));
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let attestation = isolation_store
            .find_current_for_task(&workspace_id, "task-live-exec", now_ms)
            .expect("find attestation")
            .expect("attestation persisted");

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-exec/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-live-exec-admit")
            .header("if-match", "1")
            .body(Body::from(r#"{"plan_revision":1,"step_id":"step-live-exec"}"#))
            .expect("admit request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admitted = router.oneshot(admit).await.expect("admit responds");
        let admit_status = admitted.status();
        let admit_bytes = axum::body::to_bytes(admitted.into_body(), 64 * 1024)
            .await
            .expect("admit body");
        assert_eq!(
            admit_status,
            StatusCode::CREATED,
            "live admit must create Attempt; body={}",
            String::from_utf8_lossy(&admit_bytes)
        );
        let admit_payload: serde_json::Value =
            serde_json::from_slice(&admit_bytes).expect("admit json");
        let attempt_id = admit_payload["attempt"]["attempt_id"]
            .as_str()
            .expect("attempt id")
            .to_owned();
        let session_id = admit_payload["attempt"]["agent_session_id"]
            .as_str()
            .expect("session id")
            .to_owned();
        let attempt_version = admit_payload["attempt"]["version"]
            .as_u64()
            .expect("attempt version");

        let park = Arc::new(crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark::new());
        let supervisor = crate::operator::test_supervisor(&store, "runtime-local");
        let outcome = supervisor
            .dispatch_attempt_execution_turn(
                "incarnation-local",
                "principal-1",
                &workspace_id,
                "task-live-exec",
                &attempt_id,
                &session_id,
                attempt_version,
                ROOT_ID,
                "haiku.txt",
                "req-live-exec-drive",
                Some(attestation),
                Some(park.clone()),
            )
            .await
            .expect("live attempt execution parks approval");
        assert!(!outcome.executed_now, "write must park pending approval first");
        assert!(!outcome.approval_id.is_empty());
        eprintln!(
            "LIVE_EXEC_PARKED approval={} effect={}",
            outcome.approval_id, outcome.effect_id
        );
        assert_eq!(std::fs::read(workdir.join("haiku.txt")).expect("base read"), b"", "mediated write must not touch the workspace before approval");

        // Approve and let the Runtime tick execute the mediated replace,
        // complete the Attempt, and settle verification to Task COMPLETED.
        let resolve_now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| AT.to_owned());
        let approval_store = storage_sqlite::SqliteApprovalStore::new(store.clone());
        {
            use storage_core::ApprovalStore as _;
            approval_store
                .resolve_approval(storage_core::ResolveApprovalCommit {
                    workspace_id: workspace_id.clone(),
                    actor: storage_core::ApprovalActor {
                        principal_id: "principal-1".to_owned(),
                        principal_kind: "USER".to_owned(),
                        owner_principal_id: "principal-1".to_owned(),
                        assurance_level: "LOCAL_STRONG".to_owned(),
                    },
                    request_id: "req-live-exec-resolve".to_owned(),
                    approval_id: outcome.approval_id.clone(),
                    expected_version: 1,
                    decision: storage_core::ApprovalDecision::Approve,
                    confirmation_digest: None,
                    event: storage_core::EventDraft {
                        event_id: "ev-live-exec-resolved".to_owned(),
                        workspace_id: workspace_id.clone(),
                        entity_type: "approval".to_owned(),
                        entity_id: outcome.approval_id.clone(),
                        origin_runtime_id: "runtime-local".to_owned(),
                        entity_revision: 2,
                        hlc_timestamp: resolve_now.clone(),
                        correlation_id: "corr-live-exec".to_owned(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "approval.resolved.v1".to_owned(),
                        payload: serde_json::json!({}),
                        recorded_at: resolve_now.clone(),
                    },
                })
                .expect("resolve approval");
        }
        let tick_state = ApiState {
                runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: None,
            preparation_journal: None,
            plan_proposal_store: None,
            file_write_handoff_park: Some(park.clone()),
        };
        resume_parked_file_write_handoffs(&tick_state);
        let written = std::fs::read(workdir.join("haiku.txt")).expect("mediated write landed");
        assert!(!written.is_empty(), "live candidate content landed");
        let effect_store = storage_sqlite::SqliteEffectEvidenceStore::new(store.clone());
        let effect = storage_core::EffectEvidenceStore::get_effect(
            &effect_store,
            &workspace_id,
            &outcome.effect_id,
        )
        .expect("reload effect")
        .expect("effect present");
        assert_eq!(effect.state, domain_effects::EffectState::Verified);
        let task_after = storage_core::TaskStore::get_task(&store, &workspace_id, "task-live-exec")
            .expect("reload task")
            .expect("task present");
        assert_eq!(task_after.task.status, "COMPLETED");
        eprintln!("LIVE_EXEC_COMPLETED effect=Verified task=COMPLETED");
    }
    /// Live prepare→admit on Ready held Bubblewrap: Operator prepare attests, then
    /// admit reuses the prepared ATTEMPT_PRIVATE Attempt/Environment with a catalog
    /// lead endpoint. Not packaged E2E-04 QUALIFIED.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn attempt_prepare_then_admit_live_held_bubblewrap() {
        use crate::environment_isolation::RuntimeLocalIsolationStore;
        use crate::linux_environment_provider::{
            HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
        };
        use rusqlite::Connection;
        use storage_core::{AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord};

        match held_scope_prerequisite_status() {
            HeldScopePrerequisiteStatus::Ready { .. } => {}
            HeldScopePrerequisiteStatus::Unavailable(reason) => {
                panic!("live prepare→admit requires Ready held scope on this host: {reason}");
            }
        }

        const AT: &str = "2026-12-04T12:00:00.000000000Z";
        let directory = tempfile::tempdir().expect("live prepare→admit fixture");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict live prepare→admit fixture directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-live-admit".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Live prepare admit".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-admit".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "correlation-live-admit".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");

        let planned = serde_json::json!([{
            "logical_key": "work",
            "title": "Work",
            "objective": "Do work",
            "depends_on_logical_keys": [],
            "required_capabilities": [],
            "acceptance_criteria": [],
        }]);
        let planned_json = serde_json::to_string(&planned).expect("plan json");
        {
            let connection = Connection::open(directory.path().join("state.sqlite3"))
                .expect("open live prepare→admit fixture db");
            connection
                .pragma_update(None, "foreign_keys", false)
                .expect("relax fk");
            connection
                .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
                .expect("relax preview");
            connection
                .execute_batch(&format!(
                    "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                     VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
                     INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                     VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
                     INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                     VALUES('rwb-live-admit','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                     INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                     VALUES('binding-live-admit','{workspace_id}','profile-live-admit','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
                     INSERT INTO tasks(
                        task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,
                        blocking_conditions_json,priority,created_by_json,created_at,updated_at,version
                     ) VALUES (
                        'task-live-admit','{workspace_id}',1,1,'READY','binding-live-admit',
                        '[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}',
                        '{AT}','{AT}',1
                     );
                     INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                     VALUES('task-live-admit','{workspace_id}',1,'[]','Live admit','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                     INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                     VALUES('planner-live-admit','{workspace_id}','TASK_PLANNING','task-live-admit',1,NULL,'binding-live-admit','endpoint-live-admit','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1);
                     INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                     VALUES('task-live-admit',1,1,'planner-live-admit',NULL,'{planned_json}','{AT}');
                     INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                     VALUES('step-live-admit','task-live-admit',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);"
                ))
                .expect("seed live prepare→admit Task catalog");
        }

        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-live-admit".to_owned(),
                    provider_key: "opencode".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-live-admit".to_owned(),
                    agent_profile_id: "profile-live-admit".to_owned(),
                    protocol: "ACP".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("1".to_owned()),
                    capabilities: serde_json::json!({ "streaming": true }),
                }],
            )
            .expect("profile+endpoint");

        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(
                directory.path(),
                "runtime-local",
                "incarnation-local",
            )
            .expect("isolation store"),
        );
        let preparation_journal = Arc::new(
            crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                directory.path(),
                "runtime-local",
            )
            .expect("journal"),
        );
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: Some(isolation_store),
            preparation_journal: Some(preparation_journal),
        });

        let mut prepare = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-admit/attempts/prepare-isolation")
            .header("idempotency-key", "idem-live-admit-prepare-1")
            .body(Body::empty())
            .expect("prepare request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepare = router.clone().oneshot(prepare).await.expect("prepare");
        let prepare_status = prepare.status();
        let prepare_body = axum::body::to_bytes(prepare.into_body(), 64 * 1024)
            .await
            .expect("prepare body");
        let prepare_payload: serde_json::Value =
            serde_json::from_slice(&prepare_body).expect("prepare json");
        assert_eq!(
            prepare_status,
            StatusCode::OK,
            "live prepare must attest before admit; body={prepare_payload}"
        );
        let prepared_attempt_id = prepare_payload["attempt_id"]
            .as_str()
            .expect("prepare attempt_id")
            .to_owned();
        let prepared_environment_id = prepare_payload["environment_id"]
            .as_str()
            .expect("prepare environment_id")
            .to_owned();
        assert_eq!(
            prepare_payload["filesystem_enforcement"].as_str(),
            Some("ENFORCED")
        );
        assert_eq!(
            prepare_payload["process_tree_enforcement"].as_str(),
            Some("ENFORCED")
        );
        let network = prepare_payload["network_enforcement"].as_str();
        let resources = prepare_payload["resource_limit_enforcement"].as_str();
        assert!(
            matches!(network, Some("ENFORCED") | Some("UNKNOWN")),
            "network_enforcement honest ENFORCED|UNKNOWN, got {network:?}"
        );
        assert!(
            matches!(resources, Some("ENFORCED") | Some("UNKNOWN")),
            "resource_limit_enforcement honest ENFORCED|UNKNOWN, got {resources:?}"
        );
        // Admit evaluates IsolationAttestation fail-closed: every dimension must be
        // ENFORCED. WSL often leaves network UNKNOWN — that is a host gate, not a
        // false QUALIFIED skip. Journal→admit recovery is still exercised when all
        // dimensions are ENFORCED.
        if network != Some("ENFORCED") || resources != Some("ENFORCED") {
            eprintln!(
                "LIVE_ADMIT_HOST_GATED prepare_ok filesystem=ENFORCED process=ENFORCED network={network:?} resources={resources:?} attempt={prepared_attempt_id} environment={prepared_environment_id}"
            );
            return;
        }

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-live-admit/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-live-admit-1")
            .header("if-match", "1")
            .body(Body::from(
                r#"{"plan_revision":1,"step_id":"step-live-admit"}"#,
            ))
            .expect("admit request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admit = router.oneshot(admit).await.expect("admit");
        let admit_status = admit.status();
        assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");
        let admit_body = axum::body::to_bytes(admit.into_body(), 64 * 1024)
            .await
            .expect("admit body");
        let admit_payload: serde_json::Value =
            serde_json::from_slice(&admit_body).expect("admit json");
        assert_eq!(
            admit_status,
            StatusCode::CREATED,
            "live admit after prepare must create Attempt; body={admit_payload}"
        );
        eprintln!(
            "LIVE_ADMIT_CREATED prepare_ok filesystem=ENFORCED process=ENFORCED network={network:?} resources={resources:?} attempt={prepared_attempt_id} environment={prepared_environment_id}"
        );
        assert_eq!(
            admit_payload["attempt"]["attempt_id"].as_str(),
            Some(prepared_attempt_id.as_str()),
            "admit must reuse prepared Attempt id"
        );
        assert_eq!(
            admit_payload["attempt"]["environment_id"].as_str(),
            Some(prepared_environment_id.as_str()),
            "admit must reuse prepared Environment id"
        );
        let session_id = admit_payload["attempt"]["agent_session_id"]
            .as_str()
            .expect("ACTIVE AgentSession id");
        assert_eq!(
            admit_payload["attempt"]["status"].as_str(),
            Some("RUNNING"),
            "live admit response Attempt must be RUNNING after post-admit activation"
        );
        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let (session_status, endpoint_id): (String, String) = connection
            .query_row(
                "SELECT status, endpoint_id FROM agent_sessions WHERE agent_session_id = ?1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("session row");
        assert_eq!(session_status, "ACTIVE");
        assert_eq!(endpoint_id, "endpoint-live-admit");
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id = ?1",
                [prepared_attempt_id.as_str()],
                |row| row.get(0),
            )
            .expect("attempt row");
        assert_eq!(attempt_status, "RUNNING");
    }

    #[tokio::test]
    async fn prepare_isolation_503_does_not_invent_attestation_for_admit() {
        // Hosts without held Bubblewrap (or without journal/attestation stores in
        // fixtures) must 503 prepare without inventing IsolationAttestation that
        // would unlock admit.
        let (router, _directory, workspace_id) = test_router();
        let mut prepare = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/attempts/prepare-isolation")
            .header("idempotency-key", "idem-prepare-no-invent")
            .body(Body::empty())
            .expect("request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepare = router.clone().oneshot(prepare).await.expect("prepare");
        assert_eq!(prepare.status(), StatusCode::SERVICE_UNAVAILABLE);

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-admit-after-prepare-503")
            .header("if-match", "1")
            .body(Body::from(r#"{"plan_revision":1,"step_id":"step-1"}"#))
            .expect("request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admit = router.oneshot(admit).await.expect("admit");
        assert_eq!(admit.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn attempt_admit_fails_closed_without_isolation_attestation() {
        let (router, _directory, workspace_id) = test_router();
        let unauth = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/attempts")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"plan_revision":1,"step_id":"step-1"}"#))
            .expect("request");
        let unauth = router
            .clone()
            .oneshot(unauth)
            .await
            .expect("unauth response");
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-admit-1")
            .header("if-match", "1")
            .body(Body::from(r#"{"plan_revision":1,"step_id":"step-1"}"#))
            .expect("request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admit = router.clone().oneshot(admit).await.expect("admit response");
        assert_eq!(admit.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");

        let mut listed = Request::builder()
            .uri("/v1/tasks/task-1/attempts")
            .body(Body::empty())
            .expect("request");
        listed.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        listed.extensions_mut().insert(AuthenticatedLocalPeer);
        let listed = router.oneshot(listed).await.expect("list response");
        assert_eq!(listed.status(), StatusCode::OK);
        let body = axum::body::to_bytes(listed.into_body(), 64 * 1024)
            .await
            .expect("body");
        assert_eq!(body.as_ref(), b"[]");
    }

    #[tokio::test]
    async fn task_cancel_and_recover_reconcile_empty_effects() {
        let (router, directory, workspace_id) = test_router();
        // Seed a READY Task so cancel can CAS to CANCEL_REQUESTED under If-Match.
        {
            use rusqlite::Connection;
            let connection =
                Connection::open(directory.path().join("state.sqlite3")).expect("open fixture db");
            connection
                .execute_batch(
                    "PRAGMA foreign_keys = OFF;
                     INSERT INTO tasks(
                        task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,
                        blocking_conditions_json,priority,created_by_json,created_at,updated_at,version
                     ) VALUES (
                        'task-1','workspace-attempt-route',1,'READY','binding-1',
                        '[]','NORMAL','{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:00:00Z','2026-11-29T00:00:00Z',1
                     );
                     INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,task_category,constraints_json,non_goals_json,input_refs_json,workspace_instruction_revision,required_outputs_json,acceptance_criteria_json,approvals_required_json,budget_json,delegation_budget_policy_json,lead_failover_policy_json,deadline,source_message_refs_json,placement_preference,preferred_lead_agent_binding_id,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-1','workspace-attempt-route',1,'[]','objective',NULL,'[]','[]','[]',NULL,'[]','[]','[]',NULL,NULL,'{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}',NULL,'[]','\"AUTO\"','binding-1','{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}','2026-11-29T00:00:00Z','{\"source\":\"WORKSPACE_DEFAULT\",\"strategy\":\"NATIVE_DEFAULT\",\"coworker_id\":null,\"coworker_revision\":null,\"workspace_settings_revision\":1,\"native_child_model_policy\":\"AGENT_DEFAULT\",\"resolved_at\":\"2026-11-29T00:00:00Z\",\"worker_profiles\":[]}');",
                )
                .expect("seed cancel Task");
        }
        let mut cancel = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/cancel")
            .header("idempotency-key", "idem-cancel-task-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        cancel.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        cancel.extensions_mut().insert(AuthenticatedLocalPeer);
        let cancel = router.clone().oneshot(cancel).await.expect("cancel");
        assert_eq!(cancel.status(), StatusCode::ACCEPTED);
        assert_eq!(cancel.headers()[header::CACHE_CONTROL], "no-store");
        let cancel_body = axum::body::to_bytes(cancel.into_body(), 64 * 1024)
            .await
            .expect("cancel body");
        let cancel_payload: serde_json::Value =
            serde_json::from_slice(&cancel_body).expect("cancel json");
        assert_eq!(cancel_payload["task_id"], "task-1");
        assert_eq!(cancel_payload["task_status"], "CANCELLED");
        assert_eq!(cancel_payload["attempt_settlement"], "SETTLED");
        assert_eq!(cancel_payload["recovered_effects"], serde_json::json!([]));

        let mut recover = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/steps/step-1/recover")
            .header("idempotency-key", "idem-recover-1")
            .header("if-match", "3")
            .body(Body::empty())
            .expect("request");
        recover.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        recover.extensions_mut().insert(AuthenticatedLocalPeer);
        let recover = router.oneshot(recover).await.expect("recover");
        assert_eq!(recover.status(), StatusCode::OK);
        assert_eq!(recover.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(recover.into_body(), 64 * 1024)
            .await
            .expect("body");
        let payload: serde_json::Value = serde_json::from_slice(&body).expect("recover json");
        assert_eq!(payload["task_id"], "task-1");
        assert_eq!(payload["step_id"], "step-1");
        assert_eq!(payload["observation"], "UNAVAILABLE");
        assert_eq!(payload["recovered_effects"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn task_effects_list_is_empty_and_authenticated() {
        let (router, _directory, workspace_id) = test_router();
        let unauth = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/tasks/task-1/effects")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("unauth");
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let mut listed = Request::builder()
            .uri("/v1/tasks/task-1/effects")
            .body(Body::empty())
            .expect("request");
        listed.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        listed.extensions_mut().insert(AuthenticatedLocalPeer);
        let listed = router.oneshot(listed).await.expect("list");
        assert_eq!(listed.status(), StatusCode::OK);
        assert_eq!(listed.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(listed.into_body(), 64 * 1024)
            .await
            .expect("body");
        assert_eq!(body.as_ref(), b"[]");
    }

    #[tokio::test]
    async fn attempt_admit_reuses_prepared_private_environment_with_catalog_endpoint() {
        use crate::environment_isolation::{
            HeldScopeObservation, IsolationIdentity, PreparedRootDigests,
            RuntimeLocalIsolationStore, persist_attestation_from_held_observation,
        };
        use rusqlite::Connection;
        use storage_core::{AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord};

        const AT: &str = "2026-11-29T12:00:00.000000000Z";
        let directory = tempfile::tempdir().expect("admit catalog fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("store");
        let workspace_id = "workspace-admit-catalog".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Admit catalog".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-admit-catalog".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr-admit-catalog".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");

        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk");
        connection
            .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
            .expect("relax preview");
        let planned = serde_json::json!([{
            "logical_key": "work",
            "title": "Work",
            "objective": "Do work",
            "depends_on_logical_keys": [],
            "required_capabilities": [],
            "acceptance_criteria": [],
        }]);
        let planned_json = serde_json::to_string(&planned).expect("plan json");
        connection
            .execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-admit','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-admit','{workspace_id}','profile-admit','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-admit','{workspace_id}',1,1,'READY','binding-admit','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-admit','{workspace_id}',1,'[]','Admit','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('planner-admit','{workspace_id}','TASK_PLANNING','task-admit',1,NULL,'binding-admit','endpoint-admit','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                 VALUES('task-admit',1,1,'planner-admit',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                 VALUES('step-admit','task-admit',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);
                 INSERT INTO environments(
                    environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                    owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                    status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                    resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                    isolation_json,created_at,updated_at,version
                 ) VALUES (
                    'environment-admit-prep','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','{workspace_id}',
                    'task-admit','attempt-admit-prep','ATTEMPT_PRIVATE','attempt-admit-prep-environment','incarnation-local',
                    'READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',
                    '{{\"cpu_millis\":1000,\"memory_bytes\":268435456,\"storage_bytes\":67108864,\"max_processes\":32,\"max_lifetime_seconds\":300}}',
                    '{{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}}',
                    '{{\"max_wall_time_ms\":300000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":0,\"max_concurrency\":1}}',
                    'EXCLUDED',
                    '{{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"NAMESPACE\",\"network\":\"NONE\",\"write_scope\":{{\"workspace_id\":\"{workspace_id}\",\"resource_ids\":[]}}}}',
                    '{AT}','{AT}',1
                 );"
            ))
            .expect("seed admit catalog fixture");
        drop(connection);

        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-admit".to_owned(),
                    provider_key: "opencode".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-admit".to_owned(),
                    agent_profile_id: "profile-admit".to_owned(),
                    protocol: "ACP".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("1".to_owned()),
                    capabilities: serde_json::json!({"streaming": true}),
                }],
            )
            .expect("profile+endpoint");

        let digest = |nibble: char| format!("sha256:{}", nibble.to_string().repeat(64));
        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(
                directory.path(),
                "runtime-local",
                "incarnation-local",
            )
            .expect("isolation store"),
        );
        let identity = IsolationIdentity {
            environment_id: "environment-admit-prep".to_owned(),
            workspace_id: workspace_id.clone(),
            task_id: "task-admit".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            normalized_policy_digest: digest('a'),
        };
        let prepared = PreparedRootDigests {
            pinned_input_set_digest: digest('b'),
            readable_root_set_digest: digest('c'),
            writable_root_set_digest: digest('d'),
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        persist_attestation_from_held_observation(
            isolation_store.as_ref(),
            &identity,
            &prepared,
            &HeldScopeObservation {
                operating_system: "linux".to_owned(),
                operating_system_build: "6.8.0-test".to_owned(),
                filesystem_roots_enforced: true,
                process_tree_identity_rechecked: true,
                network_namespace_denied: true,
                resource_limits_matched: true,
            },
            now_ms,
            60_000,
        )
        .expect("attestation");

        let preparation_journal = Arc::new(
            crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                directory.path(),
                "runtime-local",
            )
            .expect("journal"),
        );
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: Some(isolation_store),
            preparation_journal: Some(preparation_journal),
        });

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-admit/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-admit-catalog-1")
            .header("if-match", "1")
            .body(Body::from(r#"{"plan_revision":1,"step_id":"step-admit"}"#))
            .expect("request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admit = router.oneshot(admit).await.expect("admit");
        assert_eq!(admit.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(admit.into_body(), 64 * 1024)
            .await
            .expect("body");
        let payload: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(
            payload["attempt"]["attempt_id"].as_str(),
            Some("attempt-admit-prep")
        );
        assert_eq!(
            payload["attempt"]["environment_id"].as_str(),
            Some("environment-admit-prep")
        );
        let session_id = payload["attempt"]["agent_session_id"]
            .as_str()
            .expect("ACTIVE AgentSession id");
        assert_eq!(
            payload["attempt"]["status"].as_str(),
            Some("RUNNING"),
            "admit response Attempt must be RUNNING after post-admit activation"
        );
        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let (session_status, endpoint_id): (String, String) = connection
            .query_row(
                "SELECT status, endpoint_id FROM agent_sessions WHERE agent_session_id = ?1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("session row");
        assert_eq!(session_status, "ACTIVE");
        assert_eq!(endpoint_id, "endpoint-admit");
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id = 'attempt-admit-prep'",
                [],
                |row| row.get(0),
            )
            .expect("attempt row");
        assert_eq!(attempt_status, "RUNNING");
        let host_state: String = connection
            .query_row(
                "SELECT state FROM agent_host_instances WHERE endpoint_id = 'endpoint-admit'",
                [],
                |row| row.get(0),
            )
            .expect("host row");
        assert_eq!(host_state, "BUSY");
    }

    #[tokio::test]
    async fn attempt_admit_refuses_activation_when_runtime_host_cannot_be_ensured() {
        use crate::environment_isolation::{
            HeldScopeObservation, IsolationIdentity, PreparedRootDigests,
            RuntimeLocalIsolationStore, persist_attestation_from_held_observation,
        };
        use rusqlite::Connection;
        use storage_core::{AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord};

        const AT: &str = "2026-11-29T12:00:00.000000000Z";
        let directory = tempfile::tempdir().expect("admit refuse-host fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("store");
        let workspace_id = "workspace-admit-refuse-host".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Admit refuse host".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-admit-refuse-host".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr-admit-refuse-host".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            })
            .expect("workspace");

        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk");
        connection
            .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
            .expect("relax preview");
        let planned = serde_json::json!([{
            "logical_key": "work",
            "title": "Work",
            "objective": "Do work",
            "depends_on_logical_keys": [],
            "required_capabilities": [],
            "acceptance_criteria": [],
        }]);
        let planned_json = serde_json::to_string(&planned).expect("plan json");
        // Runtime is OFFLINE so post-admit AgentHost ensure fails closed while admit
        // itself can still commit STARTING/PREPARING before activation.
        connection
            .execute_batch(&format!(
                "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime-local','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','OFFLINE','MANUAL','incarnation-local','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation-local','runtime-local','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-admit-refuse','runtime-local','{workspace_id}','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-admit-refuse','{workspace_id}','profile-admit-refuse','runtime-local','{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-admit-refuse','{workspace_id}',1,1,'READY','binding-admit-refuse','[]','NORMAL','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-admit-refuse','{workspace_id}',1,'[]','Admit refuse','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('planner-admit-refuse','{workspace_id}','TASK_PLANNING','task-admit-refuse',1,NULL,'binding-admit-refuse','endpoint-admit-refuse','runtime-local','incarnation-local','CLOSED','{AT}','{AT}',1);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                 VALUES('task-admit-refuse',1,1,'planner-admit-refuse',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                 VALUES('step-admit-refuse','task-admit-refuse',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);
                 INSERT INTO environments(
                    environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                    owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                    status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                    resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                    isolation_json,created_at,updated_at,version
                 ) VALUES (
                    'environment-admit-refuse','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','{workspace_id}',
                    'task-admit-refuse','attempt-admit-refuse','ATTEMPT_PRIVATE','attempt-admit-refuse-environment','incarnation-local',
                    'READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',
                    '{{\"cpu_millis\":1000,\"memory_bytes\":268435456,\"storage_bytes\":67108864,\"max_processes\":32,\"max_lifetime_seconds\":300}}',
                    '{{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}}',
                    '{{\"max_wall_time_ms\":300000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":0,\"max_concurrency\":1}}',
                    'EXCLUDED',
                    '{{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"NAMESPACE\",\"network\":\"NONE\",\"write_scope\":{{\"workspace_id\":\"{workspace_id}\",\"resource_ids\":[]}}}}',
                    '{AT}','{AT}',1
                 );"
            ))
            .expect("seed admit refuse-host fixture");
        drop(connection);

        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: "profile-admit-refuse".to_owned(),
                    provider_key: "opencode".to_owned(),
                    display_name: "OpenCode".to_owned(),
                    discovered_at: AT.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: "endpoint-admit-refuse".to_owned(),
                    agent_profile_id: "profile-admit-refuse".to_owned(),
                    protocol: "ACP".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("1".to_owned()),
                    capabilities: serde_json::json!({"streaming": true}),
                }],
            )
            .expect("profile+endpoint");

        let digest = |nibble: char| format!("sha256:{}", nibble.to_string().repeat(64));
        let isolation_store = Arc::new(
            RuntimeLocalIsolationStore::open(
                directory.path(),
                "runtime-local",
                "incarnation-local",
            )
            .expect("isolation store"),
        );
        let identity = IsolationIdentity {
            environment_id: "environment-admit-refuse".to_owned(),
            workspace_id: workspace_id.clone(),
            task_id: "task-admit-refuse".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            normalized_policy_digest: digest('a'),
        };
        let prepared = PreparedRootDigests {
            pinned_input_set_digest: digest('b'),
            readable_root_set_digest: digest('c'),
            writable_root_set_digest: digest('d'),
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        persist_attestation_from_held_observation(
            isolation_store.as_ref(),
            &identity,
            &prepared,
            &HeldScopeObservation {
                operating_system: "linux".to_owned(),
                operating_system_build: "6.8.0-test".to_owned(),
                filesystem_roots_enforced: true,
                process_tree_identity_rechecked: true,
                network_namespace_denied: true,
                resource_limits_matched: true,
            },
            now_ms,
            60_000,
        )
        .expect("attestation");

        let preparation_journal = Arc::new(
            crate::environment_isolation::RuntimeLocalPreparationJournal::open(
                directory.path(),
                "runtime-local",
            )
            .expect("journal"),
        );
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test OS identity"),
            ),
            isolation_store: Some(isolation_store),
            preparation_journal: Some(preparation_journal),
        });

        let mut admit = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-admit-refuse/attempts")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-admit-refuse-host-1")
            .header("if-match", "1")
            .body(Body::from(
                r#"{"plan_revision":1,"step_id":"step-admit-refuse"}"#,
            ))
            .expect("request");
        admit.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        admit.extensions_mut().insert(AuthenticatedLocalPeer);
        let admit = router.oneshot(admit).await.expect("admit");
        assert_eq!(admit.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(admit.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(admit.into_body(), 64 * 1024)
            .await
            .expect("body");
        let payload: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(
            payload["code"].as_str(),
            Some("DEPENDENCY_UNAVAILABLE"),
            "typed fail-closed activation refusal; body={payload}"
        );

        let connection = Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let session_status: Option<String> = connection
            .query_row(
                "SELECT status FROM agent_sessions
                 WHERE scope_kind = 'ATTEMPT_EXECUTION' AND attempt_id = 'attempt-admit-refuse'",
                [],
                |row| row.get(0),
            )
            .ok();
        assert_eq!(
            session_status.as_deref(),
            Some("STARTING"),
            "activation failure must leave session STARTING"
        );
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id = 'attempt-admit-refuse'",
                [],
                |row| row.get(0),
            )
            .expect("attempt row after fail-closed activation");
        assert_eq!(attempt_status, "PREPARING");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn begin_mediated_file_write_approval_refuses_without_park() {
        use crate::task_attempt_service::{
            AttemptFileWriteLivePinLoad, FileWriteDispatchCommitIds, FileWriteProposeEffectIds,
            FileWriteTrustPolicyBinding, build_file_write_dispatch_commit,
            build_file_write_propose_effect_commit, core_file_replace_capability_ref,
            file_write_attempt_scope_digest,
        };
        use domain_effects::{EffectRecord, EffectState, ExecutionMethod};
        use local_environment_staging::{
            BoundedBlob, ContentDigest, WorkspaceConfinedPath, WorkspaceRootHandle,
        };
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};
        use storage_core::{CORE_FILE_REPLACE_CAPABILITY_ID, EffectFenceBinding};

        let directory = tempfile::tempdir().expect("fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("store");
        let state = ApiState {
                runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: None,
            preparation_journal: None,
            plan_proposal_store: None,
            file_write_handoff_park: None,
        };

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let content = BoundedBlob::new(b"candidate".to_vec()).expect("blob");
        let digest =
            |label: &str| format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())));
        let load = AttemptFileWriteLivePinLoad {
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            invocation_id: "invocation-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            workspace_owner_principal_id: "owner-1".to_owned(),
            agent_principal_id: "agent-1".to_owned(),
            workspace_policy_digest: digest("workspace policy"),
            capability_manifest_digest: digest("capability manifest"),
            activation_manifest_digest: digest("activation manifest"),
            input_digest: digest("input"),
            task_spec_revision_digest: digest("task spec revision"),
        };
        let effect_target = serde_json::json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "target_relative_path": "answer.txt",
            "base_revision_digest": digest("base"),
            "content": {
                "workspace_id": "workspace-1",
                "resource_id": "resource-1",
                "revision_id": "revision-1"
            },
            "content_digest": digest("content"),
            "content_bytes": 9,
            "plan_action_digest": digest("plan"),
        });
        let effect = EffectRecord {
            effect_id: "effect-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            capability_ref: Some(core_file_replace_capability_ref()),
            operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
            target: effect_target.clone(),
            idempotency_key: Some("file-write-1".to_owned()),
            state: EffectState::Proposed,
            request_digest: digest("request"),
            capability_invocation_id: "invocation-1".to_owned(),
            execution_method: ExecutionMethod::DeterministicLocal,
            dispatch_ordinal: 0,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: "2026-11-29T00:00:00Z".to_owned(),
            updated_at: "2026-11-29T00:00:00Z".to_owned(),
            version: 1,
        };
        let propose = build_file_write_propose_effect_commit(
            "workspace-1",
            effect,
            &FileWriteProposeEffectIds {
                request_id: "request-propose-1".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                fence: EffectFenceBinding {
                    lease_id: "lease-1".to_owned(),
                    epoch: 1,
                    fencing_token_digest: digest("fence"),
                },
                event_id: "event-propose-1".to_owned(),
                correlation_id: "corr-1".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-local".to_owned(),
            },
        )
        .expect("propose");
        let admit = build_file_write_dispatch_commit(
            "workspace-1",
            "task-1",
            "attempt-1",
            &effect_target,
            &FileWriteTrustPolicyBinding {
                decision: "REQUIRE_APPROVAL".to_owned(),
                reason_code: "APPROVAL_REQUIRED".to_owned(),
                policy_id: "core-v1".to_owned(),
                policy_revision: 1,
                policy_content_digest: digest("policy"),
                request_digest: digest("request"),
            },
            &FileWriteDispatchCommitIds {
                request_id: "request-dispatch-1".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                invocation_id: "invocation-1".to_owned(),
                expected_invocation_version: 1,
                effect_id: "effect-1".to_owned(),
                expected_effect_version: 1,
                approval_id: "approval-1".to_owned(),
                approval_use_id: "approval-use-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                activation_id: "activation-1".to_owned(),
                correlation_id: "corr-1".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                invocation_event_id: "ev-inv".to_owned(),
                effect_event_id: "ev-effect".to_owned(),
                approval_use_event_id: "ev-use".to_owned(),
            },
        )
        .expect("admit");
        let scope_digest =
            file_write_attempt_scope_digest("workspace-1", "task-1", "attempt-1").expect("scope");

        let result = begin_mediated_file_write_approval(
            &state,
            &load,
            &effect_target,
            "effect-1",
            crate::trust::ApprovalRequestEnvelope {
                approval_id: "approval-1".to_owned(),
                request_id: "approval-request-1".to_owned(),
                event_id: "approval-event-1".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: Some("corr-1".to_owned()),
                requested_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            &scope_digest,
            propose,
            admit,
            &confined,
            &base,
            &content,
        );
        assert!(
            matches!(
                result,
                Err(crate::task_attempt_service::TaskAttemptError::Storage(ref message))
                    if message.contains("park is unavailable")
            ),
            "missing park must refuse before Approval/FS; got {result:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn activate_create_then_begin_mediated_from_candidate_refuses_without_park() {
        use crate::task_attempt_service::{
            AttemptFileWriteLivePinLoad, FileWriteDispatchCommitIds, FileWriteProposeEffectIds,
            FileWriteTrustPolicyBinding,
        };
        use crate::task_file_proposal::{CandidateCapture, FileProposalRequest};
        use local_environment_staging::{
            ContentDigest, WorkspaceConfinedPath, WorkspaceRootHandle,
        };
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};
        use storage_core::{
            ActivateAttemptExecutionSession, CreateAttemptCapabilityInvocationCommit,
            EnsureCoreBuiltinAttemptActivationCommit, EventDraft,
        };

        let directory = tempfile::tempdir().expect("fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("store");
        let state = ApiState {
                runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: crate::operator::test_supervisor(&store, "runtime-local"),
            connection_service: crate::operator::connection_service_for_store(&store),
            isolation_store: None,
            preparation_journal: None,
            plan_proposal_store: None,
            file_write_handoff_park: None,
        };

        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let confined =
            WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
        let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
        let digest =
            |label: &str| format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())));
        let request = FileProposalRequest {
            admitted_attempt_id: "attempt-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            workspace_root_id: "root-1".to_owned(),
            target_relative_path: "answer.txt".to_owned(),
            base_revision_digest: digest("base"),
            plan_action_digest: digest("plan"),
            content_resource_id: "resource-1".to_owned(),
            content_revision_id: "revision-1".to_owned(),
            capture: CandidateCapture {
                attempt_id: "attempt-1".to_owned(),
                bytes: b"candidate".to_vec(),
            },
        };
        let load = AttemptFileWriteLivePinLoad {
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            invocation_id: String::new(),
            activation_id: String::new(),
            workspace_owner_principal_id: "owner-1".to_owned(),
            agent_principal_id: "agent-1".to_owned(),
            workspace_policy_digest: digest("workspace policy"),
            capability_manifest_digest: digest("capability manifest"),
            activation_manifest_digest: digest("activation manifest"),
            input_digest: digest("input"),
            task_spec_revision_digest: digest("task spec revision"),
        };
        let activation = ActivateAttemptExecutionSession {
            workspace_id: "workspace-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: "2026-11-29T00:00:00Z".to_owned(),
            host_instance_id: "host-1".to_owned(),
            native_session_ref: Some("native-1".to_owned()),
            session_event: EventDraft {
                event_id: "ev-session".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-1".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                entity_revision: 2,
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: serde_json::json!({}),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            attempt_status_event: EventDraft {
                event_id: "ev-attempt".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-1".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                entity_revision: 2,
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: serde_json::json!({}),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
        };
        let ensure = EnsureCoreBuiltinAttemptActivationCommit {
            workspace_id: "workspace-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            request_id: "req-ensure".to_owned(),
            activation_id: "activation-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        };
        let create = CreateAttemptCapabilityInvocationCommit {
            workspace_id: "workspace-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            runtime_incarnation_id: "incarnation-local".to_owned(),
            request_id: "req-create".to_owned(),
            invocation_id: "invocation-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            capability_ref: crate::task_attempt_service::core_file_replace_capability_ref(),
            operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
            request_digest: digest("request"),
            execution_method: "DETERMINISTIC_LOCAL".to_owned(),
            event: storage_core::CapabilityInvocationEventContext {
                event_id: "ev-inv".to_owned(),
                origin_runtime_id: "runtime-local".to_owned(),
                origin_runtime_incarnation_id: "incarnation-local".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: None,
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            },
        };

        let result = activate_create_then_begin_mediated_file_write_from_candidate(
            &state,
            activation,
            ensure,
            create,
            load,
            &request,
            "task-1",
            &FileWriteTrustPolicyBinding {
                decision: "REQUIRE_APPROVAL".to_owned(),
                reason_code: "APPROVAL_REQUIRED".to_owned(),
                policy_id: "core-v1".to_owned(),
                policy_revision: 1,
                policy_content_digest: digest("policy"),
                request_digest: digest("request"),
            },
            &FileWriteProposeEffectIds {
                request_id: "request-propose-1".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                fence: storage_core::EffectFenceBinding {
                    lease_id: "lease-1".to_owned(),
                    epoch: 1,
                    fencing_token_digest: digest("fence"),
                },
                event_id: "event-propose-1".to_owned(),
                correlation_id: "corr-1".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-local".to_owned(),
            },
            &FileWriteDispatchCommitIds {
                request_id: "request-dispatch-1".to_owned(),
                runtime_id: "runtime-local".to_owned(),
                runtime_incarnation_id: "incarnation-local".to_owned(),
                invocation_id: "invocation-1".to_owned(),
                expected_invocation_version: 1,
                effect_id: "effect-1".to_owned(),
                expected_effect_version: 1,
                approval_id: "approval-1".to_owned(),
                approval_use_id: "approval-use-1".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                activation_id: "activation-1".to_owned(),
                correlation_id: "corr-1".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                invocation_event_id: "ev-inv-dispatch".to_owned(),
                effect_event_id: "ev-effect".to_owned(),
                approval_use_event_id: "ev-use".to_owned(),
            },
            crate::trust::ApprovalRequestEnvelope {
                approval_id: "approval-1".to_owned(),
                request_id: "approval-request-1".to_owned(),
                event_id: "approval-event-1".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                correlation_id: "corr-1".to_owned(),
                causation_id: Some("corr-1".to_owned()),
                requested_at: "2026-11-29T00:00:00Z".to_owned(),
            },
            &confined,
            &base,
        );
        assert!(
            matches!(
                result,
                Err(crate::task_attempt_service::TaskAttemptError::Storage(ref message))
                    if message.contains("park is unavailable")
            ),
            "missing park must refuse before activate/Approval/FS; got {result:?}"
        );
    }
}

#[cfg(test)]
mod proposal_acceptance_digest_tests {
    use super::*;
    use crate::plan_proposal_store::{PendingPlanProposal, PendingPlanProposalStep};

    fn proposal() -> PendingPlanProposal {
        PendingPlanProposal {
            workspace_id: "workspace".into(),
            task_id: "task".into(),
            runtime_id: "runtime".into(),
            runtime_incarnation_id: "incarnation".into(),
            agent_session_id: "planner-session".into(),
            task_spec_revision: 4,
            observed_at_ms: 1_000,
            expires_at_ms: 901_000,
            steps: vec![PendingPlanProposalStep {
                title: "Inspect sources".into(),
                objective: "Read the approved source files".into(),
                logical_key: Some("inspect".into()),
                dependencies: vec![],
                required_capabilities: vec![json!({
                    "semantic_requirement": "Read source files",
                    "operation_ids": ["resource.read"]
                })],
                acceptance_criteria: vec![json!({
                    "criterion_id": "source-check",
                    "description": "Every selected source is accounted for",
                    "mandatory": true,
                    "required_evidence": "VERIFIED"
                })],
            }],
        }
    }

    fn request(proposal: &PendingPlanProposal) -> SubmitTaskPlanBody {
        let step = &proposal.steps[0];
        SubmitTaskPlanBody {
            task_spec_revision: proposal.task_spec_revision,
            proposal_digest: proposal.digest().expect("proposal digest"),
            steps: vec![SubmitTaskPlanStep {
                logical_key: step.logical_key.clone().expect("logical key"),
                title: step.title.clone(),
                objective: step.objective.clone(),
                depends_on_logical_keys: step.dependencies.clone(),
                required_capabilities: step.required_capabilities.clone(),
                acceptance_criteria: step.acceptance_criteria.clone(),
            }],
            reason_for_revision: None,
        }
    }

    #[test]
    fn submitted_plan_must_match_current_digest_and_every_reviewed_step_field() {
        let proposal = proposal();
        let body = request(&proposal);
        assert!(valid_proposal_digest(&body.proposal_digest));
        assert!(submitted_plan_matches_proposal(&proposal, &body));

        let mut changed_steps = request(&proposal);
        changed_steps.steps[0].objective.push_str(" (changed)");
        assert!(!submitted_plan_matches_proposal(&proposal, &changed_steps));

        let mut changed_digest = request(&proposal);
        changed_digest.proposal_digest = format!("sha256:{}", "0".repeat(64));
        assert!(!submitted_plan_matches_proposal(&proposal, &changed_digest));

        let mut changed_revision = request(&proposal);
        changed_revision.task_spec_revision += 1;
        assert!(!submitted_plan_matches_proposal(
            &proposal,
            &changed_revision
        ));

        assert!(!valid_proposal_digest("sha256:ABC"));
        assert!(!valid_proposal_digest("sha256:short"));
    }

    fn record() -> storage_core::PendingPlanProposalRecord {
        storage_core::PendingPlanProposalRecord {
            workspace_id: "workspace".into(),
            task_id: "task".into(),
            runtime_id: "runtime".into(),
            runtime_incarnation_id: "incarnation".into(),
            agent_session_id: "planner-session".into(),
            task_spec_revision: 4,
            proposal_digest: format!("sha256:{}", "a".repeat(64)),
            steps: vec![storage_core::PlannedStepRecord {
                logical_key: "inspect".into(),
                title: "Inspect sources".into(),
                objective: "Read the approved source files".into(),
                depends_on_logical_keys: vec![],
                required_capabilities: vec![json!({
                    "semantic_requirement": "Read source files",
                    "operation_ids": ["resource.read"]
                })],
                acceptance_criteria: vec![json!({
                    "criterion_id": "source-check",
                    "description": "Every selected source is accounted for",
                    "mandatory": true,
                    "required_evidence": "VERIFIED"
                })],
            }],
            observed_at_ms: 1_000,
            expires_at_ms: 901_000,
            recorded_at: "2026-12-13T00:00:00Z".into(),
        }
    }

    fn request_for_record(record: &storage_core::PendingPlanProposalRecord) -> SubmitTaskPlanBody {
        let step = &record.steps[0];
        SubmitTaskPlanBody {
            task_spec_revision: record.task_spec_revision,
            proposal_digest: record.proposal_digest.clone(),
            steps: vec![SubmitTaskPlanStep {
                logical_key: step.logical_key.clone(),
                title: step.title.clone(),
                objective: step.objective.clone(),
                depends_on_logical_keys: step.depends_on_logical_keys.clone(),
                required_capabilities: step.required_capabilities.clone(),
                acceptance_criteria: step.acceptance_criteria.clone(),
            }],
            reason_for_revision: None,
        }
    }

    #[test]
    fn submitted_plan_must_match_sqlite_record_digest_and_every_step_field() {
        let record = record();
        let body = request_for_record(&record);
        assert!(submitted_plan_matches_record(&record, &body));

        let mut changed_steps = request_for_record(&record);
        changed_steps.steps[0].objective.push_str(" (changed)");
        assert!(!submitted_plan_matches_record(&record, &changed_steps));

        let mut changed_digest = request_for_record(&record);
        changed_digest.proposal_digest = format!("sha256:{}", "0".repeat(64));
        assert!(!submitted_plan_matches_record(&record, &changed_digest));

        let mut changed_revision = request_for_record(&record);
        changed_revision.task_spec_revision += 1;
        assert!(!submitted_plan_matches_record(&record, &changed_revision));
    }
}
