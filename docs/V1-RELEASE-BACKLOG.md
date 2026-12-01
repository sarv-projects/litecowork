# LiteCowork V1 release backlog

This is a planning index. [The release contract](V1-PRODUCT-RELEASE-CONTRACT.md) governs scope. The [feature packages](../specs/README.md) hold the individual task IDs, dependencies, allowed paths and acceptance criteria. [Current evidence](IMPLEMENTATION-STATUS.md) and the [qualification matrix](release/QUALIFICATION-MATRIX.md) govern implementation and release claims.

The latest task inventory records 429 entries across 21 active packages, with zero entries marked VERIFIED. Zero of 16 adopted journeys have a passing release cell. The most recent completed full UI run remains 713 passed, 15 failed and 5 skipped. The focused Recents and Workbench model/layout run passed 17/17, the earlier TypeScript run exited 0, and all 21 feature packages passed structural validation. The focused OpenCode run returned 13 passed and 1 failed before compiling the later EOF-after-abort test.

## Dirty checkout and complete task inventories

At intake, `main` was at `53e6e02b7ed2ef8f147875c58c0948ac05a0dd82`, level with the local `origin/main` tracking reference, in one worktree. Nothing was staged. There were 112 modified tracked paths and 37 untracked files. The tracked diff reported 9,782 additions and 4,706 deletions before normalizing line-ending noise.

- [Dirty-tree inventory](audit/DIRTY-TREE-RELEASE-INVENTORY.csv) records every intake path, Git status, tracked diff size, working text line count, review group and next check. The inventory decoded the files and accounted for each dirty path. Semantic review is complete only for the files named in the [line-review checkpoint](audit/REPOSITORY-LINE-REVIEW-2026-11-29.md), with additional targeted checks below.
- [Feature task inventory](audit/V1-FEATURE-TASK-INVENTORY.csv) indexes every current task heading, including completed and historical entries, with the live label, owning file and line, dependencies and owner. Use the owning package for acceptance criteria and task scope. The two inventory outputs postdate the intake snapshot.

## Repair order and exit checks

| Order | Repair batch | Exit check |
|---|---|---|
| 1 | **Conversation settlement regression.** Fix the remaining permission-loop fixture that checks service-before-poll but still expects `EmptyResponse` after stream EOF. Confirm `Transport` outside Stop and `StopUnconfirmed` after abort. Rebuild with the later regression included. Keep the live completion/Stop claim gated on the pinned provider. | Focused adapter and supervisor recovery checks pass. The EOF case cannot settle CANCELLED or complete from provisional text. |
| 2 | **Runtime readiness and Windows packaging.** Cover durable catalog state on post-registration Operator/cleanup-worker startup failure. Verify the precise Windows directory access needed by the privacy self-test without broadening ancestor requirements. Bundle the Runtime and Windows helper hunks with their native tests. | Startup failure cannot leave a durable usable READY record. Privacy checks pass for the intended native Windows profile and fail on unsafe paths. |
| 3 | **Desktop integration and baseline.** Reconcile untracked Recents, Needs You, shell and Workbench modules with `App.tsx`, native bridge pagination, and rendered fixtures. Cover long objectives, Artifact list provenance, first-page rail, Files retry, focus and width restore. Repair stale Workbench fixtures and reproduce remaining SSR/browser failures. | All intended imports exist in the candidate tree, focused rendered groups and a complete pinned UI run pass, and pending UI results are recorded accurately. |
| 4 | **Separate contract changes by owner and release status.** Review the MCP frame operation description against the mounted handler and narrower observed-skill frame plumbing. Treat the Feature 015 review-batch steering contract as its own target change until Task owner admission is wired. Check the RichPresentation schema diff and shared corpus as one change. Carry the ACP pin JSON with the source that depends on it. | Owner prose, API, event/schema, generated client and route classification agree. Tests prove the served behavior actually described. |
| 5 | **Qualify the first complete Chat path.** Prove current packaged native install, first Workspace, readiness, real sign-in/bind/send, permission decisions and supported input requests, Stop/retry, restart and no duplicate dispatch. Add bounded ACP negotiation/read/cancel before a second agent is exposed. | E2E-01 on the declared rows, followed by E2E-02, E2E-03 and E2E-14 as their owners become ready. |
| 6 | **Deliver one real Task and one Connection write.** Use the existing Linux-first Attempt/Environment/Trust contract, exact mediated edit, receipt reconciliation and independent verification. Build Task controls through that path and provider Connection read/write with real auth. | E2E-04, E2E-05 and E2E-15 have real evidence. Windows Task/Terminal remains gated on B-35. |
| 7 | **Complete dependent product journeys.** Run Workbench and Computer input ownership, LiteSPM lifecycle, professional Artifact and Saved View, rich-answer provider path, Coworker/memory scopes, Automation execution/delivery, backup, usage and support. | Each remaining adopted journey has its own packaged evidence. Feature 023 acceptance is explicit and conditional E2E-13 remains tied to an actual qualified adapter. |
| 8 | **Release candidate and go/no-go.** Review all intended groups against their diffs, generate evidence from settled source, qualify signed Windows and native Linux packages, installer/update/uninstall, accessibility, performance, resilience and support. | Exact clean revision, declared OS/provider/auth, accepted evidence bundles and go/no-go record. |

