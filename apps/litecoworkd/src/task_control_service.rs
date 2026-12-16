//! Feature 015 T04: TaskControlService pause/resume orchestration.
//!
//! Pause fences new admission at request time (storage commits
//! PAUSE_REQUESTED), then polls execution leases for quiescence before
//! confirming PAUSED with a ResumePacket. There is no generic
//! Attempt-stop signal yet (O-06 seam): pause waits for natural lease
//! release and reports PAUSE_REQUESTED honestly if the bound expires with
//! leases still ACTIVE, rather than faking PAUSED.

use serde_json::{Value, json};
use std::time::Duration;
use storage_core::{
    CommittedTaskControlRequest, ConfirmPausedCommit, ExecutionLeaseState, RequestPauseCommit, ResumePacketRecord,
    ResumeTaskCommit, StepAttemptStore, StoreError, TaskControlCommand, TaskControlStore, TaskStatus, TaskStore, task_transition,
};
use storage_sqlite::SqliteWorkspaceStore;

pub(crate) const PAUSE_QUIESCENCE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const PAUSE_POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub(crate) struct TaskControlService {
    store: SqliteWorkspaceStore,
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
        Self { store }
    }
    async fn load_status(&self, workspace_id: &str, task_id: &str) -> Result<TaskStatus, StoreError> {
        let store = self.store.clone();
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let view = tokio::task::spawn_blocking(move || store.get_task(&workspace_id, &task_id))
            .await
            .map_err(|_| StoreError::Integrity("task lookup task failed".into()))??;
        let view = view.ok_or(StoreError::NotFound)?;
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
        // Wait for lease quiescence, bounded. The pause request stays
        // PENDING/PAUSE_REQUESTED if leases do not release in time; the
        // caller surfaces that honestly instead of a fake PAUSED.
        let deadline = tokio::time::Instant::now() + PAUSE_QUIESCENCE_TIMEOUT;
        loop {
            if self.active_lease_count(workspace_id, task_id).await == 0 {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(requested);
            }
            tokio::time::sleep(PAUSE_POLL_INTERVAL).await;
        }
        let packet = ResumePacketRecord {
            resume_packet_id: format!("packet_{request_id}"),
            workspace_id: workspace_id.to_owned(),
            task_id: task_id.to_owned(),
            prior_status: resume_target(prior),
            packet_digest: digest_json(&json!({"task_id": task_id, "request_id": request_id})),
            payload: json!({"task_id": task_id, "pause_request_id": request_id, "prior_status": prior.as_storage_str(), "resume_status": resume_target(prior).as_storage_str()}),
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
            let store = self.store.clone();
            let attempt_commit = commit.clone();
            match tokio::task::spawn_blocking(move || store.confirm_task_cancelled(attempt_commit)).await {
                Ok(Ok(settled)) => return Ok(Some(settled)),
                Ok(Err(StoreError::Invalid(message))) if message == "TASK_CANCEL_UNSAFE" => {
                    if tokio::time::Instant::now() >= deadline {
                        return Ok(None);
                    }
                    tokio::time::sleep(PAUSE_POLL_INTERVAL).await;
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return Ok(None),
            }
        }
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