/// Reopens the saved folder without following symlinks and commits its refreshed private
/// bindings, AVAILABLE location, PAUSED -> ACTIVE status, events, aggregate snapshots,
/// and user idempotency receipt in one transaction. The verified open handle remains
/// alive through the commit. Later filesystem consumers must still use a qualified
/// handle-based provider or perform their own immediate identity check.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resume_workspace_root_live<K: RuntimeIdentityKey>(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    runtime_identity: &K,
    workspace_id: &str,
    workspace_root_id: &str,
    principal_id: &str,
    request_id: &str,
    expected_root_version: u64,
    event: EventContext,
) -> Result<storage_core::CommittedWorkspaceRootStatus, WorkspaceRootResumeError> {
    let service = WorkspaceRootService::new(store.clone());
    if let Some(receipt) = service
        .get_root_status_receipt(
            workspace_id,
            workspace_root_id,
            principal_id,
            request_id,
            expected_root_version,
            storage_core::WorkspaceRootStatusAction::Resume,
        )
        .map_err(|error| match error {
            storage_core::StoreError::IdempotencyConflict => {
                WorkspaceRootResumeError::IdempotencyConflict
            }
            _ => WorkspaceRootResumeError::Internal,
        })?
    {
        return Ok(receipt);
    }
    let current = store
        .get_workspace_root(workspace_id, workspace_root_id)
        .map_err(|_| WorkspaceRootResumeError::Internal)?
        .ok_or(WorkspaceRootResumeError::NotFound)?;
    if current.version != expected_root_version || current.status != "PAUSED" {
        return Err(WorkspaceRootResumeError::Stale);
    }
    let mut cursor: Option<(String, String)> = None;
    let candidate = 'candidate: loop {
        let candidates = store
            .list_workspace_root_revalidation_candidates(
                runtime_id,
                runtime_incarnation_id,
                cursor.as_ref().map(|value| value.0.as_str()),
                cursor.as_ref().map(|value| value.1.as_str()),
                100,
            )
            .map_err(|_| WorkspaceRootResumeError::Internal)?;
        if candidates.is_empty() {
            return Err(WorkspaceRootResumeError::NotFound);
        }
        for candidate in candidates {
            let next_cursor = (
                candidate.root.created_at.clone(),
                candidate.root.workspace_root_id.clone(),
            );
            if candidate.root.workspace_root_id == workspace_root_id {
                if candidate.root.workspace_id != workspace_id {
                    return Err(WorkspaceRootResumeError::NotFound);
                }
                if candidate.root.version != expected_root_version
                    || candidate.root.status != "PAUSED"
                {
                    return Err(WorkspaceRootResumeError::Stale);
                }
                break 'candidate candidate;
            }
            cursor = Some(next_cursor);
        }
    };
    // A paused root whose last committed location observation is unavailable must first
    // recover through Runtime revalidation. Resume is not a second recovery path.
    if candidate.location.availability != "AVAILABLE" {
        return Err(WorkspaceRootResumeError::Unavailable);
    }
    let (previous_locator_binding, previous_file_identity_binding) = match &candidate.bindings {
        WorkspaceRootRevalidationBindings::Previous {
            locator,
            file_identity,
        }
        | WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        } => (locator, file_identity),
        WorkspaceRootRevalidationBindings::Unavailable(_) => {
            if candidate.location.availability == "AVAILABLE" {
                commit_root_revalidation(
                    store,
                    runtime_id,
                    runtime_incarnation_id,
                    runtime_identity,
                    candidate,
                )
                .map_err(|_| WorkspaceRootResumeError::Internal)?;
            }
            return Err(WorkspaceRootResumeError::Unavailable);
        }
    };
    if !cfg!(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )) {
        if candidate.location.availability == "AVAILABLE" {
            commit_root_revalidation(
                store,
                runtime_id,
                runtime_incarnation_id,
                runtime_identity,
                candidate,
            )
            .map_err(|_| WorkspaceRootResumeError::Internal)?;
        }
        return Err(WorkspaceRootResumeError::Unavailable);
    }
    let opened = match reopen_saved_directory(
        &previous_locator_binding.private_locator,
        &candidate.root.display_name,
    ) {
        Ok(opened) => opened,
        Err(_) => {
            if candidate.location.availability == "AVAILABLE" {
                commit_root_revalidation(
                    store,
                    runtime_id,
                    runtime_incarnation_id,
                    runtime_identity,
                    candidate,
                )
                .map_err(|_| WorkspaceRootResumeError::Internal)?;
            }
            return Err(WorkspaceRootResumeError::Unavailable);
        }
    };
    let live = opened.identity();
    let (identity_digest, keyed_identity) = live.keyed_projection(runtime_identity);
    let identity_matches = live.matches_binding(previous_file_identity_binding)
        && candidate.resource.identity_digest.as_deref() == Some(identity_digest.as_str())
        && candidate.resource.provider_identity.get("file_identity") == Some(&keyed_identity)
        && candidate
            .resource
            .provider_identity
            .get("provider_instance_id")
            .and_then(serde_json::Value::as_str)
            == Some("litecowork.local_filesystem")
        && opened.revalidate().is_ok();
    if !identity_matches {
        if candidate.location.availability == "AVAILABLE" {
            commit_root_revalidation(
                store,
                runtime_id,
                runtime_incarnation_id,
                runtime_identity,
                candidate,
            )
            .map_err(|_| WorkspaceRootResumeError::Internal)?;
        }
        return Err(WorkspaceRootResumeError::Unavailable);
    }
    let now = timestamp_now().map_err(|_| WorkspaceRootResumeError::Internal)?;
    let location_id = candidate.location.location_id.clone();
    let WorkspaceRootRevalidationCandidate {
        resource,
        location,
        bindings,
        ..
    } = candidate;
    let (previous_locator_binding, previous_file_identity_binding) = match bindings {
        WorkspaceRootRevalidationBindings::Previous {
            locator,
            file_identity,
        }
        | WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        } => (locator, file_identity),
        WorkspaceRootRevalidationBindings::Unavailable(_) => {
            return Err(WorkspaceRootResumeError::Unavailable);
        }
    };
    let new_locator_binding = LocalResourceLocationBindingRecord {
        location_id: location_id.clone(),
        locator_ref_id: location.locator_ref_id.clone(),
        runtime_id: runtime_id.to_owned(),
        runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        private_locator: previous_locator_binding.private_locator.clone(),
        observed_at: now.clone(),
    };
    let new_file_identity_binding = live.binding_record(
        location_id,
        runtime_id.to_owned(),
        runtime_incarnation_id.to_owned(),
        now,
    );
    let result = service
        .resume_root(ResumeWorkspaceRoot {
            workspace_id: workspace_id.to_owned(),
            workspace_root_id: workspace_root_id.to_owned(),
            principal_id: principal_id.to_owned(),
            request_id: request_id.to_owned(),
            expected_version: expected_root_version,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: runtime_incarnation_id.to_owned(),
            previous_locator_binding,
            previous_file_identity_binding,
            resource,
            location,
            locator_binding: new_locator_binding,
            file_identity_binding: new_file_identity_binding,
            event,
        })
        .map_err(|error| match error {
            storage_core::StoreError::IdempotencyConflict => {
                WorkspaceRootResumeError::IdempotencyConflict
            }
            storage_core::StoreError::Conflict {
                expected: Some(expected),
                actual: Some(actual),
            } if expected != actual => WorkspaceRootResumeError::Stale,
            storage_core::StoreError::NotFound => WorkspaceRootResumeError::NotFound,
            _ => WorkspaceRootResumeError::Internal,
        });
    // Keep the verified directory handle alive until the atomic owner/status commit has
    // returned. This is a point-in-time proof; no watcher or content read occurs here.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    drop(opened);
    result
}

