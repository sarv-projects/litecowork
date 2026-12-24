# Feature and UI–Core contract coverage

This document maps V1 product areas to normative domain owners, actual implementation, UI, feature SDD and missing qualification evidence. It does not authorize implementation and does not create domain or machine authority.

## 1. Authority

| Question | Authority |
|---|---|
| Product and release boundary | PRODUCT.md, V1-PRODUCT-RELEASE-CONTRACT.md |
| Global invariants and ownership | ../ARCHITECTURE.md, DATA-MODEL.md, STATE-MACHINES.md |
| Intended UX | V1-UI-SCREEN-CONTRACT.md, V1-UI-ACTION-STATE-LEDGER.md, DESKTOP-SHELL-LLD.md |
| Current implementation | IMPLEMENTATION-STATUS.md and active source |
| Actual route registrations | schemas/served-route-inventory.json |
| Feature design/lifecycle | ../specs/README.md and V1-FEATURE-SDD-REGISTER.md |
| Release proof | ACCEPTANCE-AND-E2E-PLAN.md, TESTING.md |

The composed Operator currently has 254 OpenAPI operations: 211 are served, six routes are served outside OpenAPI (`POST /v1/stream`, `GET /v1/discover/agents/onboarding` and the four Feature 014 Conversation routes including `DELETE /v1/conversations/{conversation_id}`) and 43 OpenAPI operations are not mounted. These 2026-12-21 live-tree counts (re-verified by `audit_served_routes.py`, `audit_v1_contracts.py`, and `audit_v1_design_depth.py`) are route-registration evidence, not counts of integrated or qualified product capabilities. Active feature packages total **21** (`001`–`020` plus `023-mcp-server-connections-capability-host`, tracked independently of checkbox counts); see [UPGRADE-BLUEPRINT-2026-12.md](UPGRADE-BLUEPRINT-2026-12.md) for the reconciled Waves 3–7 upgrade roadmap.

## 2. Ten product areas

