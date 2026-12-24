fn permission_resource_label(root: &Path, raw: &str, ordinal: usize) -> Option<String> {
    if raw.is_empty() || raw.len() > 4_096 || raw.chars().any(char::is_control) {
        return None;
    }
    let root = permission_path_without_verbatim_prefix(root);
    let path = permission_path_without_verbatim_prefix(Path::new(raw));
    let relative = if path.is_absolute() {
        match path.strip_prefix(&root) {
            Ok(relative) => relative,
            Err(_) => return Some(format!("External resource {ordinal}")),
        }
    } else {
        path.as_path()
    };
    let components = relative.components().collect::<Vec<_>>();
    if components.is_empty()
        || components
            .iter()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return None;
    }

    let mut candidate = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        candidate.push(component.as_os_str());
        let metadata = std::fs::symlink_metadata(&candidate).ok()?;
        if is_permission_resource_link_or_reparse(&metadata)
            || (index + 1 < components.len() && !metadata.is_dir())
        {
            return None;
        }
    }

    let display = relative.to_str()?.replace('\\', "/");
    if display.is_empty() || display.len() > 128 || display.chars().any(char::is_control) {
        return None;
    }
    Some(display)
}

#[cfg(windows)]
fn is_permission_resource_link_or_reparse(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_permission_resource_link_or_reparse(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Closed diagnostic classes for failures after durable turn admission. Never add provider
/// or storage error text here: diagnostics are an operational index, not a detail channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DispatchFailureClass {
    HostResolution,
    BindingLookup,
    ProfileLookup,
    ModuleSelection,
    DispatchIntentClaim,
    DispatchIntentMissing,
    SessionReservation,
    ProviderExecution,
    Settlement,
    BlockingTask,
}

impl DispatchFailureClass {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::HostResolution => "HOST_RESOLUTION",
            Self::BindingLookup => "BINDING_LOOKUP",
            Self::ProfileLookup => "PROFILE_LOOKUP",
            Self::ModuleSelection => "MODULE_SELECTION",
            Self::DispatchIntentClaim => "DISPATCH_INTENT_CLAIM",
            Self::DispatchIntentMissing => "DISPATCH_INTENT_MISSING",
            Self::SessionReservation => "SESSION_RESERVATION",
            Self::ProviderExecution => "PROVIDER_EXECUTION",
            Self::Settlement => "SETTLEMENT",
            Self::BlockingTask => "BLOCKING_TASK",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DispatchClaimReconciliation {
    Owned,
    NotOwned,
    Retry,
    MissingOrMalformed,
}

fn reconcile_dispatch_claim(
    intent: Option<&ConversationDispatchIntent>,
    local_incarnation_id: &str,
) -> DispatchClaimReconciliation {
    let Some(intent) = intent else {
        return DispatchClaimReconciliation::MissingOrMalformed;
    };
    if local_incarnation_id.trim().is_empty() {
        return DispatchClaimReconciliation::MissingOrMalformed;
    }
    match intent.state {
        ConversationDispatchState::Unclaimed => {
            if intent.claimed_by_runtime_incarnation.is_none() {
                DispatchClaimReconciliation::Retry
            } else {
                DispatchClaimReconciliation::MissingOrMalformed
            }
        }
        ConversationDispatchState::Claimed => match intent
            .claimed_by_runtime_incarnation
            .as_deref()
            .filter(|owner| !owner.trim().is_empty())
        {
            Some(owner) if owner == local_incarnation_id => DispatchClaimReconciliation::Owned,
            Some(_) => DispatchClaimReconciliation::NotOwned,
            None => DispatchClaimReconciliation::MissingOrMalformed,
        },
        ConversationDispatchState::Settled => DispatchClaimReconciliation::NotOwned,
    }
}

/// Retry only transient local-store failures. `settle_attempt_failed` re-reads durable
/// state on each attempt, so an acknowledgement lost after commit is recognized as an
/// already-settled terminal turn. A non-transient or exhausted failure stays typed for
/// startup recovery; error details never become diagnostics.
fn settle_dispatch_failure(
    failure: DispatchFailureClass,
    settle: impl FnMut() -> Result<(), storage_core::StoreError>,
) -> DispatchFailureClass {
    match retry_transient_store_commit(3, Duration::from_millis(100), settle) {
        Ok(()) => failure,
        Err(_) => DispatchFailureClass::Settlement,
    }
}

/// A claimed turn whose pinned host is unavailable has a known, non-provider outcome.
/// Retry transient local settlement failures so the current daemon can persist that outcome
/// without waiting for restart; if settlement still cannot be confirmed, the claimed
/// durable intent remains available to startup recovery.
fn settle_unavailable_host_attempt(
    settle: impl FnMut() -> Result<(), storage_core::StoreError>,
) -> Result<(), DispatchFailureClass> {
    retry_transient_store_commit(3, Duration::from_millis(100), settle)
        .map_err(|_| DispatchFailureClass::Settlement)
}

/// Host-normalized final-response identity. A native session handle must never
/// enter the durable commit key or its request payload. The existing internal
/// turn/retry scope disambiguates provider message identifiers across sessions.
pub(crate) fn provider_response_commit_identity(
    turn_id: &str,
    retry_ordinal: u32,
    message_id: &str,
) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"litecowork.response-commit.v1");
    digest.update((turn_id.len() as u64).to_be_bytes());
    digest.update(turn_id.as_bytes());
    digest.update(retry_ordinal.to_be_bytes());
    digest.update((message_id.len() as u64).to_be_bytes());
    digest.update(message_id.as_bytes());
    format!("response-sha256:{}", hex::encode(digest.finalize()))
}