fn commit_root_revalidation<K: RuntimeIdentityKey>(
    store: &impl WorkspaceRootStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    runtime_identity: &K,
    candidate: WorkspaceRootRevalidationCandidate,
) -> Result<CommittedWorkspaceRootRevalidation, String> {
    if candidate.root.status == "REVOKED" {
        return Err("revoked WorkspaceRoot was returned by recovery query".to_owned());
    }
    let mut failure = None;
    let mut verified_pair: Option<(
        LocalResourceLocationBindingRecord,
        LocalFileIdentityBindingRecord,
    )> = None;
    let (previous_locator, previous_identity) = match candidate.bindings {
        WorkspaceRootRevalidationBindings::Previous {
            locator,
            file_identity,
        }
        | WorkspaceRootRevalidationBindings::CurrentIncarnation {
            locator,
            file_identity,
        } => (Some(locator), Some(file_identity)),
        WorkspaceRootRevalidationBindings::Unavailable(reason) => {
            failure = Some(reason);
            (None, None)
        }
    };
    if let (Some(locator), Some(previous_identity)) = (previous_locator, previous_identity) {
        if cfg!(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "windows"
        )) {
            match reopen_saved_directory(&locator.private_locator, &candidate.root.display_name) {
                Ok(opened) => {
                    let live = opened.identity();
                    if !live.matches_binding(&previous_identity) {
                        failure = Some(WorkspaceRootRevalidationFailure::IdentityChanged);
                    } else {
                        let (identity_digest, keyed_identity) =
                            live.keyed_projection(runtime_identity);
                        let stored_identity =
                            candidate.resource.provider_identity.get("file_identity");
                        if candidate.resource.identity_digest.as_deref()
                            != Some(identity_digest.as_str())
                            || stored_identity != Some(&keyed_identity)
                            || candidate
                                .resource
                                .provider_identity
                                .get("provider_instance_id")
                                .and_then(serde_json::Value::as_str)
                                != Some("litecowork.local_filesystem")
                            || opened.revalidate().is_err()
                        {
                            failure = Some(WorkspaceRootRevalidationFailure::IdentityChanged);
                        } else {
                            let observed_at = timestamp_now()?;
                            let locator_binding = LocalResourceLocationBindingRecord {
                                location_id: candidate.location.location_id.clone(),
                                locator_ref_id: candidate.location.locator_ref_id.clone(),
                                runtime_id: runtime_id.to_owned(),
                                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                                private_locator: locator.private_locator,
                                observed_at: observed_at.clone(),
                            };
                            let file_identity_binding = live.binding_record(
                                candidate.location.location_id.clone(),
                                runtime_id.to_owned(),
                                runtime_incarnation_id.to_owned(),
                                observed_at,
                            );
                            verified_pair = Some((locator_binding, file_identity_binding));
                        }
                    }
                }
                Err(error) => {
                    failure = Some(local_directory_failure(error));
                }
            }
        } else {
            failure = Some(WorkspaceRootRevalidationFailure::UnsupportedPlatform);
        }
    }
    let verified = verified_pair.is_some();
    let reason_code = if verified {
        "ROOT_IDENTITY_REVALIDATED"
    } else {
        workspace_root_failure_code(
            failure.unwrap_or(WorkspaceRootRevalidationFailure::IdentityUnavailable),
        )
    };
    let outcome = if verified { "VERIFIED" } else { "UNAVAILABLE" };
    let expected_root_version = candidate.root.version;
    let mut root = candidate.root;
    let from_status = root.status.clone();
    // PAUSED is explicit owner intent. Loss of access to its folder changes the
    // ResourceLocation observation, not that intent; a later successful revalidation
    // must not silently resume observation for a paused root.
    let next_status = match (verified, from_status.as_str()) {
        (true, "UNAVAILABLE") => "ACTIVE",
        (true, status) => status,
        (false, "PAUSED") => "PAUSED",
        (false, _) => "UNAVAILABLE",
    };
    let root_changed = root.status != next_status;
    let observed_at = match verified_pair.as_ref() {
        Some(pair) => pair.0.observed_at.clone(),
        None => timestamp_now()?,
    };
    if root_changed {
        root.status = next_status.to_owned();
        root.updated_at = observed_at.clone();
        root.version = root
            .version
            .checked_add(1)
            .ok_or_else(|| "WorkspaceRoot version overflow".to_owned())?;
    }
    let mut location = candidate.location;
    location.availability = if verified { "AVAILABLE" } else { "UNAVAILABLE" }.to_owned();
    location.observed_at = observed_at.clone();

    // Each revalidation is a new observation. A stable ID derived only from the
    // outcome could replay an old AVAILABLE receipt after a later failed check and
    // prevent a subsequent successful observation from restoring current bindings.
    let request_id = random_id("rootrv")?;
    let correlation_id = request_id.replace("rootrv_", "cor_");
    let request = WorkspaceCreateRequest {
        principal_id: "service:workspace-root-revalidator".to_owned(),
        request_id: request_id.clone(),
        request_payload: json!({
            "operation": "workspace.root.revalidate.v1",
            "workspace_id": root.workspace_id,
            "workspace_root_id": root.workspace_root_id,
            "runtime_id": runtime_id,
            "runtime_incarnation_id": runtime_incarnation_id,
            "expected_root_version": expected_root_version,
            "outcome": outcome,
            "reason_code": reason_code,
        }),
    };
    let root_event = root_changed.then(|| EventDraft {
        event_id: format!("ev_{}_root", &request_id[7..]),
        workspace_id: root.workspace_id.clone(),
        entity_type: "WorkspaceRoot".to_owned(),
        entity_id: root.workspace_root_id.clone(),
        origin_runtime_id: runtime_id.to_owned(),
        entity_revision: root.version,
        hlc_timestamp: observed_at.clone(),
        correlation_id: correlation_id.clone(),
        causation_id: None,
        schema_version: 1,
        event_type: "workspace.root.status.changed.v1".to_owned(),
        payload: json!({
            "workspace_root_id": root.workspace_root_id,
            "from": from_status,
            "to": root.status,
            "reason_code": reason_code,
            "aggregate_version": root.version,
        }),
        recorded_at: observed_at.clone(),
    });
    let resource_id = candidate.resource.resource_id.clone();
    let resource_version = candidate.resource.version;
    let location_event = EventDraft {
        event_id: format!("ev_{}_location", &request_id[7..]),
        workspace_id: root.workspace_id.clone(),
        entity_type: "Resource".to_owned(),
        entity_id: resource_id.clone(),
        origin_runtime_id: runtime_id.to_owned(),
        entity_revision: resource_version,
        hlc_timestamp: observed_at.clone(),
        correlation_id,
        causation_id: None,
        schema_version: 1,
        event_type: "resource.location.changed.v1".to_owned(),
        payload: json!({
            "location_id": location.location_id,
            "resource_id": resource_id,
            "availability": location.availability,
            "observed_at": location.observed_at,
        }),
        recorded_at: observed_at,
    };
    store
        .commit_workspace_root_revalidation(WorkspaceRootRevalidationCommit {
            request,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: runtime_incarnation_id.to_owned(),
            expected_root_version,
            root,
            resource: candidate.resource,
            location,
            locator_binding: verified_pair.as_ref().map(|pair| pair.0.clone()),
            file_identity_binding: verified_pair.map(|pair| pair.1),
            root_event,
            location_event: Some(location_event),
        })
        .map_err(|_| "WorkspaceRoot revalidation could not be committed atomically".to_owned())
}

