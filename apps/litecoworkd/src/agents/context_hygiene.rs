//! Phase B context hygiene primitives:
//! 1. MCP `view: "compact" | "full"` payload projection.
//! 2. LiteCowork-mediated tool output pruning (`>500` chars on older outputs,
//!    keeping the 3 newest tool outputs verbatim).
//! 3. Provider-gated idle `/compact` prompt policy (`>=100k` tokens or `>=70` min
//!    idle, strictly event-driven with zero background polling).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Default number of most recent tool outputs preserved verbatim.
pub(crate) const DEFAULT_VERBATIM_NEWEST_OUTPUTS: usize = 3;
/// Older tool outputs exceeding this character threshold are pruned.
pub(crate) const DEFAULT_PRUNE_THRESHOLD_CHARS: usize = 500;
/// Token threshold for suggesting an idle `/compact` action.
pub(crate) const IDLE_COMPACT_TOKEN_THRESHOLD: u64 = 100_000;
/// Idle duration threshold (minutes) for suggesting `/compact`.
pub(crate) const IDLE_COMPACT_MINUTES_THRESHOLD: u64 = 70;

/// Requested MCP response projection mode (`view: "compact" | "full"`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum McpResponseView {
    #[default]
    Compact,
    Full,
}

impl McpResponseView {
    pub(crate) fn from_str_opt(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("full") => Self::Full,
            _ => Self::Compact,
        }
    }
}

