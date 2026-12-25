# ADR 0030: Unified Cross-Platform CUA & Browser Control, Opacity-Only Streaming UI, and Read-Only Conversation Sharing

- **Status:** ACCEPTED (V1 Release Scope — Owner-Directed 2026-12-25; additive to locked V1 baseline contracts)
- **Date:** 2026-12-25
- **Related:** `docs/BYOA-NEXT-GEN-FEATURES-DESIGN.md`, `docs/BYOA-NEXT-GEN-UI-AND-MOTION.md`, `docs/SECURITY.md`, `docs/TRUST.md`, `docs/FAILURE-RECOVERY.md`, `docs/TESTING.md`

## Context

To deliver a category-leading local-first Bring-Your-Own-Agent (BYOA) desktop coworker that matches both specialized coding harnesses and universal autonomous agents, LiteCowork V1 (Wave 8 Superset) requires four coordinated upgrades that preserve its lean Rust daemon (`litecoworkd`), Tauri v2 shell, strict Trust boundary, and `<= 50 ms` p95 input-to-paint budget:

1. **Unified Desktop Computer Control (CUA) + Direct-CDP Browser Control:** Pure-vision loops waste tokens and struggle with dense text or dynamic DOMs; Bash-only permission matchers leave script/REPL/GUI actions unguarded; and Playwright wrappers add unnecessary runtime overhead while exposing SSRF/userinfo URL bypass risks.
2. **Jitter-Free Streaming Markdown & Inline Diffs:** Height-growing streaming text reveals break virtual-scroll anchoring and cause unbounded tail lag, while mounting Shadow DOM diff widgets inside chat tool cards causes main-thread expand jank.
3. **Host-Free Tool Rendering & Safe Conversation Sharing:** Sharing conversations across desktop and web requires strict redaction, schema-version gating, and zero host/plugin runtime coupling in read-only views.
4. **Proactive Autonomy with Bounded Governance:** Background schedules, multi-channel IM bots, and multi-agent delegation require deterministic idempotency, AIMD concurrency control, inter-agent policy firewalls, and executable state-machine consistency tests.

## Decision

### 1. Unified CUA & Direct-CDP Browser Control (`litecoworkd` Embedded MCP)
- **AXTree-First + Vision/Zoom Fallback:** Default to OS Accessibility Trees (Windows UIA, macOS AXUIElement, Linux AT-SPI2) and merged cross-iframe/Shadow-DOM browser AXTree snapshots (`[0-7]` compact IDs + `ignoreLocators` pruning). Fall back to VLM visual grounding and `zoom(region)` full-resolution crops (coordinates always pinned to full display space) only when AXTree misses an element or targets `<canvas>`/SVG/custom-drawn controls.
- **Slim 14-Tool Surface + Atomic Native `paste` + `elements()`:** Expose a compact CUA tool surface with atomic clipboard `paste` (save → write → paste → restore clipboard), `elements()` escape hatch for sparse trees, and optional speculative multi-action batching with pre-step UI state validation.
- **Fail-Fast Batch Halting & `possibly_sent` Anti-Replay:** Execute batched actions sequentially; on the first error, halt all remaining actions in the batch and return the exact sentinel `"Not executed: an earlier computer action in this turn failed."` for every downstream block. Never silently clamp out-of-bounds coordinates; return fixed non-leaking error phrases and `possibly_sent` (`retry: "reobserve"`) errors on ambiguous dispatch.
- **Peer-Verified OS Helper & Safe Secret Injection:** On macOS, isolate TCC permissions in a signed helper verified before every launch via code-signature/Team-ID/ancestry checks, stripping bootstrap tokens from `process.env` before child spawn. Support per-app `View / Click / Full` permission tiers, mandatory `confirm` prompts with invisible-character escaping for `type`/`key`/`paste`, human-input-yield hysteresis (never reclaiming the cursor immediately after user movement), a non-capturable Tauri overlay for teaching/target previews, and a Tauri Live View pane (`read-only` → `read/write` on `Needs You` pause).
- **Direct CDP + Local Deterministic Action Cache:** Control Chromium/Chrome over direct CDP (no Playwright dependency) with explicit opt-in attachment to user Chrome or isolated profiles. Support local `observe() -> act(action)` deterministic replay + `.cache.yaml` (`read-only` / `write-only` / `read-write`) with 1-shot `selfHeal`. Substitute `%variableName%` secrets locally inside `litecoworkd` (or via OS concealed paste), auto-disabling caching and logging on any credential-bearing action. Enforce strict single-parser URL/origin validation (blocking userinfo `@` confusion and IP/SSRF bypasses) on all navigations.

