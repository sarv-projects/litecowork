# BYOA Next-Gen Features — HLD, LLD & Contracts

> **Status:** `PROPOSED / TARGET DESIGN` (Post-V1 / Waves 5–7 additive expansion)  
> **Updated:** 2026-12-18  
> **Clean-Room Note:** Direct external reference pointers live exclusively in the local gitignored reference implementation map keyed by Feature ID (`NG-*`).  
> **Companion Specs:**
> - SQLite Draft Migration (`v46+`): [sqlite-v46-byoa-next-gen.sql](schemas/drafts/sqlite-v46-byoa-next-gen.sql)
> - Domain Events & Streams: [byoa-next-gen-events.md](schemas/drafts/byoa-next-gen-events.md)
> - UI Surfaces & Motion/Animations: [BYOA-NEXT-GEN-UI-AND-MOTION.md](BYOA-NEXT-GEN-UI-AND-MOTION.md)

---

## 1. Deferred / Removed BYOA-Friction Items

The following 5 items assume raw outbound LLM HTTP control or realtime audio-native WebSockets that conflict with LiteCowork's strict BYOA (external CLI/ACP agent) spine. They are **explicitly deferred/removed** from the active implementation queue:

| ID | Feature | Disposition | Rationale |
|---|---|---|---|
| `NG-P1-06` | Proactive Background Prompt-Cache Renewal & Silent Auto-Compaction | **DEFERRED** | Background cache-warming / silent auto-compaction violates BYOA predictability; distinct from passive, zero-polling user-prompted `/compact` on return (`>= 100k` tok / `>= 70` min, Provider-Gated). |
| `NG-P1-10` | Interactive Side-by-Side Context Compression Lab (A/B Shredding) | **REMOVED** | Requires raw outbound prompt interception (MITM proxy), which violates BYOA boundary. |
| `NG-P1-12` | Managed Local Free-Tier LLM Router Sidecar & Multi-Key Rotation | **DEFERRED** | Only applies to base-URL-configurable CLIs; incompatible with subscription OAuth CLIs. |
| `NG-P2-D6` | Mid-Session Inline Media History Pruning (Opaque History) | **PARTIALLY DEFERRED** | Pre-dispatch outbound downscale/OCR (`NG-P2-D6a`) is **kept**; pruning old images inside external CLI history is deferred. |
| `NG-P2-E1` | Bidirectional Full-Duplex Audio-Native Live Voice Client | **DEFERRED** | Requires realtime audio-native API endpoints; superseded by turn-based local STT → BYOA → streaming local TTS (`NG-P1-02`). |

---

## 2. High-Level Design (HLD) — BYOA Integration Architecture

Every remaining active feature integrates into LiteCowork through **exactly one of four BYOA-safe tiers** — zero LiteCowork-owned LLM API keys required:

1. **`NativeHostUI` (Pure Daemon / SQLite / Tauri / React):** Zero agent protocol dependency. Works identically across *every* BYOA agent (Devin CLI `devin acp`, OpenCode, Codex App Server, Claude Code, Gemini CLI, Goose, Cline).
2. **`McpAcpTool` (Gateway MCP Bridge / MCP-over-ACP Tunnel):** Exposed through `apps/litecoworkd/src/mcp_bridge.rs` (`MCP_PROTOCOL_VERSION = "2026-07-28"`). Any MCP-capable BYOA agent discovers and invokes these host-enforced tools behind `trust.rs::PolicyEngine`.
3. **`HelperByoaTurn` (Opt-in Auxiliary BYOA Turn):** Background/assistive LLM work (e.g., prompt enhancement, memory extraction, 4-phase Dreaming, Tier-2 approval triage, Next-Prompt Predictor, AI Solution Fusion) dispatches a **bounded, read-only, single-flight turn** to a user-configured `helper_agent_profile` (fast/economy BYOA CLI model). When unset, these features stay cleanly disabled with a 1-click "Configure Helper Agent" link.
4. **`ProviderGated` (Capability-Matrix Sub-Widgets):** Features reading `usage_delta`, TTFT, rate-limit headers, `thread/fork`, or `/compact` check `provider_conformance.rs::ProviderCapabilities`. Missing capabilities hide or degrade the sub-widget cleanly rather than erroring or fabricating zeros.

