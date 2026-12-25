# LiteCowork — Acceptance and End-to-End Qualification Plan

**Status:** active evidence policy for new implementation slices.  
**Authority:** owner-domain contracts and the V1 Product Release Contract remain normative.

## 1. The qualification ladder

| Level | Meaning | What it does not prove |
|---|---|---|
| TARGET | Contract or design exists | No implementation |
| CODE | Source compiles and focused unit/component tests execute | The route is not necessarily served or reachable |
| SERVED | Authenticated API and persistence path are mounted | A real provider/agent may still be unavailable |
| INTEGRATED | Exact provider/agent/runtime and persisted path work together | The exact OS/user journey may still be unqualified |
| QUALIFIED | CODE + SYSTEM + owner USER evidence on exact supported versions, including negative/recovery behavior | Does not imply other OS/agents/providers qualify |
| BLOCKED | A required journey lacks the evidence chain | Does not mean every underlying component is absent |

Never translate a unit pass, mocked UI, schema, catalog row, successful process probe or mounted endpoint into a user-journey qualification.

## 2. Required evidence for every slice

**CODE**
- Compile/typecheck/lint the touched owner packages.
- Unit tests for valid and invalid inputs, state transitions, authorization failures, limits and idempotent replay.
- Schema/OpenAPI validation and positive/negative fixtures.
- Component tests for loading, empty, success, error, disabled, permission and stale-state projections.

**SYSTEM**
- Start the actual LiteCowork daemon/Core and the real UI transport.
- Use the real local storage and actual agent/provider adapter. Deterministic provider fixtures are acceptable only for provider output control; they must not replace the daemon, IPC, session lifecycle, persistence or UI.
- Verify actual filesystem/process/service side effects, durable rows/events/receipts and streamed projections.
- Exercise timeout-after-dispatch, duplicate request, process crash, restart, stale version, revocation, cancellation and reconciliation.
- Record exact OS/build, LiteCowork SHA, agent/provider version, protocol version, commands, exit codes and machine-readable result.

**USER**
- Owner drives the actual desktop UI with a real supported account/agent and selected Workspace.
- Capture screenshots or video for the important checkpoints, plus browser/renderer console errors and daemon logs with secrets redacted.
- Reload/restart at least once during a journey and verify the visible result against durable state.
- Record what remained blocked, unsupported or unknown. Do not turn a partial journey into a green acceptance row.

## 3. Golden end-to-end journeys

| ID | Journey | Minimum end state |
|---|---|---|
| E2E-01 | Fresh install → Workspace → select native lead → new Conversation → send/stream/stop → reload | Committed USER/AGENT messages, exact turn/session provenance, no duplicate replay |
| E2E-02 | Switch lead A → B → A | Same canonical Conversation; bounded semantic context; no private transcript or credential transfer |
| E2E-03 | Attach folder → index supported Resources → ask grounded question → revoke root | Exact revision citations; revoked root excluded from future attachment/retrieval |
| E2E-04 | Conversation → explicit Task promotion → accept Plan → admit Attempt → edit one file | Exact isolation attestation, lease, Effect receipt, independent verification and restart recovery |
| E2E-05 | Connect app → read → approve one write → reconcile → revoke | Scopes and staged SecretRef custody verified; no blind retries; later invocation fenced. Record standalone Connection/read evidence separately from Task-scoped write evidence; A-80 and Feature 005 determine the Task-write row order. A Windows Connection/read pass alone is not a complete E2E-05 qualification. |
| E2E-06 | Discover native package → preview/adopt or install through LiteSPM → grant/use | LiteSPM-owned plan/apply receipt; Core-owned grant/effect; native config preserved |
| E2E-07 | Create Artifact → edit/version/export/reopen | Immutable versions, correct format fidelity and source provenance |
| E2E-08 | Workbench companion workspace: blank New Chat stays full-width; selecting an existing Conversation or opening Task detail shows the right workspace at New tab unless saved visibility overrides it; New-tab close/reopen/sole-tab fallback; A-152 New has the “Search files or enter a URL” opener and **Terminal, Changes, Side chat, Files** cards in reference order, with unavailable cards disabled and Files enabled in this build; under A-153, Desktop in `+` opens only an idle setup tab with **Choose screen** disabled and no frame/picker/session side effect; live frames and Take over/Stop run remain unavailable until their separate owners, LIVE session/consent and cancellation path are served; explicit pane open/close, narrow drawer and saved preference recovery. Production-rendered CODE/UI 34/34 verifies draft retention, Task owner revalidation, Workspace-switch object-tab isolation and the idle Desktop setup boundary; it does not replace packaged E2E or provider/OS qualification.
| E2E-09 | Optional Coworker → chat → scoped context → revoke → restart | No cross-Coworker or cross-Workspace leakage |
| E2E-10 | Scheduled and event Automation → occurrence → Task → notification | Exactly-once occurrence identity, timezone/misfire handling, recovery and truthful delivery |
| E2E-11 | Rich UI response with presentation disabled | Semantic message remains complete; rendered controls cannot forge or settle host state |
| E2E-12 | Backup/export → restore/import → inspect provenance | Data integrity, secret exclusion, tombstone and evidence preservation |
| E2E-14 (adopted 2026-11-10, Feature 014) | Search Conversations → rename → archive → unarchive → delete one Conversation → restart | Search hits only ACTIVE/ARCHIVED rows; delete tombstones then purges under a fence; retrieval, context and memory fences exclude the deleted Conversation after restart |
| E2E-15 (adopted 2026-11-10, Feature 015) | Running Task → steer → pause → resume → OpenCode lead delegates one Step to Claude Code → independent verification → cancel fan-out | Typed control requests and receipts; child Attempt admitted under allowlist and budget; late results fenced; Linux row first, Windows after B-35 |
| E2E-16 (adopted 2026-11-10, Feature 018) | Turn settles → Usage shows provider-reported or ESTIMATED_LOCAL counts → crash daemon → write support bundle from preview | No fabricated zero usage; crash record present after restart; bundle contains only allowlisted, redacted categories |
| E2E-17 (adopted 2026-11-10, Feature 020) | Coworker chat → "Remember this" → Remembered notice → correct → revoke → restart | Candidate lifecycle follows LearningCandidate; only eligible CONFIRMED private memories auto-commit; revoked memory excluded from retrieval after restart |