**Batch 1 progress (2026-11-29 CODE):** the permission-loop fixture now expects `Transport` after stream EOF outside Stop. Focused `selected_adapter_conversation` passed **15/15** on this host. EOF-after-abort already asserted `StopUnconfirmed`. Live provider completion/Stop qualification remains open.

**Batch 2 progress (2026-11-29 CODE):** Operator and cleanup-worker start failures after READY now demote the durable catalog; already-DEGRADED paths stay local-only. Focused demotion tests passed **2/2**. Native Windows `READ_CONTROL` privacy self-test evidence remains open.

**Batch 3 progress (2026-11-29 CODE/UI):** Activity is a status-only openable surface; Workbench registry/layout/tabs/Recents model **36/36**; truthfulness SSR **11/11** after Linux Rollup restore. Full UI baseline and remaining SSR/browser failures still open.

**Batch 4 progress (2026-11-29 CODE/DOCS):** Generated `SteerTaskRequest` now matches the OpenAPI text|review-batch union (Feature 015 target-only; no steer handler mounted). MCP frame/message OpenAPI and API.md wording matches observed-host `McpSkill` plumbing and nonce equality without Connection/Invocation or single-use replay claims. RichPresentation corpus **3/3**; `api:check` and `tsc --noEmit` exit **0**.

**Batch 5 progress (2026-11-29 CODE):** ACP client requires initialize-before-dispatch, cancel-while-silent polling, and per-turn retained-update budgets; `acp_client_adapter` **10/10**; pin digest refreshed. Conversation Send now gates on a fresh READY AgentControlDescriptor surface (BYOA `UNKNOWN`/empty methods allowed; declared auth still needs `AUTHENTICATED`). Packaged OpenCode E2E-01 and production ACP dispatch remain open.

**Batch 6 progress (2026-11-29 CODE):** Feature 006-T04 brokered HTTP egress policy module landed (`brokered_http`); focused filter passed. ConnectionService and Task Attempt production callers remain open.

The two CSV inventories were checked for duplicate keys. All 149 intake paths resolved to files and all 429 task references resolved to their task headings.

## Product journeys