fn now_utc_rfc3339() -> String {
    let now = time::OffsetDateTime::now_utc();
    now.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                now.year(),
                now.month() as u8,
                now.day(),
                now.hour(),
                now.minute(),
                now.second()
            )
        })
}

fn generate_id(prefix: &str) -> String {
    let mut bytes = [0_u8; 16];
    if let Err(e) = getrandom::fill(&mut bytes) {
        eprintln!("WARNING: getrandom failed in generate_id: {e:?}");
        let nanos = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
        return format!("{}_{:x}", prefix, nanos);
    }
    format!("{}_{}", prefix, hex::encode(bytes))
}

fn resolve_workspace_working_dir(
    store: &SqliteWorkspaceStore,
    principal_id: &str,
    workspace_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Option<PathBuf> {
    use storage_core::{WorkspaceRootRevalidationBindings, WorkspaceRootStore};
    if let Ok(roots) = store.list_workspace_roots(workspace_id, Some("ACTIVE"), None, None, 1)
        && let Some(first) = roots.first()
        && let Ok(Some(candidate)) = store.get_workspace_root_scan_candidate(
            principal_id,
            workspace_id,
            &first.root.workspace_root_id,
            runtime_id,
            runtime_incarnation_id,
        )
    {
        match candidate.bindings {
            WorkspaceRootRevalidationBindings::CurrentIncarnation { locator, .. }
            | WorkspaceRootRevalidationBindings::Previous { locator, .. } => {
                // `private_locator` is an opaque encoded locator (for example
                // `unix-path-b64:`), never a filesystem path. Building a PathBuf
                // from the encoded string can never name an existing directory,
                // so the Workspace root was silently ignored and the agent child
                // ran in the daemon's own working directory instead.
                if let Some(path) = crate::local_filesystem::decode_workspace_root_locator_path(
                    &locator.private_locator,
                ) && path.is_dir()
                {
                    return Some(path);
                }
            }
            _ => {}
        }
    }
    // Fail closed. A turn that cannot resolve its own Workspace root must not run an
    // agent in an unrelated directory: the daemon's current directory is not an
    // authorization the user granted, and silently using it hid a decoding defect.
    None
}

/// Returns the exact CAS version committed by STARTING reservation and the next
/// AgentSession event revision for activation. SQLite stores versions as signed i64.
fn session_activation_versions(starting_version: u64) -> Option<(u64, u64)> {
    if starting_version == 0 {
        return None;
    }
    let active_version = starting_version.checked_add(1)?;
    if active_version > i64::MAX as u64 {
        return None;
    }
    Some((starting_version, active_version))
}

/// Live per-turn Stop signals keyed by `(turn_id, retry_ordinal)`.
type CancelRegistry = Arc<Mutex<HashMap<(String, u32), CancelSignal>>>;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct DispatchAttemptKey {
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    retry_ordinal: u32,
}

/// Prevents exact idempotent request replays from running concurrent pre-claim setup
/// paths in the same Runtime. The durable dispatch-intent CAS remains the cross-process
/// owner; this registry closes the earlier in-process race before that CAS is reached.
#[derive(Clone, Default)]
struct DispatchRegistry {
    active: Arc<Mutex<HashSet<DispatchAttemptKey>>>,
}

impl DispatchRegistry {
    fn register(&self, key: DispatchAttemptKey) -> Option<DispatchRegistration> {
        let mut active = match self.active.lock() {
            Ok(active) => active,
            Err(poisoned) => {
                let active = poisoned.into_inner();
                self.active.clear_poison();
                active
            }
        };
        if !active.insert(key.clone()) {
            return None;
        }
        Some(DispatchRegistration {
            registry: self.clone(),
            key,
        })
    }
}

/// Releases an in-process dispatch owner when its blocking lifecycle exits, including
/// panic and cancellation paths. The guard is moved into the blocking task so dropping
/// an HTTP waiter cannot release ownership while native work is still running.
struct DispatchRegistration {
    registry: DispatchRegistry,
    key: DispatchAttemptKey,
}

impl Drop for DispatchRegistration {
    fn drop(&mut self) {
        let mut active = match self.registry.active.lock() {
            Ok(active) => active,
            Err(poisoned) => {
                let active = poisoned.into_inner();
                self.registry.active.clear_poison();
                active
            }
        };
        active.remove(&self.key);
    }
}

/// Removes a turn attempt's Stop signal when its dispatch ends, however it ends.
struct CancelRegistration {
    registry: CancelRegistry,
    key: (String, u32),
}

impl Drop for CancelRegistration {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.registry.lock() {
            registry.remove(&self.key);
        }
    }
}