### Logical Architecture Layers

- **Control & Policy Plane (`apps/litecoworkd`):** `TurnSlotRegistry`, `StrandedTurnSweeper`, `BudgetGuard::check_pre_flight()`, `LoopGuard` + `TurnStormDamper`, `EscalationTier` approval guard, `KeyedAsyncLockPool`, `WorkspaceHibernator`, `CiWatchPoller`, `AutopilotSupervisor`, `SkillSecurityScanner`, `ProjectTrustGate`.
- **Storage & Provenance Plane (`crates/storage-sqlite` + `FileBlobStore`):** Additive `v46` tables (see draft SQL), content-addressed zstd turn snapshots (`blake3`), 3-layer `crates/domain-redact` filter *before* persistence, purpose-bound AES-256-GCM secret envelopes, portable v7 replay cassettes (`${WORKSPACE_ROOT}` projection).
- **Host Tool & MCP Plane (`mcp_bridge.rs`):** 18 existing tools + 13 net-new BYOA-safe tools (Section 4).
- **Desktop Shell & UI Plane (`apps/litecowork-ui` + `src-tauri`):** Auxiliary click-through Tauri v2 windows (`ambient-island`, `computer-indicator`, `cu-cursor`, `screenshot-overlay`), isolated null-origin sandboxed MCP-App/capsule iframes, React 19 semantic diff/tour/focus-board/gantt/readiness views.

---

## 3. Low-Level Design (LLD) by Domain

### 3.1 Autonomy, Reliability & Core Runtime
- **Overnight Autopilot (`NG-P2-A1`):** Background task `autopilot_supervisor` in `apps/litecoworkd`. Scope enum: `All | Projects(Vec<Id>) | Sessions(Vec<Id>)` (opted-out items explicitly listed). Deterministic rules run every `sweep_seconds` (`60..=600`): nudge mid-task stall, interrupt hung command, reload frozen session, failover quota-exhausted account, restart dead PTY. Delayed auto-answer (`Wait | 0 | 5 | 10 | 15` min) selects only explicitly tagged recommended options; coordinators restricted to draft PRs. `LazySupervisor` (`HelperByoaTurn`) wakes *only* on `STUCK_AFTER_RETRY` or `AMBIGUOUS_APPROVAL_WITH_NO_DEFAULT`.
- **Dual-Layer Loop Guard & Short-Turn Storm Damper (`NG-P3-F19`):** Rust `LoopGuard` in `turn_coordinator.rs`:
  - Layer 1 (consecutive identical tool-call list hash; `read_file` bucketed by `floor(start_line / 200)`): `3 -> Warn`, `5 -> Halt`, `8 -> Abort`.
  - Layer 2 (cumulative per-tool-type cap within single turn): `30 -> Warn`, `50 -> Halt`, `80 -> Abort`.
  - `TurnStormDamper`: `SHORT_TURN_GAP_MS = 10_000`, `SHORT_TURN_RUN_MAX = 20`, pauses relay/counting `60_000 ms`.