| # | V1 product area | Normative owners | Actual source boundary | UI surfaces | SDD | Required release evidence |
|---|---|---|---|---|---|---|
| 1 | Universal Chat | EXPERIENCE.md, API.md, STATE-MACHINES.md, AGENT-CONTROL.md, NATIVE-COMPOSER-LLD.md | Conversation CRUD/presentation and OpenCode-only submit; single-flight/outbox/restart recovery and version-bound Stop/Retry have CODE; text ResourceRef attachment and activity surfaces are partial. Provider Form/permission event evidence and full send/stop/retry/restart qualification remain open; Voice Input and unsupported composer options are not implemented | New Chat, Recent Chats, Load more chats, composer, agent picker, message/history, Stop/Retry, empty canvas | 001 ACCEPTED/LOCKED | Live provider input-request/permission mapping; binary/root attachments; packaged Windows OpenCode journey and owner USER acceptance |
| 2 | Bring Your Own Agent | AGENT-FABRIC.md, AGENT-CONTROL.md, AGENT-ACCOUNT-ROUTE-MATRIX.md, DELEGATION.md | 15 curated candidates/ACP metadata and bounded version observations; auth UNKNOWN/readiness NOT_PROBED. Auth-begin/native-config routes and ID-only Tauri actions exist but fail closed; no qualified descriptor producer or durable credential receipt; enable still lacks fresh descriptor enforcement. No install or qualified model/effort journey | Agent catalog/ACP metadata, bounded probes, Workspace bindings/default lead, subagent profiles/history/performance/quota | 002 ACCEPTED/LOCKED; Delegation owner contracts | Exact first OS/harness/auth tuple; descriptor gate; installer/auth; dispatchable adapter and worker USER journey; child Attempt/Environment/Trust admission |
| 3 | Persistent Coworkers | COWORKERS-TARGET.md, COWORKER-FLOWS.md, LEARNING.md, RESPONSIBILITIES.md | Coworker CRUD/revision/status/Workspace primary and CoworkerContextPolicy persistence are served. Editor saves lead/delegation/profile/interaction/failover/context/notification preferences with incomplete consumers; pinned Automation Task admission checks ACTIVE and Task composer blocks PAUSED Coworkers for owner Tasks. Home Quick Create does not open a chat; Conversation has no Coworker origin; Task alone pins Coworker origin. ContextDocument create accepts only USER/PERSONAL_PROFILE and WORKSPACE/WORKSPACE_NOTES; Coworker/Goal kinds are rejected. CoworkerContextPolicy is not enforced by retrieval. Learning gates are deterministic only; no LearningService/store/routes/Inbox. Presence returns 503. | Coworker roster/editor/status/primary, Agent Settings worker-profile assignment and Task-origin selection are served; Coworker chat, Coworker Memory/Knowledge browser, scoped retrieval, Learning Inbox and full responsibility enforcement remain target | 009 ACCEPTED/LOCKED | Close B-24/B-25; align pause/admission semantics; Coworker-owned Conversation, scoped ContextDocument/retrieval/revoke/purge, policy consumers, learning decision boundary, presence and desktop USER restart/isolation journey |
| 4 | Real Computer and Workbench | DESKTOP-SHELL-LLD.md, ENVIRONMENTS.md, CHROME-BROWSER-LLD.md, V1-INTEGRATED-TERMINAL-LLD.md, COMPUTER-OBSERVATION-AND-CONTROL-LLD.md | UI reports unavailable/status-only behavior honestly; Files is a Resource preview and Browser is a generic iframe preview. No managed BrowserSession, laptop screen observation/input, real PTY/ConPTY, VCS diff or Activity source is served. Selected-laptop Computer and immediate takeover are specified in Feature 008 revision 1.1 but remain IN_REVIEW/TARGET | Workbench Files, Browser preview, status-only Terminal/Activity/Computer surfaces | 008 revision 1.0 ACCEPTED/LOCKED; revision 1.1 IN_REVIEW | Managed-browser provider; process-backed terminal under admitted Environment; VCS-backed diffs/Activity; owner decision and exact OS/provider qualification for local preview, agent disclosure and Computer input takeover |
| 5 | Capabilities, Plugins, MCP and Connections | CAPABILITY-FABRIC.md, CAPABILITY-INVOCATIONS.md, LITESPM-LITECOWORK-INTEROP-LLD.md, CONNECTORS-WORKFLOWS.md | Discover projection; connect-or-install 503 and test UNKNOWN; Approval decision is real; narrow Task Resource-read grant and read-only Invocation GET only. No account Connection/auth, provider read/write, CapabilityBroker dispatch, Effect reconciliation or LiteSPM lifecycle bridge | Discover Explore/Installed/Managed/Connections and Needs You ApprovalDetail; all Discover row actions disabled, no account connection or capability grant/write UI | Feature 006 revision 1.0 ACCEPTED/LOCKED; revision 1.1 IN_REVIEW with USER-DELEGATED device-flow direction and formal ratification pending | Canonical contract/schema promotion (T01, after its Feature 005 Trust/Effect prerequisite); real Connection UI and service; scoped read/write; exact-digest approval; invocation/effect dispatch, idempotency/reconciliation and revoke USER path |
| 6 | Real Tasks and Multi-Agent Work | TASK-RUNTIME.md, ENVIRONMENTS.md, TRUST.md, DELEGATION.md | Task CRUD/spec revision/readiness; explicit completed-Conversation promotion is CODE/SERVED through 001-T31/005-T12 and creates only READY Task + TaskSpec provenance; promotion request retry is process-local and package/restart E2E is not qualified. Planning says dispatch unavailable; plan submission and Attempt/effect control remain target-only. Feature 005 revision 1.1 records owner-directed A-70/A-87/A-88/A-90 decisions (IN_REVIEW): separate Task-shared read-only planning and fresh Attempt-private Environments, immutable ResourceRevision file target, mediated dispatch with a live lease fence, and Trust-issued grant authority. Migration v33 is wired; no attestation provider, production Attempt admission or file write is integrated. Workspace DelegationProfile CRUD/revisions/disable/archive/history/performance exist in Agent Settings; SQLite child-admission guard reads profile allowlist/budget but no daemon/Operator caller or worker dispatcher exists | Conversation reply promotion / Work Task provenance, Work list/detail, objective edit, readiness; Agent Settings subagent profiles and performance/quota views; Plan/Activity/Workers/Inspector execution remains target | Revision 1.0 ACCEPTED/LOCKED; revision 1.1 IN_REVIEW; cross-owner review pending | Finish T12 packaged/restart recovery; finish 005-T01 and cross-owner review; then one safe Task plan→Attempt→Environment→Trust→Effect→verification vertical slice, including a real delegated child Attempt and its profile/budget admission |
| 7 | Routines and Automations | ROUTINES.md, AUTOMATION.md, RESPONSIBILITIES.md, CONNECTORS-WORKFLOWS.md | Local 30-second TriggerHost and recurring schedule settlement materialize READY Tasks only. Automation definitions paginate, but occurrence history UI drops next_cursor. retry_policy/wake_policy have no consumer. Notification producer writes PENDING rows only; no sender/status consumer; preferred_channels ignored; ON_CONDITION is only DEPENDENCY_BLOCKED; quiet hours not editable. T02 corrected the stale header and result messages at CODE level; overdue schedule slots follow configured misfire at the next host poll. Manual Run remains a separate action with exact trigger/Routine/input eligibility. A-97/A-98/A-99 require owner resolution. WorkflowBackendAdapter remains target-only | Automations/templates/editor/health/first-page Runs; Routine editor/run; Notifications history/preferences; no provider workflow selector | 010 ACCEPTED/LOCKED | Durable request recovery; occurrence history pagination; consume retry/wake policies or remove misleading controls; notification sender/channel selection/quiet-hours/condition contract; sleep/offline/misfire/DST/dedupe qualification; Task execution; later qualified provider adapter |
| 8 | Memory, Knowledge and Learning | CONTEXT.md, LEARNING.md, WORLD-RESOURCES.md | ResourceService accepts Personal Profile and Workspace Notes ContextDocuments; desktop Library creates Workspace Notes only. Workspace/Resource lexical search and read-only grounded-retrieval route exist; SQLite `v39` wires `retrieval_receipts` and `context_attachments`, though Context Used UI and Conversation wiring remain target. Windows `WorkspaceRoot` add/selection/revalidation and handle-relative no-reparse root scanning (`windows-local-security` + `local_filesystem.rs`) are implemented in CODE (metadata census, not full content ingestion). ZIPs are opaque; source preview worker is dev-feature-only and absent from release sidecars. Coworker/Goal ContextDocument create is rejected; Coworker retrieval policy is not wired; Coworker-private MemoryRecord persistence and LearningService do not exist. | Resource picker/Library, Workspace Notes and lexical search served; Context Used, Coworker Memory/Knowledge, Learning Inbox, review/revoke and scoped attachment remain target | 003 and 009 ACCEPTED/LOCKED | Resolve first qualified OS/formats and watcher policy; root content ingestion and exact revision provenance; durable ContextAttachment/retrieval receipt and Conversation wiring; Coworker/Workspace scope fences, revoke/purge and any separately accepted learning lifecycle |
| 9 | Library and Finished Work | ARTIFACTS-EVIDENCE.md, PRESENTATION-RUNTIME.md, RICH-RESPONSE.md | Artifact list/version/content, `POST /v1/artifacts` UserAuthored `text/plain` + `text/markdown` create, `GET /v1/artifact-format-capabilities`, `MarkdownFormatAdapter` (`comrak=0.59.0`) validate/round-trip/publish, promote/archive, safe previews, exact-version local Save As, and wired SQLite `v40` (`artifact_export_receipts` + source Conversation columns) are implemented (CODE/SERVED). Professional Office/PDF format round-trip and durable export route remain target. Office imports remain Resources; Task outputs read-only without producer. Saved Views are selected for V1 with a TARGET Feature 007 amendment; no Saved View route or projection is served. | Saved/Task outputs/Archived Library views; ArtifactLibrary New Markdown document create + ArtifactWorkbench exact version/preview/compare/text edit/Save As; no import-convert entry point or Saved View filter yet | 007 base revision 1.0 ACCEPTED/LOCKED; revision 1.1 Saved View amendment IN_REVIEW | Review and promote Saved View media/source/version/receipt contract; B-21 exact format engine/round-trip; B-30 initial Artifact create/provenance qualification; B-31 durable export receipt distinct from local Save As; Task producer dependency; packaged create/open/update/archive recovery |
| 10 | Desktop Shell, Settings and Runtime | RUNTIME-LIFECYCLE.md, LOCAL-OPERATOR-IPC.md, DESKTOP-SHELL-LLD.md, TRUST.md | Tauri shell, daemon and OS-authenticated IPC source exist; mounted SettingsView exposes six active categories (General/Workspaces/Agents/Notifications/Runtime/Migration) plus three explicitly unavailable placeholders. Appearance values now persist/apply and shortcut rows come from the registry; full target settings IA and several Runtime/Workspace recovery controls remain unimplemented. Packaged OS-peer qualification and Windows/macOS service-manager integration remain open | Sidebar, Workspace picker, SettingsView, Runtime diagnostics, Workbench | 011 ACCEPTED/LOCKED | Qualify authenticated IPC on declared OS; reconcile remaining visible controls and error/retry states; package/service-manager, restart/offline/recovery and USER tests |

