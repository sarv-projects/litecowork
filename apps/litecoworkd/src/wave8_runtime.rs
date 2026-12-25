//! Wave 8A (`V1-SUP-01`..`V1-SUP-08`, `E2E-19`): Runtime, Recovery & Orchestration.
//! Implements `SleepWatch` mid-turn interruption (ADR 0027), deterministic `decide_start`
//! admission queue, `OrchestrationCommandReceipts` & `WebhookDedupe` (ADR 0028),
//! two-phase workspace publication (ADR 0029), lazy `ContextTransfer` &
//! `ProviderThreadCoverage`, AIMD `WorkflowConcurrencyGovernor`, deterministic bot
//! command IDs, and single-table operator surface / headless `--json` CLI contracts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const SLEEP_DRIFT_THRESHOLD_MS: i64 = 10_000;
pub const SLEEP_TICK_INTERVAL_MS: u64 = 5_000;
pub const STOP_REASON_SLEEP_INTERRUPTED: &str = "sleep_interrupted";
pub const EXIT_APPROVAL_REQUIRED: u8 = 3;

// ---------------------------------------------------------------------------
// V1-SUP-01: SleepWatch Mid-Turn Interruption (ADR 0027)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SleepWatchEvent {
    pub event_type: &'static str,
    pub transient_frame: &'static str,
    pub workspace_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub drift_ms: i64,
    pub stop_reason: &'static str,
    pub resume_banner_ready: bool,
}

#[derive(Debug, Clone)]
pub struct SleepWatch {
    last_wall_ms: i64,
    last_mono_ms: i64,
    threshold_ms: i64,
}

impl SleepWatch {
    pub fn new(initial_wall_ms: i64, initial_mono_ms: i64) -> Self {
        Self {
            last_wall_ms: initial_wall_ms,
            last_mono_ms: initial_mono_ms,
            threshold_ms: SLEEP_DRIFT_THRESHOLD_MS,
        }
    }