| Journey | Work left through release | Owning features |
|---|---|---|
| E2E-01 Conversation | Current packaged install, Runtime and Operator readiness, native OpenCode sign-in, binding and real Send. Confirm provider events, permission and supported user requests, stop fencing, exact retry, restart and no duplicate dispatch. | 001, 002, 011, 019 |
| E2E-02 Relay | Qualify a second dispatchable module, keep exact producer labels, send only bounded authorized context and Resource references, and prove A→B→A with recovery. Keep private transcript and credentials with the native agent. | 001, 002, 004 |
| E2E-03 Context | Native root providers, indexing and revalidation, selected revisions, atomic send-context admission and receipt, Context Used view, denial/revocation and restart exclusion. | 001, 003 |
| E2E-04 Safe Task | Plan submission and acceptance, Attempt admission, attested isolation, exact approved file write through Trust, receipt reconciliation, independent verification, cancellation and restart. Linux first. Windows needs B-35. | 005, 006, 015 |
| E2E-05 Connection | Real account authorization, secure token lifecycle, read, exact approved write, reconciliation of ambiguous results, revoke. Resolve rollout ordering for Environment-bound writes. | 005, 006 |
| E2E-06 LiteSPM | Resolve recorded deferral, pin the public bridge and native host support, preview/install/adopt with a LiteSPM receipt, then grant/use with a separate Core receipt. | 013 |
| E2E-07 Artifact | Create the first Artifact with provenance, Markdown authoring and publication, immutable revision compare, durable export and reopen with fidelity, recovery, professional format gates and Task outputs. | 007 |
| E2E-08 Workbench | Managed Browser profile and consent, browser takeover/return, real isolated PTY/ConPTY, revision-backed Changes and recorded Activity. Implement live Computer preview with separate consent and distinct Take over and Stop run. Prove native recovery and owner continuation. Windows Terminal needs B-35. | 008, 012 |
| E2E-09 Coworker | Coworker-originated chat, versioned scoped context and memory, presence and pause admission, revoke and restart isolation. | 003, 009, 020 |
| E2E-10 Automations | Scheduled and event-triggered occurrences, fencing paused Coworkers, Task execution, notification sender and durable delivery, quiet hours, timezone, misfire, retry and restart. | 005, 009, 010 |
| E2E-11 Rich answers | Provider intent through one canonical validated contract, after-commit publication, fallback with formatted answers off, Canvas continuity, provenance, owner-directed Saved View save/reopen/update, and denial of forged state transitions. | 007, 016 |
| E2E-12 Backup | Desktop export and restore, encrypted portability, boundaries and exclusions, staged recovery, provenance/tombstones, cancel, integrity and native resource limits. | 017 |
| E2E-14 History | Search, rename, archive/unarchive, delete and restart. Prove deletion excludes earlier content from retrieval, context and memory. | 001, 003, 014, 020 |
| E2E-15 Task controls | Pause/resume, typed steering, fenced handoff and child admission, budgets, activity and workers, cancellation fan-out, independent verification and recovery. | 005, 015 |
| E2E-16 Usage and support | Accurate local usage with unavailable values and confidence, crash/restart, bounded consented redacted support bundle and B-42 disposition. | 018, 019 |
| E2E-17 Memory | Remember, review, correct, revoke, restart and demonstrate scoped retrieval excludes revoked content. | 009, 020 |

E2E-13 is conditional on a qualified WorkflowBackend. Feature 023 needs an explicit MCP Connection/App acceptance trace. E2E-06 and E2E-11 have different acceptance conditions.

## Audit fixes still to close

- **Conversation and Runtime:** Verify incomplete OpenCode transport settlement, including timeout after text, EOF after abort, and exact restart replay. Add a catalog-state regression for an Operator or cleanup-worker startup failure after registration. Check Windows state-directory privacy where an ancestor allows traversal but restricts ACL inspection.
- **ACP:** Require successful version negotiation before dispatch, support bounded cancellation when the provider is silent, bound total turn data and exercise the real selected module's startup, send, Stop and recovery.
- **Desktop:** Verify the native Task cursor, long Task/Goal summaries, first-page rail separation, Artifact refresh source, Workbench width restore and Files error/retry changes. Reconcile stale Activity and launcher assertions in the rendered truthfulness tests.
- **MCP Connections and Apps:** Resolve disconnect versus revocation, the actor and live scope for App follow-ups, and the host authorization order. Align frame issuance and message validation with canonical binding, exact replay, expiry, teardown and event registration. Add packaged acceptance coverage for the actual Feature 023 journey.

## Cross-cutting work