fn local_directory_failure(error: LocalDirectoryError) -> WorkspaceRootRevalidationFailure {
    match error {
        LocalDirectoryError::UnsupportedPlatform => {
            WorkspaceRootRevalidationFailure::UnsupportedPlatform
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        LocalDirectoryError::InvalidSelection => WorkspaceRootRevalidationFailure::InvalidLocator,
        LocalDirectoryError::IdentityChanged => WorkspaceRootRevalidationFailure::IdentityChanged,
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        LocalDirectoryError::NotDirectory | LocalDirectoryError::OpenFailed => {
            WorkspaceRootRevalidationFailure::IdentityUnavailable
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        LocalDirectoryError::ScanDeadlineExceeded => {
            WorkspaceRootRevalidationFailure::IdentityUnavailable
        }
    }
}

fn workspace_root_failure_code(failure: WorkspaceRootRevalidationFailure) -> &'static str {
    match failure {
        WorkspaceRootRevalidationFailure::NoPriorBinding => "NO_PRIOR_BINDING",
        WorkspaceRootRevalidationFailure::LocatorBindingMissing => "LOCATOR_BINDING_MISSING",
        WorkspaceRootRevalidationFailure::FileIdentityBindingMissing => {
            "FILE_IDENTITY_BINDING_MISSING"
        }
        WorkspaceRootRevalidationFailure::BindingMismatch => "BINDING_MISMATCH",
        WorkspaceRootRevalidationFailure::UnsupportedPlatform => "UNSUPPORTED_PLATFORM",
        WorkspaceRootRevalidationFailure::InvalidLocator => "INVALID_LOCATOR",
        WorkspaceRootRevalidationFailure::IdentityChanged => "IDENTITY_CHANGED",
        WorkspaceRootRevalidationFailure::IdentityUnavailable => "IDENTITY_UNAVAILABLE",
    }
}

fn fail_startup(
    data_directory: &Path,
    state: &mut RuntimeLocalState,
    blocker: &str,
    message: &str,
) -> Result<(), String> {
    state.transition(RuntimeState::Degraded, vec![blocker.to_owned()]);
    persist_state(data_directory, state)?;
    print_state(state)?;
    Err(message.to_owned())
}

/// Fail a post-registration service start (Operator bind or cleanup worker).
///
/// A clean recovery path can leave the durable catalog READY/ONLINE before those
/// services start. Demote that catalog entry so the process cannot exit while still
/// advertising usable readiness. When recovery already published DEGRADED, only the
/// private local status is refreshed — repeating DEGRADED→DEGRADED is forbidden.
fn fail_post_registration_service_start(
    data_directory: &Path,
    store: &impl RuntimeLifecycleStore,
    state: &mut RuntimeLocalState,
    incarnation_version: &mut u64,
    blocker: &str,
    message: &str,
) -> Result<(), String> {
    if state.recovery_state == RuntimeState::Ready {
        return fail_registered_startup(
            data_directory,
            store,
            state,
            incarnation_version,
            blocker,
            message,
        );
    }
    fail_startup(data_directory, state, blocker, message)
}

/// Persist a post-registration startup failure to both the local status record and the
/// authoritative Runtime catalog. The local status still becomes DEGRADED if the
/// durable transition itself fails, but the returned error makes that partial failure
/// explicit to the process supervisor/operator.
fn fail_registered_startup(
    data_directory: &Path,
    store: &impl RuntimeLifecycleStore,
    state: &mut RuntimeLocalState,
    incarnation_version: &mut u64,
    blocker: &str,
    message: &str,
) -> Result<(), String> {
    state.transition(RuntimeState::Degraded, vec![blocker.to_owned()]);
    let durable_result =
        persist_incarnation_transition(store, state, incarnation_version, RuntimeState::Degraded);
    persist_state(data_directory, state)?;
    print_state(state)?;
    match durable_result {
        Ok(()) => Err(message.to_owned()),
        Err(error) => Err(format!("{message}; {error}")),
    }
}

/// Persist the startup READY transition when all recovery and admission gates pass.
fn persist_ready_catalog_transition(
    data_directory: &Path,
    store: &impl RuntimeLifecycleStore,
    state: &mut RuntimeLocalState,
    incarnation_version: &mut u64,
) -> Result<(), String> {
    match persist_incarnation_transition(store, state, incarnation_version, RuntimeState::Ready) {
        Ok(()) => persist_state(data_directory, state),
        Err(transition_error) => {
            let mut blockers = state.blockers.clone();
            if !blockers
                .iter()
                .any(|blocker| blocker == "RUNTIME_LIFECYCLE_TRANSITION_FAILED")
            {
                blockers.push("RUNTIME_LIFECYCLE_TRANSITION_FAILED".to_owned());
            }
            state.transition(RuntimeState::Degraded, blockers);
            let local_result =
                persist_state(data_directory, state).and_then(|()| print_state(state));
            match local_result {
                Ok(()) => Err(format!(
                    "{transition_error}; startup failed closed after recording the local lifecycle blocker"
                )),
                Err(local_error) => Err(format!(
                    "{transition_error}; startup failed closed; {local_error}"
                )),
            }
        }
    }
}

/// Persist the first startup DEGRADED transition without retrying an ambiguous
/// catalog CAS. If the catalog rejects the transition, the private local status
/// remains the best available failure projection and Operator admission stays closed.
fn persist_degraded_catalog_transition(
    data_directory: &Path,
    store: &impl RuntimeLifecycleStore,
    state: &mut RuntimeLocalState,
    incarnation_version: &mut u64,
) -> Result<(), String> {
    match persist_incarnation_transition(store, state, incarnation_version, RuntimeState::Degraded)
    {
        Ok(()) => persist_state(data_directory, state),
        Err(transition_error) => {
            let mut blockers = state.blockers.clone();
            if !blockers
                .iter()
                .any(|blocker| blocker == "RUNTIME_LIFECYCLE_TRANSITION_FAILED")
            {
                blockers.push("RUNTIME_LIFECYCLE_TRANSITION_FAILED".to_owned());
            }
            state.transition(RuntimeState::Degraded, blockers);
            let local_result =
                persist_state(data_directory, state).and_then(|()| print_state(state));
            match local_result {
                Ok(()) => Err(format!(
                    "{transition_error}; startup failed closed after recording the local lifecycle blocker"
                )),
                Err(local_error) => Err(format!(
                    "{transition_error}; startup failed closed; {local_error}"
                )),
            }
        }
    }
}

/// Keep the private status projection aligned with recovery blockers discovered
/// after the initial durable transition. The durable catalog owns
/// availability; detailed local recovery blockers remain installation-local.
fn persist_final_recovery_blockers(
    data_directory: &Path,
    state: &mut RuntimeLocalState,
    blockers: &[RuntimeLifecycleBlocker],
) -> Result<(), String> {
    let blocker_codes = blockers
        .iter()
        .map(|blocker| blocker.code.clone())
        .collect::<Vec<_>>();
    let target_state = if blocker_codes.is_empty() {
        RuntimeState::Ready
    } else {
        RuntimeState::Degraded
    };
    if state.recovery_state != target_state || state.blockers != blocker_codes {
        state.transition(target_state, blocker_codes);
    }
    persist_state(data_directory, state)
}

/// Owns the Operator thread and attempts bounded shutdown on every early return.
/// A timeout is reported as unclean before Runtime state can advance to STOPPED; the
/// process supervisor then exits the old incarnation rather than admitting new work.
struct OperatorLifecycle {
    server: Option<OperatorServer>,
}

impl OperatorLifecycle {
    fn new(server: Option<OperatorServer>) -> Self {
        Self { server }
    }

    fn stop_admission(&mut self) -> Result<(), String> {
        match self.server.as_mut() {
            Some(server) => server.stop_admission(),
            None => Ok(()),
        }
    }

    fn stop(&mut self) -> Result<(), String> {
        if let Some(server) = self.server.take() {
            server.stop()
        } else {
            Ok(())
        }
    }

    fn wait_for_shutdown_signal_or_endpoint_failure(
        &mut self,
        shutdown_receiver: &mpsc::Receiver<()>,
    ) -> Result<(), String> {
        loop {
            match shutdown_receiver.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(()) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("daemon shutdown signal channel closed unexpectedly".to_owned());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }

            if self
                .server
                .as_ref()
                .is_some_and(OperatorServer::endpoint_finished)
            {
                return match self.stop() {
                    Err(error) => Err(error),
                    Ok(()) => Err("local Operator endpoint stopped unexpectedly".to_owned()),
                };
            }
        }
    }
}

