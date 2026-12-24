//! Wave 6A: Cross-provider `RelayHandoffCapsule`, `TaskParkState::Parked`,
//! `NG-P1-15` scheduled input queue, and `NG-P1-16` handoff reader.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::redaction::redact_text;

/// Compact, provider-neutral handoff capsule passed when relaying a live task
/// from one agent/provider to another or waking a parked task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayHandoffCapsule {
    pub capsule_id: String,
    pub task_id: String,
    pub source_provider: String,
    pub target_provider: Option<String>,
    pub workspace_root: String,
    pub branch: String,
    pub head_sha: String,
    pub objective: String,
    pub completed_steps: Vec<String>,
    pub pending_steps: Vec<String>,
    pub modified_files: Vec<String>,
    pub open_risks: Vec<String>,
    pub remaining_budget_tokens: u64,
    pub created_at_epoch_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedHandoffResult {
    pub capsule: RelayHandoffCapsule,
    pub redactions_applied: usize,
    pub markdown_brief: String,
}

/// Sanitize a handoff capsule against accidental secret leakage and render a
/// concise Markdown brief for the `NG-P1-16` handoff reader and target provider.
pub fn sanitize_and_render_handoff(capsule: &RelayHandoffCapsule) -> SanitizedHandoffResult {
    let mut redactions = 0usize;
    let mut clean = |s: &str| -> String {
        let summary = redact_text(s);
        redactions += summary.replacements;
        summary.redacted_text
    };

    let sanitized = RelayHandoffCapsule {
        capsule_id: capsule.capsule_id.clone(),
        task_id: capsule.task_id.clone(),
        source_provider: capsule.source_provider.clone(),
        target_provider: capsule.target_provider.clone(),
        workspace_root: capsule.workspace_root.clone(),
        branch: capsule.branch.clone(),
        head_sha: capsule.head_sha.clone(),
        objective: clean(&capsule.objective),
        completed_steps: capsule.completed_steps.iter().map(|s| clean(s)).collect(),
        pending_steps: capsule.pending_steps.iter().map(|s| clean(s)).collect(),
        modified_files: capsule.modified_files.clone(),
        open_risks: capsule.open_risks.iter().map(|s| clean(s)).collect(),
        remaining_budget_tokens: capsule.remaining_budget_tokens,
        created_at_epoch_ms: capsule.created_at_epoch_ms,
    };

    let target = sanitized
        .target_provider
        .as_deref()
        .unwrap_or("auto-selected");
    let mut md = String::new();
    md.push_str(&format!(
        "## Relay Handoff `{}` ({} -> {})\n",
        sanitized.capsule_id, sanitized.source_provider, target
    ));
    md.push_str(&format!(
        "- **Task:** `{}` | **Branch:** `{}` @ `{}` | **Budget:** {} tok\n",
        sanitized.task_id, sanitized.branch, sanitized.head_sha, sanitized.remaining_budget_tokens
    ));
    md.push_str(&format!("- **Objective:** {}\n", sanitized.objective));
    if !sanitized.completed_steps.is_empty() {
        md.push_str("### Completed\n");
        for step in &sanitized.completed_steps {
            md.push_str(&format!("- [x] {step}\n"));
        }
    }
    if !sanitized.pending_steps.is_empty() {
        md.push_str("### Pending\n");
        for step in &sanitized.pending_steps {
            md.push_str(&format!("- [ ] {step}\n"));
        }
    }
    if !sanitized.modified_files.is_empty() {
        md.push_str("### Modified Files\n");
        for path in &sanitized.modified_files {
            md.push_str(&format!("- `{path}`\n"));
        }
    }
    if !sanitized.open_risks.is_empty() {
        md.push_str("### Open Risks\n");
        for risk in &sanitized.open_risks {
            md.push_str(&format!("- {risk}\n"));
        }
    }

    SanitizedHandoffResult {
        capsule: sanitized,
        redactions_applied: redactions,
        markdown_brief: md,
    }
}

/// Lifecycle state for tasks temporarily parked (e.g. quota cooldown, external
/// CI wait, or scheduled resume) without consuming active worker lanes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskParkState {
    Active,
    Parked {
        not_before_epoch_ms: u64,
        reason: String,
        resume_provider: Option<String>,
        capsule_id: String,
    },
}

impl TaskParkState {
    pub fn is_ready_to_resume(&self, now_epoch_ms: u64) -> bool {
        match self {
            TaskParkState::Active => true,
            TaskParkState::Parked {
                not_before_epoch_ms,
                ..
            } => now_epoch_ms >= *not_before_epoch_ms,
        }
    }

    pub fn remaining_wait_ms(&self, now_epoch_ms: u64) -> u64 {
        match self {
            TaskParkState::Active => 0,
            TaskParkState::Parked {
                not_before_epoch_ms,
                ..
            } => not_before_epoch_ms.saturating_sub(now_epoch_ms),
        }
    }
}

/// Deterministic exponential backoff helper for parking quota-limited tasks.
pub fn compute_park_not_before(
    now_epoch_ms: u64,
    attempt: u32,
    base_delay_ms: u64,
    max_delay_ms: u64,
) -> u64 {
    let shift = attempt.min(16);
    let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
    let delay = base_delay_ms.saturating_mul(factor).min(max_delay_ms);
    now_epoch_ms.saturating_add(delay)
}