- **Transactional Status Arbitration & Stranded Sweeper (`NG-P3-F29`):** Pipeline `StructuredRunnerResult -> SchemaValidation -> EvidenceClassification -> PureStatusArbitration -> TransactionalCommit`. Model prose can never mutate Task status. `StrandedTurnSweeper` runs at boot and every `30s` (floor `10s`) to reap orphaned `STARTING`/`UNCLAIMED` intents.
- **Idle Workspace Hibernation (`NG-P2-F5`, `NG-P1-34`):** `WorkspaceHibernator` scans hourly (default idle threshold `24h`, single-flight), tearing down warm MCP servers, PTYs, and sandbox mounts while preserving SQLite state; lazy wake on next message.
- **Deadlock-Free Capability Lock Pool (`NG-P2-A5`):** `DashMap<String, Weak<tokio::sync::Mutex<()>>>`; `lock_many(keys)` deduplicates, lexically sorts, acquires sequentially, releases in reverse order via RAII guards.
- **Scheduled & Condition-Gated Inputs (`NG-P1-15`):** `ScheduleKind = AtTime | IdleSince | DependsOn`. Drained by existing 30s TriggerHost loop when preconditions hold and no active `Attempt` is running.
- **One-Click PR / CI Babysit (`NG-P4-02`) & Night Shift (`NG-P4-03`):** Zero-token poller monitors CI checks/conflicts; dispatches truncated failure tail to BYOA task up to `max_fix_attempts` (default `3–5`) keyed by `(commit_sha, check_run_id)`. Immediately surfaces `BLOCKED`/`WAITING_USER`/missing-auth holds on toggle. Night Shift batches queued Tasks under `PowerAssertion::WhileWorkRunsOnPower`, ending in the Dawn triage deck.
- **Zero-Agent Demo Mode (`NG-P3-F29`):** `litecowork demo` runs scripted `fixture_turn.rs` (zero LLM calls) through Planning → Approval → Diff → Verification.

### 3.2 Security, Trust, Approvals & Secrets
- **3-Layer Secret Redaction (`NG-P1-11`):** New pure-Rust `crates/domain-redact` (`#![deny(unsafe_code)]`, `OnceLock` regexes): L1 vendored secret regex corpus, L2 Shannon entropy, L3 prefix backstop (unanchored distinctive prefixes like `sb_secret_`, boundary-anchored short prefixes like `sk-`, `gh[pousr]_`, `xox[baprse]-`). Runs *before* writing messages, search terms, memory proposals, or exports; emits `[REDACTED:<kind>]`.
- **Hard-Escalation vs. Soft-Default Approval Guard (`NG-P2-A3`) & Policy Precedence Invariant:** Extends `ApprovalRequest` with `escalation_tier: SoftDefault | HardBoundary` and `escalation_reason: Option<CrossWorkspace | PolicyHook | SecretAccess | SandboxEscape>`. Mandatory global precedence: **Hard Denies > `HardBoundary` / Untrusted-Content Taint (NEVER auto-approved under ANY Autonomy Dial level or Autopilot timer) > Autonomy Dial ceiling & worker `allow_once` ceiling > Optional Tier-2 Classifier (`SoftDefault` only, zero untrusted context) > Human Approval Card**. UI suppresses "Allow in session" for every `HardBoundary`.
- **Tier-2 Auto-Permission Classifier (`NG-P3-F20`, `NG-P4-07`):** Optional, default-OFF `HelperByoaTurn` evaluated *strictly after* hard denies and untrusted-taint checks on `NEEDS_USER` actions. Input payload `<= 24_000` chars containing pinned latest user turn + last 8 events — **zero untrusted tool output/web content**. Multi-select checklists and permanent trust prompts are hard-excluded. Fails closed (`unsure -> human card`).
- **Pre-Action Consequences Block (`NG-P4-08`):** Keyed by `(env_profile, isolation_level, wording_version)`; auto-expands once per new key (`SHOWN`, never treated as legal consent), collapses to single persistent cost/scope line thereafter.
- **Purpose-Bound Sealed Secrets (`NG-P3-F18`):** AES-256-GCM AAD binds `(workspace_id, secret_name, allowed_purpose, target_host_digest)` where `purpose ∈ {Http, Env, Held, HeldEnv}`. Mismatched AAD refuses decryption.
- **Zero-Exposure `secret_exec` (`NG-P4-09`) & `request_secret` (`NG-P3-F17`):** `request_secret` opens native masked input writing directly to OS keyring and returns only `SecretRef` handle. `secret_exec` injects credentials strictly at execution time via `0600` auto-cleaned temp files or stdin (never plain inherited env vars) with a strict env-override blocklist (`LD_PRELOAD`, `DYLD_*`, `NODE_OPTIONS`, `PYTHONPATH`, `BASH_ENV`, `PROMPT_COMMAND`, `IFS`), scrubs echoed secret values from stdout/stderr, and avoids CVE-2024-24576 / CVE-2024-27980 on Windows (never `shell: true`).
- **Terminal `SSH_ASKPASS` / `GIT_ASKPASS` (`NG-P2-F2`):** Tiny `askpass-helper` binary connects over `operator-ipc` with per-invocation nonce; focused Tauri window prompts passphrase and zeroizes buffer immediately after pipe write.
- **Pre-Install Skill Security Scanner (`NG-P4-10`):** Pure-Rust scanner in `crates/storage-core/src/skill.rs` (`MAX_FILES = 80`, `200 KiB/file`) outputting `SkillSecurityScanReport` + `SkillCapabilityProfile`. Blocks `CRITICAL` fail-closed unless owner signs scoped exception; offers 1-click Remediation Task.
- **Project Trust Gate (`NG-P4-11`):** Pure static dry-run parse of repo `.mcp.json`/hooks/settings (zero subprocess execution, zero env expansion, zero secret values returned). States: `UNTRUSTED | TRUSTED_READ_ONLY | TRUSTED_FULL`, keyed by `declared_manifest_digest`.
- **External Business Agent Send Invariant (`NG-P2-G3`):** Daemon never trusts a renderer-supplied `confirmed: true` boolean; requires native OS dialog / challenge-response token generated by `litecoworkd`.
- **Post-Quantum Hybrid Crypto (`NG-P4-12`, V2):** `X25519 + ML-KEM-768` key exchange and `Ed25519 + ML-DSA-65` dual signatures for Runtime Mesh pairing.