## 3. Required UI-to-Core trace

For every user-visible action, feature packages and ledgers must trace:

User outcome → exact visible control → React component → typed Tauri command → authenticated local IPC → composed Operator route/native action → authorization and Workspace scope → owning service → transaction/version/fence → persisted event/receipt/projection → stream/reconnect → recovery behavior → acceptance evidence.

A route without a visible control is a backend surface, not a completed user journey. A control without a real owner operation is a prototype, not an implementation.

## 4. Transport boundary

React controls do not own durable truth. The Tauri bridge calls the local Operator through OS-authenticated IPC; the daemon verifies scope and invokes the owning service. The WebView must not receive Runtime secrets, raw native session handles, process ownership or authority-bearing provider tokens.

## 5. SDD lifecycle

Features 001-012 are ACCEPTED/LOCKED (owner sarv-projects, 2026-11-09): their accepted decisions authorize per-package implementation. Features 013-020 are IN_REVIEW. Structural validation is not owner acceptance or implementation authorization. See V1-FEATURE-SDD-REGISTER.md and ../specs/README.md.

## 6. Current release blockers

- Conversation dispatch recovery and one exact native provider qualification.
- One Task execution slice with real isolation, mediated Effect and reconciliation.
- Real Workbench Terminal, Browser and Computer providers; remove fake success/sample diffs.
- LiteSPM bridge and Connection lifecycle integration.
- Coworker-scoped Conversation, memory and responsibility execution.
- Professional Artifact round-trip and Intelligent UI acceptance.
- Reconcile SettingsView's six active categories (plus three unavailable placeholders) against the 16-category/187-control target; verify every visible action against its owner service.
- Qualify Windows WorkspaceRoot creation and scan behavior (the route regression tests pass, but Add remains unavailable and scanning is unsupported); finish frontend, packaged desktop, OS/provider and USER E2E.

