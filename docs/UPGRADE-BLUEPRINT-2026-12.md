# LiteCowork Master Upgrade Blueprint & Contract Amendments (2026-12-06)

**Status:** `PROPOSED / TARGET AMENDMENT` — reconciled from the 2026-12-06 read-only live-tree audit of `LiteCowork`, the SupraOS 14-rival forensic teardown, the Unified Personal AI Operating Environment proposal, and the Complete Application UI Direction.
**Authority rule:** This document does **not** silently override locked V1 domain contracts (`ARCHITECTURE.md`, `PRODUCT.md`, `specs/001`–`012`). Items marked *Contract Amendment Required* require explicit owner ratification before implementation.

## 1. Canonical Terminology Preservation

Do not introduce duplicate domain owners when absorbing external proposals:
- **Mission** -> keep LiteCowork `Task` (`specs/005`, `specs/015`, `crates/domain-task`)
- **Assistant** -> keep LiteCowork `Coworker` (`specs/009`, `crates/domain-responsibility`)
- **Space** -> keep LiteCowork `Workspace` (`specs/003`, `crates/domain-workspace`)
- **Deliverable** -> keep LiteCowork `Artifact` (`specs/007`)
- **Decision Inbox** -> keep LiteCowork `Needs You` (`specs/011`, `NeedsYouWorkspace`)
- **Transaction Ledger** -> extend LiteCowork `Effect` (`crates/domain-effects`)

## 2. Live-Tree Baseline (2026-12-06)

- **Wired & verified in code:** `SCHEMA_VERSION = 40` wired (`v37` connections/`auth_attempts`, `v38` Effect-free read dispatch, `v39` Feature `003` `retrieval_receipts` + `context_attachments`, `v40` Feature `007` `artifact_export_receipts` + `Artifact` source Conversation columns); `204` OpenAPI-served / `4` local / `43` target-only routes across `247` OpenAPI operations; `21` spec packages (`001`–`020` + `023`); Wave 0–5 fixes (`TokenUser` Windows credential binding, read-only `litecoworkd status`, atomic `claim_approved_golden_write`, `trust.rs::PolicyEngine::core_v1()` wired into `connection_operator.rs`, `workbench_providers.rs` git Workspace confinement, `mcp_bridge.rs` OS-authenticated Operator IPC, restart-durable `RuntimeLocalFileWriteHandoffPark`, W3C CSP in `storage-core/src/skill.rs`, `AcpSubprocessHost` + `ChannelLineReader`, `POST /v1/artifacts` Markdown, Windows handle-relative no-reparse root scan + B-35 user-mode primitives, `conversation-model-picker.ts` composer pills, pinnable `More` grid in `NavigationDirectory.tsx`, Tauri v2 System Tray, packaged Windows MSI/NSIS smoke, **805/805** `pnpm test`, **142/142** `check-rendered-ui.mjs`, **149/149** Tauri tests, **42/42** `windows-local-security` tests).
- **Primary unwired / blocked seams (`0 / 16 QUALIFIED`):**
  1. `apps/litecoworkd/src/agents/provider_conformance.rs` blocks `CLAUDE_ACP` and `CODEX_ACP` (`production_dispatchable: false`) even though `agents/supervisor.rs:3209-3460` implements full ACP turn execution.
  2. `apps/litecoworkd/src/mcp_bridge.rs` still fails closed on mutating/unwired tools outside the 8 read-only IPC-wired tools.
  3. Remaining compiled-but-dead modules (`#[allow(dead_code)]`): `browser_consent.rs`, `browser_control_service.rs`, `environment_computer_use.rs`, and `agents/codex_app_server.rs`.
  4. Safe Task Path blockers: `submit_task_plan` returns `503`; Windows `prepare-isolation` returns `503` (`B-35` daemon wiring); Linux hardcodes `/usr/bin/true`; `Effect::Started` fails closed in `storage-sqlite`.
  5. UI & Ambient gaps: `App.tsx` defaults to `Conversations`; `HomePage` is a `"Save Task"` form; `ConversationsPage.tsx` hardcodes `nativeTokens: []` and filters agents to `OPENCODE` only; `src-tauri/Cargo.toml` still lacks global-shortcut and clipboard plugins.