#[derive(Clone)]
pub struct AgentSessionSupervisor {
    store: SqliteWorkspaceStore,
    runtime_id: String,
    presentation_binder: crate::presentation_binder::PresentationBinder,
    cancels: CancelRegistry,
    dispatches: DispatchRegistry,
    native_permissions: NativePermissionRegistry,
    host_supervisor: DynHostSupervisor,
    attempt_stop_registry: crate::task_control_service::AttemptStopRegistry,
}

impl AgentSessionSupervisor {
    pub fn new(store: SqliteWorkspaceStore, runtime_id: String) -> Self {
        let presentation_binder =
            crate::presentation_binder::PresentationBinder::new(store.clone());
        Self {
            store,
            runtime_id,
            presentation_binder,
            cancels: Arc::new(Mutex::new(HashMap::new())),
            dispatches: DispatchRegistry::default(),
            native_permissions: NativePermissionRegistry::default(),
            host_supervisor: DynHostSupervisor::default(),
            attempt_stop_registry: crate::task_control_service::AttemptStopRegistry::default(),
        }
    }

    pub(crate) fn attempt_stop_registry(&self) -> crate::task_control_service::AttemptStopRegistry {
        self.attempt_stop_registry.clone()
    }

    pub(crate) fn list_live_native_permissions(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        retry_ordinal: u32,
        agent_session_id: &str,
        runtime_incarnation_id: &str,
    ) -> NativePermissionAttemptSnapshot {
        self.native_permissions.snapshot(
            workspace_id,
            conversation_id,
            turn_id,
            retry_ordinal,
            agent_session_id,
            runtime_incarnation_id,
        )
    }

    pub(crate) fn list_workspace_live_native_permissions(
        &self,
        workspace_id: &str,
    ) -> Vec<NativePermissionWorkspaceItemView> {
        self.native_permissions.workspace_snapshot(workspace_id)
    }

    pub(crate) async fn reply_live_native_permission(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        retry_ordinal: u32,
        principal_id: &str,
        agent_session_id: &str,
        runtime_incarnation_id: &str,
        token: &str,
        idempotency_key: &str,
        decision: NativePermissionDecision,
    ) -> Result<NativePermissionPromptView, NativePermissionReplyError> {
        let scope = self
            .native_permissions
            .scope_for_token(
                workspace_id,
                conversation_id,
                turn_id,
                retry_ordinal,
                agent_session_id,
                runtime_incarnation_id,
                token,
            )
            .map_err(NativePermissionReplyError::from)?;
        match self
            .native_permissions
            .begin_reply(&scope, token, principal_id, idempotency_key, decision)
            .map_err(NativePermissionReplyError::from)?
        {
            NativePermissionReplyStart::Replay(view) => Ok(view),
            NativePermissionReplyStart::Dispatch(sender) => {
                let (completed, response) = tokio::sync::oneshot::channel();
                let command = NativePermissionCommand {
                    prompt_token: token.to_owned(),
                    decision,
                    completed,
                };
                if let Err(error) = sender.try_send(command) {
                    self.native_permissions.rollback_unaccepted_reply(
                        &scope,
                        token,
                        principal_id,
                        idempotency_key,
                    );
                    return Err(match error {
                        TrySendError::Full(_) => NativePermissionReplyError::Unavailable,
                        TrySendError::Disconnected(_) => NativePermissionReplyError::SessionEnded,
                    });
                }
                if let Some(view) = self.native_permissions.view_for_scope(&scope, token) {
                    publish_native_permission_prompt(
                        crate::transient_frames::transient_bus(),
                        &scope,
                        &view,
                    );
                }
                // Canceling the HTTP waiter does not cancel an already-admitted owner
                // command. The Runtime still settles its local state and never replays.
                let _ = response.await;
                self.native_permissions
                    .view_for_scope(&scope, token)
                    .ok_or(NativePermissionReplyError::SessionEnded)
            }
        }
    }

