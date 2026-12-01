use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use storage_core::{AgentHostInstanceRecord, AgentHostStore};

/// Opaque Runtime-local host process retained after StopUnconfirmed (001-T33).
///
/// Conversation dispatch keeps provider-specific process types behind this
/// object-safe boundary so `AgentHostSupervisor` is not permanently tied to
/// `OpenCodeServer`. OpenCode remains one implementor; ACP hosts will add their
/// own when a production module factory exists.
pub(crate) trait RetainedNativeHost: Send {
    /// Request process stop. Returns true only when exit was observed.
    fn stop_and_observe_exit(&mut self) -> bool;
}

/// Type-erased host retention used by Conversation dispatch.
pub(crate) type DynHostSupervisor = AgentHostSupervisor<Box<dyn RetainedNativeHost>>;

/// Runtime-local owner for LiteCowork-started provider processes retained after a
/// turn cannot prove native-session quiescence. The durable AgentSessionHostBinding
/// remains the authoritative use reference; this map only keeps the private native
/// handle alive until the current incarnation reconciles or exits.
pub(crate) struct AgentHostSupervisor<T> {
    retained: Arc<Mutex<HashMap<String, RetainedHostProcess<T>>>>,
}

impl<T> Clone for AgentHostSupervisor<T> {
    fn clone(&self) -> Self {
        Self {
            retained: Arc::clone(&self.retained),
        }
    }
}

