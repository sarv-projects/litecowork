# ADR 0027: Embedded Loopback Multi-Tenant MCP Host and SleepWatch Turn Interruption

- **Status:** ACCEPTED (V1 Release Scope — Owner-Directed 2026-12-25; additive to locked V1 baseline contracts)
- **Date:** 2026-12-24
- **Related:** `docs/BYOA-NEXT-GEN-FEATURES-DESIGN.md` (`NG-P1-35`, `NG-P3-F26b`), `docs/FAILURE-RECOVERY.md`, `docs/SECURITY.md`, `docs/schemas/drafts/byoa-next-gen-events.md`

## Context

LiteCowork coordinates external Bring-Your-Own-Agent (BYOA) CLI and ACP harnesses around a single durable Rust daemon (`litecoworkd`). Two recurring operational gaps arise in real desktop usage:

1. **Fragmented host capability delivery across BYOA harnesses:** External agent CLIs lack native access to LiteCowork's workspace memory, multi-root project attachments, host UI navigation/preview actions, and consent-gated org actions unless each provider gets bespoke glue code.
2. **Silent stream corruption across OS sleep/hibernate:** When a laptop sleeps mid-turn, TCP/stdio streams stall and eventually surface as generic EOF or timeout errors after wake, forcing operators to guess whether the agent crashed or the machine simply suspended.

## Decision

1. **Embedded Loopback Multi-Tenant MCP Host (`litecoworkd`):**
   - Run a single `127.0.0.1:<ephemeral>` loopback HTTP MCP host inside `litecoworkd` exposing four isolated logical tenants:
     - `/mcp/memory`: workspace & global memory search/pull.
     - `/mcp/ui`: host-mediated UI/window navigation and preview actions using a request/acknowledge handshake (`ui_action.dispatched` + explicit response).
     - `/mcp/code`: in-process ripgrep search, file discovery, and consent-gated `request_project_access` for multi-root `attached_project_roots`.
     - `/mcp/org`: read-only org/workspace inspection plus `OutwardConsent`-gated external communication actions.
   - Authenticate every session with rotating per-session bearer tokens (`SessionTokens`), and provide a lightweight stdio `mcp-bridge` shim so stdio-only ACP/CLI agents connect transparently without extra daemon processes.
   - Keep `litecoworkd` as a standalone daemon (unlike in-process GUI-only shells) so background automations, triggers, and MCP tool availability survive desktop window closes.

2. **Agent-Agnostic `SleepWatch` Drift Detector:**
   - Implement a wall-clock vs. monotonic-clock gap detector (`GapDetector::observe`) with `SLEEP_THRESHOLD = 10s` and `TICK_INTERVAL = 5s`, evaluating `wall_gap.saturating_sub(mono_gap) >= threshold` and computing `woke_after = now.wall.saturating_sub(mono_gap)`.
   - Run the check both on the `5s` background tick and inline immediately before forwarding any outgoing turn delta.
   - On detection during an active turn, emit transient `sleep_watch.detected` and durable `turn.slept_mid_turn.v1` **before** any broken-stream EOF reaches the client, surfacing an explicit **Retry / Continue** recovery banner in the desktop UI.

## Consequences

- **Positive:** Every BYOA CLI/ACP agent gains uniform memory, multi-root code search, and host UI capabilities without provider-specific branching; laptop sleep/wake mid-turn becomes a deterministic, recoverable state rather than a mysterious disconnect.
- **Negative / Trade-offs:** Adds loopback bearer-token lifecycle management and requires strict `OutwardConsent` and path-scoping enforcement across all four MCP tenants so no tenant bypasses LiteCowork's Trust boundary.
- **Invariants Preserved:** `litecoworkd` remains the sole durable authority; MCP tool calls still pass through capability grants, Effect recording (for consequential mutations), and audit logging.
