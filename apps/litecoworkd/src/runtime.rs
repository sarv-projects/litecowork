use crate::{
    attempt_process_scope::AttemptProcessScopeJournal,
    local_filesystem::{LocalDirectoryError, RuntimeIdentityKey, reopen_saved_directory},
    operator::{OperatorServer, RuntimeLifecycleBlocker},
    workspace_root_cleanup_worker::WorkspaceRootCleanupWorker,
};
use domain_task::StepAttemptCoordinator;
use domain_workspace::{EventContext, ResumeWorkspaceRoot, WorkspaceRootService};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::mpsc,
};
use storage_core::{
    CommittedWorkspaceRootRevalidation, DeviceIdentityRecord, EventDraft, ExecutionEventContext,
    ExpireExecutionLease, ExpiredAttemptEvents, LocalFileIdentityBindingRecord,
    LocalResourceLocationBindingRecord, LocalRuntimeWorkspaceBindingLookup,
    RuntimeIncarnationLocalObservationRecord, RuntimeIncarnationRecord,
    RuntimeIncarnationStateUpdate, RuntimeLifecycleStore, RuntimeRecord,
    RuntimeWorkspaceBindingStore, StepAttemptStore, WorkspaceCreateRequest,
    WorkspaceRootRevalidationBindings, WorkspaceRootRevalidationCandidate,
    WorkspaceRootRevalidationCommit, WorkspaceRootRevalidationFailure, WorkspaceRootStore,
};
use storage_sqlite::{
    LocalWorkspaceStorage, OsRuntimeDeviceIdentityProvider, OsRuntimePrincipalBindingProvider,
    RuntimeOsPrincipalIdentity, SqliteConfig, SqliteStepAttemptStore, SqliteWorkspaceStore,
};
use tempfile::NamedTempFile;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[cfg(test)]
#[path = "runtime_recovery_tests.rs"]
mod recovery_tests;
// Shutdown-boundary tests cover the durable rules that keep a failed or forced
// stop from being reported as a clean shutdown.
#[cfg(test)]
#[path = "runtime_shutdown_tests.rs"]
mod shutdown_tests;
// Root revalidation fixtures exercise Unix directory identity/openat semantics. The
// production Windows implementation has a distinct handle-based path and must not
// import the Unix-only test helper.
#[cfg(all(test, unix))]
#[path = "runtime_revalidation_tests.rs"]
mod revalidation_tests;
#[cfg(all(test, unix, debug_assertions))]
#[path = "runtime_process_tests.rs"]
mod runtime_process_tests;
#[cfg(all(test, windows, debug_assertions))]
#[path = "runtime_stop_windows_tests.rs"]
mod runtime_stop_windows_tests;
#[cfg(all(test, windows, debug_assertions))]
#[path = "runtime_conversation_windows_tests.rs"]
mod runtime_conversation_windows_tests;
#[cfg(all(test, windows))]
#[path = "runtime_windows_security_tests.rs"]
mod runtime_windows_security_tests;
#[cfg(all(test, unix, debug_assertions))]
#[path = "runtime_workspace_replay_process_tests.rs"]
mod runtime_workspace_replay_process_tests;

const STATE_FILE: &str = "runtime-state.json";
const LOCK_FILE: &str = "runtime.lock";
const STATE_SCHEMA_VERSION: u32 = 1;

