//! Feature 015 T04: TaskControlService pause/resume orchestration.
//!
//! Pause fences new admission at request time (storage commits
//! PAUSE_REQUESTED), then polls execution leases for quiescence before
//! confirming PAUSED with a ResumePacket. There is no generic
//! Attempt-stop signal yet (O-06 seam): pause waits for natural lease
//! release and reports PAUSE_REQUESTED honestly if the bound expires with
//! leases still ACTIVE, rather than faking PAUSED.

use domain_responsibility::CoworkerStatus;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use storage_core::{
    AgentCatalogStore, CommittedTaskControlRequest, ConfirmPausedCommit, RequestPauseCommit,
    ResumePacketRecord, ResumeTaskCommit, StateStore, StepAttemptStore, StoreError,
    TaskControlCommand, TaskControlStore, TaskStatus, TaskStore, TaskView, task_transition,
};
use storage_sqlite::{CoworkerEventContext, SqliteCoworkerStore, SqliteWorkspaceStore};
use tokio::sync::{Notify, watch};

pub(crate) const PAUSE_QUIESCENCE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const PAUSE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Preemptive stop reason broadcast to live Attempts for a Task (O-06 seam).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AttemptStopReason {
    PauseRequested,
    CancelRequested,
}

/// First-initiator-wins abort cause for attempt cancellation and supervision (Phase A1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub(crate) enum AbortCause {
    UserCancel,
    PauseRequested,
    Timeout,
    Superseded,
    RuntimeShutdown,
}

impl From<AttemptStopReason> for AbortCause {
    fn from(reason: AttemptStopReason) -> Self {
        match reason {
            AttemptStopReason::CancelRequested => AbortCause::UserCancel,
            AttemptStopReason::PauseRequested => AbortCause::PauseRequested,
        }
    }
}

/// Durable cancel acceptance state separated from terminal settlement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub(crate) enum CancelLifecycleState {
    Active,
    CancelRequested(AbortCause),
    Settled(AbortCause),
}

/// Write-authority gate for a single admitted turn/attempt slot.
/// Once revoked, `assert_write_allowed` fails closed and late subagents
/// with a `call_seq <= high_water_mark` are fenced.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct RevocationGate {
    inner: Arc<RevocationGateInner>,
}

#[derive(Debug)]
struct RevocationGateInner {
    task_id: String,
    attempt_id: String,
    state: Mutex<CancelLifecycleState>,
    call_high_water_mark: std::sync::atomic::AtomicU64,
}

#[allow(dead_code)]
impl RevocationGate {
    pub(crate) fn new(task_id: impl Into<String>, attempt_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(RevocationGateInner {
                task_id: task_id.into(),
                attempt_id: attempt_id.into(),
                state: Mutex::new(CancelLifecycleState::Active),
                call_high_water_mark: std::sync::atomic::AtomicU64::new(0),
            }),
        }
    }

    /// Accepts cancellation with first-initiator-wins `AbortCause` semantics.
    /// Returns the winning `AbortCause`.
    pub(crate) fn request_cancel(&self, cause: AbortCause) -> AbortCause {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match *state {
            CancelLifecycleState::Active => {
                *state = CancelLifecycleState::CancelRequested(cause);
                cause
            }
            CancelLifecycleState::CancelRequested(first)
            | CancelLifecycleState::Settled(first) => first,
        }
    }

    /// Marks terminal settlement after durable `turn_cancelled` commit (cancel-before-replace).
    pub(crate) fn mark_settled(&self, fallback_cause: AbortCause) -> AbortCause {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let cause = match *state {
            CancelLifecycleState::Active => fallback_cause,
            CancelLifecycleState::CancelRequested(first)
            | CancelLifecycleState::Settled(first) => first,
        };
        *state = CancelLifecycleState::Settled(cause);
        cause
    }

    pub(crate) fn lifecycle_state(&self) -> CancelLifecycleState {
        *self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn abort_cause(&self) -> Option<AbortCause> {
        match self.lifecycle_state() {
            CancelLifecycleState::Active => None,
            CancelLifecycleState::CancelRequested(c) | CancelLifecycleState::Settled(c) => Some(c),
        }
    }

    pub(crate) fn is_revoked(&self) -> bool {
        self.abort_cause().is_some()
    }

    /// Monotonic call high-water mark check to fence late or replayed subagent calls.
    /// Returns `true` only if the gate is active AND `call_seq` strictly advances the mark.
    pub(crate) fn admit_call_seq(&self, call_seq: u64) -> bool {
        if self.is_revoked() || call_seq == 0 {
            return false;
        }
        let mut current = self
            .inner
            .call_high_water_mark
            .load(std::sync::atomic::Ordering::Acquire);
        loop {
            if call_seq <= current {
                return false;
            }
            match self.inner.call_high_water_mark.compare_exchange_weak(
                current,
                call_seq,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            ) {
                Ok(_) => return !self.is_revoked(),
                Err(observed) => current = observed,
            }
        }
    }

    /// Write-authority guard combining in-memory revocation with durable SQLite status check.
    pub(crate) fn assert_run_write_allowed(
        &self,
        store: &SqliteWorkspaceStore,
        workspace_id: &str,
    ) -> Result<(), StoreError> {
        if let Some(cause) = self.abort_cause() {
            return Err(StoreError::Invalid(format!(
                "RUN_WRITE_REVOKED:{cause:?}:attempt={}",
                self.inner.attempt_id
            )));
        }
        let view = store
            .get_task(workspace_id, &self.inner.task_id)?
            .ok_or(StoreError::NotFound)?;
        let status = TaskStatus::from_storage_str(&view.task.status)
            .map_err(|_| StoreError::Integrity("stored Task status is unknown".into()))?;
        if matches!(
            status,
            TaskStatus::CancelRequested
                | TaskStatus::Cancelled
                | TaskStatus::PauseRequested
                | TaskStatus::Paused
        ) {
            return Err(StoreError::Invalid(format!(
                "RUN_WRITE_REVOKED_DURABLE:{status:?}:attempt={}",
                self.inner.attempt_id
            )));
        }
        Ok(())
    }
}