See IMPLEMENTATION-STATUS.md for evidence and ACCEPTANCE-AND-E2E-PLAN.md for release gates.


## 7. Cross-cutting concern-to-owner map

| Concern | Normative owner set | Current coverage and implementation boundary |
|---|---|---|
| Domain schema, identity and lifecycle | DATA-MODEL.md, STATE-MACHINES.md, SCHEMAS.md, `schemas/*.json`, `schemas/sqlite-v*.sql` | Broad target model and machine contracts exist. A field or enum in a schema is not evidence that every producer, validator, route and UI consumer accepts it; use the source-backed crosswalks in IMPLEMENTATION-STATUS.md and the owning domain docs. |
| API and authenticated transport | API.md, `schemas/operator-api.openapi.yaml`, PROTOCOLS.md, LOCAL-OPERATOR-IPC.md | 254 OpenAPI operations are defined (re-verified 2026-12-21); 211 are registered by the composed Operator, six served routes are outside OpenAPI and 43 operations are unmounted. Registration is not service/provider/UI qualification. |
| Events, projections and integration | EVENTS.md, `schemas/domain-event.schema.json`, SERVICES.md, PRESENTATION-RUNTIME.md, FAILURE-RECOVERY.md | 148 versioned event types are schema-aligned. Domain events, Operator stream frames and UI reducer actions are distinct. Each event needs a real producer/consumer and recovery path before its UI is treated as live. |
| Flows, races and failure recovery | FLOWS.md, V1-END-TO-END-FLOW-AND-RACE-CONTRACTS.md, FAILURE-RECOVERY.md and domain owners | FL01–FL25 and race classes define acceptance targets. Only the exact tests listed in IMPLEMENTATION-STATUS.md are evidence; structural or unit passes do not qualify full journeys. |
| HLD, ownership and rationale | ../ARCHITECTURE.md, COVERAGE-MATRIX.md, `adr/`, domain owner contracts | Architecture defines boundaries and ownership; ADRs explain accepted rationale. An implementation or product proposal cannot silently create a second authority. |
| Requirements and feature acceptance | SPECIFICATION-STANDARD.md, `specs/001-*` through `specs/020-*` and `specs/023-*`, V1-PRODUCT-RELEASE-CONTRACT.md | All 21 active feature packages exist (`001`–`020` plus `023`); Features 001-012 are ACCEPTED/LOCKED (owner 2026-11-09) and 013-020, 023 are IN_REVIEW. Package structure is not owner acceptance; acceptance authorizes implementation per package. |
| UI behavior and typed actions | V1-UI-SCREEN-CONTRACT.md, V1-UI-ACTION-STATE-LEDGER.md, DESKTOP-SHELL-LLD.md, EXPERIENCE.md, NATIVE-COMPOSER-LLD.md, each feature `contracts/ui-behavior.md` | Screen and action targets are mapped to actual mounted components in SEMANTIC-SERVED-UI-MAP.md. Every visible control must be checked against its actual typed command and owner route; target-only controls stay visibly unavailable. |
| Tests and release evidence | TESTING.md, ACCEPTANCE-AND-E2E-PLAN.md, BENCHMARKS.md, feature TASKS.md and EARS | Rust workspace, focused frontend and structural checks have recorded results. Full serial frontend, packaged Tauri, cross-OS, provider and owner USER journeys remain explicit qualification gates. |
| Market and reference research | COMPETITIVE-RESEARCH.md, REFERENCE-IMPLEMENTATIONS.md, pinned study docs | Research is evidence for design choices, not product requirements or implementation authority. Verify current vendor versions and licenses before adopting a pattern. |
| Prototype-to-production promotion | IMPLEMENTATION-MASTER-PLAN.md, IMPLEMENTATION.md, SPECIFICATION-STANDARD.md, AGENTS.md | Spikes remain isolated. Promotion requires owner decision, feature SDD, machine contract, source wiring, UI crosswalk, tests and evidence in one reviewed change. |