- Finish shell accessibility, per-owner Quick access searches, truthful activity grouping, runtime keep-awake and stop/update readiness. Finish the [line review](audit/REPOSITORY-LINE-REVIEW-2026-11-29.md) and recheck the identified defects across native and rendered surfaces.
- Finish owner contract promotion where needed, including the Connection/App invocation scope, exact file Effects and Environment/Trust boundary, context receipt atomicity, Artifact export recovery, and Saved View lifecycle. Keep the [alignment register](CONTRADICTION-AND-ALIGNMENT-REGISTER.md) and canonical schemas in sync.
- Restore a complete green pinned UI and native test baseline. Finish current installer, signed Windows packages, native Linux package, update/uninstall and recovery, security and isolation checks, accessibility, soak, licensing/packaging decisions and support bundle checks.
- Record packaged CODE, SYSTEM and owner USER evidence on each exact declared native Windows/Linux row. Run the relevant denial, duplicate replay, ambiguity-after-dispatch, cancellation, crash and restart cases with realistic user data. Record the final go/no-go through 019-T23.

## Wave W0 — Confirmed P0/P1 Code, Schema, Bridge & CI Defects (2026-11-29 Audit; CODE FIXED 2026-11-30 / 2026-12-01)

Full read-only line-by-line audit (`1,549` active files, `HEAD 53e6e02` + dirty tree, `SCHEMA_VERSION = 38`, `245` OpenAPI ops = `202` served + `43` target-only, `4` served outside OpenAPI) logged `W0-01`–`W0-20`. All 20 items and the 8 `validate_architecture.py` schema/error-code findings have been addressed in `CODE` (2026-11-30 / 2026-12-01); packaged native Windows/Linux qualification and green full UI/Python test suites remain open gates before Wave W1+ expansion:

| ID | Priority | Area & Exact Location | Confirmed Defect / Blocker |
| --- | --- | --- | --- |
| `W0-01` | `P0` | `crates/storage-core/src/backup.rs` | `auth_attempts` (added in untracked `sqlite-v37.sql`) is unclassified in the backup table map, breaking `validate_backup_table_map()` and `create_backup`. |
| `W0-02` | `P0` | `crates/storage-sqlite/src/trust.rs:1689,2513,2145,3691` | Queries join on dropped `runtimes.workspace_id` (removed in v4) and guard on invalid `tasks.status` (`OPEN`/`WAITING_USER`); masked by hand-rolled test DDL instead of `migrate()`. |
| `W0-03` | `P0` | `crates/storage-sqlite/src/lib.rs:16975,22185` & `tests.rs:1072,2893` | `list_starting_task_planning_sessions` binds 2 params to `LIMIT ?3`; `migrate_with_failpoint` stops `verify_migration_record` at v31 (skipping v32–v37 upgrades); `tests.rs` retains stale `14..=34` and v33 downgrade assertions. |
| `W0-04` | `P0` | `apps/litecowork-ui/src-tauri/src/lib.rs:2972,2996,3106,3145,3180` | Five Tauri workspace commands strip `/workspaces` and call `/v1/{workspace_id}/...` instead of `/v1/workspaces/{workspace_id}/...`. |
| `W0-05` | `P0` | `apps/litecowork-ui/src-tauri/src/lib.rs:868` & `approval_bridge.rs:14` | `TaskPlanningBlocker` defines 10 variants (rejects `blockers.len() > 10`), crashing on Windows' 11th variant `WINDOWS_ENVIRONMENT_PROVIDER_UNAVAILABLE`; `approval_bridge.rs` deserializes `target_ref` as `ResourceRefWire` instead of `ApprovalTargetRef`. |
| `W0-06` | `P0` | `apps/litecoworkd/src/task_attempt_operator.rs` | All 6 untracked Feature 005 routes omit `ensure_workspace_owner`; `cancel_task` ignores `If-Match` and never mutates `tasks.status`; `recover_step` ignores `If-Match` and `{step_id}`. |
| `W0-07` | `P0` | `apps/litecoworkd/src/brokered_http.rs` | DNS rebinding TOCTOU (`pinned_addresses` never passed to `reqwest`); `is_blocked_v4` omits CGNAT (`100.64.0.0/10`) and `0.0.0.0/8`; 301/302/303 redirects preserve method/body. |
| `W0-08` | `P0` | `apps/litecoworkd/src/capability_broker.rs`, `connection_operator.rs`, `connection_service.rs` | `authorize_golden_read` ignores `expires_at`; cancel bypasses `ConnectionService` leaving `live_device_codes` in memory while poll has a no-op DB check; `getrandom::fill` errors ignored. |
| `W0-09` | `P0` | `crates/linux-process-scope/src/bubblewrap.rs:519-525` | `validate_input_tree` checks `nlink() != 1` before `is_dir()`, rejecting every Linux subdirectory (`nlink >= 2`) as a hard link. |
| `W0-10` | `P0` | `crates/local-environment-staging/src/isolation_digest.rs:76-109` | `hash_canonical` hashes JSON strings without length-prefixing or escaping `,` (`["a,sb"]` collides with `["a", "b"]`). |
| `W0-11` | `P0` | `scripts/audit_v1_contracts.py:72`, `audit_v1_design_depth.py:139`, `validate_design_owner_consistency.py:114`, `tests/test_architecture_validator.py:420` | Guaranteed CI failure: 4 files hardcode `(184, 4, 52)` / `236` instead of Batch 6 `(199, 4, 43)` / `242`. |
| `W0-12` | `P0` | `scripts/validate_architecture.py:1425-1435` | Migration replay only sets `PRAGMA legacy_alter_table = ON` for `v4`/`v6`, omitting `v37` (`connections` table rebuild). |
| `W0-13` | `P1` | `crates/storage-sqlite/src/connections.rs`, `execution.rs`, `capability_dispatch.rs`, `environments.rs` | `connections.rs` writes `expires_at` into `created_at`/`updated_at` and omits `workspace_id` on disconnect grant revocation; `execution.rs` skips `workspace_active`/`runtime_ready` and hardcodes `local-bubblewrap` on Windows; `capability_dispatch.rs` omits `audit_records` on effect-free dispatch. |
| `W0-14` | `P1` | `crates/storage-sqlite/` (WAL & lock discipline) | **CODE (2026-11-29):** `wal_autocheckpoint=1000` + shutdown `TRUNCATE`; BlobStore I/O moved outside Immediate in conversations/rich_presentations/skill/user_request paths (see CURRENT-RUN). Not QUALIFIED. |
| `W0-15` | `P1` | `crates/windows-local-security/src/lib.rs` & `crates/operator-ipc/src/windows.rs` | `ContainedChild::wait()` hardcodes 1s timeout and masks kill as `Ok`; `observe_file_digest` requires `DELETE` on Windows; `read_agent_process_details` missing `size_of::<TOKEN_USER>()` check; Windows IPC 3s response deadline vs Unix 60s. |
| `W0-16` | `P1` | `crates/domain-responsibility/src/learning_gates.rs`, `schedule.rs`, `occurrences.rs` | AWS key scan searches lowercase for uppercase `"AKIA"`/`"ASIA"` and slices UTF-8 with lowercase byte offsets (panic hazard); Monthly `BYDAY` starts at `anchor_date.day()`; `occurrences.rs` sets `claim_expires_at = Some(facts.now)`. |
| `W0-17` | `P1` | `apps/litecoworkd/src/discover_operator.rs`, `browser_control_service.rs`, `acp_client.rs`, `operator.rs` | `discover_operator` passes `new_id("cor")` as timestamp; `browser_control_service` clears `owner_agent_session_id` permanently on takeover/return; `acp_client` drops partial bytes on `WouldBlock`; `resolve_local_executable("codex")` misses `.exe`/`.cmd` on Windows. |
| `W0-18` | `P1` | `apps/litecowork-ui/src/` (`NeedsYouWorkspace.tsx`, `WorkbenchPanel.tsx`, `ConversationsPage.tsx`, `artifact_bridge.rs`, CSS) | **CODE (2026-11-29):** Delivery lazy-mount; browser URL normalize; attachment/rich gates; Windows artifact replace; CSS token remap + dark/reduced-motion roots (see CURRENT-RUN). Not QUALIFIED. |
| `W0-19` | `P1` | `docs/schemas/` (`sqlite-v13`, `v37`, `v38`, `operator-stream.schema.json`) & `specs/` | **CODE (2026-11-29):** v37/v38 ownership kept; later reservations shifted; `auth_attempts` triggers; operator-stream draft_envelope/block_kind/caps; `023-T09` on `019-T23` (see CURRENT-RUN). Not QUALIFIED. |
| `W0-20` | `P1` | `scripts/packaging/systemd/litecoworkd.service`, `scripts/v1_resilience_matrix.py`, `.specify/templates/`, `tests/` | **CODE (2026-11-29):** `TimeoutStopSec=90`; `SCHEMA_DIRECTORY`; MD_LINK `(?<!!)`; `/tmp` test hardcodes removed (see CURRENT-RUN). Not QUALIFIED. |

