# Plan - Workbench Browser Terminal and Computer

> **Revision 1.1 scope revision (2026-11-12): IN_REVIEW / TARGET.** The user explicitly requested whole-laptop Computer observation and immediate manual takeover, rejecting the earlier browser-only substitution. Revision 1.0 owner acceptance (2026-11-09) and B-32 deferral below are historical authority for that revision; they are not acceptance of this extension. Implementation remains unchanged and Computer remains UNAVAILABLE. The revised owner design is [Computer observation and control LLD](../../docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md). No new provider, transport, route or qualification is approved by this documentation pass.

**Feature:** 008 | **Status:** IN_REVIEW (revision 1.1); revision 1.0 ACCEPTED/LOCKED - owner-accepted 2026-11-09; authorizes implementation; not a claim of implementation or qualification.

**USER-DELEGATED sequencing update (2026-11-27;
**Spec revision:** 1.1 IN_REVIEW (1.0 historical baseline)

## Phases

1. SPEC section 5 blockers B-22, B-23 and B-32 are ACCEPTED (2026-11-09). Workbench truthfulness baseline (A-51) is verified in source; finish Activity fallthrough and the Computer UNAVAILABLE surface.
2. Promote accepted browser, terminal, Activity and Diff interfaces in the canonical owner docs and `docs/schemas/` (OpenAPI, events, error codes, allocated immutable `sqlite-v42.sql`) in one reviewed change.
3. Browser lane (Windows x64 row first): storage, managed Chromium provider, service/routes/bridge, UI, recovery.
4. Terminal lane (Linux x64 row first, after Feature 005 admits a bubblewrap Environment): storage, discovery and PTY, service/routes/bridge, UI, recovery. Windows ConPTY waits on Feature 005 B-35.
5. Activity and Diff lanes (independent of providers): read projection and exact-revision diff.
6. Cross-layer traces, packaged E2E-08 qualification on each row, documentation sync, VERIFIED transition.

The ordered task list is [TASKS.md](TASKS.md).

## Dependency DAG

- T01 (contract promotion) blocks every implementation task except T02 (UI truthfulness) and T19 (the source-only iframe sandbox correction); the product owner delegated T19's pre-provider sequencing on 2026-11-19 because the unsafe preview already exists and T19 does not mount or authorize Browser operations.
- Browser T03-T07, terminal T08-T13, Activity T14 and Diff T15 are independent lanes; T16-T18 close the package, T19 is the independent pre-provider iframe safety task, and T20 adds the user-invoked Git worktree/GitHub PR surface.
- External side effects never run inside the transactions declared in WIRING.yaml.
- Feature 001 remains a prerequisite wherever this slice needs a committed Conversation turn.

## Owners and file scope

Owners: Desktop shell, Environments, Browser provider, Trust, Desktop UI.
Allowed implementation paths are listed per task. The active source tree is in apps/ and crates/. Changes remain limited to the task-owned paths and require package acceptance, a clean selected worktree, and source/contract/UI/test reconciliation.

## Migration, rollout, rollback

Browser session/lease/receipt and terminal session/receipt records need one new immutable SQLite migration (`docs/schemas/sqlite-v42.sql` per the Migration allocation in docs/LITECOWORK-BUILD-TASKS.md; v34 was wired in the 2026-11-20 checkout and v35-v36 are now wired; take the next free number if another package merges first), promoted by T01 and implemented by T03/T08. Activity and Diff add no tables. Rollback is revert to the previous committed revision and refuse new admission that needs the new field.

## Risks

- Implementing a provider before its contract is promoted (T01).
- Claiming terminal qualification on Windows before Feature 005 B-35, or from WSL2.
- Treating archive CODE as current qualification.
- Collapsing distinct states into one UI boolean.

## Verification gates

- `python3 .specify/scripts/validate_feature_package.py`
- Owner acceptance recorded 2026-11-09
- TASKS.md commands and denial, replay, restart and cancel cases
- Packaged E2E-08 on each release-matrix row

## DeepSeek Harness proposals (PROPOSED, owner review required)

PROPOSED only; see the matching section in [TASKS.md](TASKS.md). Nothing here changes the accepted design of this package. Owner review is required first.

- **P-45 Default-deny webview and session permissions, including the main one, plus a guest network filter** (touches this package; row owned by package 019). Class **ADAPT**. Design impact if accepted: T06 of package 019; T04 and T06 of package 008. Deferral: Needs a packaged webview run on the Windows laptop and native Linux; DEFERRED with B-43. Upstream: [src/browser-guests.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/browser-guests.ts), [src/microphone-permissions.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/microphone-permissions.ts), [src/policy-test-auth.ts](https://github.com/deepseek-ai/deepseek-harness/blob/fcc0ad462172522aaf5c93a7b2e01f6b9f0b0159/apps/desktop/src/policy-test-auth.ts). Study: [desktop study](../../docs/DEEPSEEK-HARNESS-DESKTOP-DEEP-DIVE-2026-11.md) Sections 9 and 14 (row P-45).


## Revision 1.1 phases and gates (IN_REVIEW)

T22 (review attachment, permits, B-32 revision and terminal scope) -> T23 (same-change owner prose + API/event/error/migration promotion) -> T24 (observation-only real laptop capture) -> T25 (separately qualified mediated input). T23 -> T26 (compact object tabs, +, Canvas and terminal defaults/input); terminal execution still depends on T10/T11 and existing T09/T12 platform blockers. T20 + Feature 005 T21 + Feature 015 T23 -> T28 (revision-anchored comments); exact authorized MCP transport plus promoted invocation host contract -> T29 (MCP Apps). T24/T25/T26/T28/T29 -> T27 (full trace and packaged native qualification). No new migration allocation is assumed; check next free number at promotion. Capture/input provider and transport choices in the Computer LLD are recommendations requiring measured spikes, not owner-approved dependencies.

The 2026-11-14 universal-workspace refinement stays in the T22/T26 review lane: compact left navigation, contextual object tabs, searchable object discovery, truthful per-owner readiness and reauthorization on reopen. It creates no domain entity or public API by itself. External-app handoff, ACP subagent exposure and additional provider families require their own owner decision/qualification; none is inferred from this UI shell.

The 2026-11-26 A-126 navigation refinement is cross-feature: Feature 011 owns route grouping and Recents/Needs You compositions; Feature 008 owns the right Workbench. T22 records this USER-DELEGATED TARGET / IN_REVIEW coordination. Historical A-140/T32 briefly made selected Conversation or Task route open New; USER-DELEGATED A-155/T33 now supersedes that visibility default. On wide layouts route selection alone leaves New closed; saved `true` shows and saved `false` hides, and without a saved preference only an exact active owner-authorized object tab may show its own view. Blank/text-only chat remains full-width; the narrow drawer remains user-opened. A-141/T32 makes New tab closeable beside an object tab, preserves it as the sole-tab fallback, and keeps the separate + chooser able to reopen it. A-142/T32 excludes New tab from the concrete active-object visibility signal. Historical A-145/T32 used an Apps heading and vertical list; A-148/T32 supplied four cards; A-149/T32 removed them in favor of a Files-only empty state; A-150/T32 restored Terminal, Changes, Side chat, Files cards. A-151 briefly put Desktop in the New row and moved Side chat into +; current A-152/T32 restores the reference order **Terminal, Changes, Side chat, Files** beneath the file/URL field. Cards remain visible irrespective of readiness; unavailable owners keep their actions disabled with a current blocker, while Files is enabled in this build. Desktop is a contextual Computer session view in the searchable + catalog; an actual frame requires a real LIVE session and separate local-view consent. AC-027 selects the actual Computer object when those owner facts exist, without taking focus, moving chat scroll or dropping the composer draft, and respects per-session dismissal; explicit saved hide still suppresses pane auto-open. The separate + chooser retains the full searchable file/URL/app catalog. The persistent control strip appears while agent-owned mediated input is active, with Take over fencing input and Stop run separately requesting owning-run cancellation. No provider/capture/authority is created by layout. T32 rendered results are historical; current route-visibility CODE/UI results are tracked by T33. Feature 008 revision 1.1 remains IN_REVIEW; no provider or package is thereby qualified.

The 2026-11-17 Browser Settings refinement also stays in T22 review. The Browser & Computer category is target navigation, not a mounted screen. Before promotion, T22 must resolve its cross-feature dependency on Features 001/002 for provider-specific proof of LiteCowork-mediated Browser-tool provisioning; ACP alone is insufficient. Browser permission display must report the owning service's effective outcome and contributing readiness/policy/OS reasons without UI-invented precedence. Existing-Chrome attachment remains a separate per-session consent path, and staged profile import/cleanup must cross a durable owner intent boundary before external provider effects. No route, schema, migration, or Settings control is promoted by this plan update.

A-146/T32 placed unified Workspace-file/HTTP(S)-preview/app search in the header plus chooser, preserving exact Resource revisions, manual HTTP(S)-only preview, owner readiness, fail-closed unsupported schemes and Files-filter fallback. A-150 adds a New-tab field focused on opening files and URLs while retaining the separate + chooser for object/action discovery. Search actions continue through exact Resource owners or the manual HTTP(S) preview; unsupported schemes fail closed.

A-147/T32 established the common chooser actions; A-149/T32 promoted Desktop/Computer directly after Files, Terminal, Changes, Canvas and Side chat. A-152 keeps that + order and removes Desktop from generic New actions; New instead presents Terminal, Changes, Side chat and Files. More views contains Activity, Browser preview and Subagents. A-153 makes the Desktop setup explanation reachable from `+` before its provider exists; the underlying Choose screen, capture and live-preview actions remain unavailable until the Computer owner path is served, a real LIVE session exists, and separate local-view consent is confirmed. Search, blocker exposure, New-tab reopen and Files-filter behavior remain. This is discoverability only; it adds no provider readiness or qualification.

A-149/T32's Files-only empty state and A-150/T32 card composition were superseded after the user clarified that the Workbench must include both the standard work surfaces and the computer screen during actual Computer work. A-151's attempt to meet this by placing a disabled Desktop tile in New displaced Side chat and conflated session viewing with launching. Current A-152/T32 uses the reference New actions Terminal, Changes, Side chat and Files. Desktop remains contextual: `+` opens its idle setup surface under A-153, while a real Computer object tab and live frame require an owner-confirmed LIVE session and separate local-view consent. When those owner facts are served, AC-027 selects that live session without taking focus or losing drafts. While the agent owns mediated input, the Computer LLD’s persistent global Take over/Stop run strip remains outside captured content. Take over fences mediated input but does not cancel reasoning; Stop run separately requests owning Conversation/Task cancellation and waits for owner-confirmed quiescence; sending a message does neither. This presentation correction adds no provider, route, state, schema or authority. Verification and native/packaged qualification are separately tracked in T32 and CURRENT-RUN.

A-127 adds two further target lanes. T28 consumes Feature 008's exact VCS diff identity and Feature 015's durable typed review-comment batch; it adds no write authority. T29 consumes only a qualified MCP capability path and the pinned MCP Apps specification; it is an optional Workbench object with semantic fallback and a per-OS WebView isolation gate. Neither is inferred from ACP support, and both belong in E2E-08/package completion before V1 release claims.

Roll out observation-only before agent input; feature gates distinguish local-view READY, agent-disclosure readiness and input readiness. Rollback revokes permits/fences input and stops capture, preserving durable ambiguous Effect/receipt records; never replay commands or revive old streams. Desktop observation is independent of B-35, but does not remove any Task/agent terminal isolation gate. Exact Windows laptop qualification comes first for Computer investigation, while existing Linux-first terminal qualification is unchanged. Do not count WSL as either native desktop row.

Required evidence includes picker cancel/denial, source removal, privacy pause, USER-owner local view, expired disclosure permit, slow consumer/over-bound memory, physical mouse/key interference, immediate takeover under load, takeover while the target app is foreground and LiteCowork is backgrounded, shortcut conflict/registration loss, stale geometry, partial injection, two-window/Workspace input conflict, timeout-after-dispatch, restart/reconnect and explicit Return. If no out-of-app takeover trigger is qualified on an OS/provider row, that row remains observation-only. Reconcile the old Computer-unavailable release row only with recorded owner review.

**A-153 T32 UI correction (USER-DELEGATED CODE/UI; no provider promotion):** the Desktop catalog entry opens the idle explanatory setup tab, while its Choose screen action stays disabled until the native capture and consent owner path exists. This closes a reachability gap in the UI only. It does not add a Computer provider, route, consent, Environment, session, capture, schema or qualification, and does not clear E2E-08 or any native platform gate.


**A-154 T32 responsive correction (USER-DELEGATED CODE/UI; no provider promotion):** derive the New-card layout from the card container width. Use four columns above 639 CSS px, two columns from 320–639 px, and one column at 319 CSS px or below. A rendered 350 px drawer produced a 309 px card area, exposing that the previous 299 px breakpoint left cards cramped in two columns. Keep the full four-action order visible. The idle Desktop setup renders one status card and no duplicate unavailable notice. This is a UI fix within T32; provider implementation, packaged E2E-08 and native platform qualification remain later gates.

**A-155 / T33 sequencing (2026-11-28; USER-DELEGATED CODE/UI):** T33 supersedes only A-140's route-selection auto-open rule. It follows T32's measured split/object-tab implementation and precedes further right-workspace qualification. Keep no-preference route selection closed; use explicit Workspace-local visibility and exact owner-authorized objects; keep LIVE Computer preview and dismissal under AC-027. No migration or owner API is required. Then continue T24/T25 native Computer work, T26 integration and T27 packaged qualification on supported rows.

## Cross-feature qualification review

Map this package to the [personal work journeys](../../docs/PERSONAL-WORK.md) and [execution tests](../../docs/PERSONAL-WORK-LLD.md) before promotion. These proposals do not change package approval or qualification.