/// Project an MCP tool result payload according to `view: "compact" | "full"`.
pub(crate) fn project_mcp_payload(payload: &Value, view: McpResponseView, compact_max_chars: usize) -> Value {
    match view {
        McpResponseView::Full => payload.clone(),
        McpResponseView::Compact => match payload {
            Value::String(text) => Value::String(truncate_with_marker(text, compact_max_chars)),
            Value::Array(items) => {
                let preview_len = items.len().min(5);
                let preview: Vec<Value> = items
                    .iter()
                    .take(preview_len)
                    .map(|item| project_mcp_payload(item, McpResponseView::Compact, compact_max_chars))
                    .collect();
                if items.len() > preview_len {
                    json!({
                        "view": "compact",
                        "total_items": items.len(),
                        "preview": preview,
                        "omitted_items": items.len() - preview_len,
                    })
                } else {
                    Value::Array(preview)
                }
            }
            Value::Object(map) => {
                let mut out = serde_json::Map::with_capacity(map.len());
                for (key, value) in map {
                    out.insert(
                        key.clone(),
                        project_mcp_payload(value, McpResponseView::Compact, compact_max_chars),
                    );
                }
                Value::Object(out)
            }
            other => other.clone(),
        },
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ToolOutputEntry {
    pub call_id: String,
    pub tool_name: String,
    pub content: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PrunedToolOutput {
    pub call_id: String,
    pub tool_name: String,
    pub content: String,
    pub pruned: bool,
    pub original_chars: usize,
}

/// Prune older tool outputs exceeding `max_old_chars` while preserving the
/// `keep_newest` most recent outputs verbatim.
pub(crate) fn prune_tool_outputs(
    outputs: &[ToolOutputEntry],
    keep_newest: usize,
    max_old_chars: usize,
) -> Vec<PrunedToolOutput> {
    let total = outputs.len();
    let verbatim_start = total.saturating_sub(keep_newest);
    outputs
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let char_count = entry.content.chars().count();
            let should_prune = index < verbatim_start && char_count > max_old_chars;
            if should_prune {
                PrunedToolOutput {
                    call_id: entry.call_id.clone(),
                    tool_name: entry.tool_name.clone(),
                    content: truncate_with_marker(&entry.content, max_old_chars),
                    pruned: true,
                    original_chars: char_count,
                }
            } else {
                PrunedToolOutput {
                    call_id: entry.call_id.clone(),
                    tool_name: entry.tool_name.clone(),
                    content: entry.content.clone(),
                    pruned: false,
                    original_chars: char_count,
                }
            }
        })
        .collect()
}

fn truncate_with_marker(text: &str, max_chars: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max_chars || max_chars < 32 {
        return text.to_owned();
    }
    let head_chars = (max_chars * 2) / 3;
    let tail_chars = max_chars.saturating_sub(head_chars).min(120);
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total_chars.saturating_sub(tail_chars))
        .collect();
    let omitted = total_chars.saturating_sub(head_chars + tail_chars);
    format!("{head}\n… [pruned {omitted} chars] …\n{tail}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IdleCompactReason {
    TokenBudgetThreshold,
    IdleDurationThreshold,
    Both,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct IdleCompactCheck {
    pub provider_supports_compact: bool,
    pub estimated_context_tokens: u64,
    pub idle_minutes: u64,
    pub already_prompted_for_turn: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct IdleCompactPrompt {
    pub command: &'static str,
    pub reason: IdleCompactReason,
    pub estimated_context_tokens: u64,
    pub idle_minutes: u64,
}

/// Pure, zero-polling event-driven check for whether to surface a user-facing
/// `/compact` suggestion on turn focus or arrival.
pub(crate) fn evaluate_idle_compact_prompt(check: &IdleCompactCheck) -> Option<IdleCompactPrompt> {
    if !check.provider_supports_compact || check.already_prompted_for_turn {
        return None;
    }
    let over_tokens = check.estimated_context_tokens >= IDLE_COMPACT_TOKEN_THRESHOLD;
    let over_idle = check.idle_minutes >= IDLE_COMPACT_MINUTES_THRESHOLD;
    let reason = match (over_tokens, over_idle) {
        (true, true) => IdleCompactReason::Both,
        (true, false) => IdleCompactReason::TokenBudgetThreshold,
        (false, true) => IdleCompactReason::IdleDurationThreshold,
        (false, false) => return None,
    };
    Some(IdleCompactPrompt {
        command: "/compact",
        reason,
        estimated_context_tokens: check.estimated_context_tokens,
        idle_minutes: check.idle_minutes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_only_older_outputs_over_500_chars_keeping_3_newest_verbatim() {
        let long_body = "x".repeat(800);
        let short_body = "short".to_owned();
        let entries = vec![
            ToolOutputEntry {
                call_id: "c1".to_owned(),
                tool_name: "read_file".to_owned(),
                content: long_body.clone(),
            },
            ToolOutputEntry {
                call_id: "c2".to_owned(),
                tool_name: "read_file".to_owned(),
                content: short_body.clone(),
            },
            ToolOutputEntry {
                call_id: "c3".to_owned(),
                tool_name: "read_file".to_owned(),
                content: long_body.clone(),
            },
            ToolOutputEntry {
                call_id: "c4".to_owned(),
                tool_name: "read_file".to_owned(),
                content: long_body.clone(),
            },
            ToolOutputEntry {
                call_id: "c5".to_owned(),
                tool_name: "read_file".to_owned(),
                content: long_body.clone(),
            },
        ];

        let pruned = prune_tool_outputs(
            &entries,
            DEFAULT_VERBATIM_NEWEST_OUTPUTS,
            DEFAULT_PRUNE_THRESHOLD_CHARS,
        );
        assert!(pruned[0].pruned);
        assert!(pruned[0].content.contains("pruned"));
        assert!(!pruned[1].pruned);
        assert_eq!(pruned[1].content, short_body);
        for item in &pruned[2..] {
            assert!(!item.pruned, "3 newest outputs must stay verbatim");
            assert_eq!(item.content, long_body);
        }
    }

    #[test]
    fn mcp_view_compact_truncates_arrays_and_strings_while_full_preserves() {
        let payload = json!({
            "items": [1, 2, 3, 4, 5, 6, 7],
            "body": "a".repeat(700)
        });
        let full = project_mcp_payload(&payload, McpResponseView::Full, 500);
        assert_eq!(full, payload);

        let compact = project_mcp_payload(&payload, McpResponseView::Compact, 500);
        assert_eq!(compact["items"]["view"], "compact");
        assert_eq!(compact["items"]["total_items"], 7);
        assert_eq!(compact["items"]["omitted_items"], 2);
        assert!(compact["body"].as_str().unwrap().contains("pruned"));
    }

    #[test]
    fn idle_compact_prompt_is_provider_gated_and_respects_thresholds() {
        assert!(
            evaluate_idle_compact_prompt(&IdleCompactCheck {
                provider_supports_compact: false,
                estimated_context_tokens: 150_000,
                idle_minutes: 90,
                already_prompted_for_turn: false,
            })
            .is_none()
        );
        assert!(
            evaluate_idle_compact_prompt(&IdleCompactCheck {
                provider_supports_compact: true,
                estimated_context_tokens: 99_999,
                idle_minutes: 69,
                already_prompted_for_turn: false,
            })
            .is_none()
        );
        let tok_hit = evaluate_idle_compact_prompt(&IdleCompactCheck {
            provider_supports_compact: true,
            estimated_context_tokens: 100_000,
            idle_minutes: 10,
            already_prompted_for_turn: false,
        })
        .expect("token threshold");
        assert_eq!(tok_hit.command, "/compact");
        assert_eq!(tok_hit.reason, IdleCompactReason::TokenBudgetThreshold);

        let idle_hit = evaluate_idle_compact_prompt(&IdleCompactCheck {
            provider_supports_compact: true,
            estimated_context_tokens: 5_000,
            idle_minutes: 70,
            already_prompted_for_turn: false,
        })
        .expect("idle threshold");
        assert_eq!(idle_hit.reason, IdleCompactReason::IdleDurationThreshold);
    }
}