impl Drop for OperatorLifecycle {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn persist_incarnation_transition(
    store: &impl RuntimeLifecycleStore,
    state: &RuntimeLocalState,
    incarnation_version: &mut u64,
    next_state: RuntimeState,
) -> Result<(), String> {
    let observed_at = timestamp_now()?;
    let recovery_state = runtime_state_name(next_state);
    let availability = match next_state {
        RuntimeState::Recovering => "RECOVERING",
        RuntimeState::Ready => "ONLINE",
        RuntimeState::Degraded => "DEGRADED",
        RuntimeState::Draining | RuntimeState::Stopping => "DRAINING",
        RuntimeState::Stopped => "OFFLINE",
        _ => return Err("unsupported durable Runtime transition".to_owned()),
    };
    let update = RuntimeIncarnationStateUpdate {
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        expected_version: *incarnation_version,
        recovery_state: recovery_state.to_owned(),
        availability: availability.to_owned(),
        observed_at: observed_at.clone(),
        stopped_at: (next_state == RuntimeState::Stopped).then_some(observed_at),
    };
    let record = store
        .transition_local_incarnation(update)
        .map_err(|_| "durable Runtime lifecycle transition failed".to_owned())?;
    *incarnation_version = record.version;
    Ok(())
}

fn startup_policy_name(policy: StartupPolicy) -> &'static str {
    match policy {
        StartupPolicy::Manual => "MANUAL",
        StartupPolicy::LoginBackground => "LOGIN_BACKGROUND",
        StartupPolicy::AlwaysOnService => "ALWAYS_ON_SERVICE",
    }
}