### 3.3 Diff, Review, Git Worktrees, Checkpoints & Governance
- **Per-Turn Git Checkpoints with External-Edit Safety (`NG-P3-F14`, `NG-P2-C4`):** Blake3+zstd snapshots in `FileBlobStore` + hidden refs `refs/litecowork/checkpoints/<task_id>/<seq>`. Computes `undoable: bool` by comparing current disk digest against `post_digest` — refuses destructive undo if user edited externally (offers 3-way diff).
- **Stacked Task-Chain Trial-Merge & Send-Back (`NG-P3-F13`):** Non-mutating `git merge-tree` conflict preflight returning structured `ConflictRegion[]` + ready-to-dispatch conflict-resolution prompt, plus `send-back` fix-up turn preserving the stacked worktree.
- **Worktree Lifecycle Hooks (`NG-P3-F15`):** Opt-in, trust-gated `.litecowork/worktree-hooks.json` (hash-approved per repo) streaming ordered `HookStep` progress.
- **Guided Change Tours (`NG-P4-01`, `NG-P3-F12`):** `tour_publish` payload capped at `256 KiB` JSON (`subject <= 120` chars, optional `context <= 100_000` chars stored in `FileBlobStore` and replayed on stop-level follow-up Q&A).
- **Semantic Diff (`NG-P2-C1`) & Line-Anchored Comments (`NG-P2-C2`):** Markdown, CSP-sandboxed HTML (`default-src 'none'`), flattened JSON-path table, and sanitized SVG/raster side-by-side diffs. Gutter comments stored in `review_annotations` and batched into one structured revision turn.
- **Pluggable External Review Engine (`NG-P2-C3`):** Rust `ReviewEngine` trait normalizing CLI reviewers (`clippy`, `eslint`, external review CLIs) into `ReviewFinding { severity, file, line_start, line_end, rule, message, patch_hint }`.
- **Architecture Fitness Engine (`NG-P4-18`), Flake Ratchet (`NG-P4-23`), Ceremonies (`NG-P4-22`) & AI-Readiness Scorer (`NG-P4-30`):** New `crates/domain-fitness` checking file budgets, long-file limits, forbidden layer imports, changed-file-to-test map, SARIF output. Paired red/green runs on identical tree digest tag `KNOWN_FLAKE`. Readiness scorer ranks top 3 `impact * effort_multiplier` quick wins with 1-click fix tasks.