## Waves W1–W9 — Extrapolated Platform Expansion (`TARGET / PROPOSED AMENDMENT`)

Sequenced strictly **after Wave W0** per [`EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md`](EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md) (`DEC-01`–`DEC-16`, `CA-001`–`CA-022`, `COMP-001`–`COMP-022`, `FI-01`–`FI-25`):

| Wave | Scope & Key Deliverables | Controlling Decisions & Tests |
| --- | --- | --- |
| **W1** | Promote Feature `013` (`B-46`), pin LiteSPM managed-profile compiler, implement `inspect`/`compile`/`prepare`/`apply`/`qualify`/`remove` + crash-recoverable `PackageMoveIntent`. | `DEC-02`, `CA-005`, `CA-008`, `CA-020`, `COMP-003`/`007`/`019`/`022` |
| **W2** | 5-Output Agent Capability Compiler (`B-47`), pinned `CapabilityProjection`, `GuidanceBinding`, `InvocationAttribution`, `DynamicToolSettlement`, `MediaResult`, behavioral qualification probes. | `DEC-03`, `DEC-04`, `CA-003`/`004`/`006`/`010`/`011`/`012`/`015`/`016`, `COMP-004`/`005`/`009`/`010`/`011`/`014`/`015` |
| **W3** | `ApprovalCorrelation`, decoupled delivery/decision states, 5 independent deadlines, `CancellationOutcome`, Intelligent UI 2.0 structured ingress & bidirectional actions, `VoiceEvent`. | `DEC-05`, `DEC-08`, `DEC-10`, `CA-001`/`002`/`009`/`014`/`019`/`021`, `COMP-001`/`002`/`008`/`013`/`018`/`020` |
| **W4** | End-to-end research, coding, Office (`PDF`/`DOCX`/`PPTX`/`XLSX`), managed Browser, and Semantic Computer workflows via `InteractionCapability` (6-level semantic hierarchy). | `DEC-09`, `FI-01`–`FI-14` |
| **W5** | Portable `WorkContract` handoff with write-ownership fencing, `OperationConflictSet` cross-agent concurrency scheduler, 6-type forks, `ContinuationSnapshot`, Cross-Harness Recovery Planner. | `DEC-06`, `DEC-13`, `CA-013`/`017`/`018`/`022`, `COMP-012`/`016`/`017`/`021`, `FI-15`–`FI-25` |
| **W6** | Shared organizational knowledge (typed claims, provenance, invalidation) and Living Computational Artifacts (`ArtifactDependencyEdge`, `EvidenceChallenge`). | `DEC-12` |
| **W7** | Semantic `ProcedureStep` compilation from demonstrations, outcome-aware `SkillEvaluation`, `CapabilityEvolutionCandidate`, and agent-created capability packages. | `DEC-11`, `CA-007`, `COMP-006` |
| **W8** | Continuous `ObjectiveReadiness`, Adaptive Execution Portfolio (including deterministic no-LLM steps), and Personal Operations Center. | `DEC-14`, `DEC-15` |
| **W9** | Cross-device `DeviceCapabilityManifest` federation, Parallel Reality Engine (`ExperimentBranch`), Personal Application Marketplace, optional 3D spatial projection, and A–H ablation qualification. | `DEC-01`–`DEC-16`, Ablation `A`–`H` |