fn advance_to_stopping_after_operator_drain(
    state: &mut RuntimeLocalState,
    blockers: Vec<String>,
    drain_result: Result<(), String>,
) -> Result<(), String> {
    drain_result?;
    state.transition(RuntimeState::Stopping, blockers);
    Ok(())
}

fn timestamp_now() -> Result<String, String> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|_| "could not format Runtime lifecycle timestamp".to_owned())
}

pub fn print_status(data_directory: &Path) -> Result<(), String> {
    let path = data_directory.join(STATE_FILE);
    match read_state(&path)? {
        Some(state) => {
            let running = is_runtime_running(data_directory)?;
            let view = RuntimeStatusView {
                state: if running {
                    runtime_state_name(state.recovery_state).to_owned()
                } else if state.last_shutdown_clean {
                    "STOPPED".to_owned()
                } else {
                    "NOT_RUNNING".to_owned()
                },
                runtime_id: Some(state.runtime_id),
                local_incarnation_id: Some(state.local_incarnation_id),
                startup_policy: Some(state.startup_policy),
                recovered_from_unclean_shutdown: Some(state.recovered_from_unclean_shutdown),
                last_shutdown_clean: Some(state.last_shutdown_clean),
                blockers: Some(state.blockers),
                version: Some(state.version),
                process_running: running,
                last_state: Some(state.recovery_state),
            };
            let serialized = serde_json::to_string(&view)
                .map_err(|_| "could not serialize Runtime lifecycle status".to_owned())?;
            println!("{serialized}");
            Ok(())
        }
        None => {
            println!("{{\"state\":\"NOT_STARTED\"}}");
            Ok(())
        }
    }
}