### 3.4 Cost, Context, Quota, Telemetry & Evaluation
- **5-Channel Usage Ledger & Restart-Resilient Recovery (`NG-P1-08`, `NG-P3-F23`):** `turn_usage_ledger` tracks `input`, `output`, `cache_write`, `cache_read`, `reasoning` (informational, never double-priced). Lifetime spend computes `sum(closed_segment_peak) + open_segment_peak` whenever a provider counter resets across restart.
- **Live Budget Auto-Stop & Pre-Flight Guard (`NG-P1-09`, `NG-P3-F23`):** Single `BudgetGuard::check_pre_flight()` chokepoint in `turn_dispatch.rs` plus async `BudgetEnforcementObserver` parking exceeded tasks as `PAUSED` (`BUDGET_EXCEEDED`).
- **Pre-Run Cost Prediction (`NG-P4-19`) & Behavioral Drift (`NG-P4-20`):** `(low, median, high)` estimate from historical `(agent_binding, workspace, step_count)` buckets; tracks `predicted_vs_actual`. Rolling 14-day baselines per `AgentBinding` raise acknowledgeable drift alerts.
- **6-Dimension Post-Run Evaluator (`NG-P2-A2`) & 4-Layer Evals (`NG-P3-F22`):** Weighted deterministic score (`control 25%`, `latency 20%`, `tools 20%`, `tokens 15%`, `recovery 10%`, `delivery 10%`, pass threshold `70/100`) with machine-applyable recommendation actions (`append_instructions`, `upsert_gate`, `update_node`). Fit-matrix requires `>= 3` verified samples before influencing agent routing.
- **Multi-Account Quota Failover (`NG-P4-26`):** Ordered failover list per provider (`priority_index`); automatically spills to next healthy binding on `429`/quota exhaustion with audit log entry.
- **Live Phase Timing Waterfall (`NG-P1-26`):** Mounts `GET /v1/tasks/{id}/timeline` decomposing `StartToClose`, `Worked`, `Blocked`, and `NeedsInput` (using `null` rather than `0` for empty buckets).

### 3.5 Memory, Knowledge & Learning
- **Quiet-Window User-Speech-Only Memory Proposals (`NG-P1-19`):** Listens exclusively to user messages (filtering trivial `< 3` alphanum replies), `REVIEW_QUIET_MS = 180_000` or 8-message batch, extracts `<= 3` candidates via `HelperByoaTurn`. Tracks next 3 user messages within 6h after delegation for coworker feedback.
- **4-Phase Overnight "Dream" Consolidation (`NG-P4-04`, `NG-P1-20`):** Scheduled lock-protected pass with pre-run ZIP backup: *Orient → Signal → Consolidate → Prune & Index*. Deterministic watermark front-matter (`scope_anchor`, `summarised_until_turn_id`).
- **Multi-Tier Experience Memory, Navigator & Namespace ACLs (`NG-P3-F21`):** Zero-temp navigator actions (`expand_chunk | expand_session | get_raw_session`), strict `readableRoots` ACL filtering, hidden-subtree pruning across list/read/search.
- **Error-Learning KB (`NG-P4-21`):** 12 failure categories, `root_cause`, `options_considered`, `chosen_fix`, `prevention_steps`; searchable by agents via MCP after build/test failures.
- **Obsidian-Style Knowledge Graph & Bases (`NG-P4-05`) & Codebase Graph (`NG-P2-C5`):** 3-state admission gate (`WAIT | SKIP | PROCESS`), WikiLink graph + YAML front-matter table views, plus Rust `tree-sitter` workspace code graph exposed via MCP.
- **Ambient OS Mic-Owner Meeting Detector (`NG-P4-06`):** `MIC_DEBOUNCE_MS = 5_000`, `CALL_END_GRACE_MS = 1_000`, `MIC_SESSION_RESET_MS = 30_000`, `CALENDAR_MERGE_LEAD_MS = 15m`. Strictly consent-gated ("Take Notes?" toast; never auto-records).

