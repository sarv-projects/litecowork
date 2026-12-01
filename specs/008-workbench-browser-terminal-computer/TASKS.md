# Tasks - Workbench Browser Terminal and Computer

> **Revision 1.1 scope revision (2026-11-12): IN_REVIEW / TARGET.** The user explicitly requested whole-laptop Computer observation and immediate manual takeover, rejecting the earlier browser-only substitution. Revision 1.0 owner acceptance (2026-11-09) and B-32 deferral below are historical authority for that revision; they are not acceptance of this extension. Implementation remains unchanged and Computer remains UNAVAILABLE. The revised owner design is [Computer observation and control LLD](../../docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md). No new provider, transport, route or qualification is approved by this documentation pass.

**Feature:** 008 | **Status:** IN_REVIEW (revision 1.1); revision 1.0 ACCEPTED/LOCKED - implementation authorized; tasks not started unless marked.
**Spec revision:** 1.1 IN_REVIEW (1.0 historical baseline) | **Release target:** V1 (release matrix rows: Windows x64 + OpenCode v2.0.32 first; Linux x64 second)

## Historical baseline (2026-11-11; superseded)

Verified in source on 2026-11-11:

- **Superseded 2026-11-27 source snapshot:** an early T30 edit described a 24% / 300–400 px utility drawer. That sizing was wrong for the requested right-side work surface and is superseded by the current T30 target and code below. Do not use this snapshot as current UI evidence.
- Activity now has a launcher/tab and its own status-only empty state; Computer use is shown as status-only UNAVAILABLE with no action control.
- `apps/litecoworkd/src/browser_consent.rs` (`create_managed_profile`, `is_default_chrome_user_data_directory`, `decide_existing_chrome_attach`, `authorize_observation`) and `apps/litecoworkd/src/browser_control_service.rs` (`admit_action`, `request_takeover`, `return_to_agent`, `BrowserControlLease`, `BrowserControlError`) are pure policy code compiled under `#[allow(dead_code)]` in `apps/litecoworkd/src/main.rs`; only their unit tests call them.
- `apps/litecoworkd/src/environment_computer_use.rs` `probe_computer_provider()` never reports READY; every capture/input request is refused; also `#[allow(dead_code)]`.
- `crates/windows-local-security/src/lib.rs` has `spawn_kill_on_drop_job`, `ContainedChild::kill_tree` and `wait_for_job_quiescence` (process lifetime only). No `openpty`, `CreatePseudoConsole`, TerminalSessionService, terminal route or Tauri terminal bridge exists. `apps/litecoworkd/src/environment_isolation.rs` probes for bubblewrap but is not wired to Task admission.
- `apps/litecowork-ui/src/artifacts/text-version-diff-model.ts` `lineDiff` is a bounded LCS used by Artifact comparison, not by the Workbench.
- `docs/schemas/served-route-inventory.json` has no BrowserSession, TerminalSession, Activity, Diff or Computer route; `takeEnvironmentControl`/`returnEnvironmentControl` are target-only.

Gaps: every provider, store, route, bridge and real view listed in SPEC §7.2; the Activity view; real Diffs; per-row terminal availability; Computer UNAVAILABLE surface.

The preceding baseline predates the 2026-11-11 handoff changes and is retained for provenance. At the 2026-11-12 checkout, Workbench Activity and Computer remain truthful status-only surfaces, Terminal reports platform blockers, Browser is still an empty embedded-page preview, and Review has no real VCS diff. The managed-browser observation viewport and takeover described in the UI contract are TARGET only. No browser, terminal or computer provider journey is implemented or qualified; use the package task statuses and `docs/IMPLEMENTATION-STATUS.md` for current evidence.

## 008-T01 - Promote accepted Workbench contracts into owner docs and schemas

- **Status:** NOT STARTED
- **Depends on:** NONE
- **Cross-package prerequisites:** Feature 005 Environment admission contract (the terminal binds to its admitted Environment identity); Feature 003 ResourceRevision identity (Diff sources).
- **Owner:** Desktop shell, Browser provider, Environments, Trust (contract owners)
- **Allowed paths:** `docs/CHROME-BROWSER-LLD.md`, `docs/V1-INTEGRATED-TERMINAL-LLD.md`, `docs/ENVIRONMENTS.md`, `docs/EVENTS.md`, `docs/schemas/operator-api.openapi.yaml`, `docs/schemas/domain-event.schema.json`, `docs/schemas/error-codes.schema.json`, `docs/schemas/sqlite-v42.sql` (new, allocated in docs/LITECOWORK-BUILD-TASKS.md; v29 is already taken by Feature 001), `apps/litecowork-ui/src/generated/` (regenerated `operator-api.ts` via `pnpm --dir apps/litecowork-ui run api:generate`), this package
- **Contract:** SPEC §5 (B-22, B-23, B-32), §7.2, §15; AC-002, AC-004, AC-005, AC-009, AC-013, AC-014
- **Change intent:** In one reviewed change, promote: pinned Chromium channel/version and managed-profile policy; BrowserSession, BrowserControlLease, ChromeAttachConsent epoch and BrowserActionReceipt operations; TerminalSession create/attach/input/resize/stop, ShellProfile discovery, `CommandReceipt` and `QuiescenceReceipt`; Workbench Activity read and RevisionDiff read; events (`environment.control.lease.changed.v1` promoted from target, plus terminal session/receipt events); error codes mapping `BrowserControlError` reason codes and `TerminalError`; one immutable SQLite migration for the session/lease/receipt tables. Each operationId is marked target-only in the route inventory until its handler lands.
- **Acceptance:**
  - [ ] OpenAPI, event schema, error-code schema and migration validate and match the owner LLD prose field for field.
  - [ ] No payload carries a raw CDP endpoint, PTY handle, OS process handle, profile path or environment value (redaction review).
  - [ ] Generated TypeScript types regenerate cleanly (`api:check` passes).
  - [ ] `scripts/audit_served_routes.py` still reports the new operations as target-only.
- **Command:** `python3 .specify/scripts/validate_feature_package.py` and `pnpm --dir apps/litecowork-ui run api:check` and `python3 scripts/audit_served_routes.py`
- **Evidence:** owner-doc diff and schema validation output recorded in CURRENT-RUN.md; register row for B-22/B-23 promotion.
- **Stop:** stop if any promoted field conflicts with an owner doc or a second schema authority would be created.

## 008-T02 - Finish Workbench truthfulness: Activity fallthrough, Computer UNAVAILABLE, per-row reasons

