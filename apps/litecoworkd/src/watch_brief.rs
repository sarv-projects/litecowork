//! Wave 5 Quick Wins:
//! 1. `WatchTask` zero-token polling: deterministic state-change detector that polls local
//!    signals with zero LLM tokens and emits a wake event only on verified state transitions.
//! 2. `NG-P4-30` Repo Readiness Scorer: read-only workspace readiness audit (0–100 score +
//!    actionable missing-item checklist).
//! 3. Zero-LLM Brief-on-Return: deterministic "While you were away" summary built directly
//!    from settled events since `last_seen_epoch_ms` without invoking any language model.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct WatchStateSnapshot {
    pub observed_at_epoch_ms: u64,
    pub state_digest: String,
    pub summary: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WatchPollOutcome {
    BackoffActive,
    Unchanged,
    TransitionDetected {
        previous_digest: Option<String>,
        new_digest: String,
        summary: String,
    },
}

/// Zero-token local state poller that only triggers an agent or UI wake-up on real state change.
#[derive(Clone, Debug)]
pub(crate) struct WatchTaskPoller {
    min_interval_ms: u64,
    last_polled_epoch_ms: Option<u64>,
    last_digest: Option<String>,
}

impl WatchTaskPoller {
    pub(crate) fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms: min_interval_ms.max(1_000),
            last_polled_epoch_ms: None,
            last_digest: None,
        }
    }

    pub(crate) fn evaluate_poll(&mut self, snapshot: WatchStateSnapshot) -> WatchPollOutcome {
        if let Some(last_ts) = self.last_polled_epoch_ms {
            if snapshot.observed_at_epoch_ms.saturating_sub(last_ts) < self.min_interval_ms {
                return WatchPollOutcome::BackoffActive;
            }
        }
        self.last_polled_epoch_ms = Some(snapshot.observed_at_epoch_ms);

        if self.last_digest.as_deref() == Some(snapshot.state_digest.as_str()) {
            return WatchPollOutcome::Unchanged;
        }
        let previous_digest = self.last_digest.replace(snapshot.state_digest.clone());
        WatchPollOutcome::TransitionDetected {
            previous_digest,
            new_digest: snapshot.state_digest,
            summary: snapshot.summary,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct RepoReadinessReport {
    pub score: u8,
    pub passed_checks: Vec<&'static str>,
    pub missing_checks: Vec<&'static str>,
}

/// `NG-P4-30` Read-only repository readiness scorer (0–100).
pub(crate) fn score_repo_readiness(workspace_root: &Path) -> RepoReadinessReport {
    let checks: &[(&str, u8, bool)] = &[
        ("git_repository", 20, workspace_root.join(".git").exists()),
        (
            "readme",
            15,
            workspace_root.join("README.md").is_file()
                || workspace_root.join("readme.md").is_file(),
        ),
        (
            "build_manifest",
            20,
            workspace_root.join("Cargo.toml").is_file()
                || workspace_root.join("package.json").is_file()
                || workspace_root.join("pyproject.toml").is_file()
                || workspace_root.join("go.mod").is_file(),
        ),
        (
            "lockfile",
            15,
            workspace_root.join("Cargo.lock").is_file()
                || workspace_root.join("package-lock.json").is_file()
                || workspace_root.join("pnpm-lock.yaml").is_file()
                || workspace_root.join("uv.lock").is_file(),
        ),
        ("gitignore", 15, workspace_root.join(".gitignore").is_file()),
        (
            "ci_workflows",
            15,
            workspace_root.join(".github").join("workflows").is_dir(),
        ),
    ];

    let mut score = 0u8;
    let mut passed_checks = Vec::new();
    let mut missing_checks = Vec::new();
    for &(name, weight, present) in checks {
        if present {
            score = score.saturating_add(weight);
            passed_checks.push(name);
        } else {
            missing_checks.push(name);
        }
    }

    RepoReadinessReport {
        score,
        passed_checks,
        missing_checks,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum ReturnBriefEventKind {
    TaskCompleted,
    TaskFailed,
    NeedsYouOpen,
    WatchTriggered,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReturnBriefEvent {
    pub occurred_at_epoch_ms: u64,
    pub kind: ReturnBriefEventKind,
    pub title: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ZeroLlmReturnBrief {
    pub completed_count: usize,
    pub failed_count: usize,
    pub open_needs_you_count: usize,
    pub watch_trigger_count: usize,
    pub highlights: Vec<String>,
}

/// Build a deterministic, zero-token "While you were away" briefing strictly from events
/// occurring after `last_seen_epoch_ms`.
pub(crate) fn build_zero_llm_return_brief(
    events: &[ReturnBriefEvent],
    last_seen_epoch_ms: u64,
    max_highlights: usize,
) -> ZeroLlmReturnBrief {
    let mut completed_count = 0usize;
    let mut failed_count = 0usize;
    let mut open_needs_you_count = 0usize;
    let mut watch_trigger_count = 0usize;
    let mut highlights = Vec::new();

    for ev in events
        .iter()
        .filter(|ev| ev.occurred_at_epoch_ms > last_seen_epoch_ms)
    {
        let prefix = match ev.kind {
            ReturnBriefEventKind::TaskCompleted => {
                completed_count += 1;
                "Completed"
            }
            ReturnBriefEventKind::TaskFailed => {
                failed_count += 1;
                "Failed"
            }
            ReturnBriefEventKind::NeedsYouOpen => {
                open_needs_you_count += 1;
                "Needs You"
            }
            ReturnBriefEventKind::WatchTriggered => {
                watch_trigger_count += 1;
                "Watch"
            }
        };
        if highlights.len() < max_highlights {
            highlights.push(format!("{prefix}: {}", ev.title.trim()));
        }
    }

    ZeroLlmReturnBrief {
        completed_count,
        failed_count,
        open_needs_you_count,
        watch_trigger_count,
        highlights,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_task_poller_enforces_backoff_and_emits_only_on_transitions() {
        let mut poller = WatchTaskPoller::new(5_000);
        let first = poller.evaluate_poll(WatchStateSnapshot {
            observed_at_epoch_ms: 10_000,
            state_digest: "abc".to_owned(),
            summary: "CI pending".to_owned(),
        });
        assert!(matches!(first, WatchPollOutcome::TransitionDetected { .. }));

        // Within 5s backoff window
        assert_eq!(
            poller.evaluate_poll(WatchStateSnapshot {
                observed_at_epoch_ms: 12_000,
                state_digest: "def".to_owned(),
                summary: "CI passed".to_owned(),
            }),
            WatchPollOutcome::BackoffActive
        );

        // Same digest after backoff -> Unchanged
        assert_eq!(
            poller.evaluate_poll(WatchStateSnapshot {
                observed_at_epoch_ms: 16_000,
                state_digest: "abc".to_owned(),
                summary: "CI pending".to_owned(),
            }),
            WatchPollOutcome::Unchanged
        );

        // New digest after backoff -> TransitionDetected
        assert_eq!(
            poller.evaluate_poll(WatchStateSnapshot {
                observed_at_epoch_ms: 22_000,
                state_digest: "def".to_owned(),
                summary: "CI passed".to_owned(),
            }),
            WatchPollOutcome::TransitionDetected {
                previous_digest: Some("abc".to_owned()),
                new_digest: "def".to_owned(),
                summary: "CI passed".to_owned(),
            }
        );
    }

    #[test]
    fn repo_readiness_scorer_computes_deterministic_score() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("README.md"), "# Demo").unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]").unwrap();

        let report = score_repo_readiness(dir.path());
        assert_eq!(report.score, 55);
        assert!(report.passed_checks.contains(&"git_repository"));
        assert!(report.missing_checks.contains(&"ci_workflows"));
    }

    #[test]
    fn zero_llm_return_brief_filters_by_last_seen_and_bounds_highlights() {
        let events = vec![
            ReturnBriefEvent {
                occurred_at_epoch_ms: 900,
                kind: ReturnBriefEventKind::TaskCompleted,
                title: "Old task".to_owned(),
            },
            ReturnBriefEvent {
                occurred_at_epoch_ms: 1_500,
                kind: ReturnBriefEventKind::TaskCompleted,
                title: "Built release binary".to_owned(),
            },
            ReturnBriefEvent {
                occurred_at_epoch_ms: 1_600,
                kind: ReturnBriefEventKind::NeedsYouOpen,
                title: "Approve migration".to_owned(),
            },
            ReturnBriefEvent {
                occurred_at_epoch_ms: 1_700,
                kind: ReturnBriefEventKind::WatchTriggered,
                title: "CI green".to_owned(),
            },
        ];

        let brief = build_zero_llm_return_brief(&events, 1_000, 2);
        assert_eq!(brief.completed_count, 1);
        assert_eq!(brief.open_needs_you_count, 1);
        assert_eq!(brief.watch_trigger_count, 1);
        assert_eq!(
            brief.highlights,
            vec![
                "Completed: Built release binary".to_owned(),
                "Needs You: Approve migration".to_owned(),
            ]
        );
    }
}