impl<T> Default for AgentHostSupervisor<T> {
    fn default() -> Self {
        Self {
            retained: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

struct RetainedHostProcess<T> {
    session_id: String,
    process: T,
}

impl<T> AgentHostSupervisor<T> {
    /// Transfer process ownership to the Runtime host owner while its durable
    /// AgentSessionHostBinding remains live. A duplicate host identity is refused
    /// without dropping the incoming process handle.
    pub(crate) fn retain_process(
        &self,
        host_instance_id: &str,
        agent_session_id: &str,
        process: T,
    ) -> Result<(), T> {
        let mut retained = self
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if retained.contains_key(host_instance_id) {
            return Err(process);
        }
        retained.insert(
            host_instance_id.to_owned(),
            RetainedHostProcess {
                session_id: agent_session_id.to_owned(),
                process,
            },
        );
        Ok(())
    }

    /// Takes the exact retained process only when a reconciliation owner is ready
    /// to resume native observation or perform bounded cleanup.
    pub(crate) fn take_process(&self, host_instance_id: &str) -> Option<(String, T)> {
        self.retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(host_instance_id)
            .map(|retained| (retained.session_id, retained.process))
    }

    #[cfg(test)]
    fn retained_process_count(&self) -> usize {
        self.retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

/// Failure to make the durable host lifecycle match its native process state.
#[derive(Debug)]
pub(crate) enum HostStartError<T> {
    InvalidStartingRecord,
    StoreUnavailable,
    ProcessStartFailed,
    StateUnconfirmed,
    CleanupPending(T),
}

fn mark_host_degraded(
    store: &dyn AgentHostStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
    process_identity_ref: &str,
    now: &impl Fn() -> String,
) {
    let Ok(Some(host)) =
        store.get_agent_host_instance(runtime_id, runtime_incarnation_id, host_instance_id)
    else {
        return;
    };
    if matches!(host.state.as_str(), "STARTING" | "READY" | "BUSY") {
        let _ = store.transition_agent_host_instance(
            runtime_id,
            runtime_incarnation_id,
            host_instance_id,
            &host.state,
            "DEGRADED",
            &now(),
            Some(process_identity_ref),
        );
    }
}

fn prepare_host_stop(
    store: &dyn AgentHostStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
    process_identity_ref: &str,
    now: &impl Fn() -> String,
) -> bool {
    let Ok(Some(host)) =
        store.get_agent_host_instance(runtime_id, runtime_incarnation_id, host_instance_id)
    else {
        return false;
    };
    match host.state.as_str() {
        "STOPPING" => true,
        "READY" => {
            if store
                .transition_agent_host_instance(
                    runtime_id,
                    runtime_incarnation_id,
                    host_instance_id,
                    "READY",
                    "STOPPING",
                    &now(),
                    Some(process_identity_ref),
                )
                .is_ok()
            {
                return true;
            }
            matches!(
                store.get_agent_host_instance(
                    runtime_id,
                    runtime_incarnation_id,
                    host_instance_id
                ),
                Ok(Some(ref current)) if current.state == "STOPPING"
            )
        }
        _ => false,
    }
}

fn mark_host_stopped(
    store: &dyn AgentHostStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
    process_identity_ref: &str,
    now: &impl Fn() -> String,
) -> bool {
    store
        .transition_agent_host_instance(
            runtime_id,
            runtime_incarnation_id,
            host_instance_id,
            "STOPPING",
            "STOPPED",
            &now(),
            Some(process_identity_ref),
        )
        .is_ok()
}

fn reconcile_observed_host_exit(
    store: &dyn AgentHostStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
    process_identity_ref: &str,
    now: &impl Fn() -> String,
) -> bool {
    // A storage error may hide a committed transition or be transient. Re-read
    // after every compare-and-set and make only a small bounded number of retries
    // before leaving the lifecycle explicitly unresolved.
    for _ in 0..4 {
        let Ok(Some(host)) =
            store.get_agent_host_instance(runtime_id, runtime_incarnation_id, host_instance_id)
        else {
            return false;
        };
        match host.state.as_str() {
            "STOPPED" | "FAILED" => return true,
            "STARTING" => {
                if store
                    .transition_agent_host_instance(
                        runtime_id,
                        runtime_incarnation_id,
                        host_instance_id,
                        "STARTING",
                        "FAILED",
                        &now(),
                        Some(process_identity_ref),
                    )
                    .is_ok()
                {
                    return true;
                }
            }
            "READY" | "DEGRADED" => {
                let _ = store.transition_agent_host_instance(
                    runtime_id,
                    runtime_incarnation_id,
                    host_instance_id,
                    &host.state,
                    "STOPPING",
                    &now(),
                    Some(process_identity_ref),
                );
            }
            "STOPPING" => {
                if mark_host_stopped(
                    store,
                    runtime_id,
                    runtime_incarnation_id,
                    host_instance_id,
                    process_identity_ref,
                    now,
                ) {
                    return true;
                }
            }
            _ => return false,
        }
    }
    matches!(
        store.get_agent_host_instance(runtime_id, runtime_incarnation_id, host_instance_id),
        Ok(Some(ref current)) if matches!(current.state.as_str(), "STOPPED" | "FAILED")
    )
}

pub(crate) fn settle_host_cleanup_retry(
    store: &dyn AgentHostStore,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    host_instance_id: &str,
    process_identity_ref: &str,
    exit_observed: bool,
    now: &impl Fn() -> String,
) -> bool {
    if !exit_observed {
        return false;
    }
    reconcile_observed_host_exit(
        store,
        runtime_id,
        runtime_incarnation_id,
        host_instance_id,
        process_identity_ref,
        now,
    )
}

/// Persists STARTING before native work and commits READY only after the caller's
/// process-start/readiness handshake succeeds. The caller performs native work only
/// after `create_agent_host_instance` returns, so no native call runs in a storage tx.
pub(crate) fn start_host_process<T>(
    store: &dyn AgentHostStore,
    host: AgentHostInstanceRecord,
    now: impl Fn() -> String,
    start: impl FnOnce() -> Result<T, ()>,
    process_identity_ref: impl FnOnce(&T) -> String,
    stop: impl FnOnce(T) -> Result<(), T>,
) -> Result<T, HostStartError<T>> {
    if host.state != "STARTING" || host.idle_since.is_some() || host.ownership != "LITECOWORK" {
        return Err(HostStartError::InvalidStartingRecord);
    }

    let runtime_id = host.runtime_id.clone();
    let runtime_incarnation_id = host.runtime_incarnation_id.clone();
    let host_instance_id = host.host_instance_id.clone();
    if store.create_agent_host_instance(host).is_err() {
        return Err(HostStartError::StoreUnavailable);
    }

    let mark_failed = || {
        store
            .transition_agent_host_instance(
                &runtime_id,
                &runtime_incarnation_id,
                &host_instance_id,
                "STARTING",
                "FAILED",
                &now(),
                None,
            )
            .is_ok()
    };

    let process = match start() {
        Ok(process) => process,
        Err(()) => {
            if mark_failed() {
                return Err(HostStartError::ProcessStartFailed);
            }
            return Err(HostStartError::StateUnconfirmed);
        }
    };
    let process_identity_ref = process_identity_ref(&process);
    let ready_at = now();

    match store.transition_agent_host_instance(
        &runtime_id,
        &runtime_incarnation_id,
        &host_instance_id,
        "STARTING",
        "READY",
        &ready_at,
        Some(&process_identity_ref),
    ) {
        Ok(_) => Ok(process),
        Err(_) => {
            // READY may have committed even if its acknowledgement was lost. Observe
            // storage before cleanup and persist STOPPING before stopping any process
            // that is already durably READY.
            let stopping = prepare_host_stop(
                store,
                &runtime_id,
                &runtime_incarnation_id,
                &host_instance_id,
                &process_identity_ref,
                &now,
            );
            match stop(process) {
                Ok(()) => {
                    // This reconciles both a committed STOPPING row and the
                    // case where the first STOPPING write failed transiently.
                    // Never use a stale STARTING->FAILED CAS for a READY row.
                    let exit_reconciled = reconcile_observed_host_exit(
                        store,
                        &runtime_id,
                        &runtime_incarnation_id,
                        &host_instance_id,
                        &process_identity_ref,
                        &now,
                    );
                    if exit_reconciled {
                        Err(HostStartError::StoreUnavailable)
                    } else {
                        Err(HostStartError::StateUnconfirmed)
                    }
                }
                Err(process) if stopping => Err(HostStartError::CleanupPending(process)),
                Err(process) => {
                    // If storage still shows STARTING, an unconfirmed failed startup
                    // cannot be represented as STOPPED. Degraded is the accepted
                    // conservative state until cleanup/recovery can be confirmed.
                    mark_host_degraded(
                        store,
                        &runtime_id,
                        &runtime_incarnation_id,
                        &host_instance_id,
                        &process_identity_ref,
                        &now,
                    );
                    Err(HostStartError::CleanupPending(process))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentHostSupervisor, start_host_process};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use storage_core::{AgentHostInstanceRecord, AgentHostStore, StoreError};

    struct DropProbe(Arc<AtomicBool>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct DynProbe(Arc<AtomicBool>);

    impl super::RetainedNativeHost for DynProbe {
        fn stop_and_observe_exit(&mut self) -> bool {
            true
        }
    }

    impl Drop for DynProbe {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn dyn_host_supervisor_retains_object_safe_native_host() {
        let supervisor = super::DynHostSupervisor::default();
        let dropped = Arc::new(AtomicBool::new(false));
        let process: Box<dyn super::RetainedNativeHost> =
            Box::new(DynProbe(Arc::clone(&dropped)));
        assert!(
            supervisor
                .retain_process("host-dyn", "session-dyn", process)
                .is_ok()
        );
        assert!(!dropped.load(Ordering::SeqCst));
        let (session_id, mut retained) = supervisor
            .take_process("host-dyn")
            .expect("dyn host retained");
        assert_eq!(session_id, "session-dyn");
        assert!(retained.stop_and_observe_exit());
        drop(retained);
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn retained_process_owner_survives_per_turn_owner_until_reconciliation() {
        let supervisor = AgentHostSupervisor::default();
        let dropped = Arc::new(AtomicBool::new(false));

        {
            let process = DropProbe(Arc::clone(&dropped));
            assert!(
                supervisor
                    .retain_process("host-1", "session-1", process)
                    .is_ok(),
                "first retention should succeed"
            );
        }

        assert!(
            !dropped.load(Ordering::SeqCst),
            "the host supervisor must keep the process handle alive after the turn owner exits"
        );
        assert_eq!(supervisor.retained_process_count(), 1);

        let retained = supervisor
            .take_process("host-1")
            .expect("retained host can be claimed by reconciliation");
        assert_eq!(retained.0, "session-1");
        drop(retained);
        assert!(
            dropped.load(Ordering::SeqCst),
            "reconciliation may release the retained handle only after taking ownership"
        );
    }

    #[test]
    fn duplicate_process_retention_preserves_the_new_handle_for_safe_cleanup() {
        let supervisor = AgentHostSupervisor::default();
        let first_dropped = Arc::new(AtomicBool::new(false));
        let second_dropped = Arc::new(AtomicBool::new(false));
        assert!(
            supervisor
                .retain_process("host-1", "session-1", DropProbe(Arc::clone(&first_dropped)))
                .is_ok(),
            "initial process owner"
        );

        let rejected = supervisor
            .retain_process(
                "host-1",
                "session-2",
                DropProbe(Arc::clone(&second_dropped)),
            )
            .expect_err("duplicate host identity must be refused");
        assert!(!second_dropped.load(Ordering::SeqCst));
        drop(rejected);
        assert!(second_dropped.load(Ordering::SeqCst));
        assert_eq!(supervisor.retained_process_count(), 1);
        assert!(!first_dropped.load(Ordering::SeqCst));
    }

    #[derive(Clone, Default)]
    struct RecordingHostStore {
        events: Arc<Mutex<Vec<String>>>,
        fail_ready_once: Arc<Mutex<bool>>,
        commit_ready_then_fail: Arc<Mutex<bool>>,
        fail_stopping_once: Arc<Mutex<bool>>,
        host: Arc<Mutex<Option<AgentHostInstanceRecord>>>,
    }

    impl AgentHostStore for RecordingHostStore {
        fn create_agent_host_instance(
            &self,
            host: AgentHostInstanceRecord,
        ) -> Result<(), StoreError> {
            self.events
                .lock()
                .expect("recording lock")
                .push(format!("create:{}", host.state));
            *self.host.lock().expect("host lock") = Some(host);
            Ok(())
        }

        fn transition_agent_host_instance(
            &self,
            _runtime_id: &str,
            _runtime_incarnation_id: &str,
            _host_instance_id: &str,
            expected_state: &str,
            next_state: &str,
            _occurred_at: &str,
            process_identity_ref: Option<&str>,
        ) -> Result<AgentHostInstanceRecord, StoreError> {
            self.events.lock().expect("recording lock").push(format!(
                "transition:{expected_state}>{next_state}:{}",
                process_identity_ref.unwrap_or("none")
            ));
            if next_state == "READY" {
                let mut fail_ready = self.fail_ready_once.lock().expect("failure lock");
                if *fail_ready {
                    *fail_ready = false;
                    if *self
                        .commit_ready_then_fail
                        .lock()
                        .expect("ambiguous commit lock")
                    {
                        if let Some(host) = self.host.lock().expect("host lock").as_mut() {
                            host.state = "READY".to_owned();
                            host.process_identity_ref = process_identity_ref.map(str::to_owned);
                        }
                    }
                    return Err(StoreError::Busy);
                }
            }
            if expected_state == "READY" && next_state == "STOPPING" {
                let mut fail_stopping = self.fail_stopping_once.lock().expect("failure lock");
                if *fail_stopping {
                    *fail_stopping = false;
                    return Err(StoreError::Busy);
                }
            }
            if let Some(host) = self.host.lock().expect("host lock").as_mut() {
                if host.state != expected_state {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                host.state = next_state.to_owned();
                host.process_identity_ref = process_identity_ref.map(str::to_owned);
                return Ok(host.clone());
            }
            Err(StoreError::NotFound)
        }

        fn get_agent_host_instance(
            &self,
            _runtime_id: &str,
            _runtime_incarnation_id: &str,
            _host_instance_id: &str,
        ) -> Result<Option<AgentHostInstanceRecord>, StoreError> {
            Ok(self.host.lock().expect("host lock").clone())
        }

        fn list_agent_host_instances(
            &self,
            _runtime_id: &str,
            _runtime_incarnation_id: &str,
        ) -> Result<Vec<AgentHostInstanceRecord>, StoreError> {
            Ok(self
                .host
                .lock()
                .expect("host lock")
                .clone()
                .into_iter()
                .collect())
        }

        fn list_prior_agent_host_instances(
            &self,
            _runtime_id: &str,
            _current_runtime_incarnation_id: &str,
            _after_started_at: Option<&str>,
            _after_host_instance_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<AgentHostInstanceRecord>, StoreError> {
            Ok(Vec::new())
        }
    }

    fn host_record(state: &str) -> AgentHostInstanceRecord {
        AgentHostInstanceRecord {
            host_instance_id: "host-test".to_owned(),
            runtime_id: "runtime-test".to_owned(),
            runtime_incarnation_id: "incarnation-test".to_owned(),
            agent_profile_id: "profile-test".to_owned(),
            endpoint_id: "endpoint-test".to_owned(),
            hosting_mode: "LOCAL_SHARED_DAEMON".to_owned(),
            state: state.to_owned(),
            process_identity_ref: None,
            ownership: "LITECOWORK".to_owned(),
            started_at: "2026-11-14T00:00:00Z".to_owned(),
            last_used_at: "2026-11-14T00:00:00Z".to_owned(),
            idle_since: None,
        }
    }

    #[test]
    fn host_readiness_is_committed_only_after_process_start_observes_ready() {
        let store = RecordingHostStore::default();
        let order = Arc::clone(&store.events);
        let process = start_host_process(
            &store,
            host_record("STARTING"),
            || {
                order
                    .lock()
                    .expect("recording lock")
                    .push("clock:ready".to_owned());
                "2026-11-14T00:00:01Z".to_owned()
            },
            || {
                order
                    .lock()
                    .expect("recording lock")
                    .push("spawn:ready".to_owned());
                Ok::<_, ()>("process-handle")
            },
            |process| format!("identity:{process}"),
            |_| Ok::<(), &str>(()),
        )
        .expect("ready process should be returned");

        assert_eq!(process, "process-handle");
        assert_eq!(
            *store.events.lock().expect("recording lock"),
            [
                "create:STARTING",
                "spawn:ready",
                "clock:ready",
                "transition:STARTING>READY:identity:process-handle"
            ]
        );
    }

    #[test]
    fn failed_native_start_settles_failed_without_publishing_ready() {
        let store = RecordingHostStore::default();
        let order = Arc::clone(&store.events);
        let result = start_host_process(
            &store,
            host_record("STARTING"),
            || "2026-11-14T00:00:02Z".to_owned(),
            || {
                order
                    .lock()
                    .expect("recording lock")
                    .push("spawn:failed".to_owned());
                Err(())
            },
            |_| "unused-process-ref".to_owned(),
            |_| Ok::<(), &str>(()),
        );

        assert!(matches!(
            result,
            Err(super::HostStartError::ProcessStartFailed)
        ));
        assert_eq!(
            *store.events.lock().expect("recording lock"),
            [
                "create:STARTING",
                "spawn:failed",
                "transition:STARTING>FAILED:none"
            ]
        );
    }

    #[test]
    fn unconfirmed_cleanup_after_ready_commit_failure_marks_host_degraded() {
        let store = RecordingHostStore::default();
        *store.fail_ready_once.lock().expect("failure lock") = true;
        let order = Arc::clone(&store.events);
        let result = start_host_process(
            &store,
            host_record("STARTING"),
            || "2026-11-14T00:00:04Z".to_owned(),
            || Ok::<_, ()>("process-handle"),
            |process| format!("identity:{process}"),
            |process| Err::<(), _>(process),
        );

        assert!(matches!(
            result,
            Err(super::HostStartError::CleanupPending("process-handle"))
        ));
        assert_eq!(
            *order.lock().expect("recording lock"),
            [
                "create:STARTING",
                "transition:STARTING>READY:identity:process-handle",
                "transition:STARTING>DEGRADED:identity:process-handle"
            ],
            "an unconfirmed child stop must not leave a host advertised as STARTING"
        );
    }

    #[test]
    fn unconfirmed_cleanup_reconciles_lost_ready_commit_ack_before_stopping() {
        let store = RecordingHostStore::default();
        *store.fail_ready_once.lock().expect("failure lock") = true;
        *store
            .commit_ready_then_fail
            .lock()
            .expect("ambiguous commit lock") = true;
        let order = Arc::clone(&store.events);
        let result = start_host_process(
            &store,
            host_record("STARTING"),
            || "2026-11-14T00:00:05Z".to_owned(),
            || Ok::<_, ()>("process-handle"),
            |process| format!("identity:{process}"),
            |process| {
                order
                    .lock()
                    .expect("recording lock")
                    .push("stop:unconfirmed".to_owned());
                Err::<(), _>(process)
            },
        );

        assert!(matches!(
            result,
            Err(super::HostStartError::CleanupPending("process-handle"))
        ));
        assert_eq!(
            *order.lock().expect("recording lock"),
            [
                "create:STARTING",
                "transition:STARTING>READY:identity:process-handle",
                "transition:READY>STOPPING:identity:process-handle",
                "stop:unconfirmed"
            ],
            "a committed READY host must enter STOPPING before process cleanup"
        );
    }

    #[test]
    fn observed_cleanup_after_lost_ready_ack_uses_stopping_before_stopped() {
        let store = RecordingHostStore::default();
        *store.fail_ready_once.lock().expect("failure lock") = true;
        *store
            .commit_ready_then_fail
            .lock()
            .expect("ambiguous commit lock") = true;
        let order = Arc::clone(&store.events);
        let result = start_host_process(
            &store,
            host_record("STARTING"),
            || "2026-11-14T00:00:06Z".to_owned(),
            || Ok::<_, ()>("process-handle"),
            |process| format!("identity:{process}"),
            |process| {
                order
                    .lock()
                    .expect("recording lock")
                    .push("stop:observed-exit".to_owned());
                assert_eq!(process, "process-handle");
                Ok::<(), &str>(())
            },
        );

        assert!(matches!(
            result,
            Err(super::HostStartError::StoreUnavailable)
        ));
        assert_eq!(
            *order.lock().expect("recording lock"),
            [
                "create:STARTING",
                "transition:STARTING>READY:identity:process-handle",
                "transition:READY>STOPPING:identity:process-handle",
                "stop:observed-exit",
                "transition:STOPPING>STOPPED:identity:process-handle"
            ]
        );
        assert_eq!(
            store
                .host
                .lock()
                .expect("host lock")
                .as_ref()
                .map(|host| host.state.as_str()),
            Some("STOPPED")
        );
    }

    #[test]
    fn observed_exit_retries_ready_to_stopping_after_initial_write_failure() {
        let store = RecordingHostStore::default();
        *store.fail_ready_once.lock().expect("failure lock") = true;
        *store
            .commit_ready_then_fail
            .lock()
            .expect("ambiguous commit lock") = true;
        *store.fail_stopping_once.lock().expect("failure lock") = true;
        let order = Arc::clone(&store.events);
        let result = start_host_process(
            &store,
            host_record("STARTING"),
            || "2026-11-14T00:00:08Z".to_owned(),
            || Ok::<_, ()>("process-handle"),
            |process| format!("identity:{process}"),
            |process| {
                order
                    .lock()
                    .expect("recording lock")
                    .push("stop:observed-exit".to_owned());
                assert_eq!(process, "process-handle");
                Ok::<(), &str>(())
            },
        );

        assert!(matches!(
            result,
            Err(super::HostStartError::StoreUnavailable)
        ));
        assert_eq!(
            *order.lock().expect("recording lock"),
            [
                "create:STARTING",
                "transition:STARTING>READY:identity:process-handle",
                "transition:READY>STOPPING:identity:process-handle",
                "stop:observed-exit",
                "transition:READY>STOPPING:identity:process-handle",
                "transition:STOPPING>STOPPED:identity:process-handle"
            ],
            "after observed process exit, retry the durable lifecycle transition before settling STOPPED"
        );
        assert_eq!(
            store
                .host
                .lock()
                .expect("host lock")
                .as_ref()
                .map(|host| host.state.as_str()),
            Some("STOPPED")
        );
    }

    #[test]
    fn observed_retry_after_stopping_commits_stopped() {
        let store = RecordingHostStore::default();
        let mut host = host_record("STOPPING");
        host.process_identity_ref = Some("identity:process-handle".to_owned());
        *store.host.lock().expect("host lock") = Some(host);

        assert!(super::settle_host_cleanup_retry(
            &store,
            "runtime-test",
            "incarnation-test",
            "host-test",
            "identity:process-handle",
            true,
            &|| "2026-11-14T00:00:07Z".to_owned(),
        ));
        assert_eq!(
            *store.events.lock().expect("recording lock"),
            ["transition:STOPPING>STOPPED:identity:process-handle"]
        );
        assert_eq!(
            store
                .host
                .lock()
                .expect("host lock")
                .as_ref()
                .map(|host| host.state.as_str()),
            Some("STOPPED")
        );
    }

    #[test]
    fn observed_retry_after_degraded_commits_stopping_and_stopped() {
        let store = RecordingHostStore::default();
        let mut host = host_record("DEGRADED");
        host.process_identity_ref = Some("identity:process-handle".to_owned());
        *store.host.lock().expect("host lock") = Some(host);

        assert!(super::settle_host_cleanup_retry(
            &store,
            "runtime-test",
            "incarnation-test",
            "host-test",
            "identity:process-handle",
            true,
            &|| "2026-11-14T00:00:09Z".to_owned(),
        ));
        assert_eq!(
            *store.events.lock().expect("recording lock"),
            [
                "transition:DEGRADED>STOPPING:identity:process-handle",
                "transition:STOPPING>STOPPED:identity:process-handle"
            ]
        );
        assert_eq!(
            store
                .host
                .lock()
                .expect("host lock")
                .as_ref()
                .map(|host| host.state.as_str()),
            Some("STOPPED")
        );
    }

    #[test]
    fn invalid_host_record_is_rejected_before_storage_or_native_work() {
        let store = RecordingHostStore::default();
        let result = start_host_process(
            &store,
            host_record("READY"),
            || "2026-11-14T00:00:03Z".to_owned(),
            || panic!("invalid records must not start a native process"),
            |_| "unused-process-ref".to_owned(),
            |_| Ok::<(), &str>(()),
        );

        assert!(matches!(
            result,
            Err(super::HostStartError::InvalidStartingRecord)
        ));
        assert!(store.events.lock().expect("recording lock").is_empty());
    }
}