### 2. Opacity-Only Streaming Reveal, Two-Tier Diffs & Host-Free Sharing
- **Opacity-Only Per-Block Streaming Reveal:** Render complete DOM text from frame 1 and animate opacity only (eliminating virtual-scroll height jitter). Skip `pre`/`svg`/`math`; split CJK text to Unicode codepoints via cached `Intl.Segmenter`; track committed progress per block (capped at 16 blocks); cap tail lag at `REVEAL_MAX_LAG_MS = 250 ms`; force completed messages to `"static"` mode; normalize single-dollar currency (`$5-$10`) and local file paths (`C:\...` → `/C:/...`) before markdown sanitization.
- **Two-Tier Diff Viewer:** Render inline chat tool diffs as plain hunk text on frame 1 with asynchronous Shiki highlighting (up to `120,000` chars); reserve heavy Shadow DOM diff components strictly for the side preview pane.
- **Host-Free Tool Renderers & Remote Snooze Safety:** Dispatch named tools ahead of `identity.family` in a pure registry shared between Desktop and read-only Share views with zero host/plugin runtime. Remote workspace snooze/control hooks must never silently fall back to the local daemon when a remote session is disconnected.
- **Read-Only Conversation Sharing:** Use O(n) turn grouping, strict share-code validation, `<redacted>` share codes in logs, schema-version gating (`unsupportedRowCount`), anonymous `404` on private shares, `referrerPolicy="no-referrer"`, and strip `subagent`, `hookInvocation`, and `turnHeader` rows.

### 3. Proactive Autonomy, MCP Apps Sandbox & Governance
- **Multi-Layer MCP Apps Sandbox:** Isolate untrusted MCP UI resources in dedicated sandboxed origins (`default-src 'none'`, explicit `_meta.ui.csp` opt-in, memory-only per-partition consent cache, `about:blank` teardown before guest close), cleanly separated from `16 KiB` no-`callTool` inline Gen UI.
- **Deterministic Bot Idempotency, AIMD Concurrency & Inter-Agent Firewall:** Derive deterministic command IDs from `(channelId, provider, chatId, providerMessageId)` in the command ledger; bound concurrent dynamic workflow turns with an AIMD governor (`0.75×` backoff, `+1` after `K=4` successes, epoch damping); enforce explicit `allow / ask / block` + rate-limit policy edges between specialist coworkers; and back conversation/task queue invariants with an executable TypeScript decision table checked by CI golden tests.

## Consequences

- **Positive:** Unifies best-in-class desktop CUA, direct-CDP browser automation, jitter-free 60fps streaming UI, safe conversation sharing, and bounded multi-agent autonomy on top of LiteCowork's existing Rust daemon and BYOA architecture.
- **Negative / Trade-offs:** Requires maintaining three OS accessibility bridges (Windows UIA, macOS AX helper, Linux AT-SPI2) alongside direct CDP, plus a local action-cache invalidation strategy.
- **Invariants Preserved:** Default-DENY Trust boundary, zero cloud cookie exfiltration, zero AGPL/archived dependencies, standalone `litecoworkd` daemon authority, and `<= 50 ms` p95 UI responsiveness.
