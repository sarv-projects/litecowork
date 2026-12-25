# BYOA Next-Gen & Wave 8 V1 Superset Domain Events & Transient Stream Frames

> **Status:** `ACCEPTED / V1 RELEASE SCOPE` (Owner-Directed 2026-12-25) companion to [EVENTS.md](../../EVENTS.md)  
> **Updated:** 2026-12-25  
> **Envelope Rule:** All durable events follow the standard `DomainEvent` envelope (`origin_sequence` per `(workspace_id, origin_runtime_id)`, RFC 8785 JCS `payload_digest`, mandatory `aggregate_state_ref`). **Zero** raw credentials, tokens, or opaque provider session handles may appear in any payload.  
> **Clean-Room Note:** Direct external reference pointers live exclusively in [REFERENCE-IMPLEMENTATIONS.md](../../REFERENCE-IMPLEMENTATIONS.md).

---

## 1. Durable Domain Events (Appended to `domain_events`)

| Event Type | Feature ID | Payload Fields (Normalized, Secret-Free) | Notes |
|---|---|---|---|
| `autopilot.action.recorded.v1` | `NG-P2-A1` | `{ action_kind, scope_mode, target_id, reason_code }` | Audit trail for deterministic recovery & lazy supervisor wakes. |
| `run_eval.completed.v1` | `NG-P2-A2` | `{ run_eval_id, task_id, overall_score, passed, recommendation_count }` | Triggered on terminal task states. |
| `run_eval.recommendation.applied.v1` | `NG-P2-A2` | `{ recommendation_id, action_type, target_id }` | Tracks 1-click config/instruction patch with undo link. |
| `approval.escalation.classified.v1` | `NG-P2-A3`, `NG-P3-F20` | `{ approval_id, escalation_tier, escalation_reason?, classifier_decision? }` | Records `soft_default` vs `hard_boundary` enforcement. |
| `review.annotation.changed.v1` | `NG-P2-C2` | `{ annotation_id, task_id, file_path, line_number, status }` | Fires on create/resolve/send-batch. |
| `review.tour.published.v1` | `NG-P4-01`, `NG-P3-F12` | `{ tour_id, task_id, attempt_id, git_head_digest, card_count }` | Bounded `<= 256 KiB` tour stored in `FileBlobStore`. |
| `turn.snapshot.committed.v1` | `NG-P2-C4`, `NG-P3-F14` | `{ conversation_id, turn_seq, file_count, additions, deletions }` | Content-defined zstd+blake3 snapshot metadata. |
| `scheduled_input.enqueued.v1` | `NG-P1-15` | `{ input_id, conversation_id, schedule_kind, run_at? }` | Paired with `sent` / `canceled` variants. |
| `budget.threshold.tripped.v1` | `NG-P1-09`, `NG-P3-F23` | `{ scope_kind, scope_id, action_taken, spend_usd, cap_usd }` | Parks runaway attempt as `PAUSED` (`BUDGET_EXCEEDED`). |
| `loop_guard.triggered.v1` | `NG-P3-F19` | `{ attempt_id, layer: 1\|2, tier: "warn"\|"halt"\|"abort", tool_name? }` | Dual-layer loop guard intervention. |
| `memory.proposal.queued.v1` | `NG-P1-19` | `{ proposal_id, workspace_id, source_kind }` | Never carries agent-hallucinated facts; user speech only. |
| `memory.dream.phase.completed.v1` | `NG-P4-04` | `{ dream_run_id, phase, scope_anchor, backup_blob_ref? }` | 4 phases: `orient`, `signal`, `consolidate`, `prune_index`. |
| `failure_learning.recorded.v1` | `NG-P4-21` | `{ learning_id, category, severity }` | Full record read via authorized query. |
| `secret.provision.requested.v1` | `NG-P3-F17` | `{ request_id, name, allowed_purpose }` | Zero secret plaintext in event or transcript. |
| `secret.provision.completed.v1` | `NG-P3-F17` | `{ request_id, status: "saved"\|"denied", secret_ref_id? }` | Only opaque `secret_ref_id` returned. |
| `workspace.trust.changed.v1` | `NG-P4-11` | `{ workspace_root_id, trust_state, declared_manifest_digest }` | Re-prompts when manifest digest shifts. |
| `skill.scan.completed.v1` | `NG-P4-10` | `{ scan_id, critical_count, high_count, blocked }` | Fail-closed on critical findings. |
| `flake.quarantined.v1` | `NG-P4-23` | `{ flake_id, test_identifier, tree_digest }` | Paired red/green verification on identical tree. |
| `a2a.message.routed.v1` | `NG-P4-25` | `{ message_id, from_coworker_id, to_coworker_id, hop_depth, status }` | Mediated inter-agent bus envelope. |
| `drift.alert.raised.v1` | `NG-P4-20` | `{ alert_id, agent_binding_id, metric_name, observed, baseline }` | Rolling 14-day behavioral baseline deviation. |
| `artifact.delivery.recorded.v1` | `NG-P2-F3` | `{ delivery_id, direction, content_type, inline_allowed }` | Strict XSS-safe MIME allowlist enforced. |
| `account.failover.switched.v1` | `NG-P4-26` | `{ provider_id, from_binding_id, to_binding_id, reason }` | Multi-account quota spillover audit trail. |
| `bang_command.completed.v1` | `NG-P4-29` | `{ command_id, workspace_id, exit_code, duration_ms }` | Zero-LLM local command execution. |
| `cassette.exported.v1` | `NG-P4-24` | `{ cassette_id, schema_version: 7, total_bytes }` | Portable `${WORKSPACE_ROOT}`-projected replay bundle. |
| `watch_task.triggered.v1` | `WatchTask` | `{ watch_task_id, probe_kind, prev_digest, next_digest }` | Zero-token diff fired; wakes target LLM session. |
| `relay.handoff.created.v1` | `RelayHandoffCapsule` | `{ capsule_id, from_provider_id, to_provider_id, reason, parked_not_before? }` | Secret-redacted cross-provider failover capsule (~25% budget). |
| `model_ladder.escalated.v1` | `NG-P4-26` | `{ task_id, from_tier, to_tier, worker_ceiling: "allow_once" }` | Worker escalation (`cheap -> balanced -> best`) audit trail. |
| `autonomy.dial.changed.v1` | `Autonomy Dial` | `{ workspace_id, from_level, to_level, updated_by }` | 4-level operator autonomy dial transition. |
| `turn.slept_mid_turn.v1` | `NG-P1-35`, `V1-SUP-01` | `{ conversation_id, turn_seq, sleep_duration_ms, woke_after_ms }` | Recorded when `SleepWatch` detects wall-vs-monotonic drift across an active turn. |
| `context_transfer.created.v1` | `NG-P4-26`, `V1-SUP-05` | `{ transfer_id, relationship_kind, source_conversation_id, target_conversation_id }` | Cheap lazy lineage record for fork, handoff, merge-back, or subagent spawn. |
| `context_transfer.resolved.v1` | `NG-P4-26`, `V1-SUP-05` | `{ transfer_id, strategy, target_provider_id, capsule_blob_ref? }` | Materialized on first run (`native_fork` vs `delta_since_target_last_seen` vs `full_thread_summary`). |
| `workspace.publication.epoch_committed.v1` | `NG-P3-F14b`, `V1-SUP-04` | `{ target_id, write_epoch, receipt_cursor, attempt_id }` | Two-phase workspace publication settled cleanly. |
| `start_admission.held.v1` | `NG-P2-A6`, `V1-SUP-02` | `{ target_id, held_by_kind, blocker_id? }` | Unified `decideStart` admission hold (`hold | item | turn | checkout | slot | usage_limit | run_limit`). |
| `memory.citation.stale.v1` | `NG-P4-04b`, `V1-SUP-26` | `{ memory_entry_id, stale_paths[], revision_hash }` | Automated code-citation staleness check flagged drifted file/symbol references. |
| `redaction.summary.recorded.v1` | `NG-P1-11`, `V1-SUP-10` | `{ scope_kind, scope_id, total_redacted, category_counts }` | Per-category 6-layer `RedactionCounts` disclosure without leaking secret text. |
| `workflow.concurrency.adjusted.v1` | `V1-SUP-06` | `{ scope_key, prev_limit, next_limit, trigger: "aimd_inc"\|"rate_limit"\|"pressure" }` | AIMD `WorkflowConcurrencyGovernor` window change. |
| `cua.app_permission.changed.v1` | `V1-SUP-17` | `{ workspace_id, app_identity, permission_tier, grant_epoch }` | Per-app `View / Click / Full` CUA permission update. |
| `cua.action.settled.v1` | `V1-SUP-17` | `{ session_id, batch_id, batch_index, tool_name, outcome, retry_guidance? }` | Records `applied`, `possibly_sent`, or `halted_earlier_error` without raw pixels/keystrokes. |
| `browser.cache.healed.v1` | `V1-SUP-18` | `{ workspace_id, origin_host, intent_digest, self_heal_count }` | Direct-CDP `.cache.yaml` 1-shot `selfHeal` update (never emitted for credential steps). |
| `conversation.share.published.v1` | `V1-SUP-24` | `{ share_id, conversation_id, schema_version, visibility, unsupported_row_count }` | Share code itself is never logged (`<redacted>` in diagnostics). |
| `conversation.share.revoked.v1` | `V1-SUP-24` | `{ share_id, conversation_id, revoked_by }` | Immediately flips public/unlisted endpoint to anonymous `404`. |
| `instruction_sync.conflict.detected.v1` | `V1-SUP-20` | `{ workspace_id, primary_digest, mirror_digest }` | `CLAUDE.md` ↔ `AGENTS.md` divergence flagged without silent overwrite. |
| `heartbeat.run.completed.v1` | `V1-SUP-27` | `{ schedule_id, run_id, status, spent_usd }` | Proactive Heartbeat check-in outcome and cost-cap enforcement. |
| `skill.distillation.proposed.v1` | `V1-SUP-27` | `{ workspace_id, source_conversation_id, turn_count, proposal_id }` | 10-turn self-nudging or "show it once" skill distillation draft. |
| `dot_link.policy.evaluated.v1` | `V1-SUP-28` | `{ policy_id, source_coworker_id, target_coworker_id, decision: "allow"\|"review"\|"deny" }` | Inter-agent `Dot Links` firewall decision. |
| `im_gateway.pairing.completed.v1` | `V1-SUP-28` | `{ workspace_id, channel_kind, pairing_id }` | One-time IM gateway pairing code bound to authenticated channel sender. |
| `im_gateway.dead_letter.enqueued.v1` | `V1-SUP-28` | `{ dlq_id, channel_binding_id, deterministic_command_id, direction, error_code }` | Failed inbound/outbound IM command parked for safe replay. |