## 3. Complete Application UI Direction Amendments (Wave 4 Target)

1. **Three-pane layout:** Collapsible left sidebar (`220–260px` <-> `52px` rail); flexible centered conversation (`760–900px` content max); resizable right universal tabbed Workspace (`360–720px` default, auto-hidden when no artifact/tool is active, hosting `Report / Artifact`, `Sources`, `Browser`, `Code / Diffs`, `Terminal`, `Computer`, `Activity`).
2. **Consumer-first Home screen:** Promote `Home` to top-level navigation (`"What shall we do today?"`, centered Auto-agent composer, 2x3 adaptive starter cards — Research, Create, Learn, Build, Get things done, Daily coworker — and unified mixed Recents).
3. **Dynamic capability-driven BYOA composer:** Expand the wired `conversation-model-picker.ts` and live `AgentControlDescriptor` into a nested `"Choose intelligence"` Agent->Model popover (`Auto` + connected native harnesses), `Ask / Delegate` toggle, multi-action `+` menu, `@` mentions, and `/` commands. Align `docs/AGENT-FABRIC.md` if Gemini CLI is admitted to the roster.
4. **Compact sidebar & 2x4 pinnable `More` grid:** Top-level `+ New chat`, `Search (Ctrl+K)` modal, `Home`, `Projects`, `Activity`, `Coworkers`, `Needs You` (with live open badge), `More` (2x4 pinnable grid: `Library`, `Automations`, `Discover`, `Connections`, `Dashboards`, `Devices`, `Usage`, `Developer Studio`), `PINNED`, `RECENTS`, and bottom Workspace/Settings footer.
5. **Attribution, Agent Relay & Ambient Shell:** Show agent avatar + model/role on replies; add `"Continue with another agent"` relay UX; replace `CoworkerSettings` split-form with visual Coworker cards; add `tauri-plugin-global-shortcut` and explain-selection overlay in `src-tauri/` alongside the landed Tauri v2 System Tray.

## 4. Adopted Next-Generation Subsystems (`021`–`027`, Promoted to V1 Release Scope — Owner-Adopted 2026-12-25)

| Candidate | Existing Crate / Spec Hook | Contract Amendment Required? | Reconciled Engineering Scope |
|---|---|---|---|
| **021 Hybrid Execution Continuity** | `BlobPurpose::Checkpoint`, `domain-environment`, `execution_leases` | Post-V1 (amends local-only V1 scope) | Portable `TaskCheckpoint` + `CheckpointStore` + exclusive `ExecutionLease` + explicit transfer policy (not arbitrary cross-OS live VM teleportation or LLM-only PII scrubbing). |
| **022 Typed Reversibility & Undo** | `crates/domain-effects`, `local-environment-staging` | Additive to `005` / `domain-effects` | Add `ReversibilityClass::{ReadOnly, Atomic, Compensatable, Conditional, Irreversible, Unknown}`, `COMPENSATING`/`COMPENSATED` states, CoW pre-image snapshots, and Shadow Dry-Run previews. |
| **024 Deterministic Workflow Compiler** | `demonstration_sessions`, `skill_proposals`, `domain-responsibility` | **Yes** — amends V1 "no in-Core workflow graph" exclusion | Add `crates/domain-workflow` typed DAG IR compiling approved demonstrations/Tasks into deterministic zero-LLM replay Routines with bounded LLM exception healing. |
| **025 Living Artifacts & Publishing** | `domain-presentation`, `specs/007`, `INTERACTIVE-ARTIFACT-RUNTIME.md` | **Yes** — unfreezes `PREVIEW_ONLY` (`B-40`) | Isolate executable Living Artifacts in dedicated OS WebView; bind source lineage, refresh policies, atomic code+DB rollback, and "Fork & Run" share links. |
| **026 Optional Direct-Model / Local SLM / Managed** | `agents/matchmaker.rs`, `rag_local_model_operator.rs` | **Yes** — extends strict BYOA-only V1 exclusion | Preserve BYOA as first-class while adding optional Direct Model (BYOK), Local SLM (triage/search), and Managed Intelligence engine classes behind `AgentAdapter`. |
| **027 Selective Sync, CRDTs & Omnichannel** | `sqlite-v1.sql` `domain_events` & `replication_*` tables | Post-V1 | CRDTs strictly for collaborative documents/Workspaces; exclusive leases for Tasks; transactional ledgers for Effects/Approvals/Usage; WebSocket/AG-UI + WebRTC Voice-Compute Bridge for Mobile/Web/Slack/Teams/WhatsApp. |
| **Hardened Zero-Trust Policy Plane** | `trust.rs`, `windows-local-security`, `linux-process-scope` | Aligns with `TRUST.md` / `B-35` | Wire `trust.rs` into all mutations; unify `CapabilityLease`; add deferred-DNS proxy + surrogate credential vault behind platform-specific OS backends (Win AppContainer+WFP, Linux bwrap+cgroup+seccomp, macOS `VZVirtualMachine`). |