    /// Signals the live dispatch of one turn attempt to interrupt its native session.
    /// Returns `false` when no dispatch of this Runtime currently owns the attempt
    /// (for example after a restart), in which case the startup recovery sweep settles
    /// it. The signal is a request only; CANCELLED is committed after observed quiescence.
    pub fn request_cancel(&self, turn_id: &str, retry_ordinal: u32) -> bool {
        let Ok(registry) = self.cancels.lock() else {
            return false;
        };
        match registry.get(&(turn_id.to_owned(), retry_ordinal)) {
            Some(signal) => {
                signal.request();
                true
            }
            None => false,
        }
    }

    fn register_cancel(
        &self,
        turn_id: &str,
        retry_ordinal: u32,
    ) -> (CancelSignal, CancelRegistration) {
        let signal = CancelSignal::new();
        let key = (turn_id.to_owned(), retry_ordinal);
        if let Ok(mut registry) = self.cancels.lock() {
            registry.insert(key.clone(), signal.clone());
        }
        (
            signal,
            CancelRegistration {
                registry: Arc::clone(&self.cancels),
                key,
            },
        )
    }

    /// Dispatches a submitted ConversationTurn through the full native agent lifecycle.
    pub async fn dispatch_turn(
        &self,
        local_incarnation_id: &str,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn: ConversationTurn,
        correlation_id: &str,
    ) -> Result<(), DispatchFailureClass> {
        let Some(dispatch_registration) = self.dispatches.register(DispatchAttemptKey {
            workspace_id: workspace_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            turn_id: turn.turn_id.clone(),
            retry_ordinal: turn.retry_ordinal,
        }) else {
            // An exact idempotent replay is already owned by this Runtime. It must not
            // perform pre-claim lookups whose failure could settle the active attempt.
            return Ok(());
        };
        let store = self.store.clone();
        let runtime_id = self.runtime_id.clone();
        let supervisor = self.clone();
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let turn_id = turn.turn_id.clone();
        let local_incarnation_id = local_incarnation_id.to_owned();
        let correlation = correlation_id.to_owned();
        let join_recovery_session_id = Arc::new(std::sync::OnceLock::<String>::new());
        let worker_recovery_session_id = Arc::clone(&join_recovery_session_id);
        let join_recovery_claimed = Arc::new(std::sync::OnceLock::<()>::new());
        let worker_recovery_claimed = Arc::clone(&join_recovery_claimed);
        let recovery_store = store.clone();
        let recovery_runtime_id = runtime_id.clone();
        let recovery_principal = principal.clone();
        let recovery_workspace = workspace.clone();
        let recovery_conversation = conversation.clone();
        let recovery_turn_id = turn_id.clone();
        let recovery_correlation = correlation.clone();

        let dispatch_task = tokio::task::spawn_blocking(move || {
            let _dispatch_registration = dispatch_registration;
            let mut session_id_for_failure: Option<String> = None;
            let mut owns_dispatch_intent = false;
            let dispatch_result = (|| -> Result<(), DispatchFailureClass> {
                let conv_store = SqliteConversationStore::new(store.clone());

                // The durable intent is the cross-Runtime ownership fence. Claim it
                // before any preflight lookup can fail and settle the attempt. A losing
                // dispatcher must leave the winning Runtime's live turn untouched.
                let now = now_utc_rfc3339();
                let claim_result = conv_store.claim_conversation_dispatch_intent(
                    &turn_id,
                    turn.retry_ordinal,
                    &local_incarnation_id,
                    &now,
                );
                let claim_resolution = match claim_result {
                    Ok(true) => DispatchClaimReconciliation::Owned,
                    Ok(false) | Err(_) => {
                        match conv_store
                            .get_conversation_dispatch_intent(&turn_id, turn.retry_ordinal)
                        {
                            Ok(intent) => {
                                reconcile_dispatch_claim(intent.as_ref(), &local_incarnation_id)
                            }
                            Err(StoreError::Integrity(_) | StoreError::Invalid(_)) => {
                                DispatchClaimReconciliation::MissingOrMalformed
                            }
                            Err(_) => DispatchClaimReconciliation::Retry,
                        }
                    }
                };
                match claim_resolution {
                    DispatchClaimReconciliation::Owned => {}
                    DispatchClaimReconciliation::NotOwned => return Ok(()),
                    DispatchClaimReconciliation::Retry => {
                        return Err(DispatchFailureClass::DispatchIntentClaim);
                    }
                    DispatchClaimReconciliation::MissingOrMalformed => {
                        return Err(DispatchFailureClass::DispatchIntentMissing);
                    }
                }
                owns_dispatch_intent = true;
                let _ = worker_recovery_claimed.set(());
                let (cancel, _cancel_registration) =
                    supervisor.register_cancel(&turn_id, turn.retry_ordinal);

                // 1. Resolve host for turn
                let host_opt = conv_store
                    .resolve_conversation_session_host_for_turn(
                        &principal,
                        &workspace,
                        &conversation,
                        &turn_id,
                    )
                    .map_err(|_| DispatchFailureClass::HostResolution)?;

                let Some(host) = host_opt else {
                    // No eligible host: settle the attempt FAILED (AGENT_UNAVAILABLE).
                    settle_unavailable_host_attempt(|| {
                        settle_attempt_failed(
                            &store,
                            &runtime_id,
                            &principal,
                            &workspace,
                            &conversation,
                            &turn_id,
                            None,
                            "AGENT_UNAVAILABLE",
                            &correlation,
                            None,
                        )
                    })?;
                    return Ok(());
                };

                // 2. Query provider key and profile via published AgentCatalogStore trait
                let binding = store
                    .get_agent_binding(&principal, &workspace, &host.agent_binding_id)
                    .map_err(|_| DispatchFailureClass::BindingLookup)?
                    .ok_or(DispatchFailureClass::BindingLookup)?;

                let profiles = store
                    .list_agent_profiles(&principal, &workspace, &now)
                    .map_err(|_| DispatchFailureClass::ProfileLookup)?;

                let provider_key = profiles
                    .iter()
                    .find(|p| p.profile.agent_profile_id == binding.agent_profile_id)
                    .map(|p| p.profile.provider_key.clone())
                    .ok_or(DispatchFailureClass::ProfileLookup)?;

                // 001-T33: select exact module + fresh sealed descriptor before
                // reserving STARTING. Pin harness_descriptor_digest on the session
                // so recovery/activation carry the admitted digest; foreign/stale
                // modules settle closed with no native spawn and no STARTING row.
                let turn_selection = {
                    let descriptor_service =
                        crate::agents::descriptor_service::AgentDescriptorService::shared();
                    let selection_now = std::time::SystemTime::now();
                    let selection_now_rfc = now.clone();
                    let loaded_descriptor = descriptor_service
                        .module_for_provider(&provider_key)
                        .and_then(|manifest| {
                            descriptor_service
                                .current(
                                    &store,
                                    manifest,
                                    &host.runtime_id,
                                    &host.runtime_incarnation_id,
                                    &selection_now_rfc,
                                )
                                .ok()
                                .flatten()
                        });
                    crate::agents::turn_dispatch::resolve_production_turn_dispatch(
                        &provider_key,
                        loaded_descriptor.as_ref(),
                        selection_now,
                    )
                };
                let turn_selection = match turn_selection {
                    Ok(selection) => selection,
                    Err(refuse) => {
                        settle_unavailable_host_attempt(|| {
                            settle_attempt_failed(
                                &store,
                                &runtime_id,
                                &principal,
                                &workspace,
                                &conversation,
                                &turn_id,
                                None,
                                refuse.reason_code(),
                                &correlation,
                                None,
                            )
                        })?;
                        return Ok(());
                    }
                };
                // ACP (and any other non-production) factories refuse before
                // STARTING so no harness_descriptor_digest pin is committed.
                if let Err(refuse) =
                    crate::agents::adapter_factory::require_production_dispatchable(&turn_selection)
                {
                    settle_unavailable_host_attempt(|| {
                        settle_attempt_failed(
                            &store,
                            &runtime_id,
                            &principal,
                            &workspace,
                            &conversation,
                            &turn_id,
                            None,
                            refuse.reason_code(),
                            &correlation,
                            None,
                        )
                    })?;
                    return Ok(());
                }
                let Some(harness_descriptor_digest) =
                    crate::agents::turn_dispatch::starting_session_harness_digest(&turn_selection)
                else {
                    return Err(DispatchFailureClass::ModuleSelection);
                };

                // 4. Reserve STARTING session
                let session_id = generate_id("ses");
                // This path currently launches one locally owned process per session.
                // Give each process a distinct durable host identity; a terminal host
                // record is never recycled as a live process on a later turn.
                let host_instance_id = format!("host-{session_id}");
                session_id_for_failure = Some(session_id.clone());
                let _ = worker_recovery_session_id.set(session_id.clone());
                let start = ConversationAgentSessionStart {
                    request: WorkspaceCreateRequest {
                        principal_id: principal.clone(),
                        request_id: format!("req-start-{}", session_id),
                        request_payload: json!({ "agent_session_id": session_id }),
                    },
                    session: AgentSessionRecord {
                        agent_session_id: session_id.clone(),
                        workspace_id: workspace.clone(),
                        scope_kind: "CONVERSATION".to_owned(),
                        conversation_id: Some(conversation.clone()),
                        conversation_turn_id: Some(turn_id.clone()),
                        task_id: None,
                        task_spec_revision: None,
                        attempt_id: None,
                        agent_binding_id: host.agent_binding_id.clone(),
                        endpoint_id: host.endpoint_id.clone(),
                        runtime_id: host.runtime_id.clone(),
                        runtime_incarnation_id: host.runtime_incarnation_id.clone(),
                        configuration_digest: None,
                        harness_descriptor_digest: Some(harness_descriptor_digest.clone()),
                        status: "STARTING".to_owned(),
                        started_at: now.clone(),
                        last_event_at: Some(now.clone()),
                        closed_at: None,
                        version: 1,
                    },
                    event: EventDraft {
                        event_id: generate_id("ev"),
                        workspace_id: workspace.clone(),
                        entity_type: "AgentSession".to_owned(),
                        entity_id: session_id.clone(),
                        origin_runtime_id: runtime_id.clone(),
                        entity_revision: 1,
                        hlc_timestamp: now.clone(),
                        correlation_id: correlation.clone(),
                        causation_id: None,
                        schema_version: 1,
                        event_type: "agent.session.starting.v1".to_owned(),
                        // Exact payload shape is enforced by
                        // `start_conversation_agent_session`; harness/module pins
                        // live on the AgentSession row, not this event body.
                        payload: json!({
                            "agent_session_id": session_id,
                            "scope": {
                                "kind": "CONVERSATION",
                                "conversation_id": conversation,
                                "conversation_turn_id": turn_id,
                            },
                            "task_spec_revision": null,
                            "agent_binding_id": host.agent_binding_id,
                            "endpoint_id": host.endpoint_id,
                            "runtime_id": host.runtime_id,
                            "runtime_incarnation_id": host.runtime_incarnation_id,
                            "session_state": "STARTING",
                            "reported_at": now,
                        }),
                        recorded_at: now.clone(),
                    },
                };

                let committed_session = store
                    .start_conversation_agent_session(start)
                    .map_err(|error| {
                        // Temporary host-gated diagnosis for Batch 5 E2E-01: surface the
                        // exact store refusal that collapses into SESSION_RESERVATION.
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "conversation.session_reservation.failed",
                                "turn_id": turn_id,
                                "error": format!("{error:?}"),
                            })
                        );
                        DispatchFailureClass::SessionReservation
                    })?;
                if committed_session.session.harness_descriptor_digest.as_deref()
                    != Some(turn_selection.descriptor_digest.as_str())
                {
                    return Err(DispatchFailureClass::ModuleSelection);
                }

                // 5. Execute native interaction based on provider_key
                let run_res = execute_agent_turn(
                    &store,
                    &runtime_id,
                    &principal,
                    &workspace,
                    &conversation,
                    &turn_id,
                    turn.version,
                    turn.retry_ordinal,
                    &session_id,
                    committed_session.session.version,
                    &host_instance_id,
                    &host.agent_binding_id,
                    &provider_key,
                    &binding.agent_profile_id,
                    &host.endpoint_id,
                    &host.runtime_id,
                    &host.runtime_incarnation_id,
                    &correlation,
                    &cancel,
                    &supervisor.native_permissions,
                    &supervisor.host_supervisor,
                    &supervisor.presentation_binder,
                    &turn_selection,
                );
                // Transient presentation control frame: a committed message supersedes the
                // transient text; any other end leaves it marked incomplete in the UI.
                // An unconfirmed Stop carries the typed STOP_UNCONFIRMED recovery state
                // (001-T07): the durable turn stays CANCEL_REQUESTED, never CANCELLED.
                {
                    let committed = matches!(run_res, Ok(TurnOutcome::Committed))
                        .then(|| format!("msg-agent-{turn_id}-{}", turn.retry_ordinal));
                    let recovery = matches!(run_res, Ok(TurnOutcome::StopUnconfirmed))
                        .then_some(crate::transient_frames::STOP_UNCONFIRMED_RECOVERY_STATE);
                    crate::transient_frames::TurnFramePublisher::new(
                        crate::transient_frames::transient_bus().clone(),
                        &workspace,
                        &conversation,
                        &turn_id,
                        &session_id,
                        turn.retry_ordinal,
                    )
                    .settle(committed.as_deref(), recovery);
                }
                match run_res {
                    Ok(_outcome) => {}
                    Err(err) => {
                        // Temporary host-gated diagnosis for Batch 5 E2E-01: surface the
                        // closed String failure that collapses into PROVIDER_EXECUTION.
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "conversation.provider_execution.failed",
                                "turn_id": turn_id,
                                "error": err,
                            })
                        );
                        // Settle whatever the store currently holds: the attempt FAILED and
                        // its session LOST, so Retry can reserve a fresh session. A turn the
                        // user already cancelled or a settled one is left untouched.
                        settle_attempt_failed(
                            &store,
                            &runtime_id,
                            &principal,
                            &workspace,
                            &conversation,
                            &turn_id,
                            Some(&session_id),
                            "CONVERSATION_SESSION_ADMISSION_UNAVAILABLE",
                            &correlation,
                            None,
                        )
                        .map_err(|_| DispatchFailureClass::Settlement)?;
                        // Preserve only a closed classification; the error can contain native
                        // provider text, prompt fragments, or implementation details.
                        return Err(DispatchFailureClass::ProviderExecution);
                    }
                }

                Ok(())
            })();

            if let Err(failure) = dispatch_result {
                if !owns_dispatch_intent {
                    // A failed/ambiguous CAS does not prove ownership. Keep the durable
                    // intent for reconciliation; this dispatcher may not settle it.
                    return Err(failure);
                }
                // Every post-admission setup/dispatch error attempts to settle the exact
                // attempt. If storage is unavailable, the durable intent remains fenced
                // for the existing startup recovery sweep; report only a typed class.
                return Err(settle_dispatch_failure(failure, || {
                    settle_attempt_failed(
                        &store,
                        &runtime_id,
                        &principal,
                        &workspace,
                        &conversation,
                        &turn_id,
                        session_id_for_failure.as_deref(),
                        "CONVERSATION_SESSION_ADMISSION_UNAVAILABLE",
                        &correlation,
                        None,
                    )
                }));
            }
            Ok(())
        });

        join_dispatch_or_recover(dispatch_task.await, move || {
            if join_recovery_claimed.get().is_none() {
                // A panic before a confirmed claim is not authority to settle another
                // Runtime's attempt. The durable startup sweep owns reconciliation.
                return DispatchFailureClass::BlockingTask;
            }
            let session_id = join_recovery_session_id.get().cloned();
            recover_blocking_dispatch_failure(
                &recovery_store,
                &recovery_runtime_id,
                &recovery_principal,
                &recovery_workspace,
                &recovery_conversation,
                &recovery_turn_id,
                session_id.as_deref(),
                &recovery_correlation,
            )
        })
        .await
    }
    /// Dispatches one native Task-planning turn and stages its proposal (005-T05/T10).
    ///
    /// Order is fail-closed at every step: isolation proof → planning preflight
    /// (`require_dispatch`, which includes the Windows B-35 blocker) → exact
    /// module/descriptor selection + production-dispatchable gate (before any
    /// STARTING row) → STARTING reservation → OpenCode host spawn → activation
    /// (READY Task → RUNNING) → bounded planning prompt via the OpenCode adapter
    /// → stage into the SQLite v41 proposal store → settle the planning session
    /// (CLOSED on success, LOST on failure; host binding released in the settle
    /// transaction). Any failure after STARTING settles best-effort and returns
    /// the typed reason; a refused preflight/selection writes no session row.
    ///
    /// The ACP executor (`execute_acp_planning_turn`) remains the completion path
    /// for future qualified ACP rows; OpenCode is the only production-dispatchable
    /// planning row today (002-T20 conformance matrix).
    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_task_planning_turn(
        &self,
        local_incarnation_id: &str,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        expected_task_version: u64,
        request_id: &str,
        attestation: Option<crate::environment_isolation::IsolationAttestation>,
    ) -> Result<storage_core::PendingPlanProposalRecord, String> {
        let store = self.store.clone();
        let runtime_id = self.runtime_id.clone();
        let local_incarnation_id = local_incarnation_id.to_owned();
        let principal_id = principal_id.to_owned();
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let request_id = request_id.to_owned();
        tokio::task::spawn_blocking(move || {
            execute_task_planning_turn(
                &store,
                &runtime_id,
                &local_incarnation_id,
                &principal_id,
                &workspace_id,
                &task_id,
                expected_task_version,
                &request_id,
                attestation.as_ref(),
            )
        })
        .await
        .map_err(|_| "planning dispatch worker failed".to_owned())?
    }

    /// Dispatch one admitted Attempt step: spawn the harness for the
    /// admit-reserved ATTEMPT_EXECUTION session, drive one turn, capture the
    /// answer as a mediated file-write candidate, then run the Trust
    /// producer (activate → invocation → Approval request → park/poll).
    /// The session stays ACTIVE and the Attempt RUNNING while the write
    /// awaits owner approval; the resume tick executes it after approval.
    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_attempt_execution_turn(
        &self,
        local_incarnation_id: &str,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        attempt_id: &str,
        session_id: &str,
        expected_attempt_version: u64,
        workspace_root_id: &str,
        target_relative_path: &str,
        request_id: &str,
        attestation: Option<crate::environment_isolation::IsolationAttestation>,
        park: Option<std::sync::Arc<crate::task_attempt_service::RuntimeLocalFileWriteHandoffPark>>,
    ) -> Result<AttemptExecutionOutcome, String> {
        let (stop_guard, stop_rx) = self
            .attempt_stop_registry
            .register_attempt(task_id, attempt_id);
        let revocation_gate = stop_guard.revocation_gate();
        let store = self.store.clone();
        let runtime_id = self.runtime_id.clone();
        let local_incarnation_id = local_incarnation_id.to_owned();
        let principal_id = principal_id.to_owned();
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let attempt_id = attempt_id.to_owned();
        let session_id = session_id.to_owned();
        let workspace_root_id = workspace_root_id.to_owned();
        let target_relative_path = target_relative_path.to_owned();
        let request_id = request_id.to_owned();
        let result = tokio::task::spawn_blocking(move || {
            execute_attempt_execution_turn(
                &store,
                &runtime_id,
                &local_incarnation_id,
                &principal_id,
                &workspace_id,
                &task_id,
                &attempt_id,
                &session_id,
                expected_attempt_version,
                &workspace_root_id,
                &target_relative_path,
                &request_id,
                attestation.as_ref(),
                park.as_ref(),
                &stop_rx,
                &revocation_gate,
            )
        })
        .await
        .map_err(|_| "attempt execution dispatch worker failed".to_owned())?;
        drop(stop_guard);
        result
    }

    /// Dispatch one planning turn over a contained ACP subprocess (B-35).
    ///
    /// Gate order is fail-closed and cheap-first: isolation proof, then exact
    /// module/descriptor selection plus the production-dispatchable gate
    /// (ACP rows refuse here today with a typed reason and no profile,
    /// session, or process is created), then planning preflight, session
    /// reserve/activate, contained spawn, executor prompt+stage, settle.
    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_contained_acp_planning_turn(
        &self,
        local_incarnation_id: &str,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        expected_task_version: u64,
        request_id: &str,
        provider_key: &str,
        acp_executable: std::path::PathBuf,
        acp_args: Vec<String>,
        attestation: Option<crate::environment_isolation::IsolationAttestation>,
    ) -> Result<storage_core::PendingPlanProposalRecord, String> {
        let store = self.store.clone();
        let runtime_id = self.runtime_id.clone();
        let local_incarnation_id = local_incarnation_id.to_owned();
        let principal_id = principal_id.to_owned();
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let request_id = request_id.to_owned();
        let provider_key = provider_key.to_owned();
        tokio::task::spawn_blocking(move || {
            execute_contained_acp_planning_turn(
                &store,
                &runtime_id,
                &local_incarnation_id,
                &principal_id,
                &workspace_id,
                &task_id,
                expected_task_version,
                &request_id,
                &provider_key,
                acp_executable,
                acp_args,
                attestation.as_ref(),
            )
        })
        .await
        .map_err(|_| "contained planning dispatch worker failed".to_owned())?
    }
}

/// A failed blocking task has ended, so its exact admitted turn can be settled without
/// guessing whether the native session is still active. The session identity is held
/// Runtime-locally and is used only to close a reservation that may have committed just
/// before the worker failed. If settlement storage is unavailable, its durable intent
/// remains for startup recovery.
pub(crate) fn recover_blocking_dispatch_failure(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
    principal_id: &str,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    session_id: Option<&str>,
    correlation_id: &str,
) -> DispatchFailureClass {
    settle_dispatch_failure(DispatchFailureClass::BlockingTask, || {
        settle_attempt_failed(
            store,
            runtime_id,
            principal_id,
            workspace_id,
            conversation_id,
            turn_id,
            session_id,
            "CONVERSATION_SESSION_ADMISSION_UNAVAILABLE",
            correlation_id,
            None,
        )
    })
}