- **Status:** PARTIAL (2026-11-11 CODE: Activity has an explicit status-only empty state and tab branch; Computer use is status-only; TerminalPane names the distinct Windows/Linux Environment blocker. Focused Workbench tests passed 11/11, `pnpm exec tsc --noEmit` passed, and `pnpm run build` passed after confirming generated API output matches the schema. Full UI suite now passes **633/633** (`node --experimental-transform-types --test --test-concurrency=1 --test-reporter=tap "tests/*.test.ts" "tests/*.test.mjs"`) after correcting stale Workspace/Runtime selectors and warming Vite's production harness module before browser startup. Static accessibility checks cover notice names/focusability, Activity order and the existing narrow-pane Escape handler; no axe browser audit was run. Still open: a rendered accessibility audit.)
- **Depends on:** NONE
- **Cross-package prerequisites:** NONE
- **Owner:** Desktop UI
- **Allowed paths:** `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`, `apps/litecowork-ui/src/workbench/workbench-panel.css`, `apps/litecowork-ui/tests/workbench-truthfulness.test.mjs`
- **Contract:** SPEC §4, §5 B-32, §15; contracts/ui-behavior.md state table; AC-001, AC-011, AC-016
- **Change intent:** Add an explicit `ActivityPane` that renders an empty-state "No recorded activity source is served by this build" until T14, so `activeTab === "activity"` never renders `ReviewPane`. Add a `ComputerStatusNotice` (status text only, no button) stating Computer use is not available in V1. Give `TerminalPane` a `platform` prop so the Windows reason names the missing Windows Environment provider and the Linux reason names the missing admitted Environment. Keep every `UnavailableNotice` a `role="status"` region reachable by keyboard.
- **Acceptance:**
  - [ ] Rendering with `activeTab="activity"` shows the Activity empty state, not Review (AC-011).
  - [ ] Computer appears only as status text; no element with a Computer action role exists (AC-016).
  - [ ] Existing `FABRICATED_PROCESS_CLAIMS` assertions still pass; the iframe is never labelled Chrome (AC-001).
  - [ ] Axe-style checks: each notice has an accessible name, focus order follows the launcher, Escape closes the narrow-window Workbench (AC-011).
- **Command:** `pnpm --dir apps/litecowork-ui test` and `pnpm --dir apps/litecowork-ui run build`
- **Evidence:** test names in `workbench-truthfulness.test.mjs` (filter to be added by this task: `activity tab renders its own empty state`, `computer is status-only`); IMPLEMENTATION-STATUS.md Workbench row.
- **Stop:** stop if a change would add any control whose owner operation is not served.

## 008-T03 - Browser session, lease and receipt storage with CAS and idempotency

- **Status:** NOT STARTED
- **Depends on:** T01
- **Cross-package prerequisites:** NONE
- **Owner:** Storage, Browser provider
- **Allowed paths:** `crates/storage-core/src/browser_session.rs` (new), `crates/storage-core/src/lib.rs`, `crates/storage-sqlite/src/browser_sessions.rs` (new), `crates/storage-sqlite/src/lib.rs`, `crates/storage-sqlite/src/migrations/` (the T01 migration), `crates/storage-sqlite/tests/`
- **Contract:** SPEC §7, §11; DATA-MODEL; CHROME-BROWSER-LLD target data; AC-002, AC-004
- **Change intent:** Add a typed port `BrowserSessionStore` with `create_session`, `record_consent`, `transfer_control` (compare-and-swap on `expected_epoch` and `expected_session_version`), `record_action_receipt` (states REJECTED/ADMITTED/IN_PROGRESS/APPLIED/AMBIGUOUS/BLOCKED) and `mark_incarnation_lost`. Every write is one SQLite IMMEDIATE transaction with event and idempotency receipt; no network or process call inside.
- **Acceptance:**
  - [ ] Consent row commits before any ADMITTED receipt for the same epoch (AC-002).
  - [ ] Stale epoch, stale session version, foreign Workspace and wrong principal fail with no partial write (AC-004).
  - [ ] Same idempotency key and payload returns the original receipt; same key with a different payload fails.
  - [ ] Two concurrent `transfer_control` calls on one epoch: exactly one wins.
  - [ ] Crash between statements (fault injection) leaves no half-applied epoch.
- **Command:** `cargo test -p storage-sqlite --locked browser_session_store` (filter to be added by this task)
- **Evidence:** test output in CURRENT-RUN.md.
- **Stop:** stop if the schema needs a field not promoted in T01.

## 008-T04 - Managed Chromium provider with isolated profile (B-22)

- **Status:** NOT STARTED
- **Reference (DeepSeek Harness, MIT, pinned `fcc0ad46`, no code copied yet):** upstream [deepseek-ai/deepseek-harness](https://github.com/deepseek-ai/deepseek-harness/tree/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159), reuse map [DEEPSEEK-HARNESS-REUSE-MAP-2026-11.md](../../docs/DEEPSEEK-HARNESS-REUSE-MAP-2026-11.md).
  - **P-45 Default-deny webview and session permissions, including the main one, plus a guest network filter.** Class: **ADAPT**. Upstream permalinks: [src/browser-guests.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/browser-guests.ts), [src/microphone-permissions.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/microphone-permissions.ts), [src/policy-test-auth.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/policy-test-auth.ts). Study: [desktop study](../../docs/DEEPSEEK-HARNESS-DESKTOP-DEEP-DIVE-2026-11.md) Sections 9 and 14 (row P-45). Why: Upstream shows a counter-example (the shell main session grants non-media permissions). Tauri has no equivalent default grant; keep it that way and add a test that notification, clipboard-read and geolocation requests are denied. The CSP audit already exists in `scripts/v1_csp_audit.py`. Reuse: Pattern only, reimplement. No upstream code or text is copied or imported (AGENTS.md section 7; upstream is Electron and TypeScript, LiteCowork is Tauri, Rust and React).
- **Depends on:** T01
- **Cross-package prerequisites:** NONE (browser does not need a Task Environment; Runtime process supervision from Feature 011 lifecycle applies)
- **Owner:** Browser provider, Security
- **Allowed paths:** `apps/litecoworkd/src/browser_provider.rs` (new), `apps/litecoworkd/src/browser_consent.rs`, `apps/litecoworkd/src/main.rs`, `apps/litecoworkd/Cargo.toml`, `crates/windows-local-security/src/lib.rs` (process-lifetime Job Object reuse only)
- **Contract:** SPEC §5 B-22, §10; CHROME-BROWSER-LLD; docs/REFERENCE-IMPLEMENTATIONS.md REF-BROWSER-HARNESS adapter rules; AC-008
- **Change intent:** Launch the pinned Chromium only with `--user-data-dir` from `browser_consent::create_managed_profile` and refuse any path where `is_default_chrome_user_data_directory` is true. Bind CDP to a private pipe or loopback port known only to the provider; never scan for ambient CDP endpoints (no equivalent of browser-harness `get_ws_url()`), never import cookies/history/login, never forward generic CDP (no equivalent of `handle()`); expose only an allowlisted typed method set (navigate, screenshot, DOM/accessibility snapshot, click, type, scroll). On Windows, wrap the process with `spawn_kill_on_drop_job` for lifetime only. Remove `#[allow(dead_code)]` from `browser_consent` once used.
- **Acceptance:**
  - [ ] Launch with a default-profile path is refused with a typed error (AC-008).
  - [ ] No code path enumerates `default_chrome_user_data_directories()` for attach; test asserts no CDP discovery call.
  - [ ] Password/payment/CAPTCHA/MFA regions classified by `classify_sensitive_region` reject agent input (AC-008).
  - [ ] Provider crash is observed and reported as provider loss within a bounded deadline.
  - [ ] Pinned Chromium version mismatch reports NEEDS_SETUP, not READY.
- **Command:** `cargo test -p litecoworkd --locked browser_provider` (filter to be added by this task)
- **Evidence:** test output plus a profile-directory listing showing only the managed marker, recorded in CURRENT-RUN.md.
- **Stop:** stop if the pinned Chromium distribution or its license is not recorded in RESEARCH.md.

## 008-T05 - BrowserSessionService, Operator routes and Tauri bridge

- **Status:** NOT STARTED
- **Depends on:** T03, T04
- **Cross-package prerequisites:** Feature 011 authenticated IPC gate (principal from transport only).
- **Owner:** Browser provider, Trust, Operator, Desktop shell
- **Allowed paths:** `apps/litecoworkd/src/browser_session_operator.rs` (new), `apps/litecoworkd/src/browser_control_service.rs`, `apps/litecoworkd/src/operator.rs` (route mount only), `apps/litecoworkd/src/main.rs`, `apps/litecowork-ui/src-tauri/src/browser_session_bridge.rs` (new), `apps/litecowork-ui/src-tauri/src/lib.rs` (handler registration), `docs/schemas/served-route-inventory.json` (regenerated)
- **Contract:** SPEC §6 actor sequence, §7; CHROME-BROWSER-LLD; AC-002, AC-003, AC-004
- **Change intent:** Compose `browser_control_service::admit_action`, `request_takeover` and `return_to_agent` with the T03 store and T04 provider. Order: authenticate, authorize Workspace scope, CAS the epoch, commit receipt, then dispatch to the provider, then reconcile. Mount the T01 operationIds. Add Tauri commands that forward to the Operator over the authenticated IPC client; the WebView never supplies a principal. Remove `#[allow(dead_code)]` from `browser_control_service`.
- **Acceptance:**
  - [ ] Agent action without a recorded consent epoch is rejected before provider dispatch (AC-002).
  - [ ] Takeover advances the epoch atomically and discards queued agent input; a queued input submitted after takeover is rejected (AC-003).
  - [ ] An agent handle from epoch n is rejected after the epoch moves to n+1 (AC-004).
  - [ ] Return requires explicit confirmation and a fresh observation before the agent may act.
  - [ ] Unauthenticated or wrong-Workspace caller is denied with the promoted error code.
- **Command:** `cargo test -p litecoworkd --locked browser_epoch` (filter to be added by this task) and `cargo test -p litecowork-ui --locked browser_session_bridge` (filter to be added by this task)
- **Evidence:** test output; served-route inventory diff.
- **Stop:** stop if any route accepts a client-supplied actor as authority.

## 008-T06 - Browser Workbench view with consent, take control and return

Historical revision 1.0 browser-only scope below; revision 1.1 adds actual laptop Computer via T22-T27.

- **Status:** NOT STARTED
- **Reference (DeepSeek Harness, MIT, pinned `fcc0ad46`, no code copied yet):** upstream [deepseek-ai/deepseek-harness](https://github.com/deepseek-ai/deepseek-harness/tree/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159), reuse map [DEEPSEEK-HARNESS-REUSE-MAP-2026-11.md](../../docs/DEEPSEEK-HARNESS-REUSE-MAP-2026-11.md).
  - **P-45 Default-deny webview and session permissions, including the main one, plus a guest network filter.** Class: **ADAPT**. Upstream permalinks: [src/browser-guests.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/browser-guests.ts), [src/microphone-permissions.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/microphone-permissions.ts), [src/policy-test-auth.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/policy-test-auth.ts). Study: [desktop study](../../docs/DEEPSEEK-HARNESS-DESKTOP-DEEP-DIVE-2026-11.md) Sections 9 and 14 (row P-45). Why: Upstream shows a counter-example (the shell main session grants non-media permissions). Tauri has no equivalent default grant; keep it that way and add a test that notification, clipboard-read and geolocation requests are denied. The CSP audit already exists in `scripts/v1_csp_audit.py`. Reuse: Pattern only, reimplement. No upstream code or text is copied or imported (AGENTS.md section 7; upstream is Electron and TypeScript, LiteCowork is Tauri, Rust and React).
- **Depends on:** T02, T05
- **Cross-package prerequisites:** NONE
- **Owner:** Desktop UI
- **Allowed paths:** `apps/litecowork-ui/src/workbench/BrowserPane.tsx` (new), `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`, `apps/litecowork-ui/src/workbench/browser-session-api.ts` (new), `apps/litecowork-ui/src/workbench/workbench-panel.css`, `apps/litecowork-ui/tests/workbench-browser-session.test.mjs` (new)
- **Contract:** contracts/ui-behavior.md state table; CHROME-BROWSER-LLD UI; AC-001, AC-003, AC-011
- **Change intent:** Render the provider-backed browser view (LIVE_INTERACTIVE or OBSERVATION_FRAMES) separately from the existing "Embedded page preview" iframe, which keeps its label and gains no agent badge. For the accepted observation mode, show only the managed browser tab viewport as ephemeral frames with bounded latest-frame backpressure and stale-frame labeling; never describe it as laptop/desktop sharing. Show mode, engine/version, control owner and epoch. Consent dialog before the first agent action. While a live lease is AGENT-owned, show a persistent, non-modal **Take over** banner. Its UI reports USER control only after the provider confirms the new epoch and old-epoch inputs are fenced; reconcile dispatched actions before showing a settled result. This browser takeover does not stop Conversation generation or a Task. Feature 012 Conversation Take control remains a separate cancel/quiescence action. Return is a separate confirmation and starts from a fresh observation. States: starting, NEEDS_SETUP, UNAVAILABLE, OFFLINE, provider error with repair, consent denied, stale epoch.
- **Acceptance:**
  - [ ] With no provider, the view shows UNAVAILABLE and never the word Chrome (AC-001).
  - [ ] Take control disables agent input only after the Operator confirms the new epoch (AC-003).
  - [ ] Browser takeover is visible only for an AGENT-owned live browser lease and does not imply that Conversation generation or a Task stopped (Feature 012 Take control is distinct).
  - [ ] No whole-desktop/laptop capture control is shown under accepted B-32; without a served browser provider, show status only.
  - [ ] All controls have accessible names; status changes are announced through a live region (AC-011).
  - [ ] Closing the pane does not close the browser session or stop a Task.
- **Command:** `pnpm --dir apps/litecowork-ui test` and `pnpm --dir apps/litecowork-ui run build`
- **Evidence:** test names in `workbench-browser-session.test.mjs`; UI ledger row.
- **Stop:** stop if the view would render controls before the T05 route is served.

## 008-T07 - Browser failure and recovery: provider loss, restart, races, replay

- **Status:** NOT STARTED
- **Depends on:** T05
- **Cross-package prerequisites:** Feature 011 Runtime incarnation and drain contract.
- **Owner:** Browser provider, Runtime
- **Allowed paths:** `apps/litecoworkd/src/browser_session_operator.rs`, `apps/litecoworkd/src/browser_provider.rs`, `apps/litecoworkd/src/runtime.rs` (startup reconcile hook only), `apps/litecoworkd/tests/` (new browser recovery tests)
- **Contract:** SPEC §11, §12; contracts/errors-recovery.md; AC-003, AC-007, AC-017
- **Change intent:** On provider loss mark the epoch LOST/RECOVERING and every in-flight receipt AMBIGUOUS; add `reconcile_browser_action` that compares a fresh observation and never resubmits a form. At startup, call `mark_incarnation_lost` for sessions of the previous incarnation and reject their handles. Takeover racing an in-flight input waits for drain or cancels it before the epoch increments.
- **Acceptance:**
  - [ ] Killing Chromium mid-action yields AMBIGUOUS, not APPLIED; retry is refused until reconciled (AC-007).
  - [ ] After daemon restart, a handle from the old incarnation is rejected (AC-017).
  - [ ] Takeover during an in-flight click: the click is either drained with a receipt or cancelled; never applied after the epoch change (AC-003).
  - [ ] Duplicate action replay with the same idempotency key returns the original receipt.
  - [ ] A matching URL after restart is not treated as success of a pre-crash write.
- **Command:** `cargo test -p litecoworkd --locked browser_recovery` (filter to be added by this task)
- **Evidence:** fault-injection test output in CURRENT-RUN.md.
- **Stop:** stop if any recovery path retries a consequential action before reconciliation.

## 008-T08 - Terminal session and ordered receipt storage

- **Status:** NOT STARTED
- **Depends on:** T01
- **Cross-package prerequisites:** NONE
- **Owner:** Storage, Environments
- **Allowed paths:** `crates/storage-core/src/terminal_session.rs` (new), `crates/storage-core/src/lib.rs`, `crates/storage-sqlite/src/terminal_sessions.rs` (new), `crates/storage-sqlite/src/lib.rs`, `crates/storage-sqlite/tests/`
- **Contract:** SPEC §7.2 `CommandReceipt`, `QuiescenceReceipt`; V1-INTEGRATED-TERMINAL-LLD; AC-009, AC-010
- **Change intent:** Add `TerminalSessionStore` with `open_session` (bound to `environment_id`, shell profile identity, `owner_kind` USER_MANUAL/TASK_ATTEMPT), `append_command_receipt` (monotonic `order`, persisted before publication), `record_quiescence` (QUIESCENT/LOST/UNKNOWN) and `mark_incarnation_lost`. Raw terminal bytes are not stored in replicated events.
- **Acceptance:**
  - [ ] `order` is strictly increasing per session; a duplicate order is rejected (AC-009).
  - [ ] A timeout receipt stores `exit_code = -1` and `timed_out = true`; no receipt can store exit 0 without an observed exit (AC-009).
  - [ ] Session for a foreign or non-admitted Environment is rejected.
  - [ ] Concurrent appends from two writers keep a gap-free order.
  - [ ] STOPPING without a quiescence observation stays STOPPING/UNKNOWN (AC-010).
- **Command:** `cargo test -p storage-sqlite --locked terminal_session_store` (filter to be added by this task)
- **Evidence:** test output in CURRENT-RUN.md.
- **Stop:** stop if receipts could be published before commit.

## 008-T09 - Safe shell discovery and Linux PTY under an admitted bubblewrap Environment

- **Status:** BLOCKED (needs an admitted Linux bubblewrap Environment from Feature 005, owner Environments)
- **DEFERRED/BLOCKED note:** Why: needs an admitted Linux bubblewrap Environment from Feature 005. Unblocks when: Feature 005 Linux Environment admission. Test later at: native Linux desktop with bubblewrap installed.
- **Depends on:** T08
- **Cross-package prerequisites:** Feature 005 Linux bubblewrap Environment admission and attestation task; Feature 005 B-17 qualification.
- **Owner:** Environments, Security
- **Allowed paths:** `apps/litecoworkd/src/terminal_pty_linux.rs` (new), `apps/litecoworkd/src/shell_profiles.rs` (new), `apps/litecoworkd/Cargo.toml` (add the `rustix` `pty` feature), `crates/linux-process-scope/src/`
- **Contract:** SPEC §5 B-23 rider; V1-INTEGRATED-TERMINAL-LLD discovery and PTY protocol; ENVIRONMENTS; AC-005, AC-006
- **Change intent:** `detect_shell_profiles()` resolves executables and runs only a bounded `--version` probe with an empty environment; never sources rc files, never reads env secrets. `spawn_in_environment(env, profile)` opens a PTY via `rustix::pty` and spawns exactly one process tree inside the admitted bubblewrap Environment with exact argv, cwd inside an authorized root (no silent fallback to home) and an allowlisted environment, placing it in a `linux-process-scope` cgroup for lifetime. Returns a containment receipt naming the Environment attestation.
- **Acceptance:**
  - [ ] Discovery with a booby-trapped `.bashrc` performs no write and spawns no shell (AC-006).
  - [ ] Each tab gets one process tree in its own Environment; two Environments never share a tree (AC-005).
  - [ ] Unauthorized cwd is rejected; no fallback to `$HOME`.
  - [ ] Spawn without an admitted Environment returns `EnvironmentNotAdmitted`.
- **Command:** `cargo test -p litecoworkd --locked terminal_environment_bind` (filter to be added by this task) and `cargo test -p linux-process-scope --locked`
- **Evidence:** Linux x64 test output with Environment attestation id, CURRENT-RUN.md.
- **Stop:** stop if the Environment is not attested ENFORCED for the current Runtime incarnation.

## 008-T10 - TerminalSessionService, Operator routes, stream bridge and backpressure

- **Status:** NOT STARTED
- **Depends on:** T08, T09
- **Cross-package prerequisites:** Feature 011 authenticated IPC gate.
- **Owner:** Environments, Operator, Desktop shell
- **Allowed paths:** `apps/litecoworkd/src/terminal_session_operator.rs` (new), `apps/litecoworkd/src/operator.rs` (route mount only), `apps/litecowork-ui/src-tauri/src/terminal_session_bridge.rs` (new), `apps/litecowork-ui/src-tauri/src/lib.rs` (handler registration), `docs/schemas/served-route-inventory.json` (regenerated)
- **Contract:** SPEC §7.2 `TerminalSessionService`; V1-INTEGRATED-TERMINAL-LLD stream protocol; AC-009, AC-012
- **Change intent:** Implement `open`, `write_stdin`, `resize`, `stop` and `attach(cursor)`. Output goes into a bounded ring buffer per session; the stream bridge delivers frames with a cursor so reattach resumes without respawn. When a consumer lags, drop to a resync marker rather than block the PTY reader or the Operator. Command receipts use the OpenHands doctrine: ordered, persisted before publication, timeout as `exit_code = -1`.
- **Acceptance:**
  - [ ] A command that exceeds its deadline yields a timeout receipt, never a fabricated success (AC-009).
  - [ ] 50 MiB of output on one tab leaves another tab and Operator readiness responsive within the IPC handler bound (AC-012).
  - [ ] Reattach from a cursor returns the missing frames or an explicit gap marker.
  - [ ] Unauthenticated caller and wrong Workspace are denied.
- **Command:** `cargo test -p litecoworkd --locked terminal_session_service` (filter to be added by this task) and `cargo test -p litecowork-ui --locked terminal_session_bridge` (filter to be added by this task)
- **Evidence:** throughput test numbers and receipt test output in CURRENT-RUN.md.
- **Stop:** stop if the PTY reader can block on a slow UI consumer.

## 008-T11 - Terminal Workbench view with per-row availability

- **Status:** NOT STARTED
- **Depends on:** T02, T10
- **Cross-package prerequisites:** NONE
- **Owner:** Desktop UI
- **Allowed paths:** `apps/litecowork-ui/src/workbench/TerminalSessionPane.tsx` (new), `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`, `apps/litecowork-ui/src/workbench/terminal-session-api.ts` (new), `apps/litecowork-ui/package.json` (terminal emulator dependency, pinned), `apps/litecowork-ui/tests/workbench-terminal-session.test.mjs` (new)
- **Contract:** contracts/ui-behavior.md state table; V1-INTEGRATED-TERMINAL-LLD UI; AC-011, AC-015
- **Change intent:** On the Linux row, render the real session: shell profile/version, Environment id, process state (STARTING/ACTIVE/EXITED/RECONNECTING/LOST/DETACHED/STOPPING), separate Close view and Stop process controls, exit status only from receipts. On the Windows row keep `TerminalPane` UNAVAILABLE with the Feature 005 B-35 reason until T12. The pane is lazy-loaded so the unavailable path loads no terminal emulator code.
- **Acceptance:**
  - [ ] Windows build renders UNAVAILABLE naming the Windows Environment provider and issues no terminal command (AC-015).
  - [ ] Linux build without an admitted Environment renders UNAVAILABLE with that reason (AC-015).
  - [ ] Shell without integration shows exit status NONE, never a guess.
  - [ ] Keyboard focus can enter and leave the terminal (documented escape key) and all controls have names (AC-011).
- **Command:** `pnpm --dir apps/litecowork-ui test` and `pnpm --dir apps/litecowork-ui run build`
- **Evidence:** test names in `workbench-terminal-session.test.mjs`; UI ledger row.
- **Stop:** stop if a Windows build could reach a spawn path.

## 008-T12 - Windows ConPTY provider under a qualified Windows Environment

- **Status:** BLOCKED (Feature 005 blocker B-35, Windows Environment provider, PROPOSED, owner Environments/Security)
- **DEFERRED/BLOCKED note:** Why: needs a qualified Windows Environment (B-35, Feature 005 task T17). Unblocks when: 005-T17 done. Test later at: the owner's Windows laptop (ConPTY).
- **Depends on:** T10
- **Cross-package prerequisites:** Feature 005 B-35 Windows Environment provider task (AppContainer + restricted token + Job Object + WFP egress, all ENFORCED and attested).
- **Owner:** Environments, Security
- **Allowed paths:** `apps/litecoworkd/src/terminal_pty_windows.rs` (new), `crates/windows-local-security/src/lib.rs`, `crates/windows-local-security/Cargo.toml`
- **Contract:** SPEC §5 B-23 rider; V1-INTEGRATED-TERMINAL-LLD; AC-005, AC-015
- **Change intent:** Add `CreatePseudoConsole`-based spawn in `windows-local-security` that launches the shell inside the B-35 AppContainer/restricted token and the existing `spawn_kill_on_drop_job` Job Object, returning `kill_tree` and `wait_for_job_quiescence` evidence. The Windows `TerminalPane` becomes available only when the B-35 attestation is present for the current incarnation.
- **Acceptance:**
  - [ ] Without a B-35 attestation the Windows terminal stays UNAVAILABLE (AC-015).
  - [ ] With attestation, one ConPTY process tree per tab inside its Environment (AC-005).
  - [ ] No document or UI copy calls the Job Object a sandbox.
- **Command:** `cargo test -p windows-local-security --locked conpty` (filter to be added by this task) on native Windows x64
- **Evidence:** native Windows test output (not WSL2) in CURRENT-RUN.md.
- **Stop:** stop if any dimension of the B-35 attestation is not ENFORCED.

## 008-T13 - Terminal failure and recovery: stop, close, crash, restart, races

- **Status:** NOT STARTED
- **Depends on:** T10
- **Cross-package prerequisites:** Feature 011 Runtime drain and stop/quiescence gate.
- **Owner:** Environments, Runtime
- **Allowed paths:** `apps/litecoworkd/src/terminal_session_operator.rs`, `apps/litecoworkd/src/terminal_pty_linux.rs`, `apps/litecoworkd/src/runtime.rs` (startup reconcile hook only), `apps/litecoworkd/tests/` (new terminal recovery tests)
- **Contract:** SPEC §11, §12; contracts/errors-recovery.md; AC-010, AC-017
- **Change intent:** Stop sends graceful termination then escalates, waits for process-tree quiescence and commits QUIESCENT; if quiescence cannot be observed, commits UNKNOWN. UI close is detach only. At startup, prior-incarnation sessions become LOST and their cursors are rejected. A Stop that races spawn is recorded and applied when the process exists.
- **Acceptance:**
  - [ ] Explicit Stop yields QUIESCENT with the tree empty; a stuck child yields UNKNOWN, never "exited" (AC-010).
  - [ ] Closing the view leaves the process running and reattach works (AC-010).
  - [ ] Daemon kill -9 then restart: session shows LOST and old cursor is rejected (AC-017).
  - [ ] Stop racing spawn never leaves an orphan process.
  - [ ] Runtime drain stops terminal admission before DRAINING.
- **Command:** `cargo test -p litecoworkd --locked terminal_recovery` (filter to be added by this task)
- **Evidence:** close/stop/crash evidence matrix in CURRENT-RUN.md.
- **Stop:** stop if any path reports continuation without a surviving process.

## 008-T14 - Workbench Activity view from committed records

- **Status:** NOT STARTED
- **Depends on:** T01, T02
- **Cross-package prerequisites:** Feature 001 committed Conversation events; Feature 005 Task/Attempt events (Task-bound Activity only).
- **Owner:** Desktop UI, Operator
- **Allowed paths:** `apps/litecoworkd/src/workbench_activity_operator.rs` (new), `apps/litecoworkd/src/operator.rs` (route mount only), `apps/litecowork-ui/src-tauri/src/workbench_activity_bridge.rs` (new), `apps/litecowork-ui/src-tauri/src/lib.rs`, `apps/litecowork-ui/src/workbench/ActivityPane.tsx` (new), `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`, `apps/litecowork-ui/tests/workbench-activity.test.mjs` (new)
- **Contract:** SPEC §15 AC-013; V1-UI-SCREEN-CONTRACT Activity row; EVENTS
- **Change intent:** A read-only paged projection `WorkbenchActivityItem` over committed domain events and receipts for the bound Conversation or Task (Workspace-scoped, cursor-paged), including browser and terminal receipts once T05/T10 exist. Add the Activity pill and launcher row. Provider reports carry assurance REPORTED; nothing is synthesized.
- **Acceptance:**
  - [ ] With no events, the view shows "No recorded activity yet" (AC-013).
  - [ ] Each row links to a committed `source_event_id`; a test fails if an item lacks one (AC-013).
  - [ ] Cross-Workspace events never appear (denial test).
  - [ ] Stale cursor after restart reloads from the start, no duplicates.
- **Command:** `cargo test -p litecoworkd --locked workbench_activity` (filter to be added by this task) and `pnpm --dir apps/litecowork-ui test`
- **Evidence:** test output; UI ledger row.
- **Stop:** stop if the projection would need a new write path or table.

## 008-T15 - Exact-revision and VCS Diffs

- **Status:** NOT STARTED (an unrelated bounded LCS `lineDiff` exists in `apps/litecowork-ui/src/artifacts/text-version-diff-model.ts` for Artifact comparison)
- **Depends on:** T01, T02
- **Cross-package prerequisites:** Feature 003 ResourceRevision content read; Feature 005 Attempt output change set (VCS diffs of Task edits); Feature 007 Artifact revision identity.
- **Owner:** Desktop UI, Resource store
- **Allowed paths:** `apps/litecoworkd/src/revision_diff_operator.rs` (new), `apps/litecoworkd/src/operator.rs` (route mount only), `apps/litecoworkd/Cargo.toml` (diff crate, license recorded), `apps/litecowork-ui/src-tauri/src/revision_diff_bridge.rs` (new), `apps/litecowork-ui/src-tauri/src/lib.rs`, `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx` (`ReviewPane`), `apps/litecowork-ui/tests/workbench-revision-diff.test.mjs` (new)
- **Contract:** SPEC §15 AC-014; §7.2 `RevisionDiffRequest`
- **Change intent:** Daemon computes a bounded line diff between two exact sources (`ResourceRevision` with sha256 verified, or a VCS commit pair from a Task Attempt worktree) using a Myers/histogram algorithm, returning rows, true counts and both identities. Over-bound, binary, missing or uncommitted sources return typed states. `ReviewPane` renders the result and keeps its empty state when no change set is selected.
- **Acceptance:**
  - [ ] Equal revisions show "No changes" with zero counts (AC-014).
  - [ ] Counts match an independent reference diff on a fixture set (AC-014).
  - [ ] Digest mismatch, binary input and over-bound input return typed states, never partial counts (AC-014).
  - [ ] Foreign-Workspace revision is denied.
- **Command:** `cargo test -p litecoworkd --locked revision_diff` (filter to be added by this task) and `pnpm --dir apps/litecowork-ui test`
- **Evidence:** fixture comparison output; UI ledger row.
- **Stop:** stop if a diff could be produced from document text without exact revision identity.

## 008-T16 - Cross-layer traces for every Workbench user operation

- **Status:** NOT STARTED
- **Depends on:** T06, T11, T13, T14, T15
- **Cross-package prerequisites:** NONE
- **Owner:** Desktop UI, Operator, Environments, Browser provider
- **Allowed paths:** this package (`contracts/ui-behavior.md`, `WIRING.yaml`), `docs/SEMANTIC-SERVED-UI-MAP.md`
- **Contract:** AGENTS.md §4; SPEC §6
- **Change intent:** Record the AGENTS.md §4 trace (control -> UI command -> Tauri command -> operationId -> authorization -> service -> transaction/fence -> event/receipt -> projection -> restart -> evidence) for: start browser session, consent, agent action, take control, return, open terminal, input, resize, stop, close view, view Activity, view Diff, and the Computer status.
- **Acceptance:**
  - [ ] Every listed operation has a complete trace with real symbol names.
  - [ ] No trace has a UI control without a served route or a route without a UI path.
- **Command:** `python3 .specify/scripts/validate_feature_package.py`
- **Evidence:** trace table in contracts/ui-behavior.md.
- **Stop:** stop if any trace link names a symbol that does not exist in source.

## 008-T17 - Qualify E2E-08 on each release-matrix row

- **Status:** NOT STARTED
- **Depends on:** T16
- **Cross-package prerequisites:** Feature 019 release qualification matrix and packaged build; Feature 001 qualified Conversation route on the Windows row.
- **Owner:** QA, Desktop shell, Product (owner USER evidence)
- **Allowed paths:** `apps/litecowork-ui/tests/browser/` (packaged E2E scripts), `scripts/v1_platform_matrix.py` (row entries only)
- **Contract:** docs/ACCEPTANCE-AND-E2E-PLAN.md E2E-08; SPEC §13 rows; AC-001 through AC-017
- **Change intent:** Run the packaged desktop E2E-08 journey (browser/terminal Workbench, takeover/return, cancel) on Windows x64 (browser qualified; terminal and Computer verified UNAVAILABLE) and Linux x64 (browser and terminal qualified; Computer UNAVAILABLE). Include denial (consent refused, stale epoch), provider crash, daemon restart, duplicate replay and Stop races.
- **Acceptance:**
  - [ ] CODE, SYSTEM and owner USER evidence recorded per row with exact build, OS, Chromium version and shell profile.
  - [ ] Stale handle cannot act after takeover and after restart on both rows (AC-004, AC-017).
  - [ ] Windows row shows Terminal UNAVAILABLE and Computer UNAVAILABLE (AC-015, AC-016).
  - [ ] No WSL2 run is counted.
- **Command:** `pnpm --dir apps/litecowork-ui run test:browser` and `python3 scripts/v1_platform_matrix.py`
- **Evidence:** evidence bundle path per row in CURRENT-RUN.md and docs/IMPLEMENTATION-STATUS.md.
- **Stop:** stop if any row lacks owner USER evidence or any denial/recovery case fails.

## 008-T18 - Documentation sync

- **Status:** NOT STARTED
- **Depends on:** T17
- **Cross-package prerequisites:** NONE
- **Owner:** Documentation owner (orchestrator)
- **Allowed paths:** `docs/IMPLEMENTATION-STATUS.md`, `docs/schemas/served-route-inventory.json`, `docs/SEMANTIC-SERVED-UI-MAP.md`, `docs/V1-UI-SCREEN-CONTRACT.md` (Workbench current-state paragraph), `docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md`, this package
- **Contract:** AGENTS.md §1 and §4
- **Change intent:** Regenerate the served-route inventory, update IMPLEMENTATION-STATUS Workbench rows with exact evidence levels per row, replace the stale Workbench paragraph in V1-UI-SCREEN-CONTRACT, close register rows A-08, A-09, A-10 and A-30 obligations that are met, and refresh SPEC §4 and RESEARCH findings.
- **Acceptance:**
  - [ ] Route inventory matches mounted routes.
  - [ ] No document still describes fabricated terminal output as current.
- **Command:** `python3 scripts/audit_served_routes.py` and `python3 .specify/scripts/validate_feature_package.py`
- **Evidence:** documentation diff.
- **Stop:** stop if a status claim exceeds recorded evidence.

## 008-T19 - Remove allow-same-origin from the Browser preview iframe and add a guard test (P-06)

- **Status:** PARTIAL (2026-11-19 CODE: removed `allow-same-origin`; focused Workbench truthfulness suite passes 12/12, including the iframe sandbox regression. Full UI/package and packaged desktop evidence remain open.) - added by owner approval on 2026-11-09 (docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md). Folds proposed task P-06 from docs/UI-RENDERING-SETTINGS-ARCHITECTURE-AUDIT-2026-11.md section 9 (finding U-02) into this LOCKED package. On 2026-11-19, the product owner delegated implementation sequencing: close this existing renderer boundary before the unfinished provider-backed T06. This is a narrow pre-provider correction; it does not reduce or replace the managed Browser V1 capability.
- **Depends on:** NONE (the vulnerable preview and its test exist before T06; the safety correction does not mount or authorize a Browser provider)
- **Cross-package prerequisites:** NONE
- **Owner:** Desktop shell, Security.
- **Allowed paths:** `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`, `apps/litecowork-ui/tests/workbench-truthfulness.test.mjs` (or new guard test), adjacent tests, this task's sequencing/evidence row, `specs/008-workbench-browser-terminal-computer/README.md`, `specs/008-workbench-browser-terminal-computer/PLAN.md`, `CURRENT-RUN.md`, `docs/IMPLEMENTATION-STATUS.md`, and `docs/audit/EXTERNAL-AI-AUDIT-DISPOSITION-2026-11-19.md`.
- **Contract:** SPEC §12, §8; AC-018; CHROME-BROWSER-LLD; register A-51.
- **Change intent:** remove `allow-same-origin` from the Browser preview iframe `sandbox` attribute (or remove the embedded preview entirely), so `allow-scripts` can never combine with `allow-same-origin` and defeat the iframe sandbox, and add a guard test that fails if any iframe in the source carries both `allow-scripts` and `allow-same-origin`. No remote frame renders in a packaged build (the CSP blocks it); this closes the exposure before any future CSP change.
- **Acceptance:**
  - [x] No iframe in the source combines `allow-scripts` with `allow-same-origin` (AC-018).
  - [x] A guard test in the workbench-truthfulness suite fails if that attribute pair reappears (AC-018).
  - [ ] The Browser preview still renders an allowed URL or shows its honest unavailable notice; no model markup executes.
- **Command:** `node --test tests/workbench-truthfulness.test.mjs` from `apps/litecowork-ui` (focused result); `pnpm --dir apps/litecowork-ui test` (full package gate still required).
- **Evidence:** 2026-11-19 focused guard output: 12 passed, 0 failed. On 2026-11-26, `node --experimental-transform-types --test --test-concurrency=1 tests/workbench-truthfulness.test.mjs` on Node 24.21.0 passed **12/12** in 64,128 ms after the static SSR test moved to Vite's exported module-runner transport with a test-local 120-second timeout and early cleanup. This is UI test harness CODE only. Full package and packaged desktop preview behavior remain unverified.
- **Stop:** removing the attribute breaks the only working preview; remove the preview instead and record the decision.

## 008-T20 - Git worktree view, VCS diff and user-invoked GitHub PR ops (P-13)

- **Status:** NOT STARTED - added by owner approval on 2026-11-09. Folds proposed task P-13 from docs/REFERENCE-SYNTHESIS-AND-V1-FEATURE-ALIGNMENT-2026-11.md section 8 into this LOCKED package.
- **Depends on:** T15
- **Cross-package prerequisites:** Feature 006 Golden Connection capability so GitHub PR operations run behind a brokered Connection (user-invoked only).
- **Owner:** Desktop shell, Environments, Connections.
- **Allowed paths:** `apps/litecoworkd/src/`, `apps/litecowork-ui/src/workbench/`, `specs/008-workbench-browser-terminal-computer/contracts/ui-behavior.md`, adjacent tests.
- **Contract:** SPEC §12; AC-014, AC-019; register A-51; Feature 006 Connection broker.
- **Change intent:** add a Git worktree view and a changed-file and aggregate diff computed from the real VCS (reusing the exact-revision diff path from task T15), plus user-invoked GitHub pull-request operations that run only behind a Feature 006 brokered Connection. PR operations are always an explicit user action; no agent self-approves or auto-opens a PR, and tokens or arbitrary URLs never reach an agent.
- **Acceptance:**
  - [ ] The worktree view lists changed files and shows a changed-file and aggregate diff from the real VCS with true added/removed counts (AC-019).
  - [ ] GitHub PR operations run only through a Feature 006 brokered Connection and only on explicit user action (AC-019).
  - [ ] Negative: a missing, binary or over-bound source shows a typed unavailable state, not an inferred diff (AC-014).
- **Command:** `python3 .specify/scripts/validate_feature_package.py` and `pnpm --dir apps/litecowork-ui test`
- **Evidence:** diff and PR-op test output; contracts/ui-behavior.md rows in Completion evidence.
- **Stop:** an agent could open or approve a PR without the user; keep PR ops user-invoked only.

## 008-T21 - Package VERIFIED for V1

- **Status:** NOT STARTED
- **Depends on:** T01-T20
- **Cross-package prerequisites:** Feature 005 B-35 resolution for the Windows terminal, or an owner-recorded V1 release decision that ships Windows with Terminal UNAVAILABLE.
- **Owner:** Product (repository owner), Desktop shell, Environments
- **Allowed paths:** this package
- **Contract:** docs/SPECIFICATION-STANDARD.md lifecycle; SPEC §15 all AC IDs
- **Change intent:** Assemble the evidence bundle, move SPEC and WIRING status ACCEPTED/LOCKED -> IMPLEMENTING (when T03 starts) -> VERIFIED, and obtain owner sign-off.
- **Acceptance:**
  - [ ] Every AC from AC-001 to AC-019 has recorded CODE/SYSTEM/USER evidence on its declared row.
  - [ ] Owner sign-off recorded with date and revision.
- **Command:** `python3 .specify/scripts/validate_feature_package.py`
- **Evidence:** evidence bundle index in CURRENT-RUN.md; IMPLEMENTATION-STATUS.md row.
- **Stop:** stop if T12 is still BLOCKED and the owner has not recorded the Windows-terminal-UNAVAILABLE release decision.

## Implementation language and optimization notes

- Keep all process, PTY, browser-CDP, diff and receipt logic in Rust (`litecoworkd`, `windows-local-security`, `linux-process-scope`). TypeScript renders only.
- Diffs: move Workbench diff computation to the daemon (T15). The UI `lineDiff` builds a full O(n x m) LCS table on the WebView thread; a Rust Myers/histogram diff is O((n+m)D) and keeps untrusted bytes out of the renderer. Keep `lineDiff` for small Artifact comparisons.
- PTY: use `rustix` `pty` (Linux) and `windows-sys` ConPTY inside `windows-local-security` instead of adding `portable-pty`, so containment receipts come from one crate.
- Browser: implement the allowlisted CDP client in Rust on the existing `tokio` runtime; do not bundle the Python browser-harness for V1.
- UI: split `WorkbenchPanel.tsx` per view and lazy-load Browser and Terminal panes (T06, T11) to reduce the 1.05 MB bundle on the unavailable path.
- Terminal output: bounded ring buffer and cursor in Rust (T10); the UI never holds unbounded scrollback.

## Dependency order

T01 and T02 start first (T02 needs nothing). T19 is a pre-provider renderer safety correction: the product owner delegated moving it ahead of T06 on 2026-11-19 because the unsafe iframe already exists and the sandbox-token fix neither serves nor authorizes Browser actions. Browser lane: T01 -> T03, T04 -> T05 -> T06 (also after T02), T07. Terminal lane: T01 -> T08 -> T09 (blocked on Feature 005 Linux Environment) -> T10 -> T11 (also after T02), T13; T10 -> T12 (blocked on Feature 005 B-35). Activity: T01, T02 -> T14. Diffs: T01, T02 -> T15. Close-out: T06, T11, T13, T14, T15 -> T16 -> T17 -> T18. Owner-approved additions: T19 (pre-provider iframe guard, P-06; resequenced by product-owner direction); T15 -> T20 (worktree/VCS diff and GitHub PR ops, P-13). T18, T19, T20 -> T21 (VERIFIED depends on all).

## Cross-package dependencies

| This task | Other package task | Reason |
|---|---|---|
| T01 | Feature 005 Environment admission contract | Terminal binds to the admitted Environment identity |
| T01, T15 | Feature 003 ResourceRevision content read | Diff sources are exact ResourceRevisions |
| T05, T10 | Feature 011 authenticated IPC gate | Principal comes from the transport only |
| T07, T13 | Feature 011 Runtime drain and stop/quiescence gate | Restart and drain fencing |
| T09 | Feature 005 Linux bubblewrap Environment admission | B-23 requires an admitted Environment; B-17 Linux first |
| T12 | Feature 005 B-35 Windows Environment provider | Windows terminal stays UNAVAILABLE until then |
| T14 | Feature 001 committed events; Feature 005 Task events | Activity sources |
| T15 | Feature 005 Attempt change set; Feature 007 Artifact revisions | VCS and Artifact diffs |
| T17 | Feature 019 release matrix and packaged build; Feature 001 qualified route | Packaged E2E-08 per row |

Cross-package task numbers are named by package and outcome because those packages' TASKS.md are being renumbered in the same release-planning change.

## DeepSeek Harness proposals (PROPOSED, owner review required)

Status: PROPOSED. None of the items below is an accepted task. They come from the DeepSeek Harness studies ([desktop deep-dive](../../docs/DEEPSEEK-HARNESS-DESKTOP-DEEP-DIVE-2026-11.md) register A-63, proposals P-31 to P-46; [plugin deep-dive](../../docs/DEEPSEEK-HARNESS-PLUGIN-ARCHITECTURE-DEEP-DIVE-2026-11.md) register A-58). Owner review is required before any item becomes a numbered task in this package. They are labelled `PROP-Pnn` so they do not collide with the stable task IDs that `.specify/scripts/validate_feature_package.py` checks. On acceptance: assign the next free task ID in this file, copy the upstream permalink, class and reuse statement into the task, and update the [reuse map](../../docs/DEEPSEEK-HARNESS-REUSE-MAP-2026-11.md). Upstream pin `fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159` (MIT, Copyright (c) 2026 DeepSeek). No upstream code is imported (AGENTS.md section 7).

### Proposals owned elsewhere that touch this package (pointer only)

- **PROP-P45 (P-45) Default-deny webview and session permissions, including the main one, plus a guest network filter** [PROPOSED, not accepted, owner review required]: row owned by package 019; class **ADAPT**; would touch here: T06 of package 019; T04 and T06 of package 008. Upstream permalinks: [src/browser-guests.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/browser-guests.ts), [src/microphone-permissions.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/microphone-permissions.ts), [src/policy-test-auth.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/policy-test-auth.ts). Study: [desktop study](../../docs/DEEPSEEK-HARNESS-DESKTOP-DEEP-DIVE-2026-11.md) Sections 9 and 14 (row P-45). Reuse: Pattern only, reimplement. No upstream code or text is copied or imported (AGENTS.md section 7; upstream is Electron and TypeScript, LiteCowork is Tauri, Rust and React).


## Completion evidence

For each task record in CURRENT-RUN.md and the matching docs/IMPLEMENTATION-STATUS.md row: task ID, git revision, exact command, pass/fail result with test names, OS and build (Windows x64 or Linux x64; never WSL2), harness and version where relevant (OpenCode v2.0.32), Chromium version and shell profile for provider tasks, evidence level reached (CODE, SYSTEM or USER), and reviewer. A task is DONE only when its acceptance boxes are checked against that record.


## Revision 1.1 work graph (TARGET; review gates apply)

These stable IDs extend T01..T21; no historical task is renumbered. Current request authorizes design revision only. T22 review must complete before T23 promotion; T24..T27 are not implementation authorization and do not clear existing BLOCKED tasks. T21 cannot mark revision 1.1 VERIFIED without T27 and recorded owner sign-off.

Cross-cutting owner issue A-83: the accepted revision 1.0 AC-009/CommandReceipt promises exact per-command exit outcomes, while the terminal LLD correctly treats PTY bytes and shell markers as insufficient proof. T22 must settle the receipt boundary and Task/Effect evidence source before T23 promotes terminal receipts. Until then, raw PTY input/output is not Task verification evidence.

## 008-T22 - Review revision 1.1 scope, attachment and authority decisions

- **Status:** PARTIAL (2026-11-26 TARGET design updated with A-126 navigation/empty-idle Workbench coordination; owner review/promotion and remaining decisions required before implementation)
- **Depends on:** NONE
- **Cross-package prerequisites:** Feature 011 authenticated IPC and Runtime incarnation; Feature 005 for agent execution/Environment authority; Feature 007 for Canvas; Features 001/002 for provider-specific verification of LiteCowork-mediated Browser-tool provisioning and the AgentSession owner path; see PLAN revision 1.1.
- **Owner:** Desktop shell, Environments, Trust, Product
- **Allowed paths:** this package; docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md; docs/V1-INTEGRATED-TERMINAL-LLD.md; owning global contracts
- **Contract:** SPEC section 20 AC-020 through AC-030; Computer LLD; Integrated Terminal LLD revision 1.1; Workspace Experience Revision; E2E-08.
- **Change intent:** Record the explicit user scope correction; reconcile B-32/AC-016, observation-only Desktop attachment, physical input-domain arbitration, Conversation vision grant scope, out-of-app emergency takeover reachability while the target app is foreground, manual-host terminal decision, and A-83's per-command receipt versus PTY input evidence conflict. Add the 2026-11-14 universal-workspace scope: contextual object tabs, searchable +/New tab discovery, object-reference reauthorization and the distinction between provider-reported public agent status and private native-harness internals. Record A-126 as USER-DELEGATED product direction, not owner acceptance: Feature 011 owns five-anchor route grouping and Feature 008/T26 owns Workbench visibility. Blank New Chat stays closed. Historical T22 first recorded A-131's active-Conversation/Task default; A-132 later hid the pane until a Workbench view was selected, but that over-corrected the supplied ChatGPT Work reference. A-133 restores the contextual New tab for active Conversation/Task unless the Workspace desktop preference is explicitly false; blank New Chat stays closed, desktop true/false wins on wide layouts, and the narrow drawer remains user-opened. A LIVE locally authorized Computer preview follows AC-027 without focus/scroll/draft loss and respects session dismissal. The active Computer input lease shows a persistent, non-modal in-app Take over/Stop run strip. Take over immediately fences LiteCowork-mediated Computer input without canceling the Conversation/Task; Stop run separately requests cancellation and waits for owner-reported quiescence. Neither control claims to pause or intercept native tools that LiteCowork does not mediate. A native/global trigger covers the background case. Ordinary text-only runs use their own Stop control and never show Computer Take over without an active Computer input lease. External-app handoff remains a separate unapproved decision. Pin exact OS/provider candidates only after review. The owner-supplied Browser Settings screenshots also inform a T22-only TARGET proposal: keep one Browser & Computer Settings category, separate Browser and Computer permissions, stage supported non-secret profile import, and omit unsupported or secret-bearing controls; record loading, unavailable, stale, denial and ambiguous-recovery behavior without allocating routes or claiming they are served.
- **Acceptance:**
  - [ ] Recorded owner decisions distinguish local preview, model disclosure and input; no unsupported Task or isolation bypass; no fabricated acceptance.
  - [ ] A-83 defines whether terminal receipts describe process termination, a separately admitted ProcessRunner command, or a qualified shell-integration signal; untrusted PTY output is never treated as verified Task/Effect evidence.
  - [ ] The generalized workspace shell is distinguished from provider availability; chooser/tab selection creates no authority or process side effect; URL entry is owned by a qualified Browser path; public agent status is not inferred from ACP; external **Open with** behavior remains explicitly out of V1 until separately reviewed.
  - [ ] A-126's five-anchor navigation and grouped route direction is recorded as USER-DELEGATED TARGET / IN_REVIEW in Feature 011; Feature 008 owns only its contextual Workbench behavior, including the closed empty-idle target and AC-027 Computer exception. Existing route reachability does not imply an owner capability is served.
  - [ ] Browser Settings review keeps the target Browser & Computer category (not a claim that it is mounted), separates Browser-session and whole-computer authority, distinguishes provider readiness from user grants, and specifies grouped provider/profile, site-access, data/download, import and privacy behavior. Unsupported settings remain absent until their owner routes exist.
  - [ ] Any Workspace preference for Browser tools is shown only when Features 001/002 verify that the specific provider supports LiteCowork-mediated tool provisioning; ACP/native tools are not assumed controllable. The effective permission view reports the owner-returned outcome with relevant provider/Runtime, Workspace, profile/origin and observable Browser/OS permission reasons, without UI-invented precedence.
  - [ ] Existing-Chrome attachment is a separate per-session Workbench journey with explicit user/Chrome confirmation, high-trust disclosure, version/integrity failure, cancellation/denial and detach/revoke behavior. A Settings preference never attaches or grants a session.
  - [ ] Profile import is staged and limited to approved non-secret bookmarks/preferences; passwords, cookies, authenticated state, history and extensions are not imported and administrator extraction is not requested. Import and cleanup commit a pending intent plus stable idempotency identity before external provider effects, then commit an outcome receipt only after provider reconciliation; uncertain outcomes reconcile before retry. Existing session consent, exact-origin grants, observation permission and input lease retain separate owners and revocation paths; site camera/microphone policy is not an OS grant.
- **Command:** `python3 .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer` (implementation filters are targets to add, not tests run in this documentation pass).
- **Evidence:** Exact command/results, owner decision, OS/build/provider and evidence level in CURRENT-RUN.md and implementation status.
- **Stop:** Stop on missing owner decision, unpromoted machine contract, unsupported required enforcement, or any claim beyond observed evidence.

## 008-T23 - Promote Computer observation, control and terminal ownership contracts

- **Status:** NOT STARTED (revision 1.1 TARGET; owner review/promotion required before implementation)
- **Depends on:** T22
- **Cross-package prerequisites:** Feature 011 authenticated IPC and Runtime incarnation; Feature 005 for agent execution/Environment authority; Feature 007 for Canvas; see PLAN revision 1.1.
- **Owner:** Environments, Trust, Storage, Operator
- **Allowed paths:** docs/API.md; docs/EVENTS.md; docs/SCHEMAS.md; docs/schemas/; apps/litecowork-ui/src/generated/; owning LLDs; this package
- **Contract:** SPEC section 20 AC-020 through AC-026; Computer LLD; Integrated Terminal LLD revision 1.1.
- **Change intent:** Promote exact routes/operationIds, ACLs, permit/receipt/events/errors, input sequencing, revisions and immutable migration after next-free allocation. Reuse existing EnvironmentControlLease, authenticated headers and idempotency. Promote `CommandReceipt` only after A-83 resolves its exact scope and assurance. Keep new routes target-only until mounted.
- **Acceptance:**
  - [ ] Schema/prose match; no frames/raw key text/native handles in durable projections; denial and migration/recovery contract fixtures; generated types match.
- **Command:** `python3 scripts/audit_v1_contracts.py --strict` (implementation filters are targets to add, not tests run in this documentation pass).
- **Evidence:** Exact command/results, owner decision, OS/build/provider and evidence level in CURRENT-RUN.md and implementation status.
- **Stop:** Stop on missing owner decision, unpromoted machine contract, unsupported required enforcement, or any claim beyond observed evidence.

## 008-T24 - Build qualified bounded local Computer observation lane

- **Status:** NOT STARTED (revision 1.1 TARGET; owner review/promotion required before implementation)
- **Depends on:** T23
- **Cross-package prerequisites:** Feature 011 authenticated IPC and Runtime incarnation; Feature 005 for agent execution/Environment authority; Feature 007 for Canvas; see PLAN revision 1.1.
- **Owner:** Desktop shell, Environments, Security
- **Allowed paths:** apps/litecoworkd/src/; apps/litecowork-ui/src-tauri/src/; apps/litecowork-ui/src/workbench/; adjacent tests
- **Contract:** SPEC section 20 AC-020 through AC-026; Computer LLD; Integrated Terminal LLD revision 1.1.
- **Change intent:** Implement selected OS capture broker, source picker, local-view and independent agent-observation permits, redaction and bounded binary frame subscriptions. Keep input unavailable independently. Benchmark recommended quality limits and preserve status-only UI without a provider.
- **Acceptance:**
  - [ ] AC-020/021/024: real laptop display, cancel/denial, privacy, USER-owned observation, expiry/revoke, hidden/slow consumers, lock, unplug and restart; exact CPU/memory/latency/energy measurements.
- **Command:** `cargo test -p litecoworkd --locked computer_observation` (implementation filters are targets to add, not tests run in this documentation pass).
- **Evidence:** Exact command/results, owner decision, OS/build/provider and evidence level in CURRENT-RUN.md and implementation status.
- **Stop:** Stop on missing owner decision, unpromoted machine contract, unsupported required enforcement, or any claim beyond observed evidence.

## 008-T25 - Build epoch-fenced Computer input and persistent manual takeover

- **Status:** NOT STARTED (revision 1.1 TARGET; owner review/promotion required before implementation)
- **Depends on:** T23, T24
- **Cross-package prerequisites:** Feature 011 authenticated IPC and Runtime incarnation; Feature 005 for agent execution/Environment authority; Feature 007 for Canvas; see PLAN revision 1.1.
- **Owner:** Environments, Trust, Desktop shell
- **Allowed paths:** apps/litecoworkd/src/; crates/domain-environment/; apps/litecowork-ui/src-tauri/src/; apps/litecowork-ui/src/workbench/; adjacent tests
- **Contract:** SPEC section 20 AC-020 through AC-026; Computer LLD; Integrated Terminal LLD revision 1.1.
- **Change intent:** Implement last-hop serialized desktop input arbitration, current Attempt/Effect authorization, immediate takeover admission fence reachable from the in-app strip and a qualified out-of-app global shortcut or native tray action, bounded in-flight reconciliation, held-key cleanup and fresh explicit Return. The emergency trigger must close the broker latch without focusing LiteCowork; fail closed if its registration, control channel or Runtime incarnation is lost. The persistent shell strip remains visible across tab/pane changes.
- **Acceptance:**
  - [ ] AC-022/023: stale incarnation/geometry, input races, partial injection, provider stall, two Workspaces, response loss, physical human interaction, Return and no duplicate irreversible input; direct-native limits disclosed.
  - [ ] While the target app is foreground and LiteCowork is behind/minimized, the qualified global shortcut or tray action closes the same broker fence. Shortcut conflict/registration loss fails closed; otherwise mediated Computer input cannot be admitted on that OS/provider row.
- **Command:** `cargo test -p litecoworkd --locked computer_control` (implementation filters are targets to add, not tests run in this documentation pass).
- **Evidence:** Exact command/results, owner decision, OS/build/provider and evidence level in CURRENT-RUN.md and implementation status.
- **Stop:** Stop on missing owner decision, unpromoted machine contract, unsupported required enforcement, or any claim beyond observed evidence.

## 008-T26 - Integrate compact object tabs, +, Canvas and terminal defaults/input owner

- **Status:** NOT STARTED (revision 1.1 TARGET; owner review/promotion required before implementation)
- **Depends on:** T23
- **Cross-package prerequisites:** Feature 011 authenticated IPC and Runtime incarnation; Feature 005 for agent execution/Environment authority; Feature 007 for Canvas; see PLAN revision 1.1.
- **Owner:** Desktop UI, Desktop shell, Environments
- **Allowed paths:** apps/litecowork-ui/src/workbench/; apps/litecowork-ui/src-tauri/src/; apps/litecoworkd/src/; adjacent tests; UI ledgers
- **Contract:** SPEC section 20 AC-020 through AC-030; Computer LLD; Integrated Terminal LLD revision 1.1; Workspace Experience Revision.
- **Change intent:** Implement contextual object-view tabs and searchable + chooser (not a fixed row of specialist tools), exact-version Canvas/editor binding, deterministic validated shell defaults and single stdin arbiter. Historical T32/A-140 visibility: with no saved preference, selected Conversation or owner-validated Task detail showed the companion pane at New tab; historical T33/A-155 temporarily kept New closed on route selection; current T34/A-156 restores the selected-work companion workspace; blank New Chat remains full-width; saved desktop true/false wins; the narrow drawer remains user-opened. A-141 makes New tab closeable while other tabs exist, with `+` reopening it and a sole-tab fallback. A-142 clarifies that New tab itself is not an active object and cannot keep a contextually auto-opened pane visible after selection context clears. T31/A-139 is historical and superseded. T30 supplies split geometry, object registry, exact-reference reads, central activity boundary and narrow drawer. Feature 008 revision 1.1 remains IN_REVIEW. Opening a reauthorized object remains presentation only, while an already-authorized LIVE Computer flow may select its view under AC-027 with per-session dismissal respected. Preserve focus, scroll and drafts. Reauthorize each object when opened/restored; do not start capture/processes or dispatch work on selection. Respect current terminal provider blockers; manual-host mode stays unavailable unless T22 explicitly resolves and promotes it. Depend on T10/T11 and per-platform admission for terminal execution, existing Artifact contracts for Canvas. Do not add external-app handoff or native subagent internals without a separately accepted owner contract/provider capability.
- **Acceptance:**
  - [ ] AC-025/026/027: no automatic spawn/capture on tool selection, retained provider identity, dirty-draft guard, no agent access to manual shell, partial-input takeover/Return, accessible compact/narrow views, and live Computer tab selection only after explicit local-view permission without keyboard/chat focus theft.
  - [ ] **Historical T26 AC-030 clause, superseded for route visibility by T33/A-155:** AC-030: blank New Chat opens with Workbench closed; selecting an existing Conversation or opening Task detail defaults to the right workspace when there is no saved Workspace-local visibility choice; an explicit saved desktop `true`/`false` choice wins on wide layouts. The narrow drawer remains user-opened regardless of that desktop preference. An auto-opened pane with no viewable result closes at operation settlement, while manually opened/active/dirty/object views stay and no timer hides them; LIVE Computer auto-selection is consent-gated, preserves focus/scroll/draft, and honors dismissal; reduced motion removes nonessential transition animation.
  - [ ] AC-028/029: current owner readiness gates chooser entries; foreign/revoked objects fail closed; URL action appears only with the Browser owner path; public agent status requires a correlated supported provider projection; selection/restore causes no provider/process side effects.
- **Command:** `pnpm --dir apps/litecowork-ui test` (implementation filters are targets to add, not tests run in this documentation pass).
- **Evidence:** Exact command/results, owner decision, OS/build/provider and evidence level in CURRENT-RUN.md and implementation status.
- **Stop:** Stop on missing owner decision, unpromoted machine contract, unsupported required enforcement, or any claim beyond observed evidence.

## 008-T27 - Qualify revised Computer and Workbench journeys and reconcile release rows

- **Status:** NOT STARTED (revision 1.1 TARGET; owner review/promotion required before implementation)
- **Depends on:** T24, T25, T26, T28, T29
- **Cross-package prerequisites:** Feature 011 authenticated IPC and Runtime incarnation; Feature 005 for agent execution/Environment authority; Feature 007 for Canvas; see PLAN revision 1.1.
- **Owner:** QA, Product, Desktop shell, Environments
- **Allowed paths:** this package; docs/ACCEPTANCE-AND-E2E-PLAN.md; docs/IMPLEMENTATION-STATUS.md; CURRENT-RUN.md; UI ledgers; packaged tests
- **Contract:** SPEC section 20 AC-020 through AC-030; Computer LLD; Integrated Terminal LLD revision 1.1; Workspace Experience Revision.
- **Change intent:** Trace every exact control through authenticated IPC, authorization, owner transaction/fence, provider receipt, projection and recovery. Record build/OS/provider/auth/shell and CODE/SYSTEM/owner USER evidence. Reconcile AC-016 historical baseline with selected revision 1.1 release rows.
- **Acceptance:**
  - [ ] All AC-020..030 and denial/replay/timeout/cancel/crash/reconnect/physical takeover cases pass per exact platform; no source-only qualification; terminal B-35 remains explicit. AC-030 includes wide/narrow empty-idle visibility, explicit open, LIVE Computer exception, per-session dismissal, focus/draft preservation and reduced-motion behavior.
- **Command:** `python3 .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer` (implementation filters are targets to add, not tests run in this documentation pass).
- **Evidence:** Exact command/results, owner decision, OS/build/provider and evidence level in CURRENT-RUN.md and implementation status.
- **Stop:** Stop on missing owner decision, unpromoted machine contract, unsupported required enforcement, or any claim beyond observed evidence.

## 008-T28 - Add revision-anchored diff comments and reviewed batch submission (A-127)

- **Status:** USER-DELEGATED TARGET / IN_REVIEW (2026-11-26); NOT STARTED. Current Review pane has no real diff/comment route.
- **Depends on:** T20 (real VCS diff identity), Feature 005 T21 (Attempt-private Git workspace), Feature 015 T23 (typed review-comment receipt and Task steering); Feature 001 T30/T35 for ordinary Conversation draft/context behavior.
- **Cross-package prerequisites:** exact immutable VCS base/result identities and diff digest; Feature 015 owner request/receipt promotion; current Conversation single-flight and Task steering gates.
- **Owner:** Workbench/Diff, Task Runtime, Conversation, Desktop UI.
- **Allowed paths:** this package's SPEC/PLAN/TASKS/DATA-MODEL/WIRING/UI/research contracts; `apps/litecowork-ui/src/workbench/`; direct UI tests and ledgers; `docs/MOTION.md`; coordinated Feature 015 API/event/schema files only under T23.
- **Contract:** SPEC §5c/§20 AC-031; A-127; Feature 015 T23; `docs/ENVIRONMENTS.md` §GitWorktree.
- **Change intent:** Add line comments anchored to exact VCS base/result revisions, diff digest, normalized repository-relative path, old/new side and line range, plus selected-range digest. Drafts are local UI state until reviewed. A changed diff marks affected anchors stale; retain comment text and require explicit re-anchor or discard. The batch preview groups comments by file and shows the exact selected range before submission. `Ctrl/Cmd+Enter` acts only in that explicit preview and invokes one reviewed send; it never sends from the editor, approves Trust, changes TaskSpec or bypasses active-turn single-flight. For an active Task, submit one Feature 015 typed `CHAT_ONLY` review batch bound to the exact Task/Attempt/worktree/diff identity and idempotency key. For a Conversation, keep the bundle as an ordinary visible composer draft and permit Send only after the current turn settles. No comment is a patch instruction or write grant.
- **Acceptance:**
  - [ ] Every anchor resolves against the exact captured base/result diff and digest; rename, binary, missing, stale and over-bound sources have explicit unavailable/review states.
  - [ ] Stale anchors never silently move by line number or fuzzy text; re-anchor shows the new exact range and requires confirmation.
  - [ ] Draft survival uses the existing draft owner; otherwise warn that unsent drafts are session-local. No shadow database.
  - [ ] A batch stays within Feature 015 byte/count limits and returns one durable TaskControl receipt; same-key replay returns the original receipt, changed payload conflicts, and stale Attempt/worktree identity is refused.
  - [ ] Sending during an active Conversation turn is unavailable; after settlement, the exact review bundle becomes a visible draft and remains user-sent.
  - [ ] Keyboard, screen-reader, high-zoom and reduced-motion paths expose file/range/stale status; shortcut has a visible-button equivalent and cannot trigger from the comment editor.
- **Command:** focused VCS-anchor tests, Feature 015 Task-control contract tests, rendered diff/review tests, `pnpm exec tsc --noEmit`, API/schema validation and package validator after implementation.
- **Evidence:** base/result/diff digests, rename/stale-anchor cases, replay/timeout evidence, OS/build and exact route in CURRENT-RUN.md.
- **Stop:** no real VCS snapshot, no durable receipt path, stale-anchor ambiguity, or attempt to translate a comment into approval/direct write.

## 008-T29 - Host authorized MCP Apps as contextual Workbench objects (A-127/A-128)

- **Status:** USER-DELEGATED TARGET / IN_REVIEW (2026-11-26); NOT STARTED. The main renderer treats `MCP_APP` as unavailable and no packaged MCP App host exists.
- **Depends on:** Feature 023-T01/T02/T04/T06 MCP connection, authorization and AppBridge path; Feature 011 authenticated IPC/Runtime incarnation; Feature 016 semantic fallback. Feature 013 LiteSPM lifecycle remains separately owned and is not a prerequisite or MCP App grant.
- **Cross-package prerequisites:** exact MCP Apps 2026-01-26 protocol/source pin; connected server identity; mediated tools/resources; platform-proven Tauri/WebView sandbox model; AppBridge host implementation and CSP/network policy. A required SDK is not assumed; select a maintained implementation in Feature 023-T01 only after license, protocol and platform review.
- **Owner:** Workbench, Capability Invocation, Connections, Security, Desktop shell.
- **Allowed paths:** this package; `apps/litecowork-ui/src/workbench/`; dedicated app-host/sandbox-proxy modules; `apps/litecowork-ui/src-tauri/` only for a proven native host facility; Capability Invocation owner contracts; adjacent UI/hostile-frame/IPC tests; `docs/CAPABILITY-INVOCATIONS.md`; `docs/CAPABILITY-FABRIC.md`; `docs/ACP-PRESENTATION-PIPELINE-LLD.md`; `docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md`; UI ledgers.
- **Contract:** SPEC §5c/§20 AC-032; pinned MCP Apps 2026-01-26; `docs/CAPABILITY-INVOCATIONS.md`; A-127/A-128.
- **Change intent:** Render a server-provided `ui://` resource only as an explicit tool-originated Workbench object bound to the exact server/Connection, tool Invocation, Workspace, Runtime incarnation, URI and content digest. Preserve ordinary semantic output if the UI is disabled, unsupported, stale or rejected. Pin the protocol and choose the official desktop/native direct-iframe or web-host proxy path only after the exact Tauri/WebView origin, sandbox token, nested-frame and CSP behavior is proven. Every AppBridge call re-enters the existing CapabilityInvocation/Effect/Connection path; the View has no direct Tauri IPC, host DOM, cookie/storage, credential, filesystem, Environment mount or broad localhost/API access. `ui/message` creates a visible editable composer draft; external links require user action and existing HTTPS policy. Reopen reauthorizes and refetches the same resource; changed digest is a visible update/review, never silent substitution. Close/revoke/restart tears down frame, listeners and queues. No agent-generated HTML/JS enters this lane, and `MCP_APP` is not added to RichPresentation.
- **Acceptance:**
  - [ ] Only a negotiated, pinned MCP Apps resource associated with the exact authorized tool Invocation can create the object; unsupported servers continue to show semantic output.
  - [ ] Host/View follow the selected protocol host model on each supported WebView row; origin/source/nonce/invocation/Runtime/Workspace confusion, navigation escape, CSP violation, excessive resource, malformed frame and stale digest tests fail closed.
  - [ ] `tools/call` and `resources/read` are allowlisted, Connection-bound and reauthorized by their owner; no iframe message directly settles Approval, Task, Effect, Trust or Connection state.
  - [ ] `ui/message` yields a visible draft only; no hidden prompt or auto-send. App close/revoke/Runtime restart removes the frame and bridge without affecting semantic output.
  - [ ] Resource/frame/time/memory bounds, CSP domains, redirects, downloads, popups and link navigation have explicit limits and unavailable states.
  - [ ] Packaged Windows/Linux tests prove origin and sandbox isolation, denial and teardown. If a row cannot enforce the model, MCP Apps stay unavailable there while semantic results remain.
- **Command:** focused protocol corpus, bridge hostile-message tests, packaged WebView security tests per row and Feature 006/013 invocation conformance; package validator after implementation.
- **Evidence:** protocol/SDK digest, exact WebView/OS/build, CSP, negative-origin/authorization cases, bounds and teardown in CURRENT-RUN.md.
- **Stop:** no `srcdoc`/HTML in the main React tree, no inferred authority from `_meta.ui`, and no isolation claim from iframe presence or sandbox attributes alone.

## 008-T30 - Correct the contextual Workbench shell, active run surface and idle layout

- **Status:** HISTORICAL USER-DELEGATED TARGET / CODE/UI CHECKPOINT (2026-11-28; T32/A-140 supersedes the A-139 visibility and T30/A-134 quick-action arrangement); Feature 008 revision 1.1 remains IN_REVIEW, not owner-ratified or provider-qualified.
- **Checkpoint decisions:** At this checkpoint A-139/T31 briefly restored object-first visibility: selected chat/Task alone did not open the pane. At that historical checkpoint, T32/A-140 superseded the prior visibility rule; historical T33/A-155 superseded A-140 at its checkpoint; current T34/A-156 restores the selected-work companion workspace. T32/A-140 then showed Terminal/Changes/Side chat/Files and a persistent last New tab; later A-145 briefly changed to Apps rows and current A-148 restores centered Terminal/Changes/Side chat/Files cards. A-147 independently owns the plus chooser. The rest of the T30 work remains the source checkpoint for measured split, object registry, exact-resource model, central activity, narrow drawer and truthful provider blockers. Historical A-136 (superseded by A-137) treated a nonterminal turn as a Run object; A-137 keeps ordinary status, Stop and bounded REPORTED activity in central Conversation. T30 originally measured `#main-content`; current T34 measures `.workspace-shell`, the actual split owner. Without a stored width the default follows 62% of that live container; an explicit pointer/keyboard width persists and clamps to current bounds. Keep the 420 px workspace minimum, 1,600 px maximum and dynamic cap preserving at least 420 px for Conversation plus the 6 px divider. Use the overlay drawer only below 846 px measured content width and keep it user-opened. New tab includes Workspace Resources, the UI-only view registry, HTTP(S)-only manual preview and precise unavailable-tool explanations. Tabs identify owner objects and exact revisions. The registry maps display/tab/chooser/fallback metadata but does not authorize or claim provider readiness. A LIVE Computer session may select its actual object only after provider confirmation and separate local-preview consent, without capture side effects or focus/chat changes; its Take over/Stop run strip remains outside this pane. T30 does not serve Computer capture/input or authorize any new provider.
- **A-137/A-138/A-139/A-140 corrections:** ordinary active Conversation status, Stop responding and bounded REPORTED activity remain in central Conversation; they do not create/open a duplicate Run activity tab. A-138/A-139 visibility decisions are historical; historical A-140 showed the pane beside selected work at New tab; historical A-155/T33 kept route selection alone from opening the pane; current A-156/T34 shows the companion workspace for selected existing work. Blank New Chat stays closed. A real LIVE Computer session remains the separate AC-027 consented object-selection exception. Take over fences mediated Computer input; Stop run separately requests owner cancellation. Both remain unavailable until owner paths are served. Terminal remains idle until explicit **New terminal** in a real Environment. ACP does not guarantee a subagent roster.
- **Depends on:** A-126/T22's user-delegated Workbench direction. This shell-only slice does not depend on T23 route/schema promotion because it creates no provider authority, daemon operation, durable session, event, migration or new API.
- **Owner:** Desktop UI and Desktop shell.
- **Allowed paths:** `apps/litecowork-ui/src/App.tsx`; `apps/litecowork-ui/src/styles.css`; `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`; `apps/litecowork-ui/src/workbench/workbench-panel.css`; `apps/litecowork-ui/src/workbench/workbench-layout.ts`; `apps/litecowork-ui/src/workbench/workbench-object-registry.ts` (A-130 UI-only mapping); `apps/litecowork-ui/src/conversations/ConversationsPage.tsx` (remove the duplicate run-to-side-panel bridge; keep Feature 001 status/activity in the Conversation); `apps/litecowork-ui/tests/browser/harness.tsx` (active-run fixture); adjacent Workbench tests including `tests/workbench-object-registry.test.mjs` and `tests/workbench-object-tabs.test.mjs`; `apps/litecowork-ui/scripts/check-rendered-ui.mjs` (active text-only run remains in chat; responsive split/drawer/focus regression); `docs/DESKTOP-SHELL-LLD.md`; `docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md`; `docs/V1-UI-ACTION-STATE-LEDGER.md`; this package's `TASKS.md` and `contracts/ui-behavior.md`; `specs/001-conversation-session-supervisor/contracts/ui-behavior.md` (projection stays in its existing Conversation route; no Feature 001 API semantics change); `docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md`; `docs/V1-UI-SCREEN-CONTRACT.md`; `docs/IMPLEMENTATION-STATUS.md`; `CURRENT-RUN.md`.
- **Contract:** Feature 008 `contracts/ui-behavior.md` Target surface and Current implementation crosswalk; `docs/DESKTOP-SHELL-LLD.md` right-pane surface/geometry; `docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md` §11.6–§11.9; `docs/V1-UI-SCREEN-CONTRACT.md` §9.
- **Change intent:** Build the actual side-by-side shell (Conversation flexes in the remaining width; right workspace defaults to 62% of measured `.workspace-shell` when no width is saved, min 420 px, hard max 1,600 px, and always leaves at least 420 px for Conversation), and use a versioned device-local width preference with pointer and keyboard resizing. T30's first visibility/launcher behavior is superseded by T32/A-140; preserve its split geometry, registry, exact-reference owner reads, central activity boundary and narrow drawer. No capture/input action is introduced by T30. This describes T30's historical shell checkpoint, not its superseded visibility or launcher behavior.
- **Historical behavior at earlier checkpoint:** the selected-work pane default and Changes/Desktop/Terminal/Files quick-action order written here were superseded by T32/A-140. Resource, split, keyboard, focus, reduced-motion and provider-truthfulness checkpoints remain historical evidence as listed below.
- **Acceptance:** The following checked items document the T30 shell checkpoint only. T32/A-140 records the historical visibility checkpoint; current route visibility is T34/A-156, while the launcher acceptance remains in T32; exact Resource recovery and packaged/native checks remain open.
-  - [x] Historical A-138 source behavior: blank New Chat closed; selected existing Conversation/Task detail opened New tab unless saved `false`; active-run status and Stop remained central. This is checkpoint evidence only; A-139/T31 supersedes the selected-chat visibility rule.
-  - [x] Historical A-138 rendered desktop/narrow checks: production-built Chrome verified the then-current selected Conversation at New tab, blank New Chat closed, central Stop control without duplicate tab, manual close/reopen, saved preference, split geometry and narrow drawer focus behavior. Current visibility is tested by T31.
-  - [x] Rendered Task-detail route: production-built Chrome opens Task A through Recents, verifies owner request args `{ workspaceId: "workspace-a", taskId: "task-a" }`, shows New tab by default, then verifies saved visibility hide/show without changing the Task route. This establishes CODE/UI for exact route identity and pane visibility; opening a provider-backed authorized Workbench object remains unavailable. Pane visibility alone starts no provider/terminal process.
-  - [x] Active text-only Conversation run: rendered UI keeps Stop responding and bounded REPORTED activity in central Conversation while the companion pane remains at New tab; it creates no duplicate Run activity tab. A real LIVE Computer session remains governed by AC-027 and is tested separately only after its provider and local-view consent path exist.
  - [x] Explicit open shows a New tab Apps launcher with core destinations in Changes/Desktop/Terminal/Files order; unavailable core apps are disabled with blocker text, while Files opens the owner-backed Resource catalog. Under A-146, unified Workspace-file/HTTP(S)/app search is in `+`, not duplicated in New tab; Browser preview opens only for HTTP(S), and Activity/Canvas remain secondary in the searchable `+` catalog.
  - [x] Production-built Chrome verifies all four app tiles and readiness labels, and verifies that searching “Computer” discovers the disabled user-facing “Desktop” view without making it openable.
  - [x] Opened views appear as selectable tabs; closing the current view is distinct from collapsing the pane.
  - [x] One `WORKBENCH_OBJECT_REGISTRY` drives view tab labels/identities, chooser metadata and deterministic close fallback; it remains UI-only and cannot grant authority or claim provider readiness.
  - [x] The `+` chooser prioritizes openable objects and keeps unavailable object types discoverable with exact blockers in a collapsed searchable disclosure rather than a permanent tool row.
  - [x] Closing an active object selects the nearest remaining left tab, then the first remaining tab, then New tab; closing an inactive tab preserves the active object.
  - [x] Production-built rendered checks confirm the split at 1440, 1280 and the exact 1096 px fit boundary; measured `.workspace-shell` width below 846 px uses a drawer (tested at 1095 px), and the pane does not stack below Conversation.
  - [x] Without a stored width, the workspace defaults to 62% of measured `.workspace-shell`, clamps to 420–1,600 px while preserving 420 px for Conversation, and the versioned local preference persists, clamps through the shared bounds and resets to the same measured default.
  - [x] Divider supports rendered pointer resizing and keyboard arrows/Home/End, Shift+arrows share the tested bounded calculation, min/max/current values are announced, width persists only as local presentation state, and reduced motion disables its transition.
  - [ ] Resource tabs use exact Workspace/Resource/ResourceRevision identity, re-read on selection, never show stale content during load/failure, and close independently from the Files catalog and pane. Identity and source assertions pass; the rendered owner-read journey is still required.
  - [x] Visible control, empty state, chooser and status guidance use plain-language **Side panel** wording rather than exposing the internal Workbench name.
  - [x] Unsupported views expose an honest readiness reason; Computer has no preview/control affordance without a qualified provider, and Terminal selection creates no process.
- [ ] Packaged wide/narrow visual, keyboard, high-zoom and focus-return checks pass on each declared Windows/Linux desktop row.
- **Command:** `node --experimental-transform-types --test tests/workbench-object-registry.test.mjs tests/workbench-layout.test.mjs tests/workbench-object-tabs.test.mjs`; `pnpm exec tsc --noEmit`; `python .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer`; `$env:LITECOWORK_RENDERED_CHECK_GROUP='workbench-layout'; node scripts/check-rendered-ui.mjs`; `$env:LITECOWORK_RENDERED_CHECK_GROUP='keyboard-focus'; node scripts/check-rendered-ui.mjs` from `apps/litecowork-ui`.
- **Evidence:** exact focused/source, rendered Chrome, package and native platform results in `CURRENT-RUN.md`. The current split/resize/drawer checks are CODE/UI only; packaged Windows/Linux visual verification remains open.
- **Stop:** do not add fake Computer frames, Take over/Stop controls, a shell process, managed Browser, Activity records, a VCS diff, Canvas editor, provider route or authorization behavior through this task. If the side-by-side/width/resource-tab contract fails a focused assertion, keep this task IN PROGRESS; do not claim the user-visible correction from a CSS class name or route presence alone.

## 008-T31 - Restore object-first right-pane visibility (A-139; historical, superseded by T32/A-140)

- **Status:** HISTORICAL USER-DELEGATED CODE/UI CHECKPOINT (2026-11-28; its A-139 visibility rule is superseded by T32/A-140; Feature 008 revision 1.1 remains IN_REVIEW, not owner-ratified).
- **Decision source:** The user says the right sidebar is configured incorrectly. Rechecking the live App shell against the already-recorded object-first design found a contradiction: A-138 opens a blank `New tab` when a Conversation or Task detail is merely selected, while the right workspace is meant to surface useful work objects and not reserve 62% of the window for an empty landing panel. The ChatGPT Work reference is evidence that a contextual pane can coexist with chat and host useful objects; it does not require an empty pane to open for every selected chat. Record A-139 as USER-DELEGATED direction, superseding A-138 behavior without claiming package owner approval.
- **Depends on:** 008-T30 (split geometry, pane control, UI-only object registry, truthful availability); Feature 001 for central Conversation state; Feature 005 for Task detail ownership; A-139 in the alignment register.
- **Owner:** Desktop UI and Desktop shell.
- **Allowed paths:** `apps/litecowork-ui/src/App.tsx`; `apps/litecowork-ui/src/workbench/workbench-layout.ts`; `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx`; focused Workbench tests and rendered checks; this package's README/SPEC/PLAN/TASKS/DATA-MODEL/WIRING/UI behavior contract; `docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md`; `docs/DESKTOP-SHELL-LLD.md`; `docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md`; `docs/V1-UI-SCREEN-CONTRACT.md`; `docs/V1-UI-ACTION-STATE-LEDGER.md`; `docs/IMPLEMENTATION-STATUS.md`; `docs/IMPLEMENTATION-MASTER-PLAN.md`; `CURRENT-RUN.md`.
- **Contract:** A-139; SPEC AC-026/030/033; current behavior contract in `contracts/ui-behavior.md`; shell split and preference owner in `docs/DESKTOP-SHELL-LLD.md`.
- **Change intent:** Remove selected-Conversation and selected-Task-detail state as automatic triggers for a blank right pane. Keep the explicit side-panel affordance, saved preference, contextual object tabs, compact navigation, provider truthfulness, split geometry, focus behavior and owner boundaries.
- **HLD:** The main Conversation remains the default attention surface. The right pane is a contextual surface that consumes UI-local visibility preference plus the selected Workbench view state; it does not own Conversation/Task identity, provider readiness, capture consent or authorization. On wide layouts, no selected view and no explicit saved preference means hidden. A selected Conversation, Task detail or active text-only turn alone does not create a right-pane object. A concrete object may be shown only after its owning surface provides a current reference and the object owner reauthorizes it. A separately saved desktop `true` opens New tab across wide routes; saved `false` keeps the pane hidden. Explicit user control remains available to open/close and stores only device-local presentation preference. Narrow drawer state remains transient and user-opened, independent of desktop preference.
- **LLD and state:** Historical T33 computed `savedPreference ?? hasActiveWorkbenchObject`. Current T34 uses `savedPreference ?? hasCompanionWorkbenchContext`, where selected existing Conversation, a same-Workspace Task detail and an exact active object can provide context; blank New Chat alone cannot. Workspace changes clear active object tabs and their identity. Closing the pane detaches presentation and does not close, cancel or revoke an owner operation. Opening New tab starts no provider/process/capture. Reduced-motion, divider bounds, focus return and draft retention remain T30 behavior. A real Computer preview can be selected only after current owner confirmation and separate local-view consent, with per-session dismissal respected. **Take over** closes the mediated Computer-input fence only; **Stop run** separately requests the owning Conversation/Task cancellation and waits for owner-confirmed quiescence; sending a message is neither. Terminal stays idle until an explicit Environment-bound session is served.
- **API/data contract:** no Tauri command, Operator route, event, schema, migration, database row, preference authority or domain receipt is added. Existing device-local presentation preference and Workbench object-tab state are reused. The UI registry remains display metadata only.
- **Failure and recovery:** malformed/unavailable preference falls back to no preference and therefore hidden unless a current active Workbench object is selected; failed/stale/foreign object reauthorization leaves the pane without stale object content and reports its owner error; Workspace switch clears old object references; narrow layout does not inherit wide preference; resize never collapses the minimum Conversation column; browser/Computer provider loss never fabricates a live object or frame.
- **Acceptance:**
  - [x] With no saved preference, blank New Chat, selected existing Conversation, selected Task detail and ordinary text-only active turn keep the desktop pane closed when there is no active Workbench view.
  - [x] Explicit user open shows New tab; explicit saved `true` shows it across wide routes and saved `false` keeps it hidden, including while a stale/previous Workspace object reference is cleared.
  - [x] A current owner-confirmed object selection opens its exact view only after owner re-read; failed or stale reads do not expose cached content or claim a live provider.
  - [x] Narrow drawer opens only from its current user action, regardless of selected Conversation/Task or desktop preference; Escape/backdrop restores focus and leaves the wide preference unchanged.
  - [x] Active Conversation transcript, Stop responding and bounded activity stay central; no duplicate Run tab/log is created.
  - [x] No provider, process, capture, permission, grant, cancellation, or native handle is created by pane visibility changes.
  - [x] Focused source tests, rendered desktop/narrow behavior and TypeScript checks pass; packaged/native qualification is separately recorded and not inferred.
- **Command:** from `apps/litecowork-ui`: `node --experimental-transform-types --test tests/workbench-layout.test.mjs tests/workbench-object-tabs.test.mjs tests/workbench-object-registry.test.mjs`; `pnpm exec tsc --noEmit`; `node --check scripts/check-rendered-ui.mjs`; `$env:LITECOWORK_RENDERED_CHECK_GROUP='workbench-layout'; pnpm test:browser`. From repository root: `python .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer` and the applicable design-doc validators.
- **Verification:** focused source tests passed **19/19**; TypeScript exited **0**; rendered-script syntax exited **0**; production-built Chrome **158.0.8127.38** Workbench group passed **23/23**. Structural package validation is recorded in CURRENT-RUN.md after this task's metadata is complete.
- **Evidence boundary:** rendered browser checks are CODE/UI only. Live Computer, Browser automation, Terminal, packaged desktop recovery and native Windows/Linux USER qualification remain governed by their owner tasks.
- **Stop:** do not force a fake owner object open merely to keep the pane populated; do not bypass the user's saved `false`; do not infer provider readiness from registry metadata; do not claim A-139 is package acceptance or platform qualification.

## 008-T32 - Correct the selected-work companion pane and contextual Workbench (A-140/A-141/A-142/A-143/A-144/A-145/A-146/A-147/A-148/A-149/A-150/A-151/A-152/A-153/A-154)

- **Status:** USER-DELEGATED CODE/UI COMPLETE for A-153/A-154. Focused registry/tab/layout tests pass 24/24; TypeScript and rendered-script syntax pass; production-built Chrome 158.0.8127.38 passes 34/34 Workbench checks, including chooser-to-idle-Desktop, disabled Choose screen, no frame, and existing tab/draft/Task/Workspace behavior. Feature 008 revision 1.1 remains IN_REVIEW, not owner-ratified.
- **Decision source:** The user says the right sidebar is configured wrong and supplied references for a compact action row plus a live computer work surface. A-140 historically set the selected-work companion pane; T33/A-155 supersedes that visibility default; A-141 makes New tab closeable while object tabs remain; A-142 makes it a start surface rather than an active work object; A-145 through A-152 are dated refinements. A-152 sets New to a file/URL field and Terminal, Changes, Side chat, Files in that order. Rechecking the Computer LLD found its explicit idle **Choose screen** setup surface unreachable because the chooser disabled Desktop unless a LIVE session already existed. USER-DELEGATED A-153 makes `+ > Desktop` open that harmless idle setup only; Choose screen remains disabled until the provider/capture/consent owner path is served. It starts no picker, capture, session or consent. New's four cards remain unchanged; only Files works here. The actual live screen and global Take over/Stop run remain unserved until their provider/owner paths exist. T33/A-155 is historical; T34/A-156 now opens the companion workspace for selected existing work. Saved preferences, the narrow user-opened drawer, exact Task/Resource owner reads, and no-provider/no-capture/no-authority rules remain. Feature 008 revision 1.1 is IN_REVIEW; this is USER-DELEGATED direction, not owner ratification.
- **Depends on:** 008-T30 (bounded split, object registry, tabs, readiness copy); 008-T31 (saved-preference, context and activity boundary); Feature 001 Conversation selection/owner projection; Feature 005 Task detail owner read; Feature 011 shell layout and narrow drawer.
- **Owner:** Desktop UI and Desktop shell; Conversation and Task owners retain their records and owner-read contracts.
- **Allowed paths:** apps/litecowork-ui/src/App.tsx; apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx; apps/litecowork-ui/src/workbench/workbench-layout.ts; apps/litecowork-ui/src/workbench/workbench-object-registry.ts; apps/litecowork-ui/src/workbench/workbench-panel.css; focused Workbench tests and rendered checks; this package's README/SPEC/PLAN/TASKS/DATA-MODEL/WIRING/UI behavior contract; docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md; docs/DESKTOP-SHELL-LLD.md; docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md; docs/MOTION.md; docs/V1-UI-SCREEN-CONTRACT.md; docs/V1-UI-ACTION-STATE-LEDGER.md; docs/ACCEPTANCE-AND-E2E-PLAN.md; docs/IMPLEMENTATION-STATUS.md; docs/IMPLEMENTATION-MASTER-PLAN.md; docs/COWORKERS-TARGET.md; CURRENT-RUN.md.
- **Contract:** USER-DELEGATED A-140/A-141/A-142/A-145/A-146/A-147/A-148/A-149/A-150/A-151/A-152/A-153/A-154;
- **Change intent:** Restore the supplied ChatGPT Work companion-workspace arrangement for selected work and the user's explicit request that the right work area show the actual computer screen during Computer work. Keep blank New Chat full-width by default; show New tab beside selected existing Conversation or owner-validated Task detail unless the saved Workspace-local wide preference overrides it. Keep New tab closeable beside object tabs and as the safe sole-tab fallback; + reopens New tab or adds an object. A-152 gives New its own “Search files or enter a URL” field followed by **Terminal, Changes, Side chat and Files** cards. Keep every card visible with a concise prerequisite; only Files is enabled in this build. Desktop/Computer remains in the broader `+` chooser as a contextual session object, not a generic start card. The actual live frame requires an owner-confirmed LIVE session and separate local-view consent; AC-027 then selects the session object without focus, Conversation-scroll or draft loss and respects per-session dismissal. Use the specified responsive grid and keep the short file/URL entry distinct from the broader searchable `+` object/action catalog. Exact Resource identity, manual HTTP(S)-only preview, rejection of other schemes, and owner-backed availability remain. Unavailable choices cannot create fake objects, sessions or authority. While agent-owned mediated input is active, the global control strip offers Take over (fence input, preserve reasoning) separately from Stop run (request owning-run cancellation and wait for owner-confirmed quiescence). Sending a message does neither. This changes presentation only and does not change provider, API, storage, capability or Trust boundaries.
- **A-147/A-152/A-153 chooser order:** the default + menu shows Files, Terminal, Changes, Canvas, Side chat and Desktop/Computer immediately below the unified search. Files is the only provider-backed openable action; Desktop is separately surface-openable for the idle setup explanation while its Choose screen action remains disabled. Other unavailable actions stay disabled, with detailed blockers available through accessible description/title. Activity, Browser preview and Subagents stay searchable under collapsed More views. A closed New tab reopens after the catalog. Unknown non-URL text offers Files filtered by that text. Chooser selection creates no provider, session, capture, permission or authority.
- **Historical A-148/A-149/A-150/A-151 New-tab compositions (superseded by A-152):** A-148 displayed Terminal, Changes, Side chat and Files as responsive action cards; A-149 removed them and left a Files-only empty state; A-150 restored the cards and added the separate New-tab file/URL field; A-151 briefly put Desktop in the row and moved Side chat into +. Results recorded for those checkpoints apply only to those earlier compositions. A-149's Files-only state was not qualified and is retained as design history.
- **Historical A-151 HLD/LLD, superseded by A-152:** the New tab had a file/URL search followed by Changes, Desktop, Terminal and Files cards. The current A-152 composition is specified below; A-151's results do not verify it.

- **Decision source (A-147):** The user said the right sidebar remained misconfigured after the New-tab Apps/search corrections. Comparing the supplied Codex  menu reference against the rendered hierarchy showed that New tab was inserted before the common actions and that default quick rows carried full blocker paragraphs, expanding the menu. The direct user-facing menu is therefore corrected while preserving disabled readiness, accessible blocker text, the searchable full catalog and the then-current Apps landing page at the A-147 checkpoint; A-148 later updates New-tab composition. This is USER-DELEGATED direction and does not claim Feature 008 owner acceptance.
- **HLD / responsibility:** App shell composes Conversation/Task route content and the contextual Workbench. Feature 001 remains the authority for Conversation and turn state; Feature 005 remains the authority for Task identity and detail. App.tsx reads selected-work context, Workspace-local visibility preference and existing Workbench object-tab state to decide only whether the pane is visible. WorkbenchPanel owns object tabs, the A-152 New action row, the broader file/URL/view `+` chooser and contextual actions. The view registry separates `surfaceOpenable` (a safe explanatory tab can render) from `openable` (the underlying owner action is served); it supplies presentation metadata only and cannot grant readiness or authority. Resource search results still open exact owner-issued Resource revisions; URL preview remains a manual HTTP(S) UI route. Future Computer auto-selection consumes only Feature 008's owner-confirmed LIVE session plus local-view permit projection (AC-027); no layout or registry value can fabricate that state. No provider adapter, daemon, Operator, Trust or storage boundary changes.
- **LLD / chooser transition:** Opening + focuses the unified search input. With an empty query, render Files, Terminal, Changes, Canvas, Side chat and Desktop/Computer in that order; preserve owner readiness/blocker text. Desktop opens only the idle setup surface under A-153; its Choose screen control is disabled and no owner/provider call occurs. Other unserved choices remain disabled. Activity, Browser preview and Subagents remain in collapsed searchable More views. If New tab is closed, put its reopen action after the catalog. For unmatched plain text offer a Files-filter action; preserve exact Resource revision and HTTP(S)-only preview routing. Enter/Space activation retains focus behavior. Registry placement is discoverability only and cannot make Computer/session readiness true.
- **Historical T32 LLD / state transition (superseded for route selection by T33/A-155):** On wide layouts, resolve visibility as `savedPreference ?? (selectedConversationContext || selectedTaskContext || activeWorkbenchObject)`, where `activeWorkbenchObject` is true only for a concrete view or exact Resource tab; New tab is excluded. Thus a selected Conversation or opened Task detail exposes the right pane at New tab, while clearing an auto-open context returns blank New Chat to full width when no saved preference or concrete object tab remains. Saved `true` shows the pane across wide routes; saved `false` hides it, including automatic object visibility. On narrow layouts, continue to use the transient manual overlay state and do not inherit the wide preference. New tab is ordered last and has a separate close control whenever at least one object tab remains; closing it selects the nearest remaining object without closing that view. When no object remains, New tab is the safe fallback and cannot be removed. The `+` chooser stays separate and can select New tab or add a view. Include all open tabs in Left/Right/Home/End and wrap behavior. Returning to New tab leaves other tabs open; closing an object still follows the existing left/first/New tab fallback. Selection does not steal composer focus, Conversation scroll or draft. No new animation is introduced; existing reduced-motion and split-resize behavior remains governed by `docs/MOTION.md` and T30.
- **Current New tab and Computer entry (A-152/A-153/A-154; A-146 plus search remains separate):** New tab shows “Search files or enter a URL”, then **Terminal, Changes, Side chat and Files** cards in that order. All four stay visible. Files is the only enabled card; Terminal, Changes and Side chat show prerequisites and cannot dispatch. Desktop is not a New launch card. In the separate `+` chooser, Desktop opens the idle setup tab and **Choose screen** stays disabled until its native owner path exists. Opening the tab starts no picker, capture, session or consent; it explicitly states no screen is being captured. The grid reflows four/two/one columns at the specified content-width thresholds. The New field opens exact Workspace Resource matches through their owner, accepts manual HTTP(S) preview only, rejects other schemes and filters Files for unmatched plain text. A future LIVE preview requires the served Computer owner path and separate local-view consent; AC-027 selects the owner-confirmed session without focus/chat-scroll/draft loss and respects dismissal. The global Take over/Stop run strip follows the Computer LLD and is active only during owner-confirmed agent-owned mediated input. Take over fences input without cancelling reasoning; Stop run separately requests owning Conversation/Task cancellation and waits for confirmed quiescence; sending a message does neither. No route, state, provider, capture, API, schema or authority is added by A-152/A-153.
- **API/data contract:** no new route, command, event, MCP tool, schema, migration, domain row, preference authority or receipt. Reuse the existing Workspace-local boolean visibility preference and ephemeral tab state. The current Task route still performs its exact `get_task` owner read before Task details render; showing New tab beside the route does not authorize or imply Task data.
- **Failure and recovery:** Saved `true`/`false` wins deterministically; unavailable or unreadable preference falls back to the context/object default. Workspace switch clears context and object references using existing keyed route state. A revoked/missing/stale Task or Resource shows the existing owner error and never reveals cached detail; the passive New tab can remain. Closing the pane detaches only the view and cannot cancel work. Narrow overlay dismissal and Escape return focus without changing wide preference. Provider loss never leaves a live Computer frame or enabled action claim.
- **Acceptance:**
  - [x] Historical T32/A-140 checkpoint: on a wide layout with no saved preference, selecting an existing Conversation displayed New tab beside it; blank New Chat remains closed (rendered CODE/UI at that checkpoint; superseded by T33/A-155).
  - [x] Historical T32/A-140 checkpoint: opening Task detail displayed the companion New tab while the Task page still performs its exact owner lookup first (rendered CODE/UI at that checkpoint; superseded by T33/A-155).
  - [x] A Task revoked after the Recents exact owner read but before Work detail's second read shows the normalized owner error without stale content; the passive New tab does not bypass the Task owner (production-rendered CODE/UI).
  - [x] Historical T32/A-140 checkpoint: saved `true` showed and saved `false` hid the wide pane from selected Conversation/Task routes without changing the owner route (rendered CODE/UI at that checkpoint; current behavior is rechecked by T34).
  - [x] Workspace switch clears prior selected-work context and object tabs; the destination Workspace's own saved visibility preference applies (production-rendered CODE/UI).
  - [x] Source-level tab model verifies New tab closes while objects remain, selects an object fallback without closing it, can be reopened through `+`, and remains the safe sole-tab fallback.
  - [x] Historical T32 production-rendered Chrome verifies New-tab close/reopen/fallback and the then-current A-140 selected Conversation/Task visibility, saved show/hide, New Chat clearing, explicit pane open, revoked Task owner revalidation and Workspace-switch object isolation; A-140 route visibility is historical and superseded by T33/A-155.
  - [x] Historical A-148 source-level registry tests verified the former card layout; this evidence does not verify A-150.
  - [x] Production-rendered Chrome 158.0.8127.38 verifies the A-145 **Apps** heading, four compact vertical rows and readiness/blocker copy at wide and drawer widths, absent duplicate More tools/Browse all views controls, and all nine registered views in searchable `+` (27/27 Workbench rendered checks; historical composition before A-146).
  - [x] A text-only active turn retains its central Stop/status and does not create a duplicate Run tab; Computer/Take over/Stop run are not fabricated.
  - [x] Narrow drawer is manually opened; focus wraps to the first visible control, Escape restores focus, resizing and reduced motion are rendered-checked.
  - [x] Opening and closing the side pane retains the unsent central Conversation draft (production-rendered CODE/UI); the object pane does not take composer ownership.
  - [x] Historical A-140 checkpoint: focused source tests 20/20, rendered checks 24/24, TypeScript 0 and Feature 008 structural validation 21/21; this predates A-141/A-142/A-143/A-144 and is not current rendered evidence.
  - [x] Current focused Workbench source tests passed 23/23 after A-145; TypeScript exited 0 and production-rendered Chrome passed 27/27. Exact evidence and the stale copy assertion encountered on the first rendered run are in `CURRENT-RUN.md`.
  - [x] A-146 corrects search placement: clean Apps-only New tab and unified Resource/HTTP(S)/view search in `+`. Focused source tests passed 23/23, TypeScript exited 0, rendered-script syntax check exited 0, and production-built Chrome 158.0.8127.38 passed 28/28 Workbench checks, including Enter/Space opening and focusing the chooser search. The first rendered runs exposed and fixed keyboard activation/focus; exact results are in `CURRENT-RUN.md`. This establishes shell CODE/UI, not package approval or native qualification.
  - [x] A-147 chooser checkpoint: Files, Terminal, Changes, Canvas and Side chat appear directly below the chooser search;
  - [x] Historical A-148 changed the New tab from the Apps/vertical list to centered Terminal/Changes/Side chat/Files cards with 4/2/1-column breakpoints. Its 24/24 focused, zero-exit TypeScript/syntax and 30/30 rendered results apply only to that former layout and remain in CURRENT-RUN.md.
  - [x] A-151 source-level Workbench layout/tab/registry checks passed 24/24 and verify Changes/Desktop/Terminal/Files order, Desktop's disabled state, Side chat retention in +, and no fake Computer tab.
  - [x] A-151 TypeScript exited 0; production-built Chrome 158.0.8127.38 passed 30/30 Workbench checks for exact card order, disabled readiness/no fake Desktop view, + discovery and alias search, HTTP(S)-only manual preview, Files filtering, tab recovery, split geometry/resizing, reduced motion and keyboard focus. The rendered result is CODE/UI and does not qualify a native provider.
  - [x] A-152 source tests pass 24/24; `pnpm exec tsc --noEmit` and `node --check scripts/check-rendered-ui.mjs` exit 0. These checks cover Terminal/Changes/Side chat/Files order and Desktop as a contextual + chooser object, not a generic launcher.
  - [x] A-152 production-rendered Workbench group passes 33/33 in production-built Chrome 158.0.8127.38. The final checks include draft retention, Task revocation between two exact owner reads, and Workspace-switch object clearing with the destination preference. One fixture setup interaction and one over-specific assertion against normalized public error copy were corrected before the passing run.
   - [x] A-153 preserves the four New cards and opens the idle Desktop setup from `+`; the screen action remains disabled, the setup uses one concise status card, and no duplicate blocker panel or screen frame appears. A-154 moves the one-column breakpoint to 319 CSS px after the rendered 350 px drawer measured 309 px of card content and exposed cramped two-column cards. Focused source tests pass 24/24; TypeScript and script syntax exit 0; production-built Chrome 158.0.8127.38 passes 34/34 Workbench checks. The first rendered attempt exposed an assertion using strict equality for a returned object; the assertion now uses deep equality, and the rerun passes. The single-card regression is included in the existing rendered check and is reverified in CURRENT-RUN.
  - [x] T32's selected-work sidebar behavior and interaction matrix is complete at CODE/UI evidence level. Packaged desktop, provider journeys and native qualification remain separate gates; this does not establish INTEGRATED or QUALIFIED status.
- **Command:** from `apps/litecowork-ui`: `node --experimental-transform-types --test tests/workbench-layout.test.mjs tests/workbench-object-tabs.test.mjs tests/workbench-object-registry.test.mjs`; `pnpm exec tsc --noEmit`; `node --check scripts/check-rendered-ui.mjs`; `$env:LITECOWORK_RENDERED_CHECK_GROUP='workbench-layout'; pnpm test:browser`. From repository root: `python .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer` and applicable design/Markdown validators.
- **A-154 rendered responsive correction:** the measured card container is one column at 319 CSS px or below, two columns from 320–639 px, and four columns above 639 px. The 350 px drawer case now renders a single readable column without hiding any New action. Desktop setup uses one status card, with no second generic unavailable notice. The exact rendered and documentation results for this correction are recorded in `CURRENT-RUN.md`. This is not provider availability or Computer qualification.

- **Verification:** From `apps/litecowork-ui`, `node --experimental-transform-types --test tests/workbench-layout.test.mjs tests/workbench-object-tabs.test.mjs tests/workbench-object-registry.test.mjs` passed 24/24; `pnpm exec tsc --noEmit` exited 0; `node --check scripts/check-rendered-ui.mjs` exited 0; `$env:LITECOWORK_RENDERED_CHECK_GROUP='workbench-layout'; pnpm test:browser` passed 34/34 in production-built Chrome 158.0.8127.38. Rendered coverage includes the New action order, separate Desktop setup entry, disabled screen selection/no frame, URL/search policy, tabs, split resize, reduced motion, narrow keyboard handling, chat-draft retention, Task revalidation after revocation, and Workspace-switch isolation. The first A-153 rendered attempt exposed a strict-equality assertion on a returned object; deep equality fixed the test, and the rerun passed. `python .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer` passed for 21 packages (structural only); design-owner consistency checked 390 documents/86,280 lines with 36 assertions and 0 issues; strict Markdown checked 379 files/84,547 lines with 0 broken links; strict design-depth checked 385 files/84,719 lines, 12 domains, 254 functions, 201 Settings rows, 236 routes (184 served/52 target), 107 tables and 21 packages with 0 findings. These validators do not prove owner acceptance, runtime integration or qualification.
- **Evidence boundary:** this task is shell CODE/UI. Computer capture/control, managed Browser, real Terminal, Side chat, subagent projection, packaged E2E and native Windows/Linux qualification remain separate owner gates.
- **Stop:** do not hide the pane for selected existing work without an explicit saved false; do not show it for blank New Chat by default; do not enable provider actions from registry metadata; do not claim Feature 008 acceptance or release qualification.

## 008-T33 - Correct automatic right-workspace visibility

- **Status:** USER-DELEGATED CODE/UI COMPLETE for its historical A-155 behavior; **superseded by 008-T34 / A-156** after the product owner reported the right workspace still behaved incorrectly. Its tests remain valid evidence for the superseded closed-on-selection rule only. Feature 008 revision 1.1 remains IN_REVIEW, not owner-ratified.
- **Depends on:** T32 shell, object-tab registry and exact owner reads; Feature 001 Conversation selection; Feature 005 Task owner read; Feature 011 local layout preference and narrow drawer.
- **Owner:** Desktop UI and Desktop shell; Conversation and Task owners retain their records and reads; Computer owner retains AC-027 session/consent state.
- **Allowed paths:** `apps/litecowork-ui/src/App.tsx`; `apps/litecowork-ui/src/workbench/workbench-layout.ts`; focused Workbench tests and rendered checks; Feature 008 README/SPEC/PLAN/TASKS/DATA-MODEL/WIRING/UI behavior contract; `docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md`; `docs/DESKTOP-SHELL-LLD.md`; `docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md`; `docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md`; `docs/MOTION.md`; `docs/V1-UI-SCREEN-CONTRACT.md`; `docs/V1-UI-ACTION-STATE-LEDGER.md`; `docs/IMPLEMENTATION-MASTER-PLAN.md`; `docs/IMPLEMENTATION-STATUS.md`; `CURRENT-RUN.md`.
- **Contract:** A-155 / SPEC AC-030 and AC-035; AC-027 for live Computer view and dismissal.
- **Change intent:** Keep the generic New launcher closed when only a Conversation or Task route is selected. On wide layouts, use the saved Workspace-local visibility if present; otherwise show the pane only for an active exact owner-authorized Workbench object. Explicit saved `true` shows New; explicit saved `false` suppresses contextual object and Computer preview auto-open. Keep the narrow drawer manually opened. A real LIVE Computer session and separate local-view consent may select its view only when visibility allows and the user has not dismissed that session; keep the persistent control strip and Show computer route outside the pane. Never fabricate a screen, use untrusted provider output as an object reference, steal focus, move chat scroll, discard a draft, or change New-tab cards. Ordinary text-only status/Stop stays in chat. No API/event/schema/migration/route/provider/permission is introduced.
- **Acceptance:**
  - [x] With no saved preference, selecting an existing Conversation, opening Task detail, or running a text-only turn leaves the wide pane closed and does not show the generic New pane.
  - [x] An exact owner-authorized view/Resource tab opens the pane if there is no saved hide; saved `false` wins, saved `true` opens New on wide routes.
  - [x] Explicit open shows New without changing the central composer; explicit close persists false; Workspace-local values do not leak across Workspace changes.
  - [x] Narrow drawer remains user-opened and does not inherit the desktop preference.
  - [x] Current code renders no Computer preview/control; the target requires an owner-confirmed LIVE session plus separate local-view consent, respects saved hide and per-session dismissal, and keeps Take over/Stop reachable outside the pane. The real provider/control path remains separate AC-027 work and is not claimed here.
  - [x] Conversation focus, scroll and unsent draft are preserved; existing reduced-motion behavior remains unchanged.
- **Command:** focused `workbench-layout`, `workbench-object-tabs`, `workbench-object-registry` tests; rendered `workbench-layout`; `pnpm exec tsc --noEmit`; `python .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer`; Markdown/design consistency checks.
- **Evidence:** record exact source, rendered and validator results in CURRENT-RUN.md and implementation status. CODE/UI evidence does not establish package acceptance, provider integration, packaged E2E or native qualification.
- **Stop:** no route-driven generic launcher, no hidden Computer frame/control, no API/schema invention, and no claim of INTEGRATED/QUALIFIED.

## 008-T34 - Restore the selected-work companion workspace (A-156)

Audit follow-up: retain the raw stored width independently from the clamped current split, so widening after a narrow startup restores the preferred width. Files shows an explicit retry on a failed list request and suppresses empty-state copy during failure or loading. Rendered and packaged verification remain open.

- **Status:** USER-DELEGATED CODE/UI COMPLETE (2026-11-29); Feature 008 revision 1.1 remains IN_REVIEW, not owner-ratified.
- **Depends on:** T30 split sizing and tab composition; T32 owner-backed objects; T33 preference and narrow-drawer semantics; Feature 001 Conversation selection; Feature 005 same-Workspace Task detail; Feature 011 Workspace-local preference.
- **Owner:** Desktop shell controls presentation only; Conversation, Task, Resource, Computer session, consent and cancellation records remain with their existing owners.
- **Allowed paths:** `apps/litecowork-ui/src/App.tsx`; `apps/litecowork-ui/src/workbench/workbench-layout.ts`; focused Workbench test sources and `apps/litecowork-ui/scripts/check-rendered-ui.mjs`; Feature 008 README/SPEC/PLAN/TASKS/DATA-MODEL/WIRING/UI behavior contract; `docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md`; `docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md`; `docs/DESKTOP-SHELL-LLD.md`; `docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md`; `docs/V1-UI-SCREEN-CONTRACT.md`; `docs/V1-UI-ACTION-STATE-LEDGER.md`; `docs/IMPLEMENTATION-MASTER-PLAN.md`; `docs/IMPLEMENTATION-STATUS.md`; `CURRENT-RUN.md`.
- **Contract:** A-156 and Feature 008 AC-035/AC-036; AC-027 continues to own live Computer selection, local-view consent, per-session dismissal and the always-reachable control strip.
- **Change intent:** On wide layouts, selected existing Conversation and opened Task detail in the current Workspace open their companion workspace by default; exact active owner-authorized view/resource also opens it. Explicit saved `false` wins; explicit saved `true` opens the workspace on any wide route. Blank New Chat stays full-width by default. Narrow layout stays a user-opened drawer. Task context from another Workspace never opens the pane. Existing Conversation status, Stop and reported activity remain central. No click on a tab may start a provider/process/capture or create authority. A LIVE Computer view still requires owner-confirmed session plus separate local-view consent; Take over fences mediated computer input, Stop run requests run cancellation and waits for owner quiescence, and sending a message does neither.
- **HLD/LLD:** App shell derives context from the selected existing Conversation, an opened Task whose Workspace matches the selected Workspace, or an active owner-authorized Workbench object. The saved Workspace-local boolean is applied after context derivation; `false` wins and `true` opens the workspace on wide routes. New Chat with no Conversation and no active object stays full-width. The narrow drawer stays user-opened. `getWorkbenchContainerWidth` measures `.workspace-shell`, the exact split owner; without a saved pane width the 62% default tracks that current container after viewport changes. A pointer/keyboard resize persists a device-local width and clamps it against the current container. This corrects the stale first-measurement case where `#main-content` could be wider than the split's already-computed default. Reduced-motion, chat focus/scroll/draft, object authorization, Workspace state, and provider/Trust boundaries remain unchanged.
- **Acceptance:**
  - [x] Existing Conversation opens the right workspace with no stored preference; explicit hide closes it and remains effective.
  - [x] Same-Workspace Task detail opens the right workspace; stale/cross-Workspace Task context does not. The rendered case revalidates exact Task ownership and keeps revoked content hidden.
  - [x] Blank New Chat remains full-width with no stored preference; explicit show may open the workspace.
  - [x] Existing Computer visibility remains gated by AC-027; no saved hide, consent or per-session dismissal rule was bypassed, and no fake live frame/control was added.
  - [x] Composer draft, focus, chat scroll, owner reauthorization, tab state, narrow drawer and reduced-motion behavior remain covered by the rendered interaction group.
  - [x] With no saved width, default width tracks the measured split container; explicit pointer/keyboard sizing remains persisted and bounded after resize.
- **Command:** `node --experimental-transform-types --test tests/workbench-layout.test.mjs tests/workbench-object-tabs.test.mjs tests/workbench-object-registry.test.mjs`; `pnpm exec tsc --noEmit`; production-rendered Chrome Workbench checks; applicable feature/Markdown/design validators.
- **Evidence:** 25/25 focused Workbench source tests, `pnpm exec tsc --noEmit` exit 0, and 34/34 production-rendered Chrome Workbench checks at 158.0.8127.38. The first render run exposed a stale default width after the split container changed; a follow-up exposed width state being ignored during pointer drag before mouseup. Both were fixed and the rendered group rerun to completion. A later source-level run also found two static assertions still referring to the former `#main-content` width source; they now assert the actual `.workspace-shell` split measurement, and the focused suite passes 25/25. This is CODE/UI only. Packaged Tauri, Computer provider, native platform qualification and formal package acceptance remain separate. Exact commands and open release gates are in CURRENT-RUN and IMPLEMENTATION-STATUS.
- **Stop:** no route/event/schema/migration/provider/permission invention; no fake live screen or takeover button; do not claim INTEGRATED or QUALIFIED.