### 3.6 Browser, Computer Use, Voice & Multimodal
- **1:1 Revocable Browser Tab Lending (`NG-P2-B1`, `NG-P4-13`):** Runtime-only `BiMap<TabId, ConversationId>` in `litecoworkd` (cleared on restart; sub-agents forbidden). Instant revoke drops CDP WebSocket and returns `ERR_TAB_LEND_REVOKED`.
- **Teach-to-Skill & Visual Page Annotation (`NG-P4-13`):** Records DOM steps into `demonstration_sessions`, auto-locking `type="password"` inputs as secret vars. Pin/box/arrow annotations bundle selector + screenshot into `ContextAttachment`.
- **Click-to-Pick Live Preview DOM Inspector (`NG-P2-B3`):** Opt-in local reverse proxy injecting Shadow DOM crosshair picker sending `{ url, cssSelector, role, textPreview, outerHtmlSnippet, viewport }`.
- **Masked AX-Tree Snapshot Diff (`NG-P3-F28`):** Masks URL query secrets & password values, outputs indented Playwright-style refs + `lineDiff` between consecutive snapshots.
- **Zero-FFmpeg Media Decoder (`NG-P3-F28`) & Local OCR (`NG-P2-E3`):** `OfflineAudioContext` 16 kHz mono PCM16 (`<= 1 MiB` chunks). Local `tesseract` / WinRT OCR (`8 MiB`, `12s`, `8,000`-char cap).
- **Local WASM+GGUF Neural TTS (`NG-P1-01`), Streaming PCM + Barge-In (`NG-P1-02`) & Procedural Chimes (`NG-P1-03`):** Hash-pinned opt-in 31M GGUF pack + 25 voices in Web Worker; 700ms barge-in debounce (`threshold: 0.08`); zero-asset WebAudio chimes (`[660, 880]` Hz done, `[880, 660, 880]` Hz needs-you).
- **Outbound Pre-Dispatch Media Downscaler (`NG-P2-D6a`):** Compresses/downscales new image attachments exceeding configured byte budget before dispatch (and offers OCR text substitute).
- **Chrome Cookie Snapshot Importer (`NG-P4-14`):** Read-only atomic profile copy, domain-scoped selection into isolated partition, one-click clear.

### 3.7 Multi-Agent Collaboration, Extensibility, Replay & Remote Access
- **Parallel Multi-Run Shootout + AI Solution Fusion (`NG-P3-F7`):** N isolated worktrees + read-only `FusionAttempt` merging strongest pieces with immutable provenance.
- **Working Groups (`NG-P3-F8`) & Structured Debate (`NG-P1-18`):** Streaming `heldSuffixLength` filter hides `[[...]]` protocol markers; `propose_debate` gates roster behind inline approval.
- **A2A Bus & Review Desk (`NG-P4-25`):** Mandatory `max_hop_depth` loop guard; cross-policy messages park in the Right Workbench Review Desk tab.
- **Session Replay Cassettes v7 (`NG-P4-24`):** `${WORKSPACE_ROOT}` / `${REPLAY_HOME}` portable projection, byte caps (`8 MiB` payload, `256 MiB` tape, `384 MiB` cassette), epoch-fenced replication.
- **MCP Apps Bridge `2026-01-26` (SEP-1865) & Pre-Warmed Sandbox (`NG-P3-F26`, `NG-P4-32e`, `NG-P1-23`):** Negotiated via `capabilities.extensions["io.modelcontextprotocol/ui"] = { mimeTypes: ["text/html;profile=mcp-app"] }` with `_meta.ui.resourceUri` (`ui://` scheme). Uses the spec's double-iframe sandbox proxy (`ui/notifications/sandbox-proxy-ready` -> `ui/notifications/sandbox-resource-ready` -> `ui/initialize` -> `ui/notifications/initialized` over JSON-RPC `postMessage`), enforcing declared `ui.csp` (`connectDomains`, `resourceDomains`, `frame-src 'none'` default, `base-uri 'self'` default, `object-src 'none'`), 60s single-use token, and `1.5 MB` SHA-256 cache. Strictly separated from LiteCowork's data-only `litecowork.ui.panel` micro-panels (zero arbitrary HTML).
- **Extensibility Primitives:** Uploadable capability-free `.wasm` webhook transformers (`NG-P1-33`), sandboxed Luau scripting VM (`NG-P4-32a`), pure-Rust bounded LaTeX typesetter (`NG-P4-32c`), stdio JS REPL (`NG-P4-32b`).
- **Additive Cross-CLI MCP Config Sync (`NG-P2-F1`):** Parses 6+ CLI dialects (including Devin `mcp_config.json`, OpenCode `opencode.json`, Codex `config.toml`), strictly additive writes, `.bak` backup, `0o600`/ACL restriction, line/col-only error redaction.
- **Remote & Mobile Access (`NG-P1-27`, `NG-P1-28`, `NG-P2-G1`, `NG-P3-F27`, `NG-P4-32f`):** Noise-encrypted relay tunnel with origin-isolated QR pairing; Tailscale Serve (never Funnel); optional Cargo-feature `iroh`/P-256 QUIC P2P; `GET /v1/needs-you/snapshot`; zero-external-app Office preview.