## 5. Master Execution Waves (Waves 3 -> 7)

- **Wave 3 (Immediate V1 Qualification — remaining):** Flip `CLAUDE_ACP`/`CODEX_ACP` conformance after live capture; wire `submit_task_plan`, real Linux Bubblewrap workload (remove `/usr/bin/true`), `Effect::Started`, and Windows `B-35` daemon `prepare-isolation`; qualify `E2E-01`..`E2E-08`. (Completed 2026-12-06: `check-rendered-ui.mjs` 142/142, `sqlite-v39.sql` + `v40` wired, `mcp_bridge.rs` read-only IPC, `RuntimeLocalFileWriteHandoffPark` disk persistence, `trust.rs` wired into `connection_operator.rs`, `workbench_providers.rs` confinement, Windows handle-relative no-reparse scan, `storage-core/src/skill.rs` W3C CSP.)
- **Wave 4 (Consumer-First UI & Ambient Shell — remaining):** Refactor `App.tsx`; complete §3 UI Direction (consumer Home promotion, nested BYOA composer popover, universal right Workspace, Agent Relay, `src-tauri` global hotkey and explain-selection overlay). (Completed 2026-12-06: collapsible rail, `conversation-model-picker.ts` pills, 2x3 starter cards, visual Coworker cards, pinnable `More` grid, Tauri v2 System Tray.)
- **Wave 5 (2026 Competitive Parity & LiteSPM — remaining):** Un-defer Feature `013` LiteSPM MCP stdio bridge (reconcile `A-77`); add lazy Meta-Tool discovery (`023`); mount managed Chromium CDP + WebMCP + Computer Observation (`008` rev 1.1); wire `018` Usage/Cost meter + hard budget caps, `014` search/delete, `016` A2UI ingress (`A-85`), `017` UI Backup, and `020` Quiet Learning. (Completed 2026-12-06: client-side Migration Importer, Candidate `021` `TaskCheckpoint`, Candidate `022` `ReversibilityClass`.)
- **Wave 6 (Strict-Superset Differentiation):** Ship Candidates `021`, `022`, `024`, `025`, `015` Task Control + Parallel Multi-Model Shootouts, and deferred-DNS + surrogate credential vault.
- **Wave 7 (Platform Scale & Broad Market):** Ship Candidates `026`, `027`, and Signed Verified LiteSPM Skill Marketplace.


## December 12 review — proposed checks

Use the [engineering crosswalk](UPGRADE-CROSSWALK-2026-12.md) for stage dependencies, research IDs and draft designs. Existing candidate numbers and the master plan retain their meanings.


## December 12 implementation mapping

Use [the V1 execution sequence](V1-EXECUTION-BLUEPRINT.md) for current order and [design inputs](V1-DESIGN-INPUTS.md) for EXT-21 through EXT-30. EXT identifiers are research labels. They do not create new feature packages or overwrite 021, 022 and 024-027.

## December 18 Codebase-Grounded Audit & V1 Provider Trio Update