/// Atomic single-active-slot registry per Task (`TurnSlotRegistry`).
/// Enforces cancel-before-replace: a replacement attempt cannot take the slot
/// until the prior slot is revoked and settled.
#[derive(Clone, Default)]
#[allow(dead_code)]
pub(crate) struct TurnSlotRegistry {
    slots: Arc<Mutex<HashMap<String, (String, RevocationGate)>>>,
}

#[allow(dead_code)]
impl TurnSlotRegistry {
    pub(crate) fn acquire_slot(
        &self,
        task_id: impl Into<String>,
        attempt_id: impl Into<String>,
    ) -> Result<RevocationGate, String> {
        let task_id = task_id.into();
        let attempt_id = attempt_id.into();
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((existing_attempt, existing_gate)) = slots.get(&task_id) {
            if !matches!(
                existing_gate.lifecycle_state(),
                CancelLifecycleState::Settled(_)
            ) {
                return Err(format!(
                    "TURN_SLOT_OCCUPIED:task={task_id}:active_attempt={existing_attempt}"
                ));
            }
        }
        let gate = RevocationGate::new(task_id.clone(), attempt_id.clone());
        slots.insert(task_id, (attempt_id, gate.clone()));
        Ok(gate)
    }

    pub(crate) fn cancel_active(&self, task_id: &str, cause: AbortCause) -> Option<AbortCause> {
        let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots
            .get(task_id)
            .map(|(_, gate)| gate.request_cancel(cause))
    }

    pub(crate) fn release_slot(&self, task_id: &str, attempt_id: &str) {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if slots
            .get(task_id)
            .is_some_and(|(active_id, _)| active_id == attempt_id)
        {
            slots.remove(task_id);
        }
    }
}

/// Thread-safe registry of live Task Attempt stop channels.
#[derive(Clone, Default)]
pub(crate) struct AttemptStopRegistry {
    inner: Arc<AttemptStopRegistryInner>,
}

#[derive(Default)]
struct AttemptStopRegistryInner {
    by_task: Mutex<
        HashMap<
            String,
            HashMap<String, (watch::Sender<Option<AttemptStopReason>>, RevocationGate)>,
        >,
    >,
    settled: Notify,
}

/// RAII guard that deregisters an Attempt stop channel on drop and wakes
/// any quiescence waiters.
pub(crate) struct AttemptStopGuard {
    registry: AttemptStopRegistry,
    task_id: String,
    attempt_id: String,
    gate: RevocationGate,
}

#[allow(dead_code)]
impl AttemptStopGuard {
    pub(crate) fn revocation_gate(&self) -> RevocationGate {
        self.gate.clone()
    }
}

impl Drop for AttemptStopGuard {
    fn drop(&mut self) {
        if let Some(cause) = self.gate.abort_cause() {
            self.gate.mark_settled(cause);
        }
        if let Ok(mut guard) = self.registry.inner.by_task.lock() {
            if let Some(attempts) = guard.get_mut(&self.task_id) {
                attempts.remove(&self.attempt_id);
                if attempts.is_empty() {
                    guard.remove(&self.task_id);
                }
            }
        }
        self.registry.inner.settled.notify_waiters();
    }
}