E2E-14..E2E-17 were proposed on 2026-11-09 with packages 014, 015, 018 and 020 and adopted as journey ids by the owner on 2026-11-10 (register A-62). Adoption fixes the ids and journeys only: each stays unqualified until its package is accepted and implemented, E2E-16 also waits on B-42 (open), and the Windows legs wait for later laptop testing. The adopted V1 matrix roster is E2E-01..E2E-12 plus E2E-14..E2E-17. E2E-13 remains a conditional WorkflowBackend extension, not a current V1 release row or matrix cell.

The send/stream/stop adapter intended for the ACP route in E2E-01 (and the relay in E2E-02) is the owner-accepted Agent Client Protocol (ACP) client with a per-provider launch catalog (Feature 002 task 002-T17, consumed by Feature 001; register [A-54](CONTRADICTION-AND-ALIGNMENT-REGISTER.md)/[A-55](CONTRADICTION-AND-ALIGNMENT-REGISTER.md)). The current OpenCode v2.0.32 route is a separate non-ACP HTTP/SSE adapter (`opencode-v2-http-sse`) until an ACP route is implemented and qualified; the V1 release-matrix row must name the route actually exercised. E2E-01 must also confirm OpenCode event mapping against the captured v2.0.32 fixture (Feature 001 task 001-T23) rather than top-level key guessing, and render the activity, plan and inline-FAILED cards and autoscroll from the folded rendering tasks (001-T24..T26). Deterministic provider fixtures remain acceptable only for provider output control, never as a replacement for the daemon, IPC, session lifecycle, persistence or UI.

### Optional future extension — external WorkflowBackend adapter (not a current V1 release gate)

Do not run or report this journey as available until an owner has promoted Feature 010 T18,
Feature 005 Task/Attempt admission, Feature 006 CapabilityInvocation/Connection integration,
and a provider-specific adapter. Provider-native AI builders used directly in n8n/Activepieces
are external-provider functionality and do not constitute this LiteCowork E2E.

| ID | Journey | Minimum end state |
|---|---|---|
| E2E-13 (conditional) | Connect a user-owned workflow provider → choose one explicitly MCP-exposed workflow → inspect provider/version/scopes → validate pinned Routine inputs → run one bounded provider workflow inside a LiteCowork Task → inspect/reconcile result → revoke Connection | Exact provider/instance/version and exposed workflow set; least-privilege read/build/run scope; Task/CapabilityInvocation/Effect receipt; timeout-after-dispatch and duplicate replay reconcile the same provider run; provider node states remain external observations; revoked scope blocks later calls; independent Task acceptance is not inferred from provider test/success status |