#[derive(Serialize)]
struct RuntimeStatusView {
    state: String,
    runtime_id: Option<String>,
    local_incarnation_id: Option<String>,
    startup_policy: Option<StartupPolicy>,
    recovered_from_unclean_shutdown: Option<bool>,
    last_shutdown_clean: Option<bool>,
    blockers: Option<Vec<String>>,
    version: Option<u64>,
    process_running: bool,
    last_state: Option<RuntimeState>,
}

fn runtime_state_name(state: RuntimeState) -> &'static str {
    match state {
        RuntimeState::Starting => "STARTING",
        RuntimeState::Recovering => "RECOVERING",
        RuntimeState::Ready => "READY",
        RuntimeState::Degraded => "DEGRADED",
        RuntimeState::Draining => "DRAINING",
        RuntimeState::Stopping => "STOPPING",
        RuntimeState::Stopped => "STOPPED",
    }
}

fn is_runtime_running(data_directory: &Path) -> Result<bool, String> {
    let lock_path = data_directory.join(LOCK_FILE);
    reject_symlink_if_present(&lock_path)?;
    let file = match open_runtime_lock_file_read_only(&lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("could not inspect Runtime process lock".to_owned()),
    };
    // Probe with a shared lock on a strictly read-only handle so `litecoworkd status`
    // never creates `runtime.lock` or mutates file DACLs. A running Runtime holds an
    // exclusive lock, which causes `try_lock_shared` to fail with contention.
    match FileExt::try_lock_shared(&file) {
        Ok(()) => {
            FileExt::unlock(&file)
                .map_err(|_| "could not release Runtime status probe lock".to_owned())?;
            Ok(false)
        }
        Err(error) if is_instance_lock_contention_error(&error) => Ok(true),
        Err(_) => Err("could not determine whether Runtime is running".to_owned()),
    }
}