---

## 2. Transient / Operational Stream Frames (Never Persisted in `domain_events`)

- **`attention.changed`** (`NG-P2-F4`) — **Payload-free invalidation signal.** Forces trusted main window to pull fresh state via coalesced `attention.list`.
- **`workbench.focus.requested`** (`NG-P3-F2`) — `{ target_tab, relative_path?, line? }`. Ignored by UI if user-pin lock is active.
- **`ui.panel.updated`** (`NG-P3-F1`) — `{ task_id, panel_id, op, view_type, tone, payload }` (data only, zero CSS).
- **`computer_use.cursor_move` / `click_pulse` / `hide`** (`NG-P2-B2`, `NG-P3-F4`, `NG-P1-05`) — Coordinates for click-through Tauri overlay; 30s watchdog hides on crash/idle.
- **`cua.live_view.mode_changed`** (`V1-SUP-19`) — `{ session_id, mode: "read_only"|"read_write", reason }` for Live View takeover transitions.
- **`cua.human_yield.triggered`** (`V1-SUP-17`) — `{ session_id, cooldown_ms }` emitted when local physical cursor/keyboard activity pauses agent input hysteresis.
- **`streaming.reveal.telemetry`** (`V1-SUP-21`) — `{ turn_id, block_count, tail_lag_ms, static_handoff: bool }` for verifying `REVEAL_MAX_LAG_MS <= 250 ms`.
- **`browser.tab_lend.changed`** (`NG-P2-B1`) — `{ tab_id, conversation_id?, state: "lent"|"revoked" }`. Runtime-only; cleared on restart.
- **`local_port.bound`** (`NG-P3-F5`) — `{ attempt_id, port }` for auto-detected dev-server preview toast.
- **`generation.metrics.updated`** (`NG-P1-07`) — `{ session_id, ttft_ms, tokens_per_sec, context_fill_pct?, reset_at? }` (Provider-Gated fields nullable).
- **`voice.level.frame`** (`NG-P2-E2`) — `{ rms_level: 0.0..1.0, state }` throttled to `66ms` (~15fps).
- **`askpass.prompt`** (`NG-P2-F2`) — `{ nonce, prompt_label }` routed strictly to focused native window.
- **`meeting.mic_owner.changed`** (`NG-P4-06`) — `{ app_bundle, active: bool, calendar_match_title? }` after `5_000ms` debounce.
- **`workspace.hibernation.changed`** (`NG-P2-F5`) — `{ workspace_id, state: "warm"|"hibernated" }`.
- **`pty.osc7501.status`** (`OSC 7501`) — `{ pty_id, state, progress_pct?, needs_attention? }` parsed from `ESC ] 7501 ; key=value ST`.
- **`brief_on_return.ready`** (`Brief-on-Return`) — `{ workspace_id, away_sec, event_count, summary_items[] }` synthesized zero-LLM on operator focus return.
- **`sleep_watch.detected`** (`NG-P1-35`, `V1-SUP-01`) — `{ conversation_id, turn_seq, sleep_duration_ms }` emitted *before* any post-wake stream error frame.
- **`approval_bubble.requested`** (`NG-P1-04`, `V1-SUP-23`) — `{ approval_id, summary, escalation_tier }` routed to the compact `332x292` always-on-top Tauri approval bubble.
- **`ui_action.dispatched`** (`NG-P3-F26b`, `V1-SUP-15`) — `{ request_id, action, params }` sent by embedded `/ui` MCP tenant and acknowledged via `ui_action_respond`.
