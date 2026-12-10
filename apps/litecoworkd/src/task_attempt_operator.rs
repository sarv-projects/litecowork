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
    preparation_journal:
        Option<Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>>,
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
    #[cfg(not(target_os = "linux"))]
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
                "reasons": probe.reasons,
            })),
        );
    }
    #[cfg(target_os = "linux")]
    {
    // Host probe + packaged scope-gate must pass before any held launch. Plan an
    // Attempt-private CandidateLaunchPlan, then spawn; fail closed without inventing
    // IsolationAttestation when observation/attestation is not yet complete.
    let (commands, bubblewrap) = match crate::linux_environment_provider::held_scope_prerequisite_status() {
        crate::linux_environment_provider::HeldScopePrerequisiteStatus::Unavailable(reason) => {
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
        let _ = std::fs::set_permissions(&staging_parent, std::fs::Permissions::from_mode(0o700));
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
        match crate::linux_environment_provider::plan_attempt_private_held_launch(plan_request) {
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
        return (StatusCode::OK, Json(body)).into_response()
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
        storage_sqlite::SqliteEffectEvidenceStore::new(state.store)
            .list_effects(&workspace_id, &task_id, 50)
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
            return operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Task is unavailable",
            );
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
    let cancel_task_id = task_id.clone();
    let cancel_request_id = request_id.clone();
    let recovered = match tokio::task::spawn_blocking(move || {
        use storage_core::EffectEvidenceStore;
        use crate::task_effect_reconciler::{
            FileWriteDigestObservation, FileWriteReconcileStoreContext,
            effect_awaits_digest_reconcile, reconcile_file_write_effect_in_store,
        };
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
            "task_status": fenced.0,
            "task_version": fenced.1,
            "attempt_settlement": "NONE",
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
        let _ = resume_parked_file_write_handoff(
            park.as_ref(),
            &approval_store,
            &effect_store,
            &dispatch_store,
            &approval_id,
            now,
            &confined,
        );
    }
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
        use domain_effects::{EffectState, VerificationRunStatus};
        use storage_core::{
            EffectEvidenceStore, StepAttemptStore, VerificationRunActor, VerificationRunEventContext,
            VerificationRunStore,
        };
        use crate::task_effect_reconciler::{
            FileWriteDigestObservation, FileWriteReconcileStoreContext,
            FileWriteVerificationOutcome, FileWriteVerificationRunContext,
            effect_awaits_digest_reconcile, file_write_verified_evidence,
            observe_confined_file_write, reconcile_file_write_effect_in_store,
            settle_commit_for_file_write_outcome, settle_file_write_verification_run_in_store,
            verify_confined_file_write,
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
                    let (outcome, evidence) = verify_confined_file_write(
                        &confined,
                        &parsed.content_digest,
                        &recorded_at,
                    );
                    let evidence_rows = match (outcome, evidence) {
                        (FileWriteVerificationOutcome::Passed, Some(evidence)) => {
                            vec![file_write_verified_evidence(
                                &format!(
                                    "{}:evidence:{}",
                                    request_id, run.verification_run_id
                                ),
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
                        FileWriteVerificationOutcome::FailedIntegrity => {
                            Some("INTEGRITY_FAILURE")
                        }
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

/// Fail-closed plan submit until planning isolation admission is available.
pub(super) async fn submit_task_plan(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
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
    if let Err(response) = idempotency_key(&headers) {
        return response;
    }
    if let Err(response) = parse_if_match(&headers) {
        return response;
    }
    if !valid_task_id(&task_id) {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Task identifier is invalid",
        );
    }
    if body.is_err() {
        return operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Submit plan body is invalid",
        );
    }
    let _ = (&state, workspace_id);
    operator_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "DEPENDENCY_UNAVAILABLE",
        "Plan submission requires an available planning Isolation admission path",
    )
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
    preparation_journal: Option<
        Arc<crate::environment_isolation::RuntimeLocalPreparationJournal>,
    >,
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
    let fencing_token_digest = sha256_digest(
        format!("{attempt_id}\0{lease_id}\0{request_id}\0admit-fence").as_bytes(),
    );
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

    let activated = crate::task_attempt_service::activate_attempt_execution_session(
        store, activation,
    )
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

    #[tokio::test]
    async fn attempt_prepare_isolation_fails_closed_until_held_scope() {
        let (router, _directory, workspace_id) = test_router();
        let mut prepare = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/attempts/prepare-isolation")
            .header("idempotency-key", "idem-prepare-1")
            .body(Body::empty())
            .expect("request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepare = router
            .clone()
            .oneshot(prepare)
            .await
            .expect("prepare response");
        assert_eq!(prepare.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(prepare.headers()[header::CACHE_CONTROL], "no-store");
    }

    /// Live prepare→attest on a host with Ready held Bubblewrap + journal/attestation stores.
    /// Not packaged E2E-04 QUALIFIED; proves Operator prepare no longer 503s solely on
    /// missing systemd-user when stores are wired.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn attempt_prepare_isolation_live_held_bubblewrap_attests() {
        use crate::environment_isolation::RuntimeLocalIsolationStore;
        use crate::linux_environment_provider::{
            HeldScopePrerequisiteStatus, held_scope_prerequisite_status,
        };

        match held_scope_prerequisite_status() {
            HeldScopePrerequisiteStatus::Ready { .. } => {}
            HeldScopePrerequisiteStatus::Unavailable(reason) => {
                panic!("live prepare requires Ready held scope on this host: {reason}");
            }
        }

        let directory = tempfile::tempdir().expect("live prepare fixture");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict live prepare fixture directory");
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
        let workspace_id = "workspace-live-prepare".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Live prepare".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-live-prepare".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-12-02T00:00:00Z".to_owned(),
                    correlation_id: "correlation-live-prepare".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-12-02T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        {
            use rusqlite::Connection;
            let connection = Connection::open(directory.path().join("state.sqlite3"))
                .expect("open live prepare fixture db");
            connection
                .execute_batch(
                    "PRAGMA foreign_keys = OFF;
                     INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                     VALUES('runtime-local','{}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation-local','{}','2026-12-02T00:00:00Z',1);
                     INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                     VALUES('incarnation-local','runtime-local','2026-12-02T00:00:00Z','0.1',0,'READY','2026-12-02T00:00:00Z',1);
                     INSERT INTO tasks(
                        task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,
                        blocking_conditions_json,priority,created_by_json,created_at,updated_at,version
                     ) VALUES (
                        'task-live-prepare','workspace-live-prepare',1,'READY','binding-live',
                        '[]','NORMAL','{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-12-02T00:00:00Z','2026-12-02T00:00:00Z',1
                     );",
                )
                .expect("seed live prepare Task + Runtime");
        }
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
            store,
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
            .uri("/v1/tasks/task-live-prepare/attempts/prepare-isolation")
            .header("idempotency-key", "idem-live-prepare-1")
            .body(Body::empty())
            .expect("request");
        prepare.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        prepare.extensions_mut().insert(AuthenticatedLocalPeer);
        let prepare = router.oneshot(prepare).await.expect("prepare response");
        let status = prepare.status();
        assert_eq!(prepare.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(prepare.into_body(), 64 * 1024)
            .await
            .expect("body");
        let payload: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(
            status,
            StatusCode::OK,
            "live held Bubblewrap prepare must attest, not {status}; body={payload}"
        );
        assert_eq!(
            payload["workspace_id"].as_str(),
            Some(workspace_id.as_str())
        );
        assert_eq!(payload["task_id"].as_str(), Some("task-live-prepare"));
        assert!(
            payload["attempt_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("attempt-")),
            "attempt_id present"
        );
        assert!(
            payload["environment_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("environment-")),
            "environment_id present"
        );
        assert_eq!(
            payload["filesystem_enforcement"].as_str(),
            Some("ENFORCED"),
            "filesystem must be ENFORCED on live held prepare"
        );
        assert_eq!(
            payload["process_tree_enforcement"].as_str(),
            Some("ENFORCED"),
            "process tree must be ENFORCED on live held prepare"
        );
        // Network may stay UNKNOWN when /proc ns/net observation cannot prove a
        // distinct namespace (common on some WSL kernels); never invent ENFORCED.
        let network = payload["network_enforcement"].as_str();
        assert!(
            matches!(network, Some("ENFORCED") | Some("UNKNOWN")),
            "network_enforcement honest ENFORCED|UNKNOWN, got {network:?}; body={payload}"
        );
        let resources = payload["resource_limit_enforcement"].as_str();
        assert!(
            matches!(resources, Some("ENFORCED") | Some("UNKNOWN")),
            "resource_limit_enforcement honest ENFORCED|UNKNOWN, got {resources:?}; body={payload}"
        );
        eprintln!(
            "LIVE_PREPARE_ATTESTED filesystem=ENFORCED process=ENFORCED network={network:?} resources={resources:?}"
        );
        assert!(
            payload["attempt_private_environment_persisted"].as_bool().is_some(),
            "attempt_private_environment_persisted flag present; body={payload}"
        );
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
        let connection =
            Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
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
        let prepare = router
            .clone()
            .oneshot(prepare)
            .await
            .expect("prepare");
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
        let admit = router
            .clone()
            .oneshot(admit)
            .await
            .expect("admit response");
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
            let connection = Connection::open(directory.path().join("state.sqlite3"))
                .expect("open fixture db");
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
                     );",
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
        let cancel = router
            .clone()
            .oneshot(cancel)
            .await
            .expect("cancel");
        assert_eq!(cancel.status(), StatusCode::ACCEPTED);
        assert_eq!(cancel.headers()[header::CACHE_CONTROL], "no-store");
        let cancel_body = axum::body::to_bytes(cancel.into_body(), 64 * 1024)
            .await
            .expect("cancel body");
        let cancel_payload: serde_json::Value =
            serde_json::from_slice(&cancel_body).expect("cancel json");
        assert_eq!(cancel_payload["task_id"], "task-1");
        assert_eq!(cancel_payload["task_status"], "CANCEL_REQUESTED");
        assert_eq!(cancel_payload["attempt_settlement"], "NONE");
        assert_eq!(
            cancel_payload["recovered_effects"],
            serde_json::json!([])
        );

        let mut recover = Request::builder()
            .method("POST")
            .uri("/v1/tasks/task-1/steps/step-1/recover")
            .header("idempotency-key", "idem-recover-1")
            .header("if-match", "2")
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
        let payload: serde_json::Value =
            serde_json::from_slice(&body).expect("recover json");
        assert_eq!(payload["task_id"], "task-1");
        assert_eq!(payload["step_id"], "step-1");
        assert_eq!(payload["observation"], "UNAVAILABLE");
        assert_eq!(
            payload["recovered_effects"],
            serde_json::json!([])
        );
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
        use storage_core::{
            AgentEndpointRecord, AgentProfileRecord, AgentCatalogStore,
        };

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

        let connection =
            Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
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
            .body(Body::from(
                r#"{"plan_revision":1,"step_id":"step-admit"}"#,
            ))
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
        let connection =
            Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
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

        let connection =
            Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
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

        let connection =
            Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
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
        let digest = |label: &str| {
            format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())))
        };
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
        let digest = |label: &str| {
            format!("sha256:{}", hex::encode(Sha256::digest(label.as_bytes())))
        };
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