/// Exercises the same private-directory and private-file setup used by Runtime
/// against a fresh temporary root. This is a local release-check surface; it never
/// inspects or changes the user's configured Runtime data directory.
pub(crate) fn self_test_state_directory_security() -> Result<(bool, bool), String> {
    let temporary = tempfile::tempdir()
        .map_err(|_| "could not create temporary Runtime security-check state".to_owned())?;
    let state_directory = temporary.path().join("state");
    ensure_private_state_directory(&state_directory)?;

    let probe_path = state_directory.join("state-security-probe");
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let probe_file = options
        .open(&probe_path)
        .map_err(|_| "could not create temporary Runtime security-check file".to_owned())?;
    restrict_file_permissions(&probe_path, &probe_file)?;

    #[cfg(unix)]
    let state_directory_private = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&state_directory)
            .map(|metadata| {
                metadata.uid() == rustix::process::geteuid().as_raw()
                    && metadata.mode() & 0o077 == 0
            })
            .unwrap_or(false)
    };
    #[cfg(windows)]
    let state_directory_private =
        windows_local_security::open_directory_path_without_reparse_with_read_control(
            &state_directory,
        )
        .and_then(|directory| directory.has_protected_system_owner_dacl())
        .unwrap_or(false);
    #[cfg(not(any(unix, windows)))]
    let state_directory_private = false;

    #[cfg(unix)]
    let state_file_private = {
        use std::os::unix::fs::MetadataExt;
        probe_file
            .metadata()
            .map(|metadata| {
                metadata.is_file()
                    && metadata.uid() == rustix::process::geteuid().as_raw()
                    && metadata.mode() & 0o077 == 0
            })
            .unwrap_or(false)
    };
    #[cfg(windows)]
    let state_file_private =
        windows_local_security::file_has_protected_system_owner_dacl(&probe_file).unwrap_or(false);
    #[cfg(not(any(unix, windows)))]
    let state_file_private = false;

    Ok((state_directory_private, state_file_private))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum RuntimeState {
    Starting,
    Recovering,
    Ready,
    Degraded,
    Draining,
    Stopping,
    Stopped,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum StartupPolicy {
    Manual,
    LoginBackground,
    AlwaysOnService,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeLocalState {
    schema_version: u32,
    runtime_id: String,
    #[serde(default)]
    local_principal_id: Option<String>,
    #[serde(default)]
    os_principal_binding_established: bool,
    local_incarnation_id: String,
    startup_policy: StartupPolicy,
    recovery_state: RuntimeState,
    recovered_from_unclean_shutdown: bool,
    last_shutdown_clean: bool,
    blockers: Vec<String>,
    #[serde(default)]
    startup_recovery: StartupRecoveryFacts,
    version: u64,
}

/// Safe counts from the bounded prior-incarnation host reconciliation pass.
/// These contain no process identifiers, paths, executable names, or native handles.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
struct StartupRecoveryFacts {
    prior_agent_hosts_examined: u64,
    prior_agent_hosts_stopped: u64,
    prior_agent_hosts_unresolved: u64,
    #[serde(default)]
    interrupted_effects_marked_ambiguous: u64,
}

impl RuntimeLocalState {
    fn begin(data_directory: &Path) -> Result<Self, String> {
        let path = data_directory.join(STATE_FILE);
        let previous = read_state(&path)?;
        let recovered_from_unclean_shutdown = previous
            .as_ref()
            .is_some_and(|state| !state.last_shutdown_clean);
        let runtime_id = match previous.as_ref() {
            Some(state) => state.runtime_id.clone(),
            None => random_id("rt")?,
        };
        let local_principal_id = match previous.as_ref() {
            Some(state) => state.local_principal_id.clone().ok_or_else(|| {
                "existing Runtime state is missing its local Principal identity; explicit local recovery is required".to_owned()
            })?,
            None => random_id("principal")?,
        };
        let state = Self {
            schema_version: STATE_SCHEMA_VERSION,
            runtime_id,
            local_principal_id: Some(local_principal_id),
            os_principal_binding_established: previous
                .as_ref()
                .is_some_and(|state| state.os_principal_binding_established),
            local_incarnation_id: random_id("rli")?,
            startup_policy: previous
                .as_ref()
                .map(|state| state.startup_policy)
                .unwrap_or(StartupPolicy::Manual),
            recovery_state: RuntimeState::Starting,
            recovered_from_unclean_shutdown,
            last_shutdown_clean: false,
            blockers: Vec::new(),
            startup_recovery: StartupRecoveryFacts::default(),
            version: previous.map_or(1, |state| state.version.saturating_add(1)),
        };
        Ok(state)
    }

    fn transition(&mut self, state: RuntimeState, blockers: Vec<String>) {
        self.recovery_state = state;
        self.blockers = blockers;
        self.last_shutdown_clean = state == RuntimeState::Stopped;
        self.version = self.version.saturating_add(1);
    }
}

pub fn run(data_directory: &Path) -> Result<(), String> {
    run_with_identity_providers(
        data_directory,
        |directory, runtime_id, allow_create| {
            OsRuntimePrincipalBindingProvider.load_or_create(directory, runtime_id, allow_create)
        },
        |directory, runtime_id, now| {
            OsRuntimeDeviceIdentityProvider.load_or_create(directory, runtime_id, now)
        },
        |directory, config| LocalWorkspaceStorage::open(directory, config),
    )
}

#[cfg(all(test, any(unix, windows), debug_assertions))]
fn run_with_test_identity_providers(data_directory: &Path) -> Result<(), String> {
    use sha2::Digest;

    run_with_identity_providers(
        data_directory,
        |_, runtime_id, _| RuntimeOsPrincipalIdentity::test_support(runtime_id),
        |_, _, _now| {
            let public_key = [17_u8; 32];
            let digest = sha2::Sha256::digest(public_key);
            Ok(DeviceIdentityRecord {
                device_id: format!("ed25519-sha256:{}", hex::encode(digest)),
                public_key: format!("ed25519:{}", hex::encode(public_key)),
                key_version: 1,
                issued_at: "2026-10-14T00:00:00Z".to_owned(),
                display_name: Some("test-only identity".to_owned()),
            })
        },
        |directory, config| {
            #[cfg(unix)]
            {
                runtime_workspace_replay_process_tests::open_test_storage(directory, config)
            }
            #[cfg(not(unix))]
            {
                LocalWorkspaceStorage::open(directory, config)
            }
        },
    )
}

fn run_with_identity_providers(
    data_directory: &Path,
    load_principal: impl Fn(
        &Path,
        &str,
        bool,
    ) -> Result<RuntimeOsPrincipalIdentity, storage_core::StoreError>,
    load_device: impl Fn(&Path, &str, &str) -> Result<DeviceIdentityRecord, storage_core::StoreError>,
    open_storage: impl Fn(
        &Path,
        SqliteConfig,
    ) -> Result<LocalWorkspaceStorage, storage_core::StoreError>,
) -> Result<(), String> {
    ensure_private_state_directory(data_directory)?;
    let _instance_lock = InstanceLock::acquire(data_directory)?;
    let (shutdown_sender, shutdown_receiver) = install_shutdown_handler()?;
    let first_install = !data_directory.join("litecowork.sqlite3").exists();
    let mut state = RuntimeLocalState::begin(data_directory)?;

    // Persist the generated Runtime ID before writing its credential-store binding.
    // If the process crashes between those operations, the next startup retries the
    // incomplete first-install binding against the same ID instead of orphaning it.
    persist_state(data_directory, &state)?;

    // This must precede durable bootstrap state creation: only an installation with
    // neither a Runtime record nor a database may establish its OS principal for the
    // first time. Losing the keyring entry for an existing install fails closed.
    let os_principal = match load_principal(
        data_directory,
        &state.runtime_id,
        first_install && !state.os_principal_binding_established,
    ) {
        Ok(identity) => identity,
        Err(_) => {
            return fail_startup(
                data_directory,
                &mut state,
                "RUNTIME_OS_PRINCIPAL_UNAVAILABLE",
                "Runtime OS principal is unavailable or requires explicit local recovery",
            );
        }
    };
    state.os_principal_binding_established = true;
    persist_state(data_directory, &state)?;

    // The local store is opened before the daemon announces any status. This applies
    // migrations and checks the storage adapter's startup gates. No workers are started.
    let storage = match open_storage(data_directory, SqliteConfig::default()) {
        Ok(storage) => storage,
        Err(_) => {
            return fail_startup(
                data_directory,
                &mut state,
                "DURABLE_STORAGE_OPEN_FAILED",
                "local durable storage could not be opened",
            );
        }
    };

    let started_at = match timestamp_now() {
        Ok(timestamp) => timestamp,
        Err(error) => {
            return fail_startup(
                data_directory,
                &mut state,
                "RUNTIME_CLOCK_UNAVAILABLE",
                &error,
            );
        }
    };
    let identity = match load_device(data_directory, &state.runtime_id, &started_at) {
        Ok(identity) => identity,
        Err(_) => {
            state.transition(
                RuntimeState::Degraded,
                vec!["RUNTIME_DEVICE_IDENTITY_UNAVAILABLE".to_owned()],
            );
            persist_state(data_directory, &state)?;
            print_state(&state)?;
            return Err("Runtime device identity is unavailable; startup failed closed".to_owned());
        }
    };
    let mut incarnation_version =
        match register_runtime_incarnation(&storage.store, &state, identity, &started_at) {
            Ok(incarnation) => incarnation.version,
            Err(_) => {
                state.transition(
                    RuntimeState::Degraded,
                    vec!["RUNTIME_REGISTRATION_FAILED".to_owned()],
                );
                persist_state(data_directory, &state)?;
                print_state(&state)?;
                return Err("durable Runtime registration failed; startup failed closed".to_owned());
            }
        };
    state.transition(RuntimeState::Recovering, Vec::new());
    persist_state(data_directory, &state)?;

    if let Err(error) = revalidate_workspace_roots(
        &storage.store,
        &state.runtime_id,
        &state.local_incarnation_id,
        &os_principal,
    ) {
        return fail_registered_startup(
            data_directory,
            &storage.store,
            &mut state,
            &mut incarnation_version,
            "WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED",
            &error,
        );
    }

    // Expiry recovery and attempt containment are real durable operations.
    // Evaluate containment journal and lease states; the Runtime reaches READY
    // when all required admission gates and containment proofs pass cleanly.
    let mut blockers = Vec::new();
    let process_scope_recovery =
        AttemptProcessScopeJournal::open(&data_directory.join("attempt-process-scopes"))
            .and_then(|journal| journal.incomplete_records());
    match process_scope_recovery {
        Ok(records) if !records.is_empty() => {
            blockers.push(RuntimeLifecycleBlocker {
                code: "ATTEMPT_PROCESS_SCOPE_RECOVERY_REQUIRED".to_owned(),
                created_at: timestamp_now()?,
            });
        }
        Ok(_) => {}
        Err(_) => blockers.push(RuntimeLifecycleBlocker {
            code: "ATTEMPT_PROCESS_SCOPE_IDENTITY_UNAVAILABLE".to_owned(),
            created_at: timestamp_now()?,
        }),
    }
    if blockers.is_empty() {
        state.transition(RuntimeState::Ready, Vec::new());
        persist_ready_catalog_transition(
            data_directory,
            &storage.store,
            &mut state,
            &mut incarnation_version,
        )?;
    } else {
        state.transition(
            RuntimeState::Degraded,
            blockers
                .iter()
                .map(|blocker| blocker.code.clone())
                .collect(),
        );
        persist_degraded_catalog_transition(
            data_directory,
            &storage.store,
            &mut state,
            &mut incarnation_version,
        )?;
    }

    let owner_principal_id = state
        .local_principal_id
        .clone()
        .ok_or_else(|| "local Principal identity is unavailable".to_owned())?;
    blockers = recover_and_persist_startup_blockers(
        data_directory,
        &storage.store,
        &owner_principal_id,
        &mut state,
        &mut incarnation_version,
        blockers,
    )?;

    let _conversation_purge_worker =
        crate::conversation_purge_worker::spawn_conversation_purge_worker(
            storage.store.clone(),
            state.runtime_id.clone(),
        );

    // Local Workspace reads use an OS-peer-authenticated IPC endpoint. Start
    // accepting commands only after the bounded startup recovery pass settles.
    let operator = OperatorServer::start(
        data_directory,
        storage.store.clone(),
        state
            .local_principal_id
            .clone()
            .ok_or_else(|| "local Principal identity is unavailable".to_owned())?,
        state.runtime_id.clone(),
        state.local_incarnation_id.clone(),
        blockers.clone(),
        os_principal,
        Some(shutdown_sender),
    );
    let mut operator = match operator {
        Ok(server) => OperatorLifecycle::new(Some(server)),
        Err(_) => {
            // Do not leave a live, lock-owning daemon waiting for a supervisor signal
            // when its only Operator endpoint failed to bind or initialize. Persist the
            // specific blocker and exit nonzero so the service manager can apply its
            // bounded restart policy; a later start can then retry endpoint creation.
            // When recovery already published DEGRADED, keep that durable availability
            // and only refresh the private local blocker. When the catalog is still
            // READY/ONLINE after a clean recovery pass, demote it so a failed Operator
            // bind cannot leave a usable READY record behind.
            return fail_post_registration_service_start(
                data_directory,
                &storage.store,
                &mut state,
                &mut incarnation_version,
                "OPERATOR_API_START_FAILED",
                "authenticated local Operator endpoint failed to initialize",
            );
        }
    };
    let root_cleanup_worker =
        match WorkspaceRootCleanupWorker::start(storage.store.clone(), state.runtime_id.clone()) {
            Ok(worker) => worker,
            Err(_) => {
                return fail_post_registration_service_start(
                    data_directory,
                    &storage.store,
                    &mut state,
                    &mut incarnation_version,
                    "WORKSPACE_ROOT_CLEANUP_WORKER_START_FAILED",
                    "Workspace folder access cleanup worker failed to start",
                );
            }
        };
    let wave8_live_services =
        match crate::wave8_live_services::Wave8LiveServices::start(state.runtime_id.clone()) {
            Ok(services) => Some(services),
            Err(error) => {
                eprintln!("litecoworkd: wave8 live services degraded: {error}");
                None
            }
        };
    let final_state = if blockers.is_empty() {
        RuntimeState::Ready
    } else {
        RuntimeState::Degraded
    };
    state.transition(
        final_state,
        blockers
            .iter()
            .map(|blocker| blocker.code.clone())
            .collect(),
    );
    persist_state(data_directory, &state)?;
    print_state(&state)?;

    // Reachable from the process-supervisor signal handler and from the
    // authenticated Operator stop route (POST /v1/runtime-lifecycle/stop),
    // which signals this same receiver only after its preview gate passes.
    if let Err(error) = operator.wait_for_shutdown_signal_or_endpoint_failure(&shutdown_receiver) {
        // The Operator endpoint is gone while the Runtime still reports READY. Publish
        // DEGRADED to the durable catalog and the private status before exiting
        // nonzero, so the next start observes an unclean prior incarnation.
        return fail_registered_startup(
            data_directory,
            &storage.store,
            &mut state,
            &mut incarnation_version,
            "OPERATOR_ENDPOINT_FAILED",
            &error,
        );
    }

    let shutdown_blockers = state.blockers.clone();
    // Stop accepting new Operator commands before publishing DRAINING. Existing
    // admitted handlers may finish under the bounded server drain below.
    operator.stop_admission()?;
    root_cleanup_worker
        .stop()
        .map_err(|_| "Workspace folder access cleanup worker failed to stop cleanly".to_owned())?;
    state.transition(RuntimeState::Draining, shutdown_blockers.clone());
    persist_incarnation_transition(
        &storage.store,
        &state,
        &mut incarnation_version,
        RuntimeState::Draining,
    )?;
    persist_state(data_directory, &state)?;
    // Keep the durable state at DRAINING while admitted Operator handlers settle.
    // The listener is already closed; if request settlement or endpoint teardown misses
    // its bound, stop returns an error and this incarnation never reports STOPPING.
    advance_to_stopping_after_operator_drain(
        &mut state,
        shutdown_blockers.clone(),
        operator.stop(),
    )?;
    persist_incarnation_transition(
        &storage.store,
        &state,
        &mut incarnation_version,
        RuntimeState::Stopping,
    )?;
    persist_state(data_directory, &state)?;
    state.transition(RuntimeState::Stopped, shutdown_blockers);
    persist_incarnation_transition(
        &storage.store,
        &state,
        &mut incarnation_version,
        RuntimeState::Stopped,
    )?;
    persist_state(data_directory, &state)?;
    drop(storage);
    print_state(&state)
}

fn install_shutdown_handler() -> Result<(mpsc::SyncSender<()>, mpsc::Receiver<()>), String> {
    // A one-slot channel coalesces repeated signals and authenticated Operator
    // stop requests. Signal handlers only notify the lifecycle thread; all
    // storage, endpoint, and shutdown work stays out of the signal callback.
    // The returned sender clone is handed to the Operator so POST
    // /v1/runtime-lifecycle/stop enters the same bounded drain path.
    let (sender, receiver) = mpsc::sync_channel(1);
    let signal_sender = sender.clone();
    ctrlc::set_handler(move || {
        let _ = signal_sender.try_send(());
    })
    .map_err(|_| "could not register the daemon shutdown handler".to_owned())?;
    Ok((sender, receiver))
}

fn register_runtime_incarnation(
    store: &impl RuntimeLifecycleStore,
    state: &RuntimeLocalState,
    device_identity: DeviceIdentityRecord,
    started_at: &str,
) -> Result<RuntimeIncarnationRecord, storage_core::StoreError> {
    let runtime_record = RuntimeRecord {
        runtime_id: state.runtime_id.clone(),
        device_identity,
        runtime_version: env!("CARGO_PKG_VERSION").to_owned(),
        platform: std::env::consts::OS.to_owned(),
        architecture: std::env::consts::ARCH.to_owned(),
        roles: vec!["OPERATOR_ENDPOINT".to_owned()],
        trust_zone: "PERSONAL_DEVICE".to_owned(),
        availability: "RECOVERING".to_owned(),
        startup_policy: startup_policy_name(state.startup_policy).to_owned(),
        current_incarnation_id: state.local_incarnation_id.clone(),
        resource_capacity: json!({"sampled_at": started_at}),
        last_seen: started_at.to_owned(),
    };
    let incarnation = RuntimeIncarnationRecord {
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        runtime_id: state.runtime_id.clone(),
        process_started_at: started_at.to_owned(),
        litecowork_version: env!("CARGO_PKG_VERSION").to_owned(),
        recovered_from_unclean_shutdown: state.recovered_from_unclean_shutdown,
        recovery_state: "RECOVERING".to_owned(),
        ready_at: None,
        stopped_at: None,
        version: 1,
    };
    let observation = RuntimeIncarnationLocalObservationRecord {
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        os_boot_id: None,
        observed_at: started_at.to_owned(),
    };
    store.register_local_incarnation(runtime_record, incarnation, observation)
}

fn recover_expired_execution_leases(
    store: &SqliteWorkspaceStore,
    owner_principal_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Result<usize, String> {
    const PAGE_SIZE: usize = 32;
    const MAX_RECOVERIES_PER_START: usize = 128;

    let attempt_store = SqliteStepAttemptStore::new(store.clone());
    let coordinator = StepAttemptCoordinator::new(attempt_store.clone());
    let workspaces = store
        .list_workspaces()
        .map_err(|_| "local recovery Workspace listing failed".to_owned())?;
    let mut recovered = 0usize;

    for workspace in workspaces {
        if workspace.owner_principal_id != owner_principal_id || workspace.status != "ACTIVE" {
            continue;
        }
        let lookup = LocalRuntimeWorkspaceBindingLookup {
            owner_principal_id: owner_principal_id.to_owned(),
            workspace_id: workspace.workspace_id.clone(),
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        };
        let Some(binding) = store.get_current_local_binding(lookup).map_err(|_| {
            "current Runtime Workspace authorization could not be checked".to_owned()
        })?
        else {
            continue;
        };
        if !binding.roles.iter().any(|role| role == "EXECUTOR") {
            continue;
        }

        loop {
            let candidates = attempt_store
                .list_expired_execution_leases(
                    owner_principal_id,
                    &workspace.workspace_id,
                    runtime_id,
                    runtime_incarnation_id,
                    PAGE_SIZE,
                )
                .map_err(|_| "expired execution lease inventory failed closed".to_owned())?;
            if candidates.is_empty() {
                break;
            }
            for candidate in candidates {
                if recovered >= MAX_RECOVERIES_PER_START {
                    return Err("startup recovery work limit reached".to_owned());
                }
                let now = timestamp_now()?;
                let correlation_id = random_id("cor")?;
                let event = |event_id: String| ExecutionEventContext {
                    event_id,
                    origin_runtime_id: runtime_id.to_owned(),
                    hlc_timestamp: now.clone(),
                    correlation_id: correlation_id.clone(),
                    causation_id: None,
                    recorded_at: now.clone(),
                };
                let command = ExpireExecutionLease {
                    workspace_id: candidate.workspace_id,
                    owner_principal_id: owner_principal_id.to_owned(),
                    request_id: random_id("recover")?,
                    task_id: candidate.task_id,
                    step_id: candidate.step_id,
                    attempt_id: candidate.attempt_id,
                    lease_id: candidate.lease_id,
                    expected_task_version: candidate.task_version,
                    expected_step_version: candidate.step_version,
                    expected_attempt_version: candidate.attempt_version,
                    expected_lease_version: candidate.lease_version,
                    recovery_runtime_id: runtime_id.to_owned(),
                    recovery_runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                    events: ExpiredAttemptEvents {
                        lease: event(random_id("evt")?),
                        attempt: event(random_id("evt")?),
                        step: event(random_id("evt")?),
                        task: event(random_id("evt")?),
                    },
                };
                coordinator
                    .expire(command)
                    .map_err(|_| "expired execution lease transition did not commit".to_owned())?;
                recovered += 1;
            }
        }
    }
    Ok(recovered)
}

fn recover_and_persist_startup_blockers(
    data_directory: &Path,
    store: &SqliteWorkspaceStore,
    owner_principal_id: &str,
    state: &mut RuntimeLocalState,
    incarnation_version: &mut u64,
    mut blockers: Vec<RuntimeLifecycleBlocker>,
) -> Result<Vec<RuntimeLifecycleBlocker>, String> {
    if recover_expired_execution_leases(
        store,
        owner_principal_id,
        &state.runtime_id,
        &state.local_incarnation_id,
    )
    .is_err()
    {
        blockers.push(RuntimeLifecycleBlocker {
            code: "EXPIRED_EXECUTION_LEASE_RECOVERY_FAILED".to_owned(),
            created_at: timestamp_now()?,
        });
    }
    let conversation_recovery = crate::agents::conversation_recovery::recover_conversation_sessions(
        store,
        &state.runtime_id,
        owner_principal_id,
    );
    if conversation_recovery.failures > 0 {
        blockers.push(RuntimeLifecycleBlocker {
            code: "CONVERSATION_SESSION_RECOVERY_FAILED".to_owned(),
            created_at: timestamp_now()?,
        });
    }
    let planning_recovery_at = timestamp_now()?;
    let planning_recovery = crate::agents::recover_task_planning_sessions(
        store,
        &state.runtime_id,
        &planning_recovery_at,
    );
    if planning_recovery.failures > 0 {
        blockers.push(RuntimeLifecycleBlocker {
            code: "TASK_PLANNING_SESSION_RECOVERY_FAILED".to_owned(),
            created_at: planning_recovery_at,
        });
    }
    let observed_at = timestamp_now()?;
    let host_recovery = crate::agents::host_recovery::recover_prior_agent_hosts(
        store,
        &state.runtime_id,
        &state.local_incarnation_id,
        &|| observed_at.clone(),
    );
    let interrupted_effects_marked_ambiguous = match store
        .mark_prior_incarnation_inflight_effects_ambiguous(&state.runtime_id, &observed_at)
    {
        Ok(count) => count as u64,
        Err(_) => {
            blockers.push(RuntimeLifecycleBlocker {
                code: "EFFECT_CRASH_RECOVERY_FAILED".to_owned(),
                created_at: observed_at.clone(),
            });
            0
        }
    };
    state.startup_recovery = StartupRecoveryFacts {
        prior_agent_hosts_examined: host_recovery.examined as u64,
        prior_agent_hosts_stopped: host_recovery.stopped as u64,
        prior_agent_hosts_unresolved: host_recovery.failures as u64,
        interrupted_effects_marked_ambiguous,
    };
    if host_recovery.failures > 0 {
        blockers.push(RuntimeLifecycleBlocker {
            code: "AGENT_HOST_PROCESS_RECOVERY_FAILED".to_owned(),
            created_at: observed_at,
        });
    }

    // Feature 006: expire prior-incarnation PENDING device AuthAttempts and remove
    // orphan staged SecretRefs. CONNECTED Connection refs are never deleted.
    // Cleanup failures retain CLEANUP_PENDING for the next restart (no READY block).
    match crate::connection_service::ConnectionService::new_with_store(
        None,
        storage_sqlite::SqliteConnectionStore::new(store.clone()),
    ) {
        Ok(service) => {
            if service
                .recover_staged_secrets_on_startup(&storage_sqlite::OsSecretStore)
                .is_err()
            {
                blockers.push(RuntimeLifecycleBlocker {
                    code: "CONNECTION_STAGED_SECRET_RECOVERY_FAILED".to_owned(),
                    created_at: timestamp_now()?,
                });
            }
        }
        Err(_) => blockers.push(RuntimeLifecycleBlocker {
            code: "CONNECTION_STAGED_SECRET_RECOVERY_FAILED".to_owned(),
            created_at: timestamp_now()?,
        }),
    }

    // The initial Runtime readiness transition precedes these bounded reconciliation
    // passes so the recovery services can use the current incarnation. If any late
    // blocker is discovered, make DEGRADED durable before starting the Operator.
    if !blockers.is_empty() && state.recovery_state == RuntimeState::Ready {
        let blocker_codes = blockers
            .iter()
            .map(|blocker| blocker.code.clone())
            .collect();
        state.transition(RuntimeState::Degraded, blocker_codes);
        persist_degraded_catalog_transition(data_directory, store, state, incarnation_version)?;
    }
    persist_final_recovery_blockers(data_directory, state, &blockers)?;
    persist_state(data_directory, state)?;
    Ok(blockers)
}

fn revalidate_workspace_roots<K: RuntimeIdentityKey>(
    store: &impl WorkspaceRootStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    runtime_identity: &K,
) -> Result<(), String> {
    let mut cursor: Option<(String, String)> = None;
    loop {
        let candidates = store
            .list_workspace_root_revalidation_candidates(
                runtime_id,
                runtime_incarnation_id,
                cursor.as_ref().map(|value| value.0.as_str()),
                cursor.as_ref().map(|value| value.1.as_str()),
                100,
            )
            .map_err(|_| "local WorkspaceRoot recovery query failed".to_owned())?;
        if candidates.is_empty() {
            return Ok(());
        }
        for candidate in candidates {
            let next_cursor = (
                candidate.root.created_at.clone(),
                candidate.root.workspace_root_id.clone(),
            );
            commit_root_revalidation(
                store,
                runtime_id,
                runtime_incarnation_id,
                runtime_identity,
                candidate,
            )?;
            cursor = Some(next_cursor);
        }
    }
}

#[derive(Debug)]
pub(crate) enum WorkspaceRootResumeError {
    IdempotencyConflict,
    Stale,
    Unavailable,
    NotFound,
    Internal,
}

include!("runtime_parts/part01.rs");