/// `NG-P1-15`: Scheduled user/operator inputs queued for future turn delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledInputItem {
    pub input_id: String,
    pub conversation_id: String,
    pub deliver_at_epoch_ms: u64,
    pub payload: String,
    pub cancelled: bool,
}

#[derive(Debug, Default)]
pub struct ScheduledInputQueue {
    items: BTreeMap<String, ScheduledInputItem>,
}

impl ScheduledInputQueue {
    pub fn enqueue(&mut self, item: ScheduledInputItem) {
        self.items.insert(item.input_id.clone(), item);
    }

    pub fn cancel(&mut self, input_id: &str) -> bool {
        if let Some(item) = self.items.get_mut(input_id) {
            item.cancelled = true;
            true
        } else {
            false
        }
    }

    /// Drains all non-cancelled items due at or before `now_epoch_ms`, ordered
    /// by `(deliver_at_epoch_ms, input_id)`.
    pub fn drain_due(&mut self, now_epoch_ms: u64) -> Vec<ScheduledInputItem> {
        let mut due_ids: Vec<(u64, String)> = self
            .items
            .values()
            .filter(|item| !item.cancelled && item.deliver_at_epoch_ms <= now_epoch_ms)
            .map(|item| (item.deliver_at_epoch_ms, item.input_id.clone()))
            .collect();
        due_ids.sort();

        let mut drained = Vec::with_capacity(due_ids.len());
        for (_, id) in due_ids {
            if let Some(item) = self.items.remove(&id) {
                drained.push(item);
            }
        }
        drained
    }

    pub fn pending_count(&self) -> usize {
        self.items.values().filter(|i| !i.cancelled).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_render_handoff_redacts_embedded_secrets() {
        let capsule = RelayHandoffCapsule {
            capsule_id: "cap-01".into(),
            task_id: "task-42".into(),
            source_provider: "codex".into(),
            target_provider: Some("opencode".into()),
            workspace_root: "C:/repo".into(),
            branch: "feat/wave6".into(),
            head_sha: "abc1234".into(),
            objective: "Rotate key=sk-proj-abcdefghijklmnopqrstuvwxyz123456".into(),
            completed_steps: vec!["Ran unit tests".into()],
            pending_steps: vec!["Wire HTTP handler".into()],
            modified_files: vec!["apps/litecoworkd/src/main.rs".into()],
            open_risks: vec!["Check Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig".into()],
            remaining_budget_tokens: 45_000,
            created_at_epoch_ms: 1_700_000_000_000,
        };

        let result = sanitize_and_render_handoff(&capsule);
        assert_eq!(result.redactions_applied, 2);
        assert!(!result.markdown_brief.contains("sk-proj-"));
        assert!(!result.markdown_brief.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(result.markdown_brief.contains("codex -> opencode"));
        assert!(result.markdown_brief.contains("Wire HTTP handler"));
    }

    #[test]
    fn parked_task_respects_not_before_and_exponential_backoff() {
        let not_before = compute_park_not_before(10_000, 3, 1_000, 30_000);
        assert_eq!(not_before, 18_000);

        let capped = compute_park_not_before(10_000, 10, 1_000, 30_000);
        assert_eq!(capped, 40_000);

        let state = TaskParkState::Parked {
            not_before_epoch_ms: not_before,
            reason: "quota_exhausted".into(),
            resume_provider: Some("devin".into()),
            capsule_id: "cap-01".into(),
        };
        assert!(!state.is_ready_to_resume(17_999));
        assert_eq!(state.remaining_wait_ms(17_500), 500);
        assert!(state.is_ready_to_resume(18_000));
    }

    #[test]
    fn scheduled_input_queue_drains_only_due_non_cancelled_items_in_order() {
        let mut q = ScheduledInputQueue::default();
        q.enqueue(ScheduledInputItem {
            input_id: "in-2".into(),
            conversation_id: "conv-1".into(),
            deliver_at_epoch_ms: 2_000,
            payload: "second".into(),
            cancelled: false,
        });
        q.enqueue(ScheduledInputItem {
            input_id: "in-1".into(),
            conversation_id: "conv-1".into(),
            deliver_at_epoch_ms: 1_000,
            payload: "first".into(),
            cancelled: false,
        });
        q.enqueue(ScheduledInputItem {
            input_id: "in-3".into(),
            conversation_id: "conv-1".into(),
            deliver_at_epoch_ms: 1_500,
            payload: "cancelled".into(),
            cancelled: false,
        });
        q.enqueue(ScheduledInputItem {
            input_id: "in-4".into(),
            conversation_id: "conv-1".into(),
            deliver_at_epoch_ms: 5_000,
            payload: "future".into(),
            cancelled: false,
        });
        assert!(q.cancel("in-3"));

        let due = q.drain_due(2_500);
        assert_eq!(due.len(), 2);
        assert_eq!(due[0].input_id, "in-1");
        assert_eq!(due[1].input_id, "in-2");
        assert_eq!(q.pending_count(), 1);
    }
}
