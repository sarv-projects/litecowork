//! Wave 6A: Multi-Account `QuotaPool` (`>= 90%` failover), `ModelLadder`
//! (`Cheap -> Balanced -> Best`), and `NG-P1-07`/`08`/`09` gauges, usage
//! tracking, and auto-stop enforcement.

use serde::{Deserialize, Serialize};

pub const DEFAULT_FAILOVER_THRESHOLD_PCT: u8 = 90;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaAccount {
    pub account_id: String,
    pub provider_key: String,
    pub used_units: u64,
    pub limit_units: u64,
    pub cooldown_until_epoch_ms: Option<u64>,
    pub enabled: bool,
}

impl QuotaAccount {
    pub fn utilization_pct(&self) -> u8 {
        if self.limit_units == 0 {
            return 100;
        }
        let pct = (self.used_units.saturating_mul(100)) / self.limit_units;
        pct.min(100) as u8
    }

    pub fn is_cooling_down(&self, now_epoch_ms: u64) -> bool {
        self.cooldown_until_epoch_ms
            .map(|until| now_epoch_ms < until)
            .unwrap_or(false)
    }

    pub fn is_eligible(&self, now_epoch_ms: u64, failover_threshold_pct: u8) -> bool {
        self.enabled
            && !self.is_cooling_down(now_epoch_ms)
            && self.utilization_pct() < failover_threshold_pct
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaSelection {
    pub account_id: String,
    pub utilization_pct: u8,
    pub failover_triggered: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaGaugeSnapshot {
    pub provider_key: String,
    pub total_used_units: u64,
    pub total_limit_units: u64,
    pub aggregate_utilization_pct: u8,
    pub active_accounts: usize,
    pub saturated_accounts: usize,
    pub should_auto_stop: bool,
}

/// Multi-account quota pool with automatic `>= 90%` saturation failover and
/// `NG-P1-09` hard auto-stop signaling when all accounts are saturated.
#[derive(Debug, Clone)]
pub struct QuotaPool {
    accounts: Vec<QuotaAccount>,
    failover_threshold_pct: u8,
    auto_stop_threshold_pct: u8,
}

impl QuotaPool {
    pub fn new(accounts: Vec<QuotaAccount>) -> Self {
        Self {
            accounts,
            failover_threshold_pct: DEFAULT_FAILOVER_THRESHOLD_PCT,
            auto_stop_threshold_pct: 98,
        }
    }

    pub fn with_thresholds(mut self, failover_pct: u8, auto_stop_pct: u8) -> Self {
        self.failover_threshold_pct = failover_pct.clamp(50, 99);
        self.auto_stop_threshold_pct = auto_stop_pct.clamp(self.failover_threshold_pct, 100);
        self
    }

    pub fn record_usage(&mut self, account_id: &str, delta_units: u64) -> bool {
        if let Some(acc) = self.accounts.iter_mut().find(|a| a.account_id == account_id) {
            acc.used_units = acc.used_units.saturating_add(delta_units);
            true
        } else {
            false
        }
    }

    pub fn set_cooldown(&mut self, account_id: &str, until_epoch_ms: u64) -> bool {
        if let Some(acc) = self.accounts.iter_mut().find(|a| a.account_id == account_id) {
            acc.cooldown_until_epoch_ms = Some(until_epoch_ms);
            true
        } else {
            false
        }
    }

    /// Selects the preferred account if still below the `>= 90%` failover
    /// threshold; otherwise fails over to the lowest-utilization eligible
    /// account for the same provider.
    pub fn select_account(
        &self,
        provider_key: &str,
        preferred_account_id: Option<&str>,
        now_epoch_ms: u64,
    ) -> Option<QuotaSelection> {
        if let Some(pref_id) = preferred_account_id {
            if let Some(pref) = self
                .accounts
                .iter()
                .find(|a| a.provider_key == provider_key && a.account_id == pref_id)
            {
                if pref.is_eligible(now_epoch_ms, self.failover_threshold_pct) {
                    return Some(QuotaSelection {
                        account_id: pref.account_id.clone(),
                        utilization_pct: pref.utilization_pct(),
                        failover_triggered: false,
                        reason: "preferred_account_healthy".into(),
                    });
                }
            }
        }

        let best = self
            .accounts
            .iter()
            .filter(|a| {
                a.provider_key == provider_key
                    && a.is_eligible(now_epoch_ms, self.failover_threshold_pct)
            })
            .min_by_key(|a| (a.utilization_pct(), a.account_id.clone()))?;

        Some(QuotaSelection {
            account_id: best.account_id.clone(),
            utilization_pct: best.utilization_pct(),
            failover_triggered: preferred_account_id
                .map(|p| p != best.account_id)
                .unwrap_or(false),
            reason: format!(
                "selected_lowest_utilization_below_{}pct",
                self.failover_threshold_pct
            ),
        })
    }

    /// Computes `NG-P1-07`/`08`/`09` gauge & auto-stop status for a provider.
    pub fn gauge_snapshot(&self, provider_key: &str, now_epoch_ms: u64) -> QuotaGaugeSnapshot {
        let matching: Vec<&QuotaAccount> = self
            .accounts
            .iter()
            .filter(|a| a.provider_key == provider_key && a.enabled)
            .collect();
        let total_used: u64 = matching.iter().map(|a| a.used_units).sum();
        let total_limit: u64 = matching.iter().map(|a| a.limit_units).sum();
        let agg_pct = if total_limit == 0 {
            100
        } else {
            ((total_used.saturating_mul(100)) / total_limit).min(100) as u8
        };
        let saturated = matching
            .iter()
            .filter(|a| !a.is_eligible(now_epoch_ms, self.failover_threshold_pct))
            .count();
        let all_exhausted = !matching.is_empty() && saturated == matching.len();
        let should_auto_stop = all_exhausted || agg_pct >= self.auto_stop_threshold_pct;

        QuotaGaugeSnapshot {
            provider_key: provider_key.to_string(),
            total_used_units: total_used,
            total_limit_units: total_limit,
            aggregate_utilization_pct: agg_pct,
            active_accounts: matching.len(),
            saturated_accounts: saturated,
            should_auto_stop,
        }
    }
}

/// `ModelLadder`: deterministic `Cheap -> Balanced -> Best` tier routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ModelTier {
    Cheap,
    Balanced,
    Best,
}

impl ModelTier {
    pub fn escalate(self) -> Self {
        match self {
            ModelTier::Cheap => ModelTier::Balanced,
            ModelTier::Balanced | ModelTier::Best => ModelTier::Best,
        }
    }

    pub fn deescalate(self) -> Self {
        match self {
            ModelTier::Best => ModelTier::Balanced,
            ModelTier::Balanced | ModelTier::Cheap => ModelTier::Cheap,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelLadderConfig {
    pub cheap_model: String,
    pub balanced_model: String,
    pub best_model: String,
    pub budget_pressure_pct: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelLadderRequest {
    pub current_tier: ModelTier,
    pub consecutive_failures: u8,
    pub high_complexity_task: bool,
    pub remaining_budget_pct: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelLadderDecision {
    pub selected_tier: ModelTier,
    pub selected_model: String,
    pub reason: &'static str,
}

pub fn route_model_ladder(
    config: &ModelLadderConfig,
    req: &ModelLadderRequest,
) -> ModelLadderDecision {
    let (tier, reason) = if req.consecutive_failures >= 1 {
        (req.current_tier.escalate(), "escalated_after_failure")
    } else if req.remaining_budget_pct <= config.budget_pressure_pct {
        (req.current_tier.deescalate(), "deescalated_budget_pressure")
    } else if req.high_complexity_task && req.current_tier == ModelTier::Cheap {
        (ModelTier::Balanced, "promoted_for_complexity")
    } else {
        (req.current_tier, "retained_current_tier")
    };

    let model = match tier {
        ModelTier::Cheap => config.cheap_model.clone(),
        ModelTier::Balanced => config.balanced_model.clone(),
        ModelTier::Best => config.best_model.clone(),
    };

    ModelLadderDecision {
        selected_tier: tier,
        selected_model: model,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_pool_fails_over_at_90_percent_and_triggers_auto_stop_when_all_saturated() {
        let mut pool = QuotaPool::new(vec![
            QuotaAccount {
                account_id: "acct-a".into(),
                provider_key: "codex".into(),
                used_units: 90,
                limit_units: 100,
                cooldown_until_epoch_ms: None,
                enabled: true,
            },
            QuotaAccount {
                account_id: "acct-b".into(),
                provider_key: "codex".into(),
                used_units: 35,
                limit_units: 100,
                cooldown_until_epoch_ms: None,
                enabled: true,
            },
        ]);

        let sel = pool
            .select_account("codex", Some("acct-a"), 1_000)
            .expect("should fail over to acct-b");
        assert_eq!(sel.account_id, "acct-b");
        assert!(sel.failover_triggered);

        let gauge = pool.gauge_snapshot("codex", 1_000);
        assert!(!gauge.should_auto_stop);
        assert_eq!(gauge.saturated_accounts, 1);

        assert!(pool.record_usage("acct-b", 60));
        assert!(pool.select_account("codex", Some("acct-b"), 1_000).is_none());
        let saturated_gauge = pool.gauge_snapshot("codex", 1_000);
        assert!(saturated_gauge.should_auto_stop);
        assert_eq!(saturated_gauge.saturated_accounts, 2);
    }

    #[test]
    fn model_ladder_escalates_on_failure_and_deescalates_under_budget_pressure() {
        let cfg = ModelLadderConfig {
            cheap_model: "fast-mini".into(),
            balanced_model: "balanced-pro".into(),
            best_model: "frontier-max".into(),
            budget_pressure_pct: 15,
        };

        let esc = route_model_ladder(
            &cfg,
            &ModelLadderRequest {
                current_tier: ModelTier::Cheap,
                consecutive_failures: 1,
                high_complexity_task: false,
                remaining_budget_pct: 80,
            },
        );
        assert_eq!(esc.selected_tier, ModelTier::Balanced);
        assert_eq!(esc.selected_model, "balanced-pro");

        let esc_top = route_model_ladder(
            &cfg,
            &ModelLadderRequest {
                current_tier: ModelTier::Balanced,
                consecutive_failures: 1,
                high_complexity_task: false,
                remaining_budget_pct: 80,
            },
        );
        assert_eq!(esc_top.selected_tier, ModelTier::Best);
        assert_eq!(esc_top.selected_model, "frontier-max");

        let pressure = route_model_ladder(
            &cfg,
            &ModelLadderRequest {
                current_tier: ModelTier::Best,
                consecutive_failures: 0,
                high_complexity_task: true,
                remaining_budget_pct: 10,
            },
        );
        assert_eq!(pressure.selected_tier, ModelTier::Balanced);
        assert_eq!(pressure.reason, "deescalated_budget_pressure");
    }
}