## 8. Required feature-package and UI contract checklist

Every material feature package must contain the artifacts required by SPECIFICATION-STANDARD.md and `.specify/templates/`: README, SPEC, PLAN, TASKS, DATA-MODEL, RESEARCH, WIRING and the feature contracts. The minimum cross-layer evidence is:

1. `SPEC.md`: problem, goals/non-goals, HLD/LLD, authority, security, errors/recovery, EARS acceptance, dependencies and named open decisions.
2. `DATA-MODEL.md`: identities, records, lifecycle, persistence, event ownership, retention and migration links.
3. `contracts/api-events.md`: exact operationIds, request/response semantics, authorization, events produced/consumed and target-versus-served status.
4. `contracts/errors-recovery.md`: typed errors, retries, conflicts, ambiguous outcomes, cancellation, restart and recovery behavior.
5. `contracts/ui-behavior.md`: exact screens/controls, state transitions, validation, typed command mapping, loading/empty/stale/offline/denied/unavailable/pending/success/error states and recovery.
6. `TASKS.md`: stable reviewable tasks, dependencies, file scope, tests and evidence paths.
7. `RESEARCH.md`: pinned versions/SHAs, primary sources, alternatives, license/security notes and unresolved questions.
8. `WIRING.yaml`: components, owners, calls, events, transactions, fences and recovery edges.