#[allow(dead_code)]
impl AttemptStopRegistry {
    pub(crate) fn register_attempt(
        &self,
        task_id: impl Into<String>,
        attempt_id: impl Into<String>,
    ) -> (AttemptStopGuard, watch::Receiver<Option<AttemptStopReason>>) {
        let task_id = task_id.into();
        let attempt_id = attempt_id.into();
        let (tx, rx) = watch::channel(None);
        let gate = RevocationGate::new(task_id.clone(), attempt_id.clone());
        if let Ok(mut guard) = self.inner.by_task.lock() {
            guard
                .entry(task_id.clone())
                .or_default()
                .insert(attempt_id.clone(), (tx, gate.clone()));
        }
        (
            AttemptStopGuard {
                registry: self.clone(),
                task_id,
                attempt_id,
                gate,
            },
            rx,
        )
    }

    pub(crate) fn signal_task_stop(&self, task_id: &str, reason: AttemptStopReason) -> usize {
        let entries: Vec<(watch::Sender<Option<AttemptStopReason>>, RevocationGate)> = self
            .inner
            .by_task
            .lock()
            .ok()
            .and_then(|guard| guard.get(task_id).map(|m| m.values().cloned().collect()))
            .unwrap_or_default();
        let mut signalled = 0usize;
        let cause = AbortCause::from(reason);
        for (tx, gate) in entries {
            let _ = gate.request_cancel(cause);
            if tx.send(Some(reason)).is_ok() {
                signalled += 1;
            }
        }
        signalled
    }

    pub(crate) fn notify_settled(&self) {
        self.inner.settled.notify_waiters();
    }

    fn settled_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.inner.settled.notified()
    }
}

#[derive(Clone)]
pub(crate) struct TaskControlService {
    store: SqliteWorkspaceStore,
    stop_registry: AttemptStopRegistry,
}

fn canonical_now() -> String {
    let parsed = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        parsed.year(),
        u8::from(parsed.month()),
        parsed.day(),
        parsed.hour(),
        parsed.minute(),
        parsed.second(),
        parsed.nanosecond()
    )
}

fn digest_json(value: &Value) -> String {
    let bytes = serde_json_canonicalizer::to_vec(value).unwrap_or_default();
    format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)))
}

use sha2::Digest as _;

fn invalid(code: &str) -> StoreError { StoreError::Invalid(code.to_owned()) }

