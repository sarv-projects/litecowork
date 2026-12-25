//! Wave 8D Backend (`V1-SUP-26`..`V1-SUP-28`, `E2E-22`): Git-Backed Knowledge Brain,
//! Hybrid BM25/Dense Memory with 7-Tier `source_trust`, Proactive `Heartbeat` with
//! Cost Caps & 10-Turn Skill Distillation, `Dot Links` Firewall, Wide Research Fan-Out,
//! and Local Multi-Channel IM Gateway with Pairing & Dead-Letter Queue.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// V1-SUP-26: Git Knowledge Brain, Hybrid Rank Fusion & 7-Tier `source_trust`
// ---------------------------------------------------------------------------

pub const KNOWLEDGE_BRAIN_FILES: &[&str] = &["SOUL.md", "USER.md", "MEMORY.md", "HEARTBEAT.md"];

/// 7-tier source trust hierarchy (higher integer = higher authority).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MemorySourceTrust {
    UnverifiedWeb = 1,
    ThirdPartyChannel = 2,
    AutomatedHeartbeat = 3,
    AgentInferred = 4,
    WorkspaceDocument = 5,
    GitKnowledgeFile = 6,
    ExplicitUserDirective = 7,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryEntry {
    pub memory_key: String,
    pub value: String,
    pub source_trust: MemorySourceTrust,
    pub cited_file_hash: Option<String>,
    pub approved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryConflictEvent {
    pub event_type: &'static str,
    pub memory_key: String,
    pub existing_trust: MemorySourceTrust,
    pub incoming_trust: MemorySourceTrust,
    pub resolution: &'static str,
}

/// Reconciles incoming memory updates against the 7-tier `source_trust` ladder
/// and honors `/memory approval on`.
pub fn reconcile_memory_update(
    existing: Option<&MemoryEntry>,
    incoming: MemoryEntry,
    require_explicit_approval: bool,
) -> (MemoryEntry, Option<MemoryConflictEvent>) {
    if let Some(prev) = existing {
        if prev.value != incoming.value {
            if incoming.source_trust < prev.source_trust {
                return (
                    prev.clone(),
                    Some(MemoryConflictEvent {
                        event_type: "memory.source_conflict.detected.v1",
                        memory_key: incoming.memory_key,
                        existing_trust: prev.source_trust,
                        incoming_trust: incoming.source_trust,
                        resolution: "kept_higher_trust_existing",
                    }),
                );
            }
            let mut next = incoming;
            if require_explicit_approval {
                next.approved = false;
            }
            return (
                next,
                Some(MemoryConflictEvent {
                    event_type: "memory.source_conflict.detected.v1",
                    memory_key: prev.memory_key.clone(),
                    existing_trust: prev.source_trust,
                    incoming_trust: prev.source_trust.max(prev.source_trust),
                    resolution: if require_explicit_approval {
                        "queued_for_user_approval"
                    } else {
                        "promoted_higher_or_equal_trust"
                    },
                }),
            );
        }
    }
    let mut accepted = incoming;
    if require_explicit_approval {
        accepted.approved = false;
    }
    (accepted, None)
}

/// Reciprocal Rank Fusion combining BM25 lexical ranks and `usearch` dense MiniLM ranks.
pub fn hybrid_rrf_rank(bm25_ids: &[&str], dense_ids: &[&str], k: f64) -> Vec<(String, f64)> {
    let mut scores: BTreeMap<String, f64> = BTreeMap::new();
    for (idx, id) in bm25_ids.iter().enumerate() {
        *scores.entry((*id).to_owned()).or_insert(0.0) += 1.0 / (k + (idx as f64) + 1.0);
    }
    for (idx, id) in dense_ids.iter().enumerate() {
        *scores.entry((*id).to_owned()).or_insert(0.0) += 1.0 / (k + (idx as f64) + 1.0);
    }
    let mut ranked: Vec<(String, f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked
}

pub fn is_citation_stale(cited_file_hash: &str, current_file_hash: &str) -> bool {
    cited_file_hash != current_file_hash
}

// ---------------------------------------------------------------------------
// V1-SUP-27: Proactive Heartbeat, Cost Caps & 10-Turn Skill Distillation
// ---------------------------------------------------------------------------

pub const SKILL_DISTILLATION_TURN_THRESHOLD: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeartbeatBudgetLedger {
    pub daily_cap_microusd: u64,
    pub monthly_cap_microusd: u64,
    pub daily_spent_microusd: u64,
    pub monthly_spent_microusd: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeartbeatBudgetDecision {
    pub allowed: bool,
    pub event_type: Option<&'static str>,
    pub reason: &'static str,
}

impl HeartbeatBudgetLedger {
    pub fn check_and_charge(&mut self, estimated_cost_microusd: u64) -> HeartbeatBudgetDecision {
        if self.daily_spent_microusd.saturating_add(estimated_cost_microusd) > self.daily_cap_microusd {
            return HeartbeatBudgetDecision {
                allowed: false,
                event_type: Some("heartbeat.budget.capped.v1"),
                reason: "daily_cost_cap_exceeded",
            };
        }
        if self.monthly_spent_microusd.saturating_add(estimated_cost_microusd) > self.monthly_cap_microusd {
            return HeartbeatBudgetDecision {
                allowed: false,
                event_type: Some("heartbeat.budget.capped.v1"),
                reason: "monthly_cost_cap_exceeded",
            };
        }
        self.daily_spent_microusd += estimated_cost_microusd;
        self.monthly_spent_microusd += estimated_cost_microusd;
        HeartbeatBudgetDecision {
            allowed: true,
            event_type: None,
            reason: "within_budget",
        }
    }
}

pub fn should_nudge_skill_distillation(successful_turns_in_workflow: u32, already_distilled: bool) -> bool {
    !already_distilled && successful_turns_in_workflow >= SKILL_DISTILLATION_TURN_THRESHOLD
}

// ---------------------------------------------------------------------------
// V1-SUP-28: `Dot Links` Firewall, Wide Research Fan-Out & IM Gateway / DLQ
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DotLinkPolicy {
    pub max_hops: u8,
    pub allowed_scopes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DotLinkDecision {
    pub allowed: bool,
    pub event_type: Option<&'static str>,
    pub reason: &'static str,
}

pub fn evaluate_dot_link_message(
    policy: &DotLinkPolicy,
    hop_count: u8,
    requested_scope: &str,
) -> DotLinkDecision {
    if hop_count > policy.max_hops {
        return DotLinkDecision {
            allowed: false,
            event_type: Some("dot_link.message.filtered.v1"),
            reason: "hop_limit_exceeded",
        };
    }
    if !policy.allowed_scopes.contains(requested_scope) {
        return DotLinkDecision {
            allowed: false,
            event_type: Some("dot_link.message.filtered.v1"),
            reason: "scope_not_allowed",
        };
    }
    DotLinkDecision {
        allowed: true,
        event_type: None,
        reason: "allowed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WideResearchProgressFrame {
    pub transient_frame: &'static str,
    pub total_branches: usize,
    pub completed_branches: usize,
}

pub fn build_wide_research_progress(total: usize, completed: usize) -> WideResearchProgressFrame {
    WideResearchProgressFrame {
        transient_frame: "wide_research.fanout_progress",
        total_branches: total,
        completed_branches: completed.min(total),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImDeadLetterRecord {
    pub event_type: &'static str,
    pub channel: String,
    pub message_id: String,
    pub error: String,
}

#[derive(Debug, Default)]
pub struct ImGateway {
    pending_pairings: BTreeMap<String, String>, // code -> channel_user_id
    paired_users: BTreeSet<String>,
    pub dead_letters: Vec<ImDeadLetterRecord>,
}

impl ImGateway {
    pub fn register_one_time_pairing(&mut self, code: &str, channel_user_id: &str) {
        self.pending_pairings
            .insert(code.to_owned(), channel_user_id.to_owned());
    }

    pub fn redeem_pairing_code(&mut self, code: &str) -> Result<String, &'static str> {
        let user = self
            .pending_pairings
            .remove(code)
            .ok_or("invalid_or_used_pairing_code")?;
        self.paired_users.insert(user.clone());
        Ok(user)
    }

    pub fn enqueue_dead_letter(
        &mut self,
        channel: &str,
        message_id: &str,
        error: &str,
    ) -> ImDeadLetterRecord {
        let rec = ImDeadLetterRecord {
            event_type: "im_gateway.dead_letter.queued.v1",
            channel: channel.to_owned(),
            message_id: message_id.to_owned(),
            error: error.to_owned(),
        };
        self.dead_letters.push(rec.clone());
        rec
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knowledge_brain_7_tier_trust_and_hybrid_rrf_work() {
        assert_eq!(KNOWLEDGE_BRAIN_FILES.len(), 4);
        let existing = MemoryEntry {
            memory_key: "deploy_branch".into(),
            value: "main".into(),
            source_trust: MemorySourceTrust::ExplicitUserDirective,
            cited_file_hash: Some("abc".into()),
            approved: true,
        };
        let lower = MemoryEntry {
            memory_key: "deploy_branch".into(),
            value: "dev".into(),
            source_trust: MemorySourceTrust::UnverifiedWeb,
            cited_file_hash: None,
            approved: false,
        };
        let (kept, conflict) = reconcile_memory_update(Some(&existing), lower, true);
        assert_eq!(kept.value, "main");
        assert_eq!(conflict.unwrap().event_type, "memory.source_conflict.detected.v1");
        assert!(is_citation_stale("abc", "def"));

        let fused = hybrid_rrf_rank(&["d2", "d1"], &["d1", "d3"], 60.0);
        assert_eq!(fused[0].0, "d1");
    }

    #[test]
    fn heartbeat_caps_skill_distillation_dot_links_and_im_gateway_work() {
        let mut ledger = HeartbeatBudgetLedger {
            daily_cap_microusd: 1_000,
            monthly_cap_microusd: 10_000,
            daily_spent_microusd: 800,
            monthly_spent_microusd: 800,
        };
        assert!(ledger.check_and_charge(200).allowed);
        let capped = ledger.check_and_charge(1);
        assert!(!capped.allowed);
        assert_eq!(capped.event_type, Some("heartbeat.budget.capped.v1"));
        assert!(should_nudge_skill_distillation(10, false));
        assert!(!should_nudge_skill_distillation(9, false));

        let policy = DotLinkPolicy {
            max_hops: 2,
            allowed_scopes: BTreeSet::from(["research:read".to_owned()]),
        };
        assert!(evaluate_dot_link_message(&policy, 2, "research:read").allowed);
        assert_eq!(
            evaluate_dot_link_message(&policy, 3, "research:read").event_type,
            Some("dot_link.message.filtered.v1")
        );
        assert_eq!(build_wide_research_progress(4, 2).transient_frame, "wide_research.fanout_progress");

        let mut gw = ImGateway::default();
        gw.register_one_time_pairing("PAIR-999", "tg:123");
        assert_eq!(gw.redeem_pairing_code("PAIR-999"), Ok("tg:123".to_owned()));
        assert_eq!(gw.redeem_pairing_code("PAIR-999"), Err("invalid_or_used_pairing_code"));
        let dlq = gw.enqueue_dead_letter("telegram", "m-1", "timeout");
        assert_eq!(dlq.event_type, "im_gateway.dead_letter.queued.v1");
    }
}