- **Verified live-tree baseline (2026-12-18):** `SCHEMA_VERSION = 45` wired (`docs/schemas/sqlite-v1.sql`..`v45.sql`), ~400K LOC Rust across 15 crates + `apps/litecoworkd` (`159,119` LOC, 140 files) + `apps/litecowork-ui/src-tauri` (`20,791` LOC) and `70,414` LOC TypeScript/React across 270 files; **0** `TODO`/`FIXME`/`STUB` comments and **0** production `unimplemented!()` macros in `crates/` (all 19 in `lead_failover_service.rs` are `#[cfg(test)]` mocks); **141/141** frontend `invoke()` calls match registered Tauri commands (`7` unused Rust commands remain in `generate_handler![]`).
- **Verified P0 codebase blockers before V1 release:**
  1. `apps/litecoworkd/src/agents/auth_service.rs` (`UnqualifiedLauncher`, `ExternalHandoff`/`DeviceCode` -> `Err(BeginError::Unsupported)`) blocks live sign-in for every provider.
  2. `apps/litecoworkd/src/agents/provider_conformance.rs` marks only `opencode` (`2.0.26`/`2.0.28`/`2.0.32`) `production_dispatchable: true` (with `auth`/`os_build`/`continuation` still `Unproven`); `codex_app_server.rs` (`1,487` LOC) is still `#![allow(dead_code)]` and unmapped; `devin` has `0` references.
  3. `apps/litecoworkd/src/agents/supervisor.rs:2060` binds `_stop_rx` unused inside `dispatch_attempt_execution_turn`.
  4. `crates/storage-sqlite/src/conversations.rs:5321` runs application-level `backfill_conversation_search_index`; `crates/storage-sqlite/src/backup.rs` still omits `auth_attempts` (`W0-01`); `crates/storage-sqlite/src/lib.rs` lacks `refuse_newer_schema()`.
  5. `apps/litecoworkd/src/` has `0` `std::panic::set_hook` registrations (while `crates/` contains `969` non-test `.unwrap()` calls) and `0` `CREATE_SUSPENDED` / `STARTUPINFOEXW` child-spawn paths; 10 monolith files exceed `3,500` LOC (led by `storage-sqlite/src/lib.rs` at `27,010` LOC, `operator-api.ts` at `15,467` LOC, `operator.rs` at `10,982` LOC, `supervisor.rs` at `6,973` LOC, `src-tauri/src/lib.rs` at `6,869` LOC, `App.tsx` at `4,051` LOC).
- **V1 First-Release Provider Focus:** Ship V1 qualified on **Devin CLI (`devin acp`)**, **OpenCode (`opencode serve` / `opencode acp`)**, and **OpenAI Codex CLI (`codex app-server`)** — see [AGENT-FABRIC.md](AGENT-FABRIC.md) and [V1-EXECUTION-BLUEPRINT.md](V1-EXECUTION-BLUEPRINT.md).
- **BYOA Next-Gen Design Package:** Full HLD/LLD, draft SQLite `v46+` DDL (31 draft sections, additive over `sqlite-v45.sql`), domain events, UI/motion specs, and the 5 deferred/removed BYOA-friction dispositions live in [BYOA-NEXT-GEN-FEATURES-DESIGN.md](BYOA-NEXT-GEN-FEATURES-DESIGN.md), [BYOA-NEXT-GEN-UI-AND-MOTION.md](BYOA-NEXT-GEN-UI-AND-MOTION.md), [sqlite-v46-byoa-next-gen.sql](schemas/drafts/sqlite-v46-byoa-next-gen.sql), and [byoa-next-gen-events.md](schemas/drafts/byoa-next-gen-events.md). Direct external reference pointers live exclusively in [REFERENCE-IMPLEMENTATIONS.md](REFERENCE-IMPLEMENTATIONS.md) and the local gitignored reference map.

## December 24, 2026 Live-Tree Milestone & Five-Repo Architectural Synthesis

- **Verified live-tree baseline (`2026-12-24`, `DESKTOP-SARV`):**
  - `main` clean at commit `b9b6a93` (`0` dirty files); verified NSIS installer `LiteCowork_0.1.0_x64-setup.exe` (`15,208,207` bytes, `v1_packaging_check.py` `8/8` PASS) silently installed and verified.
  - **Desktop Performance Budgets (Windows PASS):** `196.79 MB` 60-second quiescent idle shell (`<= 300 MB` budget), `33.503 ms` p95 input-to-paint with `0` lost inputs across `1,000` CDP streaming keystrokes (`<= 50 ms` budget), soak & `10k` turns / `100k` files scale PASS.
  - **Live Provider Verification:** `codex exec -m gpt-5.6-luna` PASS; live ACP v1 probes verified across `agy acp` (6/6), `codex-acp` (6/6), and `opencode acp` (6/6).
  - **Remaining External-Only Holds:** `B-43` Windows Authenticode EV/OV signing credentials, `B-28` native bare-metal Linux `x86_64` qualification (`bwrap` + `systemd` + `.deb`; WSL2 excluded), and interactive OpenCode/Devin/30-trial startup matrix.
