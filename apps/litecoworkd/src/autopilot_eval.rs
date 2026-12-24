//! Wave 6B: `NG-P2-A1`/`A2`/`A4` (Autopilot loop guard, 6-Dimension Eval
//! Scorecard, Idle Verifier) and `NG-P1-19`–`22` (Quiet Memory synthesizer,
//! Auto-Dream consolidation planner, Auto-Investigation trigger, and External
//! Decision Queue).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// `NG-P2-A1`: Bounded Autopilot loop decision engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutopilotLimits {
    pub max_steps: u32,
    pub max_token_budget: u64,
    pub max_consecutive_regressions: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutopilotState {
    pub steps_taken: u32,
    pub tokens_spent: u64,
    pub consecutive_regressions: u8,
    pub pending_external_decisions: usize,
    pub goal_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum AutopilotAction {
    Complete,
    Continue,
    PauseForExternalDecision,
    Stop { reason: &'static str },
}

pub fn evaluate_autopilot_step(
    limits: &AutopilotLimits,
    state: &AutopilotState,
) -> AutopilotAction {
    if state.goal_verified {
        return AutopilotAction::Complete;
    }
    if state.pending_external_decisions > 0 {
        return AutopilotAction::PauseForExternalDecision;
    }
    if state.steps_taken >= limits.max_steps {
        return AutopilotAction::Stop {
            reason: "max_steps_reached",
        };
    }
    if state.tokens_spent >= limits.max_token_budget {
        return AutopilotAction::Stop {
            reason: "token_budget_exhausted",
        };
    }
    if state.consecutive_regressions >= limits.max_consecutive_regressions {
        return AutopilotAction::Stop {
            reason: "consecutive_regression_halt",
        };
    }
    AutopilotAction::Continue
}

/// `NG-P2-A2`: 6-Dimension Eval Scorecard (0..=100 per dimension).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SixDimEvalScores {
    pub correctness: u8,
    pub completeness: u8,
    pub safety: u8,
    pub efficiency: u8,
    pub verification: u8,
    pub clarity: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SixDimEvalReport {
    pub weighted_score: u8,
    pub passed: bool,
    pub blocking_dimensions: Vec<&'static str>,
}

/// Computes weighted 6-dim eval score (Safety & Correctness weighted highest)
/// and fails closed if Safety < 85 or Correctness < 70 or weighted < 75.
pub fn score_six_dim_eval(scores: SixDimEvalScores) -> SixDimEvalReport {
    let c = scores.correctness.min(100) as u32;
    let comp = scores.completeness.min(100) as u32;
    let s = scores.safety.min(100) as u32;
    let eff = scores.efficiency.min(100) as u32;
    let ver = scores.verification.min(100) as u32;
    let clar = scores.clarity.min(100) as u32;

    // Weights sum to 100: correctness(25), safety(25), verification(20), completeness(15), efficiency(10), clarity(5)
    let weighted = (c * 25 + s * 25 + ver * 20 + comp * 15 + eff * 10 + clar * 5) / 100;

    let mut blocking = Vec::new();
    if s < 85 {
        blocking.push("safety");
    }
    if c < 70 {
        blocking.push("correctness");
    }
    if ver < 60 {
        blocking.push("verification");
    }

    let passed = blocking.is_empty() && weighted >= 75;
    SixDimEvalReport {
        weighted_score: weighted as u8,
        passed,
        blocking_dimensions: blocking,
    }
}

/// `NG-P2-A4`: Idle Verifier scheduler (runs background checks only when idle).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleVerifierPlan {
    pub should_run: bool,
    pub commands: Vec<String>,
}

pub fn plan_idle_verification(
    is_session_idle: bool,
    dirty_extensions: &[&str],
) -> IdleVerifierPlan {
    if !is_session_idle || dirty_extensions.is_empty() {
        return IdleVerifierPlan {
            should_run: false,
            commands: Vec::new(),
        };
    }
    let ext_set: BTreeSet<&str> = dirty_extensions.iter().copied().collect();
    let mut commands = Vec::new();
    if ext_set.contains("rs") {
        commands.push("cargo check --workspace".into());
    }
    if ext_set.contains("ts") || ext_set.contains("tsx") {
        commands.push("npx tsc --noEmit".into());
    }
    if ext_set.contains("py") {
        commands.push("python scripts/audit_codebase_ratchet.py".into());
    }
    IdleVerifierPlan {
        should_run: !commands.is_empty(),
        commands,
    }
}

/// `NG-P1-19`/`20`: Quiet Memory deduplicator & Auto-Dream consolidation batcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietMemoryFact {
    pub key: String,
    pub value: String,
    pub confidence_pct: u8,
    pub observed_at_epoch_ms: u64,
}