    /// Samples current wall-clock and monotonic timestamps (called on 5 s tick
    /// and pre-delta hook). Returns `Some(SleepWatchEvent)` when wall-clock
    /// jumped ahead of monotonic time by `>= SLEEP_DRIFT_THRESHOLD_MS`.
    pub fn observe(
        &mut self,
        now_wall_ms: i64,
        now_mono_ms: i64,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Option<SleepWatchEvent> {
        let wall_delta = now_wall_ms.saturating_sub(self.last_wall_ms);
        let mono_delta = now_mono_ms.saturating_sub(self.last_mono_ms);
        let drift_ms = wall_delta.saturating_sub(mono_delta);
        self.last_wall_ms = now_wall_ms;
        self.last_mono_ms = now_mono_ms;

        if drift_ms >= self.threshold_ms {
            Some(SleepWatchEvent {
                event_type: "turn.slept_mid_turn.v1",
                transient_frame: "sleep_watch.detected",
                workspace_id: workspace_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                turn_id: turn_id.to_owned(),
                drift_ms,
                stop_reason: STOP_REASON_SLEEP_INTERRUPTED,
                resume_banner_ready: true,
            })
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-02: Deterministic `decide_start` Admission Queue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueuedStartCandidate {
    pub run_id: String,
    pub lane_key: String,
    pub priority: u8,
    pub enqueued_seq: u64,
    pub exclusive_resource: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActiveStartSlot {
    pub run_id: String,
    pub lane_key: String,
    pub exclusive_resource: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartAdmissionHold {
    pub event_type: &'static str,
    pub run_id: String,
    pub lane_key: String,
    pub blocking_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartDecision {
    pub admitted_run_ids: Vec<String>,
    pub holds: Vec<StartAdmissionHold>,
}

/// Deterministic admission scheduler across workspace lanes.
/// Enforces global `max_concurrent`, single-active-per-lane serialization,
/// and exclusive resource locking, emitting `start_admission.held.v1` holds.
pub fn decide_start(
    queued: &[QueuedStartCandidate],
    active: &[ActiveStartSlot],
    max_concurrent: usize,
) -> StartDecision {
    let mut sorted = queued.to_vec();
    sorted.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.enqueued_seq.cmp(&b.enqueued_seq))
            .then_with(|| a.run_id.cmp(&b.run_id))
    });

    let mut active_count = active.len();
    let mut busy_lanes: BTreeSet<String> = active.iter().map(|s| s.lane_key.clone()).collect();
    let mut busy_resources: BTreeSet<String> = active
        .iter()
        .filter_map(|s| s.exclusive_resource.clone())
        .collect();

    let mut admitted_run_ids = Vec::new();
    let mut holds = Vec::new();

    for cand in sorted {
        if active_count >= max_concurrent {
            holds.push(StartAdmissionHold {
                event_type: "start_admission.held.v1",
                run_id: cand.run_id,
                lane_key: cand.lane_key,
                blocking_reason: format!("global_concurrency_cap:{max_concurrent}"),
            });
            continue;
        }
        if busy_lanes.contains(&cand.lane_key) {
            holds.push(StartAdmissionHold {
                event_type: "start_admission.held.v1",
                run_id: cand.run_id,
                lane_key: cand.lane_key.clone(),
                blocking_reason: format!("lane_busy:{}", cand.lane_key),
            });
            continue;
        }
        if let Some(res) = &cand.exclusive_resource {
            if busy_resources.contains(res) {
                holds.push(StartAdmissionHold {
                    event_type: "start_admission.held.v1",
                    run_id: cand.run_id,
                    lane_key: cand.lane_key,
                    blocking_reason: format!("exclusive_resource_busy:{res}"),
                });
                continue;
            }
            busy_resources.insert(res.clone());
        }
        busy_lanes.insert(cand.lane_key);
        active_count += 1;
        admitted_run_ids.push(cand.run_id);
    }

    StartDecision {
        admitted_run_ids,
        holds,
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-03 & V1-SUP-07: OrchestrationCommandReceipts & WebhookDedupe
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrchestrationCommandReceipt {
    pub workspace_id: String,
    pub command_id: String,
    pub request_digest_hex: String,
    pub response_json: String,
    pub committed_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandReceiptOutcome {
    CommittedFresh(OrchestrationCommandReceipt),
    ReplayedExact(OrchestrationCommandReceipt),
    ConflictDigestMismatch,
}

#[derive(Debug, Default)]
pub struct OrchestrationCommandReceiptStore {
    receipts: BTreeMap<(String, String), OrchestrationCommandReceipt>,
}

impl OrchestrationCommandReceiptStore {
    pub fn record_or_replay(
        &mut self,
        workspace_id: &str,
        command_id: &str,
        canonical_request: &str,
        response_json: &str,
        now_ms: u64,
    ) -> CommandReceiptOutcome {
        let digest = sha256_hex(canonical_request.as_bytes());
        let key = (workspace_id.to_owned(), command_id.to_owned());
        if let Some(existing) = self.receipts.get(&key) {
            if existing.request_digest_hex == digest {
                return CommandReceiptOutcome::ReplayedExact(existing.clone());
            }
            return CommandReceiptOutcome::ConflictDigestMismatch;
        }
        let receipt = OrchestrationCommandReceipt {
            workspace_id: workspace_id.to_owned(),
            command_id: command_id.to_owned(),
            request_digest_hex: digest,
            response_json: response_json.to_owned(),
            committed_at_ms: now_ms,
        };
        self.receipts.insert(key, receipt.clone());
        CommandReceiptOutcome::CommittedFresh(receipt)
    }
}

/// V1-SUP-07: Deterministic source-derived bot/webhook command ID.
pub fn deterministic_bot_command_id(channel: &str, message_id: &str, action: &str) -> String {
    format!(
        "{}:{}:{}",
        channel.trim().to_ascii_lowercase(),
        message_id.trim(),
        action.trim().to_ascii_lowercase()
    )
}

#[derive(Debug, Default)]
pub struct WebhookDedupeStore {
    seen: BTreeMap<String, String>,
}

impl WebhookDedupeStore {
    /// Returns `Ok(true)` if fresh and recorded, `Ok(false)` if exact duplicate.
    pub fn accept_once(&mut self, channel: &str, message_id: &str, action: &str) -> (String, bool) {
        let id = deterministic_bot_command_id(channel, message_id, action);
        if self.seen.contains_key(&id) {
            return (id, false);
        }
        self.seen.insert(id.clone(), action.to_owned());
        (id, true)
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-04: Two-Phase Workspace Publication (ADR 0029)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspacePublicationState {
    Settled,
    Writing,
    RecoveryRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspacePhysicalTarget {
    pub workspace_id: String,
    pub target_path: String,
    pub epoch: u64,
    pub state: WorkspacePublicationState,
    pub staged_temp_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublicationEpochEvent {
    pub event_type: &'static str,
    pub workspace_id: String,
    pub target_path: String,
    pub epoch: u64,
}

#[derive(Debug, Default)]
pub struct WorkspacePublicationCoordinator {
    targets: BTreeMap<(String, String), WorkspacePhysicalTarget>,
}

impl WorkspacePublicationCoordinator {
    pub fn begin_write(
        &mut self,
        workspace_id: &str,
        target_path: &str,
        staged_temp_path: &str,
    ) -> Result<WorkspacePhysicalTarget, &'static str> {
        let key = (workspace_id.to_owned(), target_path.to_owned());
        let next_epoch = match self.targets.get(&key) {
            Some(t) if t.state != WorkspacePublicationState::Settled => {
                return Err("target_not_settled");
            }
            Some(t) => t.epoch + 1,
            None => 1,
        };
        let rec = WorkspacePhysicalTarget {
            workspace_id: workspace_id.to_owned(),
            target_path: target_path.to_owned(),
            epoch: next_epoch,
            state: WorkspacePublicationState::Writing,
            staged_temp_path: Some(staged_temp_path.to_owned()),
        };
        self.targets.insert(key, rec.clone());
        Ok(rec)
    }

    pub fn commit_write(
        &mut self,
        workspace_id: &str,
        target_path: &str,
        expected_epoch: u64,
    ) -> Result<PublicationEpochEvent, &'static str> {
        let key = (workspace_id.to_owned(), target_path.to_owned());
        let rec = self.targets.get_mut(&key).ok_or("target_not_found")?;
        if rec.state != WorkspacePublicationState::Writing || rec.epoch != expected_epoch {
            return Err("invalid_publication_state_or_epoch");
        }
        rec.state = WorkspacePublicationState::Settled;
        rec.staged_temp_path = None;
        Ok(PublicationEpochEvent {
            event_type: "workspace.publication.epoch_committed.v1",
            workspace_id: workspace_id.to_owned(),
            target_path: target_path.to_owned(),
            epoch: expected_epoch,
        })
    }

    /// Startup crash recovery: any target left in `Writing` is quarantined to
    /// `RecoveryRequired` and its orphaned temporary path is returned for cleanup.
    pub fn recover_after_crash(&mut self) -> Vec<(String, String)> {
        let mut orphans = Vec::new();
        for rec in self.targets.values_mut() {
            if rec.state == WorkspacePublicationState::Writing {
                rec.state = WorkspacePublicationState::RecoveryRequired;
                if let Some(tmp) = rec.staged_temp_path.take() {
                    orphans.push((rec.target_path.clone(), tmp));
                }
            }
        }
        orphans
    }

    pub fn mark_reconciled(&mut self, workspace_id: &str, target_path: &str) -> Result<(), &'static str> {
        let key = (workspace_id.to_owned(), target_path.to_owned());
        let rec = self.targets.get_mut(&key).ok_or("target_not_found")?;
        if rec.state != WorkspacePublicationState::RecoveryRequired {
            return Err("target_not_in_recovery");
        }
        rec.state = WorkspacePublicationState::Settled;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-05: Lazy ContextTransfer & ProviderThreadCoverage (ADR 0028)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextTransferStrategy {
    DeltaSinceTargetLastSeen,
    FullThreadSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextTransferRecord {
    pub event_type: &'static str,
    pub app_thread_id: String,
    pub source_provider_thread_id: String,
    pub target_provider_thread_id: String,
    pub strategy: ContextTransferStrategy,
    pub from_turn_seq: u64,
    pub to_turn_seq: u64,
}

#[derive(Debug, Default)]
pub struct ProviderThreadCoverageTracker {
    /// Maps `(app_thread_id, provider_thread_id)` -> highest turn seq seen by that provider.
    coverage: BTreeMap<(String, String), u64>,
}

impl ProviderThreadCoverageTracker {
    pub fn record_coverage(&mut self, app_thread_id: &str, provider_thread_id: &str, turn_seq: u64) {
        let key = (app_thread_id.to_owned(), provider_thread_id.to_owned());
        let entry = self.coverage.entry(key).or_insert(0);
        if turn_seq > *entry {
            *entry = turn_seq;
        }
    }

    /// Computes minimal cross-provider handoff without duplicating already-seen turns.
    pub fn plan_handoff(
        &mut self,
        app_thread_id: &str,
        source_provider_thread_id: &str,
        target_provider_thread_id: &str,
        current_turn_seq: u64,
    ) -> ContextTransferRecord {
        let target_seen = self
            .coverage
            .get(&(app_thread_id.to_owned(), target_provider_thread_id.to_owned()))
            .copied()
            .unwrap_or(0);
        let (strategy, from_turn_seq) = if target_seen > 0 && target_seen <= current_turn_seq {
            (ContextTransferStrategy::DeltaSinceTargetLastSeen, target_seen + 1)
        } else {
            (ContextTransferStrategy::FullThreadSummary, 1)
        };
        self.record_coverage(app_thread_id, target_provider_thread_id, current_turn_seq);
        ContextTransferRecord {
            event_type: "context.transfer.recorded.v1",
            app_thread_id: app_thread_id.to_owned(),
            source_provider_thread_id: source_provider_thread_id.to_owned(),
            target_provider_thread_id: target_provider_thread_id.to_owned(),
            strategy,
            from_turn_seq,
            to_turn_seq: current_turn_seq,
        }
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-06: AIMD WorkflowConcurrencyGovernor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConcurrencyAdjustmentEvent {
    pub event_type: &'static str,
    pub previous_limit: u32,
    pub new_limit: u32,
    pub reason: &'static str,
}

#[derive(Debug, Clone)]
pub struct WorkflowConcurrencyGovernor {
    pub min_limit: u32,
    pub max_limit: u32,
    pub current_limit: u32,
}

impl WorkflowConcurrencyGovernor {
    pub fn new(min_limit: u32, max_limit: u32, initial_limit: u32) -> Self {
        let min_l = min_limit.max(1);
        let max_l = max_limit.max(min_l);
        Self {
            min_limit: min_l,
            max_limit: max_l,
            current_limit: initial_limit.clamp(min_l, max_l),
        }
    }

    pub fn on_success(&mut self) -> Option<ConcurrencyAdjustmentEvent> {
        let prev = self.current_limit;
        let next = (prev + 1).min(self.max_limit);
        if next == prev {
            return None;
        }
        self.current_limit = next;
        Some(ConcurrencyAdjustmentEvent {
            event_type: "workflow.concurrency.adjusted.v1",
            previous_limit: prev,
            new_limit: next,
            reason: "additive_increase_success",
        })
    }

    pub fn on_pressure(&mut self, reason: &'static str) -> ConcurrencyAdjustmentEvent {
        let prev = self.current_limit;
        let next = (prev / 2).max(self.min_limit);
        self.current_limit = next;
        ConcurrencyAdjustmentEvent {
            event_type: "workflow.concurrency.adjusted.v1",
            previous_limit: prev,
            new_limit: next,
            reason,
        }
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-08: Single-Table Operator Surface & Headless `--json` CLI
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OperatorSurfaceRoute {
    pub operation_id: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub cli_subcommand: &'static str,
    pub tauri_command: &'static str,
}

pub const WAVE8_OPERATOR_ROUTES: &[OperatorSurfaceRoute] = &[
    OperatorSurfaceRoute {
        operation_id: "getSleepWatchStatus",
        method: "GET",
        path: "/v1/runtime/sleep-watch",
        cli_subcommand: "runtime sleep-watch",
        tauri_command: "get_sleep_watch_status",
    },
    OperatorSurfaceRoute {
        operation_id: "listStartAdmissionHolds",
        method: "GET",
        path: "/v1/runtime/admission-holds",
        cli_subcommand: "runtime admission-holds",
        tauri_command: "list_start_admission_holds",
    },
    OperatorSurfaceRoute {
        operation_id: "createConversationShare",
        method: "POST",
        path: "/v1/conversations/{conversation_id}/shares",
        cli_subcommand: "share create",
        tauri_command: "create_conversation_share",
    },
    OperatorSurfaceRoute {
        operation_id: "revokeConversationShare",
        method: "DELETE",
        path: "/v1/shares/{share_code}",
        cli_subcommand: "share revoke",
        tauri_command: "revoke_conversation_share",
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadlessCliOutcome {
    pub exit_code: u8,
    pub status: &'static str,
    pub approval_id: Option<String>,
    pub payload_json: String,
}

pub fn build_headless_cli_outcome(
    approval_required_id: Option<&str>,
    payload_json: &str,
) -> HeadlessCliOutcome {
    match approval_required_id {
        Some(id) => HeadlessCliOutcome {
            exit_code: EXIT_APPROVAL_REQUIRED,
            status: "approval_required",
            approval_id: Some(id.to_owned()),
            payload_json: payload_json.to_owned(),
        },
        None => HeadlessCliOutcome {
            exit_code: 0,
            status: "completed",
            approval_id: None,
            payload_json: payload_json.to_owned(),
        },
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_watch_detects_10s_drift_and_ignores_normal_ticks() {
        let mut sw = SleepWatch::new(1_000_000, 10_000);
        assert!(sw.observe(1_005_000, 15_000, "ws1", "c1", "t1").is_none());
        let evt = sw
            .observe(1_030_000, 20_000, "ws1", "c1", "t1")
            .expect("must detect 20s wall jump over 5s mono");
        assert_eq!(evt.event_type, "turn.slept_mid_turn.v1");
        assert_eq!(evt.transient_frame, "sleep_watch.detected");
        assert_eq!(evt.stop_reason, "sleep_interrupted");
        assert_eq!(evt.drift_ms, 20_000);
        assert!(evt.resume_banner_ready);
    }

    #[test]
    fn decide_start_enforces_lane_resource_and_global_caps() {
        let active = vec![ActiveStartSlot {
            run_id: "r0".into(),
            lane_key: "ws1:c1".into(),
            exclusive_resource: Some("git:repo".into()),
        }];
        let queued = vec![
            QueuedStartCandidate {
                run_id: "r1".into(),
                lane_key: "ws1:c1".into(),
                priority: 10,
                enqueued_seq: 1,
                exclusive_resource: None,
            },
            QueuedStartCandidate {
                run_id: "r2".into(),
                lane_key: "ws1:c2".into(),
                priority: 9,
                enqueued_seq: 2,
                exclusive_resource: Some("git:repo".into()),
            },
            QueuedStartCandidate {
                run_id: "r3".into(),
                lane_key: "ws1:c3".into(),
                priority: 8,
                enqueued_seq: 3,
                exclusive_resource: None,
            },
            QueuedStartCandidate {
                run_id: "r4".into(),
                lane_key: "ws1:c4".into(),
                priority: 7,
                enqueued_seq: 4,
                exclusive_resource: None,
            },
        ];
        let decision = decide_start(&queued, &active, 2);
        assert_eq!(decision.admitted_run_ids, vec!["r3".to_owned()]);
        assert_eq!(decision.holds.len(), 3);
        assert_eq!(decision.holds[0].blocking_reason, "lane_busy:ws1:c1");
        assert_eq!(decision.holds[1].blocking_reason, "exclusive_resource_busy:git:repo");
        assert_eq!(decision.holds[2].blocking_reason, "global_concurrency_cap:2");
    }

    #[test]
    fn command_receipts_and_webhook_dedupe_are_idempotent_and_conflict_safe() {
        let mut store = OrchestrationCommandReceiptStore::default();
        let first = store.record_or_replay("ws1", "cmd1", r#"{"op":"send"}"#, r#"{"ok":true}"#, 100);
        assert!(matches!(first, CommandReceiptOutcome::CommittedFresh(_)));
        let replay = store.record_or_replay("ws1", "cmd1", r#"{"op":"send"}"#, r#"{"ok":false}"#, 200);
        assert!(matches!(replay, CommandReceiptOutcome::ReplayedExact(r) if r.response_json == r#"{"ok":true}"#));
        let conflict = store.record_or_replay("ws1", "cmd1", r#"{"op":"delete"}"#, r#"{"ok":true}"#, 300);
        assert_eq!(conflict, CommandReceiptOutcome::ConflictDigestMismatch);

        let mut dedupe = WebhookDedupeStore::default();
        let (id1, fresh1) = dedupe.accept_once("Telegram", "msg-42", "Approve");
        assert_eq!(id1, "telegram:msg-42:approve");
        assert!(fresh1);
        let (_, fresh2) = dedupe.accept_once("telegram", "msg-42", "approve");
        assert!(!fresh2);
    }

    #[test]
    fn two_phase_publication_recovers_mid_write_crash_cleanly() {
        let mut coord = WorkspacePublicationCoordinator::default();
        let started = coord.begin_write("ws1", "src/main.rs", ".tmp/main.1").unwrap();
        assert_eq!(started.epoch, 1);
        assert_eq!(coord.begin_write("ws1", "src/main.rs", ".tmp/main.2").unwrap_err(), "target_not_settled");

        let orphans = coord.recover_after_crash();
        assert_eq!(orphans, vec![("src/main.rs".to_owned(), ".tmp/main.1".to_owned())]);
        assert_eq!(coord.begin_write("ws1", "src/main.rs", ".tmp/main.3").unwrap_err(), "target_not_settled");
        coord.mark_reconciled("ws1", "src/main.rs").unwrap();

        let second = coord.begin_write("ws1", "src/main.rs", ".tmp/main.4").unwrap();
        assert_eq!(second.epoch, 2);
        let evt = coord.commit_write("ws1", "src/main.rs", 2).unwrap();
        assert_eq!(evt.event_type, "workspace.publication.epoch_committed.v1");
    }

    #[test]
    fn lazy_context_transfer_aimd_and_headless_cli_work() {
        let mut tracker = ProviderThreadCoverageTracker::default();
        tracker.record_coverage("app-1", "prov-a", 5);
        let full = tracker.plan_handoff("app-1", "prov-a", "prov-b", 5);
        assert_eq!(full.strategy, ContextTransferStrategy::FullThreadSummary);
        assert_eq!(full.from_turn_seq, 1);
        let delta = tracker.plan_handoff("app-1", "prov-a", "prov-b", 9);
        assert_eq!(delta.strategy, ContextTransferStrategy::DeltaSinceTargetLastSeen);
        assert_eq!(delta.from_turn_seq, 6);

        let mut gov = WorkflowConcurrencyGovernor::new(1, 8, 4);
        assert_eq!(gov.on_pressure("provider_429").new_limit, 2);
        assert_eq!(gov.on_success().unwrap().new_limit, 3);

        let paused = build_headless_cli_outcome(Some("apr-1"), r#"{"approval":"apr-1"}"#);
        assert_eq!(paused.exit_code, 3);
        assert_eq!(WAVE8_OPERATOR_ROUTES.len(), 4);
    }
}
