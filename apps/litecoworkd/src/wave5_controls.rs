//! Remaining Wave 5 Quick Wins:
//! 1. `NG-P2-D4` Budget Self-Check MCP: deterministic read-only token/cost/duration budget
//!    self-check returning `Ok`, `Warn`, or `Stop` thresholds.
//! 2. `NG-P3-F17` `request_secret`: mediated secret request descriptor that binds an opaque
//!    `sealed://sec_<id>` handle via user prompt without exposing secret values to agents.
//! 3. `NG-P3-F29` Status Arbitration + Stale-Session Sweeper + DEC `?2026` Synchronized
//!    Output PTY framing + Demo Mode guard.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum BudgetStatus {
    Ok,
    Warn,
    Exceeded,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct BudgetSelfCheckInput {
    pub tokens_used: u64,
    pub token_limit: u64,
    pub elapsed_ms: u64,
    pub max_duration_ms: u64,
    pub tool_calls_used: u32,
    pub max_tool_calls: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct BudgetSelfCheckResult {
    pub status: BudgetStatus,
    pub token_utilization_pct: u8,
    pub remaining_tokens: u64,
    pub remaining_ms: u64,
    pub remaining_tool_calls: u32,
    pub recommendation: &'static str,
}

/// `NG-P2-D4`: Evaluate token, duration, and tool-call budget utilization.
pub(crate) fn evaluate_budget_self_check(input: &BudgetSelfCheckInput) -> BudgetSelfCheckResult {
    let token_limit = input.token_limit.max(1);
    let token_pct = ((input.tokens_used.saturating_mul(100)) / token_limit).min(100) as u8;
    let remaining_tokens = input.token_limit.saturating_sub(input.tokens_used);
    let remaining_ms = input.max_duration_ms.saturating_sub(input.elapsed_ms);
    let remaining_tool_calls = input.max_tool_calls.saturating_sub(input.tool_calls_used);

    let exceeded = input.tokens_used >= input.token_limit
        || input.elapsed_ms >= input.max_duration_ms
        || input.tool_calls_used >= input.max_tool_calls;
    let warn = !exceeded
        && (token_pct >= 80
            || input.elapsed_ms.saturating_mul(100) / input.max_duration_ms.max(1) >= 80
            || input.tool_calls_used.saturating_mul(100) / input.max_tool_calls.max(1) >= 80);

    let (status, recommendation) = if exceeded {
        (
            BudgetStatus::Exceeded,
            "Stop immediately and summarize progress for the user.",
        )
    } else if warn {
        (
            BudgetStatus::Warn,
            "Wrap up current step, avoid speculative tool calls, and prepare handoff.",
        )
    } else {
        (BudgetStatus::Ok, "Within budget; continue normal execution.")
    };

    BudgetSelfCheckResult {
        status,
        token_utilization_pct: token_pct,
        remaining_tokens,
        remaining_ms,
        remaining_tool_calls,
        recommendation,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SecretRequestSpec {
    pub request_id: String,
    pub workspace_id: String,
    pub env_var_name: String,
    pub reason: String,
    pub target_host: Option<String>,
}

/// `NG-P3-F17`: Validate a mediated `request_secret` prompt payload before surfacing it in Needs You.
pub(crate) fn validate_secret_request(spec: &SecretRequestSpec) -> Result<(), &'static str> {
    if spec.request_id.trim().is_empty() || spec.workspace_id.trim().is_empty() {
        return Err("missing_request_or_workspace_id");
    }
    let name = spec.env_var_name.trim();
    let valid_env_name = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && name.as_bytes()[0].is_ascii_uppercase();
    if !valid_env_name {
        return Err("invalid_env_var_name");
    }
    if spec.reason.trim().len() < 8 {
        return Err("reason_too_short");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub(crate) enum SessionLiveStatus {
    Idle = 0,
    Running = 1,
    WaitingApproval = 2,
    Errored = 3,
}

/// `NG-P3-F29`: Arbitrate the highest-urgency status across concurrent workspace sessions
/// (`Errored > WaitingApproval > Running > Idle`).
pub(crate) fn arbitrate_workspace_status(statuses: &[SessionLiveStatus]) -> SessionLiveStatus {
    statuses
        .iter()
        .copied()
        .max()
        .unwrap_or(SessionLiveStatus::Idle)
}

/// `NG-P3-F29`: Sweep stale session heartbeats older than `stale_after_ms`.
pub(crate) fn sweep_stale_sessions(
    last_heartbeat_by_session: &mut HashMap<String, u64>,
    now_epoch_ms: u64,
    stale_after_ms: u64,
) -> Vec<String> {
    let mut swept = Vec::new();
    last_heartbeat_by_session.retain(|session_id, last_ms| {
        let is_stale = now_epoch_ms.saturating_sub(*last_ms) >= stale_after_ms;
        if is_stale {
            swept.push(session_id.clone());
            false
        } else {
            true
        }
    });
    swept.sort();
    swept
}

pub(crate) const DEC_SYNC_UPDATE_BEGIN: &str = "\x1b[?2026h";
pub(crate) const DEC_SYNC_UPDATE_END: &str = "\x1b[?2026l";

/// `NG-P3-F29`: Tracks DEC Mode `?2026` synchronized output state so the UI buffers
/// mid-frame PTY bursts until `?2026l` arrives (eliminating TUI tearing/flicker).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SyncOutput2026Tracker {
    in_sync_frame: bool,
}

impl SyncOutput2026Tracker {
    pub(crate) fn observe_chunk(&mut self, chunk: &str) -> bool {
        let mut cursor = 0usize;
        while cursor < chunk.len() {
            let next_begin = chunk[cursor..].find(DEC_SYNC_UPDATE_BEGIN);
            let next_end = chunk[cursor..].find(DEC_SYNC_UPDATE_END);
            match (next_begin, next_end) {
                (Some(b), Some(e)) => {
                    if b < e {
                        self.in_sync_frame = true;
                        cursor += b + DEC_SYNC_UPDATE_BEGIN.len();
                    } else {
                        self.in_sync_frame = false;
                        cursor += e + DEC_SYNC_UPDATE_END.len();
                    }
                }
                (Some(b), None) => {
                    self.in_sync_frame = true;
                    cursor += b + DEC_SYNC_UPDATE_BEGIN.len();
                }
                (None, Some(e)) => {
                    self.in_sync_frame = false;
                    cursor += e + DEC_SYNC_UPDATE_END.len();
                }
                (None, None) => break,
            }
        }
        self.in_sync_frame
    }
}

/// `NG-P3-F29`: Demo Mode guard preventing outbound network/destructive writes when active.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DemoModePolicy {
    pub enabled: bool,
}

impl DemoModePolicy {
    pub(crate) fn allow_external_side_effect(&self) -> bool {
        !self.enabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_self_check_transitions_ok_warn_exceeded() {
        let ok = evaluate_budget_self_check(&BudgetSelfCheckInput {
            tokens_used: 20_000,
            token_limit: 100_000,
            elapsed_ms: 10_000,
            max_duration_ms: 300_000,
            tool_calls_used: 3,
            max_tool_calls: 50,
        });
        assert_eq!(ok.status, BudgetStatus::Ok);
        assert_eq!(ok.token_utilization_pct, 20);

        let warn = evaluate_budget_self_check(&BudgetSelfCheckInput {
            tokens_used: 85_000,
            token_limit: 100_000,
            elapsed_ms: 10_000,
            max_duration_ms: 300_000,
            tool_calls_used: 10,
            max_tool_calls: 50,
        });
        assert_eq!(warn.status, BudgetStatus::Warn);

        let stop = evaluate_budget_self_check(&BudgetSelfCheckInput {
            tokens_used: 50_000,
            token_limit: 100_000,
            elapsed_ms: 10_000,
            max_duration_ms: 300_000,
            tool_calls_used: 50,
            max_tool_calls: 50,
        });
        assert_eq!(stop.status, BudgetStatus::Exceeded);
    }

    #[test]
    fn secret_request_validation_enforces_uppercase_env_var_and_reason() {
        let valid = SecretRequestSpec {
            request_id: "req-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            env_var_name: "DEPLOY_API_TOKEN".to_owned(),
            reason: "Authenticate deployment upload".to_owned(),
            target_host: Some("api.example.com".to_owned()),
        };
        assert_eq!(validate_secret_request(&valid), Ok(()));

        let invalid = SecretRequestSpec {
            env_var_name: "bad-name".to_owned(),
            ..valid
        };
        assert_eq!(validate_secret_request(&invalid), Err("invalid_env_var_name"));
    }

    #[test]
    fn status_arbitration_sweeper_sync_2026_and_demo_mode_work() {
        assert_eq!(
            arbitrate_workspace_status(&[
                SessionLiveStatus::Idle,
                SessionLiveStatus::Running,
                SessionLiveStatus::WaitingApproval,
            ]),
            SessionLiveStatus::WaitingApproval
        );

        let mut heartbeats = HashMap::new();
        heartbeats.insert("s-old".to_owned(), 1_000);
        heartbeats.insert("s-live".to_owned(), 9_500);
        let swept = sweep_stale_sessions(&mut heartbeats, 10_000, 5_000);
        assert_eq!(swept, vec!["s-old".to_owned()]);
        assert!(heartbeats.contains_key("s-live"));

        let mut tracker = SyncOutput2026Tracker::default();
        assert!(tracker.observe_chunk("hello\x1b[?2026hframe-part-1"));
        assert!(!tracker.observe_chunk("frame-part-2\x1b[?2026l"));

        assert!(!DemoModePolicy { enabled: true }.allow_external_side_effect());
        assert!(DemoModePolicy { enabled: false }.allow_external_side_effect());
    }
}