UI behavior rules:

- The UI renders authoritative projections and sends typed commands; it does not own durable domain truth.
- Every domain mutation maps to one canonical operation or an explicitly documented local-only action that does not mutate domain state.
- Async surfaces define empty, loading, error, partial, offline and long-running behavior plus domain-specific stale, ambiguous, denied and needs-auth states.
- Errors use canonical typed codes and recovery guidance; do not parse English strings.
- Link each control to the owning action-ledger and feature UI contract. A route without a control is not a complete user journey; a button without a real owner operation is not an implementation.

## 9. Research, prototype and promotion workflow

1. Research primary vendor documentation and pinned source revisions; record exact version, date, license, security boundary and alternatives in the owning RESEARCH document.
2. Borrow user-visible behavior only when it fits LiteCowork's local-first, chat-first, Task/Trust/Effect and native-harness ownership boundaries. Do not copy source without license review.
3. Prototype novel or conflicting behavior in an isolated worktree; keep it out of the active product path until the owner decision and SDD are accepted.
4. Promote through the canonical domain owner, machine schemas, API/event/error contracts, WIRING, UI screen/action map, tests, traceability and release evidence together.

## 10. Canonical UI-to-Core wiring

```text
User outcome
  -> mounted screen and exact control
  -> typed React/Tauri command
  -> OS-authenticated local IPC
  -> composed Operator route or explicitly local native action
  -> authorization and Workspace fence
  -> owning service and transaction/version check
  -> persisted aggregate, event and idempotency receipt
  -> projection/stream and UI reconciliation
  -> restart, timeout, denial and ambiguous-result recovery
  -> CODE/SYSTEM/owner USER acceptance evidence
```

| Direction | Canonical contract | Owner |
|---|---|---|
| UI -> Core | OpenAPI operationId, RequestId, If-Match, idempotency key and typed request/response | API.md, LOCAL-OPERATOR-IPC.md, `schemas/operator-api.openapi.yaml` |
| Core -> UI durable state | Read-model projections and versioned domain events; raw domain events are not sent directly to WebView | SERVICES.md, EVENTS.md, PRESENTATION-RUNTIME.md |
| Core -> UI transient state | Typed OperatorStreamFrame with explicit correlation, ordering and replay behavior | PRESENTATION-RUNTIME.md, `schemas/operator-stream.schema.json` |
| Failure -> UI | Canonical error code, retryability, request identity and owner recovery action | SCHEMAS.md, FAILURE-RECOVERY.md, feature `contracts/errors-recovery.md` |

## 11. Related indexes

- V1 design index: V1-DESIGN-INDEX.md
- Feature SDD register: V1-FEATURE-SDD-REGISTER.md
- Spec-task traceability: SPEC-TASK-TRACEABILITY.md
- Semantic served UI map: SEMANTIC-SERVED-UI-MAP.md
- Current implementation status: IMPLEMENTATION-STATUS.md
- Acceptance and E2E plan: ACCEPTANCE-AND-E2E-PLAN.md

## Personal work review (2026-12-12)

Local Ask, Work and recurring watches share the existing owners. Device-off execution and inbound ChatGPT or Claude connectors remain deferred to 021/027. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
