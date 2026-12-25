# ADR 0028: Lazy Thread Lineage, Cross-Provider Handoffs, and Command Receipts

- **Status:** ACCEPTED (V1 Release Scope — Owner-Directed 2026-12-25; additive to locked V1 baseline contracts)
- **Date:** 2026-12-24
- **Related:** `docs/BYOA-NEXT-GEN-FEATURES-DESIGN.md` (`NG-P2-A7`, `NG-P2-A8`), `docs/schemas/drafts/sqlite-v46-byoa-next-gen.sql`, `docs/schemas/drafts/byoa-next-gen-events.md`, `docs/FAILURE-RECOVERY.md`

## Context

In a multi-provider BYOA workspace, operators frequently need to:
- Branch a conversation or task to explore an alternative approach without eagerly duplicating expensive native provider sessions.
- Start a task with one native harness (e.g., OpenCode or Claude) and continue the same logical thread with another harness (e.g., Codex or Devin) without losing verified history or duplicating already-seen turns.
- Reconnect desktop, CLI, or future remote/mobile clients after network drops without triggering duplicate provider runs or double-dispatched webhooks.

## Decision

1. **Provider-Agnostic Execution Graph (`AppThread -> Run -> ExecutionNode`):**
   - Decouple the logical user-facing thread (`AppThread`) from provider-specific native sessions (`ProviderThread`). Each `Run` decomposes into typed `ExecutionNode`s (tool call, approval gate, subagent) that may bind independently to a `ProviderThread`.

2. **Lazy Thread Forking & Explicit Cross-Provider Handoffs (`ContextTransfer` + `ProviderThreadCoverage`):**
   - Represent thread forks, provider switches, subagent spawns/returns, and merges as durable `context_transfers` records (`fork | provider_handoff | merge_back | subagent_spawn | subagent_result`) paired with `provider_thread_coverage` (`native_run_ordinals`, `handoff_ids`).
   - Forks remain **lazy**: parent history is shared immutably with zero provider-session duplication until the child thread actually diverges and executes a turn.
   - When switching providers mid-thread, emit `context_transfer.created.v1` and materialize a bounded, structured handoff artifact using `delta_since_target_last_seen` (when the target provider already holds prior turns in the thread) or `full_thread_summary` (on first entry), transitioning to `context_transfer.resolved.v1` once acknowledged.

3. **Idempotent Command & Webhook Receipts (`OrchestrationCommandReceipts` & `WebhookDedupe`):**
   - Persist monotonic `orchestration_command_receipts` keyed by client command idempotency ID so reconnects and multi-client retries return the exact committed outcome without re-dispatching provider side effects.
   - Persist `webhook_dedupe_receipts` for inbound scheduled-task and external forge webhooks to prevent duplicate automation triggers under at-least-once delivery.

## Consequences

- **Positive:** Enables zero-cost thread branching, seamless mid-thread provider switching with exact provenance, and exactly-once command/webhook semantics across reconnects.
- **Negative / Trade-offs:** Introduces explicit lineage tables and coverage tracking in SQLite (`v46+` draft), requiring careful garbage collection when archived threads are pruned.
- **Invariants Preserved:** Native agent harnesses remain unmodified; private native session IDs are never leaked across providers; LiteCowork's SQLite store remains the single source of truth for thread history.