/// Canonical resume target for a literal pre-pause status.
fn resume_target(prior: TaskStatus) -> TaskStatus {
match prior { TaskStatus::Running | TaskStatus::Verifying => TaskStatus::Ready, other => other }
}
impl TaskControlService {
    pub(crate) fn new(store: SqliteWorkspaceStore) -> Self {
        Self {
            store,
            stop_registry: AttemptStopRegistry::default(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn with_stop_registry(
        store: SqliteWorkspaceStore,
        stop_registry: AttemptStopRegistry,
    ) -> Self {
        Self {
            store,
            stop_registry,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn stop_registry(&self) -> AttemptStopRegistry {
        self.stop_registry.clone()
    }
    async fn load_task_view(&self, workspace_id: &str, task_id: &str) -> Result<TaskView, StoreError> {
        let store = self.store.clone();
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let view = tokio::task::spawn_blocking(move || store.get_task(&workspace_id, &task_id))
            .await
            .map_err(|_| StoreError::Integrity("task lookup task failed".into()))??;
        view.ok_or(StoreError::NotFound)
    }

    async fn load_status(&self, workspace_id: &str, task_id: &str) -> Result<TaskStatus, StoreError> {
        let view = self.load_task_view(workspace_id, task_id).await?;
        TaskStatus::from_storage_str(&view.task.status)
            .map_err(|_| StoreError::Integrity("stored Task status is unknown".into()))
    }

    /// Exact-replay fast path: if this request_id already committed with the
    /// same payload digest for this Task, return the stored receipt marked
    /// replayed (with current Task status/version) instead of re-running
    /// transition guards that would now reject it (e.g. TASK_ALREADY_PAUSED).
    /// A digest/task mismatch is an idempotency conflict. Storage re-checks
    /// dedup atomically on the write path, so this is race-safe.
    async fn replay_if_present(
        &self, workspace_id: &str, task_id: &str, request_id: &str, payload_digest: &str,
    ) -> Result<Option<CommittedTaskControlRequest>, StoreError> {
        let store = self.store.clone();
        let ws = workspace_id.to_owned();
        let rid = request_id.to_owned();
        let row = tokio::task::spawn_blocking(move || store.get_task_control_request(&ws, &rid))
            .await
            .map_err(|_| StoreError::Integrity("control request lookup failed".into()))??;
        let Some(row) = row else { return Ok(None) };
        if row.payload_digest != payload_digest || row.task_id != task_id {
            return Err(invalid("IDEMPOTENCY_CONFLICT"));
        }
        let store = self.store.clone();
        let ws = workspace_id.to_owned();
        let tk = task_id.to_owned();
        let view = tokio::task::spawn_blocking(move || store.get_task(&ws, &tk))
            .await
            .map_err(|_| StoreError::Integrity("task lookup task failed".into()))??;
        let view = view.ok_or(StoreError::NotFound)?;
        let status = TaskStatus::from_storage_str(&view.task.status)
            .map_err(|_| StoreError::Integrity("stored Task status is unknown".into()))?;
        Ok(Some(CommittedTaskControlRequest {
            request: row, task_status: status, task_version: view.task.version, replayed: true,
        }))
    }

    async fn active_lease_count(&self, workspace_id: &str, task_id: &str) -> u64 {
        let store = self.store.clone();
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let attempts = storage_sqlite::SqliteStepAttemptStore::new(store);
            let rows = attempts
                .list_step_attempts(&workspace_id, &task_id, 256)
                .unwrap_or_default();
            let mut active = 0_u64;
            for attempt in rows {
                if let Some(lease_id) = attempt.execution_lease_id.as_deref() {
                    // Lease state is read through the attempt store snapshot; a
                    // missing/unreadable lease fails closed as still active.
                    let state = attempts
                        .get_execution_lease(&workspace_id, &task_id, lease_id)
                        .ok()
                        .flatten()
                        .map(|lease| lease.state);
                    if state.as_ref().is_none_or(|s| *s == storage_core::ExecutionLeaseState::Active) {
                        active += 1;
                    }
                }
            }
            active
        })
        .await
        .unwrap_or(u64::MAX)
    }

    pub(crate) async fn pause_task(
        &self,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        expected_task_version: u64,
        request_id: &str,
        runtime_id: &str,
        correlation_id: &str,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        let requested_by = json!({"kind": "USER", "principal_id": principal_id});
        let request_payload = json!({
            "operation": "task.pause.request.v1",
            "workspace_id": workspace_id,
            "task_id": task_id,
            "expected_task_version": expected_task_version,
            "requested_by": requested_by,
        });
        let payload_digest = digest_json(&request_payload);
        if let Some(replayed) = self.replay_if_present(workspace_id, task_id, request_id, &payload_digest).await? {
            return Ok(replayed);
        }
        let prior = self.load_status(workspace_id, task_id).await?;
        task_transition(prior, &TaskControlCommand::RequestPause).map_err(|_| {
            let code = match prior {
                TaskStatus::Paused => "TASK_ALREADY_PAUSED",
                TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled => "TASK_TERMINAL",
                _ => "TASK_PAUSE_UNSAFE",
            };
            invalid(code)
        })?;
        let now = canonical_now();
        let event = storage_core::EventDraft {
            event_id: format!("ev_pause_{request_id}"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "Task".into(),
            entity_id: task_id.to_owned(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: expected_task_version + 1,
            hlc_timestamp: now.clone(),
            correlation_id: correlation_id.to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "task.pause.requested.v1".into(),
            payload: json!({
                "task_id": task_id,
                "resume_status": prior.as_storage_str(),
                "request_id": request_id,
                "requested_by": requested_by,
                "aggregate_version": expected_task_version + 1,
            }),
            recorded_at: now.clone(),
        };
        let store = self.store.clone();
        let commit = RequestPauseCommit {
            principal_id: principal_id.to_owned(),
            request_id: request_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version,
            requested_by: requested_by.clone(),
            payload_digest: payload_digest.clone(),
            request_payload: request_payload.clone(),
            recorded_at: now.clone(),
            event,
        };
        let requested = tokio::task::spawn_blocking(move || store.request_task_pause(commit))
            .await
            .map_err(|_| StoreError::Integrity("pause request task failed".into()))??;
        if requested.replayed {
            return Ok(requested);
        }
        // Signal all live Attempts for this Task preemptively (O-06 seam).
        let _ = self
            .stop_registry
            .signal_task_stop(task_id, AttemptStopReason::PauseRequested);
        // Wait for lease quiescence, bounded. The pause request stays
        // PENDING/PAUSE_REQUESTED if leases do not release in time; the
        // caller surfaces that honestly instead of a fake PAUSED.
        let deadline = tokio::time::Instant::now() + PAUSE_QUIESCENCE_TIMEOUT;
        loop {
            let notified = self.stop_registry.settled_notified();
            if self.active_lease_count(workspace_id, task_id).await == 0 {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(requested);
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(PAUSE_POLL_INTERVAL) => {}
            }
        }
        let paused_view = self.load_task_view(workspace_id, task_id).await?;
        let packet = ResumePacketRecord {
            resume_packet_id: format!("packet_{request_id}"),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            prior_status: resume_target(prior),
            packet_digest: digest_json(&json!({"task_id": task_id, "request_id": request_id})),
            payload: json!({
                "task_id": task_id,
                "pause_request_id": request_id,
                "prior_status": prior.as_storage_str(),
                "resume_status": resume_target(prior).as_storage_str(),
                "spec_revision": paused_view.task.current_spec_revision,
                "plan_revision": paused_view.task.current_plan_revision,
                "lead_agent_binding_id": paused_view.task.lead_agent_binding_id,
                "origin_coworker_id": paused_view.task.origin_coworker_id,
                "origin_coworker_revision": paused_view.task.origin_coworker_revision,
            }),
            created_at: canonical_now(),
            version: 1,
        };
        let confirm_payload = json!({
            "operation": "task.pause.confirm.v1",
            "workspace_id": workspace_id,
            "task_id": task_id,
            "pause_request_id": request_id,
        });
        let confirm_event = storage_core::EventDraft {
            event_id: format!("ev_paused_{request_id}"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "Task".into(),
            entity_id: task_id.to_owned(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: requested.task_version + 1,
            hlc_timestamp: canonical_now(),
            correlation_id: correlation_id.to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "task.paused.v1".into(),
            payload: json!({
                "task_id": task_id,
                "resume_packet_ref": {"workspace_id": workspace_id, "resource_id": packet.resume_packet_id},
                "resume_packet_digest": packet.packet_digest,
                "settled_attempt_ids": [],
                "released_lease_ids": [],
                "aggregate_version": requested.task_version + 1,
            }),
            recorded_at: canonical_now(),
        };
        let store = self.store.clone();
        let confirm = ConfirmPausedCommit {
            principal_id: principal_id.to_owned(),
            request_id: format!("{request_id}:confirm"),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version: requested.task_version,
            pause_request_id: request_id.to_owned(),
            packet,
            request_payload: confirm_payload,
            recorded_at: canonical_now(),
            event: confirm_event,
        };
        match tokio::task::spawn_blocking(move || store.confirm_task_paused(confirm)).await {
            Ok(Ok(confirmed)) => Ok(confirmed),
            Ok(Err(_)) => Ok(requested),
            Err(_) => Ok(requested),
        }
    }


    pub(crate) async fn steer_task(
        &self,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        classification: storage_core::SteeringClass,
        message: &str,
        base_spec_revision: Option<u64>,
        expected_task_version: u64,
        request_id: &str,
        runtime_id: &str,
        correlation_id: &str,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        if message.trim().is_empty() || message.chars().count() > 16000 || message.len() > 16384 {
            return Err(invalid("INVALID_ARGUMENT"));
        }
        if classification == storage_core::SteeringClass::TaskSpecChange
            && base_spec_revision.unwrap_or(0) == 0
        {
            return Err(invalid("INVALID_ARGUMENT"));
        }
        let class_text = match classification {
            storage_core::SteeringClass::ChatOnly => "CHAT_ONLY",
            storage_core::SteeringClass::TaskSpecChange => "TASK_SPEC_CHANGE",
            storage_core::SteeringClass::PlanHint => "PLAN_HINT",
            storage_core::SteeringClass::UrgentInterrupt => "URGENT_INTERRUPT",
            storage_core::SteeringClass::Cancel => "CANCEL",
        };
        let requested_by = json!({"kind": "USER", "principal_id": principal_id});
        let request_payload = json!({
            "operation": "task.steer.v1",
            "workspace_id": workspace_id,
            "task_id": task_id,
            "expected_task_version": expected_task_version,
            "classification": class_text,
            "message": message,
            "expected_task_spec_revision": base_spec_revision,
        });
        let payload_digest = digest_json(&request_payload);
        if let Some(replayed) = self
            .replay_if_present(workspace_id, task_id, request_id, &payload_digest)
            .await?
        {
            if classification == storage_core::SteeringClass::Cancel
                && replayed.task_status == TaskStatus::CancelRequested
            {
                if let Some(settled) = self.settle_cancelled(principal_id, workspace_id, task_id, replayed.task_version, request_id, runtime_id, correlation_id).await? {
                    return Ok(settled);
                }
            }
            return Ok(replayed);
        }
        let prior = self.load_status(workspace_id, task_id).await?;
        task_transition(prior, &TaskControlCommand::Steer(classification)).map_err(|_| {
            let code = if prior.is_terminal() {
                "TASK_TERMINAL"
            } else {
                "TASK_STEER_UNSAFE"
            };
            invalid(code)
        })?;
        let now = canonical_now();
        let commit = storage_core::SteerTaskCommit {
            principal_id: principal_id.to_owned(),
            request_id: request_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version,
            classification,
            message: message.to_owned(),
            base_spec_revision,
            requested_by: requested_by.clone(),
            payload_digest,
            request_payload,
            recorded_at: now.clone(),
            event: storage_core::EventDraft {
                event_id: format!("ev_steer_{request_id}"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "Task".into(),
                entity_id: task_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: expected_task_version + 1,
                hlc_timestamp: now.clone(),
                correlation_id: correlation_id.to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "task.steering.recorded.v1".into(),
                payload: json!({
                    "task_id": task_id,
                    "classification": class_text,
                    "request_id": request_id,
                    "aggregate_version": expected_task_version + 1,
                }),
                recorded_at: now,
            },
        };
        let store = self.store.clone();
        let committed = tokio::task::spawn_blocking(move || store.steer_task(commit))
            .await
            .map_err(|_| StoreError::Integrity("steer task failed".into()))??;
        if classification == storage_core::SteeringClass::Cancel && !committed.replayed {
            let _ = self
                .stop_registry
                .signal_task_stop(task_id, AttemptStopReason::CancelRequested);
            if let Some(settled) = self.settle_cancelled(principal_id, workspace_id, task_id, committed.task_version, request_id, runtime_id, correlation_id).await? {
                return Ok(settled);
            }
        }
        Ok(committed)
    }


    /// Settle a CANCEL_REQUESTED Task to CANCELLED once storage observes
    /// quiescence (no nonterminal Attempts, no ACTIVE leases, no unsettled
    /// Effects). Bounded poll: there is no Attempt-stop signal yet (O-06
    /// seam), so children are observed to completion rather than signalled.
    /// Returns Ok(None) honestly when the bound expires first.
    pub(crate) async fn settle_cancelled(
        &self,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        expected_task_version: u64,
        cancel_request_id: &str,
        runtime_id: &str,
        correlation_id: &str,
    ) -> Result<Option<CommittedTaskControlRequest>, StoreError> {
        let request_payload = json!({
            "operation": "task.cancel.confirm.v1",
            "workspace_id": workspace_id,
            "task_id": task_id,
            "cancel_request_id": cancel_request_id,
        });
        let now = canonical_now();
        let commit = storage_core::ConfirmCancelledCommit {
            principal_id: principal_id.to_owned(),
            request_id: format!("{cancel_request_id}:confirm-cancel"),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version,
            cancel_request_id: cancel_request_id.to_owned(),
            requested_by: json!({"kind": "USER", "principal_id": principal_id}),
            payload_digest: digest_json(&request_payload),
            request_payload,
            recorded_at: now.clone(),
            event: storage_core::EventDraft {
                event_id: format!("ev_cancelled_{cancel_request_id}"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "Task".into(),
                entity_id: task_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: expected_task_version + 1,
                hlc_timestamp: now.clone(),
                correlation_id: correlation_id.to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "task.cancelled.v1".into(),
                payload: json!({
                    "task_id": task_id,
                    "settled_attempt_ids": [],
                    "released_lease_ids": [],
                    "aggregate_version": expected_task_version + 1,
                }),
                recorded_at: now,
            },
        };
        let deadline = tokio::time::Instant::now() + PAUSE_QUIESCENCE_TIMEOUT;
        loop {
            let notified = self.stop_registry.settled_notified();
            let store = self.store.clone();
            let attempt_commit = commit.clone();
            match tokio::task::spawn_blocking(move || store.confirm_task_cancelled(attempt_commit)).await {
                Ok(Ok(settled)) => return Ok(Some(settled)),
                Ok(Err(StoreError::Invalid(message))) if message == "TASK_CANCEL_UNSAFE" => {
                    if tokio::time::Instant::now() >= deadline {
                        return Ok(None);
                    }
                    tokio::select! {
                        _ = notified => {}
                        _ = tokio::time::sleep(PAUSE_POLL_INTERVAL) => {}
                    }
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return Ok(None),
            }
        }
    }

    /// Delta28: Revalidate Workspace, Task context revisions, pinned lead AgentBinding,
    /// and origin Coworker posture before committing a PAUSED -> prior-status resume.
    async fn revalidate_resume_context_and_posture(
        &self,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        packet: &ResumePacketRecord,
        runtime_id: &str,
        correlation_id: &str,
    ) -> Result<(), StoreError> {
        let store = self.store.clone();
        let principal = principal_id.to_owned();
        let ws = workspace_id.to_owned();
        let tk = task_id.to_owned();
        let packet_payload = packet.payload.clone();
        let runtime = runtime_id.to_owned();
        let corr = correlation_id.to_owned();
        let now = canonical_now();
        tokio::task::spawn_blocking(move || {
            let workspace = store.get_workspace(&ws)?.ok_or(StoreError::NotFound)?;
            if workspace.status != "ACTIVE" {
                return Err(invalid("WORKSPACE_ARCHIVED"));
            }
            let view = store.get_task(&ws, &tk)?.ok_or(StoreError::NotFound)?;
            if let Some(paused_spec_rev) = packet_payload
                .get("spec_revision")
                .and_then(Value::as_u64)
            {
                if paused_spec_rev != view.task.current_spec_revision {
                    return Err(invalid("RESUME_CONTEXT_DRIFT"));
                }
            }
            if packet_payload.get("plan_revision").is_some() {
                let paused_plan_rev = packet_payload
                    .get("plan_revision")
                    .and_then(Value::as_u64);
                if paused_plan_rev != view.task.current_plan_revision {
                    return Err(invalid("RESUME_CONTEXT_DRIFT"));
                }
            }
            if let Some(paused_binding_id) = packet_payload
                .get("lead_agent_binding_id")
                .and_then(Value::as_str)
            {
                if paused_binding_id != view.task.lead_agent_binding_id {
                    return Err(invalid("RESUME_CONTEXT_DRIFT"));
                }
            }
            let lead_binding = store.get_agent_binding(
                &principal,
                &ws,
                &view.task.lead_agent_binding_id,
            )?;
            match lead_binding {
                Some(binding) if binding.enabled && binding.lead_eligible => {}
                _ => return Err(invalid("RESUME_POSTURE_UNAVAILABLE")),
            }
            if let Some(coworker_id) = view.task.origin_coworker_id.as_deref() {
                let coworker_store = SqliteCoworkerStore::new(
                    store.clone(),
                    CoworkerEventContext {
                        event_id: format!("resume-revalidate:{tk}"),
                        origin_runtime_id: runtime,
                        hlc_timestamp: now.clone(),
                        correlation_id: corr,
                        causation_id: None,
                        recorded_at: now,
                    },
                )
                .map_err(|_| StoreError::Integrity("coworker store unavailable".into()))?;
                let (coworker, _) = coworker_store
                    .get(&principal, &ws, coworker_id)
                    .map_err(|_| StoreError::Integrity("coworker lookup failed".into()))?
                    .ok_or_else(|| invalid("RESUME_POSTURE_UNAVAILABLE"))?;
                match coworker.status {
                    CoworkerStatus::Paused => return Err(invalid("COWORKER_PAUSED")),
                    CoworkerStatus::Archived => return Err(invalid("COWORKER_ARCHIVED")),
                    CoworkerStatus::Active => {}
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| StoreError::Integrity("resume revalidation task failed".into()))?
    }

    pub(crate) async fn resume_task(
        &self,
        principal_id: &str,
        workspace_id: &str,
        task_id: &str,
        expected_task_version: u64,
        request_id: &str,
        runtime_id: &str,
        correlation_id: &str,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        let store = self.store.clone();
        let ws = workspace_id.to_owned();
        let tk = task_id.to_owned();
        let packet = tokio::task::spawn_blocking(move || {
            store.latest_resume_packet(&ws, &tk)
        })
        .await
        .map_err(|_| StoreError::Integrity("resume packet lookup failed".into()))??;
        let status = self.load_status(workspace_id, task_id).await?;
        if let Some(packet) = &packet {
            let replay_payload = json!({
                "operation": "task.resume.v1",
                "workspace_id": workspace_id,
                "task_id": task_id,
                "expected_task_version": expected_task_version,
                "resume_packet_id": packet.resume_packet_id,
            });
            if let Some(replayed) = self.replay_if_present(workspace_id, task_id, request_id, &digest_json(&replay_payload)).await? {
                return Ok(replayed);
            }
        }
        if status != TaskStatus::Paused {
            return Err(invalid("TASK_NOT_PAUSED"));
        }
        let packet = packet.ok_or(StoreError::NotFound)?;
        self.revalidate_resume_context_and_posture(
            principal_id,
            workspace_id,
            task_id,
            &packet,
            runtime_id,
            correlation_id,
        )
        .await?;
        let requested_by = json!({"kind": "USER", "principal_id": principal_id});
        let request_payload = json!({
            "operation": "task.resume.v1",
            "workspace_id": workspace_id,
            "task_id": task_id,
            "expected_task_version": expected_task_version,
            "resume_packet_id": packet.resume_packet_id,
        });
        let now = canonical_now();
        let commit = ResumeTaskCommit {
            principal_id: principal_id.to_owned(),
            request_id: request_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            expected_task_version,
            resume_packet_id: packet.resume_packet_id.clone(),
            requested_by: requested_by.clone(),
            payload_digest: digest_json(&request_payload),
            request_payload,
            recorded_at: now.clone(),
            event: storage_core::EventDraft {
                event_id: format!("ev_resumed_{request_id}"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "Task".into(),
                entity_id: task_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: expected_task_version + 1,
                hlc_timestamp: now.clone(),
                correlation_id: correlation_id.to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "task.resumed.v1".into(),
                payload: json!({
                    "task_id": task_id,
                    "from": TaskStatus::Paused.as_storage_str(),
                    "to": packet.prior_status.as_storage_str(),
                    "resumed_by": requested_by.clone(),
                    "aggregate_version": expected_task_version + 1,
                }),
                recorded_at: now,
            },
        };
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.resume_task(commit))
            .await
            .map_err(|_| StoreError::Integrity("resume task failed".into()))?
    }
}

#[cfg(test)]
mod attempt_stop_registry_tests {
    use super::*;

    #[test]
    fn signals_registered_attempts_preemptively_and_deregisters_on_drop() {
        let registry = AttemptStopRegistry::default();
        let (guard_a, rx_a) = registry.register_attempt("task-1", "attempt-1");
        let (guard_b, rx_b) = registry.register_attempt("task-1", "attempt-2");
        let (_guard_other, rx_other) = registry.register_attempt("task-2", "attempt-3");

        assert_eq!(*rx_a.borrow(), None);
        assert_eq!(*rx_b.borrow(), None);

        let count = registry.signal_task_stop("task-1", AttemptStopReason::PauseRequested);
        assert_eq!(count, 2);
        assert_eq!(*rx_a.borrow(), Some(AttemptStopReason::PauseRequested));
        assert_eq!(*rx_b.borrow(), Some(AttemptStopReason::PauseRequested));
        assert_eq!(*rx_other.borrow(), None);

        drop(guard_a);
        let count_cancel = registry.signal_task_stop("task-1", AttemptStopReason::CancelRequested);
        assert_eq!(count_cancel, 1);
        assert_eq!(*rx_b.borrow(), Some(AttemptStopReason::CancelRequested));

        drop(guard_b);
        assert_eq!(
            registry.signal_task_stop("task-1", AttemptStopReason::CancelRequested),
            0
        );
    }

    #[test]
    fn revocation_gate_enforces_first_initiator_wins_and_monotonic_call_high_water_mark() {
        let gate = RevocationGate::new("task-a1", "attempt-1");
        assert_eq!(gate.lifecycle_state(), CancelLifecycleState::Active);
        assert!(gate.admit_call_seq(1));
        assert!(!gate.admit_call_seq(1), "replayed call_seq must be fenced");
        assert!(!gate.admit_call_seq(0), "zero call_seq must be fenced");
        assert!(gate.admit_call_seq(5));
        assert!(!gate.admit_call_seq(3), "out-of-order late call_seq must be fenced");

        assert_eq!(gate.request_cancel(AbortCause::UserCancel), AbortCause::UserCancel);
        assert_eq!(
            gate.lifecycle_state(),
            CancelLifecycleState::CancelRequested(AbortCause::UserCancel)
        );
        assert_eq!(
            gate.request_cancel(AbortCause::Timeout),
            AbortCause::UserCancel,
            "later AbortCause must not overwrite first initiator"
        );
        assert!(!gate.admit_call_seq(6), "revoked gate must fence new subagent calls");

        assert_eq!(gate.mark_settled(AbortCause::RuntimeShutdown), AbortCause::UserCancel);
        assert_eq!(
            gate.lifecycle_state(),
            CancelLifecycleState::Settled(AbortCause::UserCancel)
        );
    }

    #[test]
    fn turn_slot_registry_enforces_cancel_before_replace() {
        let slots = TurnSlotRegistry::default();
        let gate1 = slots
            .acquire_slot("task-slot", "attempt-1")
            .expect("first slot acquires");
        assert!(
            slots.acquire_slot("task-slot", "attempt-2").is_err(),
            "replacement cannot acquire while slot is active"
        );
        assert_eq!(
            slots.cancel_active("task-slot", AbortCause::Superseded),
            Some(AbortCause::Superseded)
        );
        assert!(
            slots.acquire_slot("task-slot", "attempt-2").is_err(),
            "replacement cannot acquire until prior slot is settled"
        );
        gate1.mark_settled(AbortCause::Superseded);
        let gate2 = slots
            .acquire_slot("task-slot", "attempt-2")
            .expect("replacement acquires after settlement");
        assert_eq!(gate2.lifecycle_state(), CancelLifecycleState::Active);
        slots.release_slot("task-slot", "attempt-2");
    }
}