/// `fs2` reports `WouldBlock` for the Unix lock sentinel, but Windows exposes
/// `ERROR_LOCK_VIOLATION` with a different `io::ErrorKind`. Compare its documented
/// platform-specific contention error as well so a competing Runtime is reported
/// consistently without treating unrelated permission or I/O errors as ownership.
fn is_instance_lock_contention_error(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock
        || error.raw_os_error().is_some_and(|raw_os_error| {
            fs2::lock_contended_error().raw_os_error() == Some(raw_os_error)
        })
}

fn print_state(state: &RuntimeLocalState) -> Result<(), String> {
    let mut value = serde_json::to_value(state)
        .map_err(|_| "could not serialize Runtime lifecycle status".to_owned())?;
    if let Some(object) = value.as_object_mut() {
        object.remove("local_principal_id");
    }
    let serialized = serde_json::to_string(&value)
        .map_err(|_| "could not serialize Runtime lifecycle status".to_owned())?;
    println!("{serialized}");
    Ok(())
}

struct InstanceLock {
    file: File,
}

impl InstanceLock {
    fn acquire(data_directory: &Path) -> Result<Self, String> {
        let path = data_directory.join(LOCK_FILE);
        reject_symlink_if_present(&path)?;
        let file = open_runtime_lock_file(&path)
            .map_err(|_| "could not open the Runtime single-instance lock".to_owned())?;
        restrict_file_permissions(&path, &file)?;
        file.try_lock_exclusive().map_err(|error| {
            if is_instance_lock_contention_error(&error) {
                "another LiteCowork Runtime already owns this state directory".to_owned()
            } else {
                "could not acquire the Runtime single-instance lock".to_owned()
            }
        })?;
        Ok(Self { file })
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

fn read_state(path: &Path) -> Result<Option<RuntimeLocalState>, String> {
    let file = match open_runtime_state_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("could not read Runtime lifecycle state".to_owned()),
    };
    // Strictly read-only inspection: never mutate file DACLs during `status` or
    // startup state probes (`persist_state` already secures the file on write).
    validate_private_regular_file(&file, "Runtime lifecycle state")?;
    let mut bytes = Vec::new();
    file.take(1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|_| "could not read Runtime lifecycle state".to_owned())?;
    let state: RuntimeLocalState = serde_json::from_slice(&bytes)
        .map_err(|_| "Runtime lifecycle state is malformed or unsupported".to_owned())?;
    if state.schema_version != STATE_SCHEMA_VERSION || state.version == 0 {
        return Err("Runtime lifecycle state version is unsupported".to_owned());
    }
    Ok(Some(state))
}

fn persist_state(data_directory: &Path, state: &RuntimeLocalState) -> Result<(), String> {
    let bytes = serde_json::to_vec(state)
        .map_err(|_| "could not serialize Runtime lifecycle state".to_owned())?;
    let mut temporary = NamedTempFile::new_in(data_directory)
        .map_err(|_| "could not create a private Runtime state update".to_owned())?;
    temporary
        .write_all(&bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|_| "could not durably write Runtime lifecycle state".to_owned())?;
    #[cfg(windows)]
    windows_local_security::secure_current_user_file(temporary.path())
        .map_err(|_| "could not restrict Runtime lifecycle state access".to_owned())?;
    let destination = data_directory.join(STATE_FILE);
    temporary
        .persist(&destination)
        .map_err(|_| "could not atomically replace Runtime lifecycle state".to_owned())?;
    sync_directory(data_directory)
}

fn ensure_private_state_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    let existed = path.exists();
    fs::create_dir_all(path)
        .map_err(|_| "could not create the Runtime state directory".to_owned())?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| "could not inspect the Runtime state directory".to_owned())?;
    if metadata_is_reparse_point(&metadata) || !metadata.is_dir() {
        return Err("Runtime state path must be a real directory".to_owned());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = metadata.permissions().mode();
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err("Runtime state directory must be owned by the current user".to_owned());
        }
        if existed && mode & 0o077 != 0 {
            return Err("Runtime state directory permissions are too broad".to_owned());
        }
        if !existed {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|_| "could not restrict Runtime state directory permissions".to_owned())?;
        }
    }
    #[cfg(windows)]
    {
        windows_local_security::secure_current_user_directory(path)
            .map_err(|_| "could not restrict Runtime state directory access".to_owned())?;
        let metadata = fs::symlink_metadata(path)
            .map_err(|_| "could not inspect the Runtime state directory".to_owned())?;
        if metadata_is_reparse_point(&metadata) || !metadata.is_dir() {
            return Err("Runtime state path must be a real directory".to_owned());
        }
    }
    Ok(())
}