For a later direct LiteCowork-agent authoring extension (010-T19, deferred and not authorized),
add a separate journey proving read/list versus draft/mutate versus validate/test versus
publish/activate versus production-run versus delete permissions. Bind the owner approval to
the exact provider graph digest/revision, scope/effect summary and operation. Test stale
revision conflicts, destructive delete denial, MCP revocation, provider advisory/version
blocking, ambiguous publish, provider restart and audit/receipt preservation. This must not
be merged into E2E-13 invocation qualification by default.

## 4. Real UI testing rules

- A Playwright suite that mocks every backend route is a frontend component test, not full-stack E2E.
- At least one browser/desktop suite must start the actual daemon and connect through the shipped IPC/Operator API.
- Electron/Tauri or the actual packaged shell must be exercised for install, first-run, permissions, navigation, panels, native dialogs, app close/reopen and recovery.
- The UI must be driven through user interactions. Do not inspect only React state or call handlers directly.
- For consequential actions, assert both the visible approval result and the authoritative Core/SQLite/receipt outcome.
- For a disabled or unavailable control, assert a specific explanation and a non-mutating failure path.

## 5. Negative and recovery matrix

Every relevant slice must include:
- wrong Workspace, wrong principal, wrong AgentBinding, stale revision and expired grant;
- duplicate idempotency key with identical and conflicting payload;
- provider timeout before dispatch and after dispatch;
- crash between external mutation and local receipt;
- process-tree child survives parent exit;
- user cancellation during streaming or provider work;
- agent/daemon/bridge restart, session loss and incompatible version;
- symlink/path traversal, denied root, network policy mismatch and size/time limits;
- credential refresh/revocation and secret redaction;
- schema/tool drift, partial package install and native config drift;
- daylight-saving transition, missed occurrence and duplicate event delivery;
- corrupted backup, partial restore and deletion/purge retry.

UNKNOWN is unresolved, not failed or successful. A retry is permitted only after the relevant owner can prove not-dispatched or safe same-key idempotent replay.

## 6. Evidence bundle format

Each accepted journey stores:
- journey ID, requirement IDs and owner contracts;
- repository SHA and dirty/clean status;
- OS/build/architecture and packaging/runtime mode;
- agent/provider/LiteSPM versions, authentication mode and negotiated protocol;
- CODE commands/results, SYSTEM trace and USER evidence links;
- relevant request IDs, correlation IDs, event sequences and receipt/evidence references;
- negative cases attempted and their outcomes;
- remaining limitations and unsupported capability cells;
- reviewer and acceptance date.

Do not store credentials, access tokens, raw SecretLease bytes, private prompts or unredacted user content in evidence bundles.

The release matrix accepts a journey bundle only when its exact row tuple matches the declared row: OS and minimum build, architecture, agent and version, authentication mode, negotiated protocol, packaged mode and a clean checkout. A schema-valid bundle for the wrong route or build is BLOCKED; it is never treated as partial evidence for another row. The canonical schema is `docs/schemas/release-evidence-bundle.schema.json`.

## 7. Release gate

A release row moves to QUALIFIED only when the full chain is linked and reproducible on the declared target. Qualification is scoped to the exact OS/build, agent version, provider route, auth mode, protocol and feature set. Other rows remain unsupported or blocked. WSL2 is not native Windows or native Linux desktop evidence.

The historical c7e9c05 acceptance matrix in docs/archive/legacy-implementation-c7e9c05 records all ten core product journeys as BLOCKED. Re-run the inventories from the new live implementation before updating any release status.

### Declared V1 release rows and the NOT_COUNTED rule

*Target interface owned by Feature 019. T14/T15 and the USER-DELEGATED T24 exact-row verification are present in source; the generator and artifacts are CODE evidence only. Feature 019 remains IN_REVIEW, and no release row is qualified (see `docs/release/README.md`).*

V1 declares exactly two release rows. Nothing else is a V1 row.

| Row id | Priority | Target |
|---|---|---|
| `windows-x64-opencode-v2.0.32` | 1 | Windows 10 22H2 and Windows 11 x64, native, WebView2, OpenCode v2.0.32 |
| `linux-x64-opencode-v2.0.32` | 2 | Ubuntu 24.04 x64 native desktop, WebKitGTK 4.1, OpenCode v2.0.32 |

A run under WSL2, inside a container, or on a CI image is NOT_COUNTED for every row: it can supply CODE evidence only and never marks a cell PASSED or a journey QUALIFIED. Hosted CI runners are CODE/SYSTEM evidence, never USER. macOS is UNSUPPORTED. Evidence bundles and rows validate against `docs/schemas/release-evidence-bundle.schema.json` and `docs/schemas/release-matrix-row.schema.json`.