- **Five-Repository Deep-Code Synthesis (`2026-12-24`, `18,292` first-party files / `4.75M` 1P LOC + `1.07M` vendor LOC audited across `AionUi`, `Archon`, `atlas`, `eigent`, and `T3 Code` — see [REFERENCE-IMPLEMENTATIONS.md](REFERENCE-IMPLEMENTATIONS.md)):**
  - **Adopted into V2 Design Specs & Draft `v46+` Contracts (100% BYOA-Compatible):**
    1. **Runtime & Recovery:** `SleepWatch` wall-vs-monotonic drift detection (`NG-P1-35`, `ADR-0027`), unified `decideStart` admission precedence queue (`NG-P2-A6`), `OrchestrationCommandReceipts` idempotent replay (`NG-P2-A7`), `webhook_dedupe_receipts` (`NG-P2-A8`), native OS trigger scheduler installers (`NG-P2-A9`), and two-phase workspace publication (`write_epoch` / `receipt_cursor` / `workspace_publication_temporaries`, `NG-P3-F14b`).
    2. **Security & Policy Hardening:** 6-layer idempotent redact-on-write (`Entropy`, `VendorRule`, `ProviderToken`, `CredentialedUri`, `ConnectionString`, `CredentialValue` + `RedactionCounts`, `NG-P1-11`, `ADR-0029`), `all()`-target `ALLOW` smuggling guard + policy control-plane hard denies + explicit auto-review allowlist (`NG-P2-A3`, `ADR-0029`), boot-popped one-process local control capability (`NG-P2-A10`), 1Password/OS-keychain `secretRequest` zero-leak injection (`NG-P3-F17`), and CI subprocess chokepoint `spawn_audit` (`NG-P4-18`).
    3. **BYOA Orchestration & Embedded MCP:** Lazy thread lineage (`ContextTransfer` unifying `fork | provider_handoff | merge_back | subagent_spawn | subagent_result`) + `ProviderThreadCoverage` (`delta_since_target_last_seen` vs `full_thread_summary`, `ADR-0028`), multi-tenant loopback embedded MCP server (`/mcp`, `/ui`, `/code`, `/org` + `mcp-bridge` stdio shim, `NG-P3-F26b`, `ADR-0027`), headless `--json` CLI with deterministic exit code `3` (`waiting_for_human`, `NG-P2-F6`), and single-table operator surface codegen (`NG-P4-33`).
    4. **Memory & UI Polish:** Hybrid BM25 + local `usearch`/MiniLM memory with automated code-citation staleness checker & `>=2`-repo global promotion (`NG-P4-04b`), 7-tier `source_trust` reconciliation (`NG-P1-19b`), `CLAUDE.md` <-> `AGENTS.md` instruction sync (`NG-P2-F1b`), persistent-mount 3-column tab layout (`display: contents`/`none`), Container-vs-View purity contract, and compact `332x292` always-on-top approval bubble.
  - **Explicit Non-Adoption Boundaries (Rejected Anti-Patterns):**
    - Do **not** fork/vendor a 1M-LOC native engine into the desktop workspace (preserve LiteCowork's lean BYOA CLI/ACP boundary).
    - Do **not** collapse `litecoworkd` into an in-process Tauri backend (keep the standalone daemon for headless Automations, CLI, and crash isolation).
    - Do **not** centralize SQLite persistence into a monolithic single-lock file (keep modular Rust `storage-sqlite` crates).
    - Do **not** ship stubbed CSRF tokens or plaintext CLI token files readable by agent terminals.
    - Do **not** vendor source from repositories with unresolved license discrepancies (`eigent` MIT vs Apache-2.0; `atlas` `CONTEXT.md` MIT vs root `LICENSE` Apache-2.0) without explicit legal clearance.