fn restrict_file_permissions(path: &Path, file: &File) -> Result<(), String> {
    validate_current_user_regular_file(file, "Runtime lock")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // This branch hardens and inspects the already-validated descriptor, so
        // the path itself is only consumed by the Windows branch below.
        let _ = path;
        let metadata = file
            .metadata()
            .map_err(|_| "could not inspect Runtime lock permissions".to_owned())?;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err("Runtime lock permissions are too broad".to_owned());
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| "could not restrict Runtime lock permissions".to_owned())?;
    }
    #[cfg(windows)]
    windows_local_security::secure_current_user_file(path)
        .map_err(|_| "could not restrict Runtime lock access".to_owned())?;
    Ok(())
}

/// Opens the process lock without following a last-component symlink. The initial
/// lstat remains useful for a clear error, but security depends on the open flags and
/// validation of the descriptor actually returned by the kernel.
fn open_runtime_lock_file(path: &Path) -> Result<File, std::io::Error> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};

        let descriptor = open(
            path,
            OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|error| std::io::Error::from_raw_os_error(error.raw_os_error()))?;
        let file = File::from(descriptor);
        validate_current_user_regular_file(&file, "Runtime lock").map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "unsafe Runtime lock file",
            )
        })?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        use std::os::windows::fs::OpenOptionsExt;

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        validate_current_user_regular_file(&file, "Runtime lock").map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "unsafe Runtime lock file",
            )
        })?;
        Ok(file)
    }
}

/// Opens an existing process lock file strictly read-only without creating it or
/// mutating its DACL, used by `litecoworkd status` probes.
fn open_runtime_lock_file_read_only(path: &Path) -> Result<File, std::io::Error> {
    let file = open_runtime_state_file(path)?;
    validate_current_user_regular_file(&file, "Runtime lock").map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "unsafe Runtime lock file",
        )
    })?;
    Ok(file)
}

fn open_runtime_state_file(path: &Path) -> Result<File, std::io::Error> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};

        let descriptor = open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|error| std::io::Error::from_raw_os_error(error.raw_os_error()))?;
        Ok(File::from(descriptor))
    }
    #[cfg(not(unix))]
    {
        use std::os::windows::fs::OpenOptionsExt;

        OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }
}

fn validate_private_regular_file(file: &File, label: &str) -> Result<(), String> {
    validate_current_user_regular_file(file, label)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = file
            .metadata()
            .map_err(|_| format!("could not inspect {label} permissions"))?;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(format!("{label} permissions are too broad"));
        }
    }
    Ok(())
}

fn validate_current_user_regular_file(file: &File, label: &str) -> Result<(), String> {
    let metadata = file
        .metadata()
        .map_err(|_| format!("could not inspect {label} file"))?;
    if !metadata.is_file() {
        return Err(format!("{label} must be a regular file"));
    }
    if metadata_is_reparse_point(&metadata) {
        return Err(format!("{label} must not be a reparse point"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(format!("{label} must be owned by the current user"));
        }
    }
    Ok(())
}

fn reject_symlink_if_present(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata_is_reparse_point(&metadata) || !metadata.is_file() => {
            Err("Runtime lock path must be a regular file".to_owned())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("could not inspect Runtime lock path".to_owned()),
    }
}

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

fn metadata_is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn random_id(prefix: &str) -> Result<String, String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "secure random generation failed".to_owned())?;
    Ok(format!("{prefix}_{}", hex::encode(bytes)))
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| "could not sync Runtime state directory".to_owned())?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

include!("../runtime_tests.rs");