### 3.8 Unified P0–P2 Operational Capabilities (Relay, WatchTask, Autonomy & Terminal)
- **Cross-Provider Relay & Quota Failover (`RelayHandoffCapsule`, `NG-P4-26`):** Secret-redacted Rust handoff capsule with delta-turn replay (~25% target context budget), human-confirmed failover on `usageLimitExceeded`, and automatic `Parked { not_before }` resume. 100% BYOA-agnostic.
- **Prompt-Cache-Preserving `/btw` (`/side`) Thread:** Provider-Gated ephemeral read-only side-question thread (selection popover or Right Workbench Side tab) that preserves parent tool declarations so prompt caches stay hot while enforcing a read-only tool allowlist at execution time; degrades to a standard side-thread when unsupported.
- **Reactive Zero-Token `WatchTask` Polling:** Non-LLM `http` / `command` / `file` condition diffs run on a schedule in `litecoworkd` (with `consecutive_errors` backoff/circuit breaker) and wake an LLM session only when a real delta fires. 100% BYOA-agnostic.
- **OSC 7501 Structured PTY Status + Needs You Triage (`Ctrl+Tab`):** Streaming `ESC ] 7501 ; key=value ST` parser inside the Detached Rust PTY-Holder feeding the canonical Needs You priority selector (`plan_review > permission > choice > question`) with focus-aware notification suppression.
- **`QuotaPool` & `Model-Ladder` Escalation (`NG-P4-26`):** Unified `quota_pool_bindings` table supporting preemptive multi-account rotation at `>= 90%` quota and worker tier escalation (`cheap -> balanced -> best`) with `allow_once`-only worker approval ceilings.
- **Transparent MCP Apps Inline-View Gateway (`io.modelcontextprotocol/ui`, `NG-P3-F26`):** Bridges `io.modelcontextprotocol/ui` (`text/html;profile=mcp-app`) on stdio MCP servers through `mcp_bridge.rs` so compliant MCP App views render inside LiteCowork's double-iframe sandbox across any BYOA agent.
- **4-Level Autonomy Dial, Zero-LLM `Brief-on-Return` & Review-Gated Quiet Learning (`NG-P1-19`):** Explicit operator autonomy dial using the canonical enum (`observe`, `supervised`, `managed_auto_safe`, `bounded_autopilot` — strictly subordinate to `HardBoundary` and untrusted-content taint per §3.2), non-LLM summary of background activity upon operator return, and approval-gated rule/memory learning.
- **Windows Privacy Curtain (`WDA_EXCLUDEFROMCAPTURE`):** Native Win32 `SetWindowDisplayAffinity` window exclusion for screen-share / capture privacy, alongside Noise E2E hostile-relay tunnels, Investigation Graphs, and 4-layer agent evals.

---

## 4. Net-New Gateway MCP Tool Contracts (`mcp_bridge.rs`)