## Desktop stop/update qualification gate - future and currently blocked

The [Runtime and Worker Lifecycle](RUNTIME-LIFECYCLE.md) contract explicitly says Task/Attempt drain, Effect reconciliation, lease fencing/release and local service-reference settlement are not yet integrated into authenticated stop/stop-preview. Therefore a desktop quit/update control must not be described as a domain-complete stop or safe update today.

When the owner domains define and implement that protocol, its acceptance journey must use the actual packaged Operator and Runtime and include at least: idle stop; active admitted Task/Attempt; a dispatched but unresolved external Effect; outstanding ExecutionLease and EnvironmentControlLease; capability/provider references; child process that outlives its parent; pending cleanup; simultaneous stop/update requests; admission racing with drain; crash/timeout; and restart/recovery. Assert that new admission is fenced, admitted work is reconciled according to its owner contract, external side effects remain UNKNOWN until proven, leases/references are fenced or released by their owners, and update/install does not proceed without positive quiescence evidence. The UI must explain what is still running or unknown and offer a safe retry path.

DeepSeek Harness's admission-lock/drain/reinspect/graceful-ack sequence is a research reference in [DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md](DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md), not a LiteCowork acceptance pass. This gate does not imply that a stop/update API, handler or implementation exists.


## December 12 review — proposed checks

For the [crosswalk](UPGRADE-CROSSWALK-2026-12.md) record fixture, build, OS, adapter, auth route, actual control and receipt, denial, interruption and recovered result. Test foreground switching, account callbacks and tool refresh while another Task runs. Compare history, approvals and artifacts after restart. Run the [desktop experiments](DESKTOP-PERFORMANCE-BUDGETS.md) separately from journey qualification.

## Post-V1 Real-World Artifact Test Cases (Queued After V1 Test Release)

Tracked strictly additive to the adopted V1 release gates (`E2E-01`..`E2E-17` remain unchanged). Execute these real-world artifact creation and rendering benchmarks after V1 test release qualification completes, exercising end-to-end artifact generation, interactive preview inside LiteCowork's desktop shell (WebView2 / WebKitGTK), versioning, export, and restart recovery (`E2E-07` / `E2E-11` extensions).

| ID | Benchmark Reference (Live-Inspected 2026-12-23) | Artifact Class & Observed Features | LiteCowork Acceptance Criteria |
|---|---|---|---|
| `RW-ART-01` | **Anatomy of a watch** (`https://claude.ai/artifact/FD1Sjoa7FP15YSCVfkHVAm`) | Interactive 3D editorial scrollytelling / exploded-view technical explainer: two-column layout with scrolling serif prose, left tick-mark progress bar, footnotes (`[1]`, `[2]`), clickable dotted-underlined glossary terms, component table (`MAINSPRING`, `GEAR TRAIN`, `ESCAPEMENT`), sticky right viewport (`FIG_001`), scroll-driven disassembly, `speed` slider, and graceful 2D line-art fallback when 3D/WebGL cannot start. | Generate and render a synchronized two-column scrollytelling + 3D/SVG technical explainer artifact; verify scroll-linked state updates, interactive speed/glossary controls, graceful 2D fallback when WebGL is disabled/unavailable, immutable version save, export, and reopen after restart. |
| `RW-ART-02` | **Getaway (逍遥游)** (`https://claude.ai/artifact/SHLhbj6QFsH5mqE9sx6Qbo`) | Full-bleed WebGL2 3D generative shader/particle art ("sea of stars" wireframe/particle cosmic whale over moonlit water and aurora sky) paired with vertical bilingual typography (Chinese calligraphy `逍遥游`, red seal stamp `庄周`, vertical English subtitle) and a static-image fallback when WebGL2 is unavailable. | Generate and render a full-bleed WebGL2 shader/particle visual artifact with bilingual/vertical typography; verify live WebGL2 rendering on GPU-capable desktop WebView2/WebKitGTK, clean static fallback on software/no-WebGL2 environments, zero renderer crashes, and export fidelity. |
| `RW-ART-03` | **Same Sky board** (`https://claude.ai/artifact/XG8SKba3vjTKYVDEjoNSCU`) | Stateful multi-timezone collaborative call-planning dashboard: top bar with live clock (`< ● Live >`), `+ Add someone`, `Make your own`; 24-hour gradient timeline rows with draggable vertical scrubber, daylight/sunrise/sunset/sleep bands, overlap window highlights (e.g., `5 of 6 up`), detail pane with split sky comparison, astronomical daylight curve chart, editable awake hours, and persisted board state. | Generate and render a stateful multi-panel dashboard artifact with real timezone/astronomical math, draggable timeline scrubber, live row selection, add/edit state mutations, local artifact state persistence across reload/restart (without forging host Core state), and clean export. |
| `RW-ART-04` | **3D Greeting Card** (`https://claude.ai/artifact/25P1USEskcnN6XcnWKJUz5`) | Interactive 3D pop-up greeting card creator & private-link sharer: split-screen preview + selector across 3 pop-up 3D themes (*Merry Christmas*, *Happy Holidays*, *Happy New Year*), custom note and photo authoring, `Copy link` / `Duplicate` controls, per-recipient shareable view, and flat 2D backdrop fallback when 3D is unavailable. | Generate and render an interactive multi-template 3D card/mini-app builder artifact with live template switching, custom text/image editing, graceful 2D fallback when 3D is unavailable, local save/duplicate/versioning, and standalone HTML/bundle export that opens cleanly with no external account dependency. |