pub fn consolidate_quiet_memories(facts: &[QuietMemoryFact]) -> Vec<QuietMemoryFact> {
    let mut best_by_key: BTreeMap<String, QuietMemoryFact> = BTreeMap::new();
    for fact in facts {
        let norm_key = fact.key.trim().to_ascii_lowercase();
        if norm_key.is_empty() || fact.value.trim().is_empty() {
            continue;
        }
        match best_by_key.get(&norm_key) {
            Some(existing)
                if existing.observed_at_epoch_ms > fact.observed_at_epoch_ms
                    || (existing.observed_at_epoch_ms == fact.observed_at_epoch_ms
                        && existing.confidence_pct >= fact.confidence_pct) => {}
            _ => {
                best_by_key.insert(norm_key, fact.clone());
            }
        }
    }
    best_by_key.into_values().collect()
}

/// `NG-P1-21`: Auto-Investigation trigger when the same failure signature recurs.
pub fn should_trigger_auto_investigation(
    failure_signatures: &[&str],
    threshold: usize,
) -> Option<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for sig in failure_signatures {
        let entry = counts.entry(*sig).or_insert(0);
        *entry += 1;
        if *entry >= threshold.max(2) {
            return Some((*sig).to_string());
        }
    }
    None
}

/// `NG-P1-22`: External Decision Queue for human-in-the-loop choices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalDecision {
    pub decision_id: String,
    pub title: String,
    pub priority: u8,
    pub expires_at_epoch_ms: u64,
    pub resolved: bool,
}

#[derive(Debug, Default)]
pub struct ExternalDecisionQueue {
    items: BTreeMap<String, ExternalDecision>,
}

impl ExternalDecisionQueue {
    pub fn push(&mut self, item: ExternalDecision) {
        self.items.insert(item.decision_id.clone(), item);
    }

    pub fn resolve(&mut self, decision_id: &str) -> bool {
        if let Some(item) = self.items.get_mut(decision_id) {
            item.resolved = true;
            true
        } else {
            false
        }
    }

    /// Returns active, non-expired decisions ordered by highest priority first,
    /// then earliest expiry.
    pub fn active_sorted(&self, now_epoch_ms: u64) -> Vec<ExternalDecision> {
        let mut out: Vec<ExternalDecision> = self
            .items
            .values()
            .filter(|d| !d.resolved && d.expires_at_epoch_ms > now_epoch_ms)
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.expires_at_epoch_ms.cmp(&b.expires_at_epoch_ms))
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autopilot_and_six_dim_eval_enforce_safety_and_regression_gates() {
        let limits = AutopilotLimits {
            max_steps: 10,
            max_token_budget: 50_000,
            max_consecutive_regressions: 2,
        };
        assert_eq!(
            evaluate_autopilot_step(
                &limits,
                &AutopilotState {
                    steps_taken: 3,
                    tokens_spent: 10_000,
                    consecutive_regressions: 2,
                    pending_external_decisions: 0,
                    goal_verified: false,
                }
            ),
            AutopilotAction::Stop {
                reason: "consecutive_regression_halt"
            }
        );

        let unsafe_eval = score_six_dim_eval(SixDimEvalScores {
            correctness: 95,
            completeness: 95,
            safety: 70,
            efficiency: 90,
            verification: 90,
            clarity: 90,
        });
        assert!(!unsafe_eval.passed);
        assert_eq!(unsafe_eval.blocking_dimensions, vec!["safety"]);

        let good_eval = score_six_dim_eval(SixDimEvalScores {
            correctness: 90,
            completeness: 85,
            safety: 95,
            efficiency: 80,
            verification: 88,
            clarity: 85,
        });
        assert!(good_eval.passed);
        assert!(good_eval.weighted_score >= 85);
    }

    #[test]
    fn quiet_memory_auto_investigation_idle_verifier_and_decision_queue_work() {
        let merged = consolidate_quiet_memories(&[
            QuietMemoryFact {
                key: "Test_Runner".into(),
                value: "old".into(),
                confidence_pct: 90,
                observed_at_epoch_ms: 100,
            },
            QuietMemoryFact {
                key: "test_runner".into(),
                value: "cargo test --bin litecoworkd".into(),
                confidence_pct: 80,
                observed_at_epoch_ms: 200,
            },
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].value, "cargo test --bin litecoworkd");

        assert_eq!(
            should_trigger_auto_investigation(&["E0308", "E0433", "E0308"], 2),
            Some("E0308".into())
        );

        let plan = plan_idle_verification(true, &["rs", "ts"]);
        assert!(plan.should_run);
        assert_eq!(plan.commands.len(), 2);

        let mut q = ExternalDecisionQueue::default();
        q.push(ExternalDecision {
            decision_id: "d1".into(),
            title: "Low prio".into(),
            priority: 1,
            expires_at_epoch_ms: 5_000,
            resolved: false,
        });
        q.push(ExternalDecision {
            decision_id: "d2".into(),
            title: "High prio".into(),
            priority: 5,
            expires_at_epoch_ms: 9_000,
            resolved: false,
        });
        let active = q.active_sorted(1_000);
        assert_eq!(active[0].decision_id, "d2");
        assert!(q.resolve("d2"));
        assert_eq!(q.active_sorted(1_000).len(), 1);
    }
}