| MCP Tool Name | Risk / Approval | Core Request Schema | Core Response Schema |
|---|---|---|---|
| `litecowork.ui.panel` | Low (data-only, no CSS) | `{ task_id, panel_id, op: "open"\|"update"\|"close", view_type, tone, payload }` | `{ ok, panel_id }` |
| `litecowork.workbench.focus` | Read-only (no prompt) | `{ target_tab, relative_path?, line? }` | `{ focused: bool, reason?: "user_pinned" }` |
| `litecowork.artifacts.publish_change_tour` | Low (bounded 256 KiB) | `{ task_id, attempt_id, git_head_digest, subject, gist, cards[], context? }` | `{ tour_id, blob_digest }` |
| `litecowork.secrets.request_secret` | Interactive (no LLM echo) | `{ name, reason, allowed_purpose: "http"\|"env"\|"held", target_host? }` | `{ status: "saved"\|"denied", secret_ref_id? }` |
| `litecowork.capabilities.secret_exec` | Approval-gated | `{ secret_refs[], command, args[], cwd }` | `{ exit_code, redacted_stdout, redacted_stderr }` |
| `litecowork.cowork.get_budget_status` | Read-only | `{ task_id?, agent_binding_id? }` | `{ spend_usd, cap_usd, remaining_usd, state }` |
| `litecowork.conversation.read_prior_turns` | Read-only (15K/32K cap) | `{ source_conversation_id, offset, limit }` | `{ turns[], remaining_budget_chars }` |
| `litecowork.conversation.search_workspace_threads` | Read-only (8-call cap) | `{ query, limit? }` | `{ hits[] }` |
| `litecowork.coworkers.propose_debate` | Human approval gate | `{ topic, format, moderator_id, panelists[], context }` | `{ action: "start"\|"cancel", debate_id? }` |
| `litecowork.graph.query_neighbors` | Read-only | `{ symbol_or_path, depth? }` | `{ nodes[], edges[] }` |
| `litecowork.memory.navigate` | Read-only (ACL-scoped) | `{ action: "expand_chunk"\|"expand_session", id }` | `{ content, sufficient_hint? }` |
| `litecowork.memory.search_past_errors` | Read-only | `{ query, category?, limit? }` | `{ learnings[] }` |
| `litecowork.js_repl.eval` | Sandboxed (no fs/net) | `{ code, timeout_ms? }` | `{ result_json, truncated: bool }` |

---

## 5. Error Codes & Recovery Contracts (Additive)

- `ERR_TAB_LEND_REVOKED` (`409`) — User clicked Take Back or daemon restarted; drop CDP handle immediately, never retry automatically.
- `ERR_HARD_BOUNDARY_NO_SESSION_GRANT` (`403`) — Attempted to persist session-wide allow on a `HardBoundary` escalation.
- `ERR_SECRET_AAD_MISMATCH` (`403`) — Purpose or host mismatch on AES-256-GCM sealed secret envelope; audit and refuse.
- `ERR_LOOP_GUARD_ABORT` (`429`) — Layer-1 streak (`8`) or Layer-2 tool cap (`80`) tripped; cancel active turn, preserve checkpoint, surface `Needs You` summary.
- `ERR_BUDGET_EXCEEDED` (`402`) — Live pre-flight spend cap tripped; park task as `PAUSED` with raise-cap action.
- `ERR_EXTERNAL_EDIT_CONFLICT` (`409`) — Disk digest diverged from checkpoint `post_digest`; refuse destructive undo, open 3-way diff.
- `ERR_PROJECT_UNTRUSTED` (`403`) — Workspace contains unapproved MCP/hook manifest changes; open Trust Gate modal.
- `ERR_SKILL_CRITICAL_FINDING` (`422`) — Pre-install scanner detected critical risk; fail-closed unless explicit owner-signed exception exists.
- `ERR_A2A_DEPTH_EXCEEDED` (`429`) — Inter-agent hop count reached `max_hop_depth`; park in Review Desk.
- `ERR_HELPER_AGENT_UNCONFIGURED` (`503`) — Feature requires optional `helper_agent_profile`; render inline configuration link, never silently fail or fall back to paid key.