## Wave 8 V1 Superset Qualification Journeys (`E2E-19`..`E2E-22` — Owner-Adopted 2026-12-25)

Tracked inside **V1 Release Scope** (additive to `E2E-01`..`E2E-18`) to qualify ADRs [0027](adr/0027-embedded-loopback-mcp-and-sleep-watch.md)–[0030](adr/0030-unified-cua-browser-control-and-streaming-ui-v2.md) and `V1-SUP-01`..`V1-SUP-28` in [V1-RELEASE-BACKLOG.md](V1-RELEASE-BACKLOG.md):

| ID | Journey (Wave 8 Workstream) | Minimum End State & Negative/Recovery Proof |
|---|---|---|
| `E2E-19` | **Embedded Loopback MCP, `SleepWatch` & Idempotent Recovery (`V1-SUP-01`..`08`, `15`)** | 4-tenant loopback MCP (`/mcp/memory`, `/mcp/ui`, `/mcp/code`, `/mcp/org`) + stdio `mcp-bridge` authenticated via rotating `SessionTokens`; synthetic `>= 10 s` sleep gap emits `turn.slept_mid_turn.v1` ahead of EOF with 1-click Resume; WS reconnect replays `orchestration_command_receipts` with zero duplicate side effects; simulated crash during `workspace_physical_targets.state = writing` reconciles cleanly without corrupting workspace files. |
| `E2E-20` | **Unified Cross-Platform CUA & Direct-CDP Browser (`V1-SUP-16`..`20`)** | AXTree-first CUA + VLM/`zoom(region)` fallback executes slim 14-tool actions with per-app `View/Click/Full` gating, atomic Unicode `paste` restoring prior clipboard, fail-fast batch halting (`"Not executed: an earlier computer action in this turn failed."`), `possibly_sent` anti-replay receipt, and Live View `read-only` ↔ `read/write` takeover; Direct-CDP browser runs merged iframe/Shadow-DOM AXTree + `.cache.yaml` `observe()->act()` + 1-shot `selfHeal`, auto-disables caching on `%variableName%` credentials, and blocks userinfo `@` / SSRF URLs. |
| `E2E-21` | **Opacity-Only Streaming UI, Two-Tier Diffs, Host-Free Sharing & Previewers (`V1-SUP-21`..`25`)** | Streaming Markdown maintains `REVEAL_MAX_LAG_MS <= 250 ms` and `<= 50 ms` p95 input latency with zero scroll-anchor jump, forces `"static"` mode on completion, and normalizes `$5-$10` + Windows paths; inline tool diffs render frame-1 plain hunks + async Shiki while side pane mounts `@pierre/diffs`; read-only conversation share renders identically with zero host/plugin runtime, `<redacted>` share codes in logs, `referrerPolicy="no-referrer"`, and anonymous `404` after revocation; Office/Mermaid/WaveDrom preview cleanly in Workbench. |
| `E2E-22` | **Trust Hardening, Git Knowledge Brain & Proactive Autonomy (`V1-SUP-09`..`14`, `26`..`28`)** | Multi-path `ALLOW` fails closed when any single target is outside scope; `policy_control_plane` actions hard-denied to agents; 6-layer `domain-redact` passes idempotency with zero raw secrets in SQLite; boot-popped local-control capability returns `503` when unconfigured; hybrid BM25 + `usearch` MiniLM memory enforces 7-tier `source_trust` conflict review and `/memory approval on`; `Heartbeat` honors daily/monthly cost caps; `Dot Links` firewall enforces hop/scope limits; IM Gateway binds one-time pairing codes and parks failed deliveries in `im_gateway_dead_letters`. |

