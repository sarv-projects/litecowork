# LiteCowork BYOA viability review | 12 December 2026

Local main checkout at f6d39d63c0ad74a34853678971597ec8b12635ea, including working-tree changes. Treat locations as working-tree anchors. The commit alone will not reproduce these results.

## Decision

Keep the Rust daemon, Tauri shell and native-agent approach. Scope the first demonstration to a verified OpenCode conversation with a source-bound table, a Markdown output and successful recovery. The full multi-agent Cowork product is a no-go today. The decisive constraint is that the host must complete a chain of independent operations. Connecting a capable harness proves only one link.

The value proposition is credible if LiteCowork owns continuity, presentation, actions, evidence and files. Each provider supplies only what its actual interface and account route expose. Never promise access to a vendor's proprietary desktop widgets, private state, subscriber-only features or hidden reasoning. Do not silently send the user's existing conversation to another provider.

## Evidence and limits

32,360 unique paths inventoried. The first pass covered 1,668 Git-visible files including 604 Markdown and 807 source files. Supplementary review included 613 additional Markdown files. Combined Markdown count 1,217 files and 283,153 lines. The older 1,934-file figure could not be reproduced with this scope. The initial source set contained 486,225 lines. This pass did not establish whether earlier reference material has moved.

Fresh tests passed 40 daemon and 54 UI cases. Architecture passed with optional openapi-spec-validator absent. Strict contracts and design depth returned no errors. Inventory matched 204 mounted plus 43 target-only out of 247 OpenAPI operations and five additional served routes. See the individual logs.

coverage.csv is the byte and line inventory. The initial git inventory read tracked and nonignored untracked files with Markdown first. The supplementary filesystem pass added ignored Markdown and selected source, config and text formats including the local t3code reference. It excluded Git metadata, build outputs, virtual environments, dependency trees, caches and linked directories. The extra rows are not LiteCowork features. Binary files in the initial inventory are hashed. The last column counts broad review markers in the initial pass and TODO lines only in supplementary files. Use module-index.csv for consistent source markers. Signals can be legitimate fallback code, tests or prose. They are not defect counts. Document-index.csv lists headings and checkbox counts, not completion rates.

This was a programmatic corpus pass plus selective semantic review. No exhaustive human-equivalent review of every line, live provider account exchange, package installation journey, browser takeover or long-running recovery test was performed. Do not add these counts to a previous scan with different exclusions.

Read checks.json and cargo.txt / node.txt for fresh results. The previous full runs are in CURRENT-RUN.md. The draft SQLite review crate and API fragments under docs/schemas/drafts/dec12 are design evidence only. There is no new packaged qualification here. The two release executables under apps/litecowork-ui/src-tauri/target/release have December 3 timestamps. The audited Operator and reducers have December 12 edits. Require a new build with binary digests before using screenshots or runtime results to establish parity.

## Critical end-to-end traces

Paths below use D for apps/litecoworkd/src and U for apps/litecowork-ui/src.

### 1. Multi-agent selection

U/conversations/conversation-agent-selection.ts:33-36 filters to OPENCODE. D/agents/provider_conformance.rs:55-119 and D/agents/adapter_factory.rs:41 independently constrain dispatch. D/agents/supervisor.rs:1616-1684 resolves a fresh descriptor and can settle refusal before reserving a session. The adapter tests affirm this. D/agents/opencode_server.rs:112 accepts several protocol versions, while the dispatch factory admits the pinned 2.0.32 path. Discovery, protocol recognition and execution eligibility are distinct.

OpenCode v2.0.32, Claude Code 2.1.310 and LiteSPM dev reporting protocol 2026-07-28 were visible to the shell. Codex was absent from that PATH. None of these observations establishes sign-in or a usable model.

Replace the UI provider-name filter with an authoritative execution eligibility projection once there is a second qualified route. Include route, version, OS, authentication kind, descriptor digest, expiration, supported input and approval modes, and reason for refusal. Recheck on dispatch. Keep the factory guard. The user should see why a discovered agent cannot run this job.

### 2. Intelligent answers

D/agents/supervisor.rs:3144,3500 calls bind_after_commit. D/presentation_binder.rs:118-158 checks committed identity, text and source event, extracts Markdown tables and exits on zero tables. Lines 288 and 318 construct TABLE and TEXT_SLICE. Line 423 tests absence of CHART. The publisher search identified this production binder. This conclusion concerns automatic native replies, not every possible imported or saved document. U/presentation/RichResponseView.tsx:11-32 can also render layout, card, callout, metric, chart and safe calculator. U/conversations/ConversationsPage.tsx:424-444 loads referenced documents lazily. An available renderer does not make arbitrary model text into an interactive response.

Design the missing producer as a bounded, versioned presentation proposal attached to a turn. A qualified tool-capable agent can submit a typed component tree and source references. Plain-text agents retain Markdown plus deterministic extraction. Bind only after message commit and revalidate workspace, session, attempt, revision, semantic digest, limits and component types. Deduplicate by message and digest. Reject unsupported actions and leave original text intact. Keep local computations deterministic. For external writes resolve a typed command against current grants, approval and Effect receipts. Never run model-supplied code in the shell. Save supported input state separately with renderer version and source revision. Show a stale-view warning after source changes.

Qualification fixture: supply identical sales data to each agent. Verify prose-only fallback, table, requested chart with correct units and source cells, a local what-if slider, a denied write, approved export, reconnect and saved-view reopen. Reorder frames and replace the input revision midway. A replay must not issue another write. Count valid proposals, fallback reasons, dropped publications, time to interactive display and edit fidelity separately.

### 3. Cowork execution

D/task_attempt_operator.rs:1273-1314 fails closed on plan submission. Lines 132 and 201 identify Windows containment and a held Linux placeholder. U/tasks/task-execution-state.ts blocks acceptance. The proposed-plan read now preserves revision and producer and distinguishes failed storage reads from absence. A reviewed proposal cannot yet be accepted through this route. Do not substitute an owner-provided producer ID. Use a server-issued reference to an immutable proposal, recheck the original planner and current authority, atomically consume it with PlanRevision and Steps, and update receipts and events. Expired and missing still share an empty view.

Prove one bounded operation on a disposable workspace. Reject a changed proposal, admit genuine isolation, execute the actual workload, verify the postimage independently and show the resulting artifact. Crash before dispatch, after external completion and before settlement. Reconcile unknown outcomes explicitly. Confirm cancellation releases descendants and the lease. Require this before relying on scheduled Coworkers.

### 4. Capability execution and professional output

The supervisor attaches a scoped OpenCode MCP bridge at D/agents/supervisor.rs:2619-2634. D/mcp_bridge.rs:854-883 returns CAPABILITY_GRANT_REQUIRED / NO_EFFECT for activate and invoke in the inspected dispatcher, and skill load returns SKILL_NOT_FOUND. There is no successful grant branch in those match arms. A retry prompt alone cannot fix this. This does not rule out a harness using its own separately configured tools. Such effects cannot automatically be treated as LiteCowork-mediated operations.

D/artifact_format.rs:39-40 contains TextMarkdown. D/artifact_capabilities.rs:82-101 marks Office and PDF operations unsupported on that matrix. A provider might produce bytes independently. LiteCowork must import, attribute, validate, version and reopen them before claiming managed output. Start with Markdown and a qualified spreadsheet engine. Reopen externally, check formulas and recalculation, validate sheet identity, report lossy conversions and preserve originals. Then add DOCX styles/tables, PPTX editable elements/overflow, PDF page/font rendering and bounded preview caches.

### 5. Workbench and persistence

D/workbench_providers.rs defines diff, bounded command and readiness helpers at 106, 197, 310 and 329. Searching daemon Rust sources for these four names found only the defining file. This is a wiring warning for these helpers, not proof that every terminal or browser implementation is absent. A bounded command is not a PTY. U/workbench/WorkbenchPanel.tsx:77-93 has an explicit unavailable surface. Require a real tab showing live output, cancellation, takeover, return, and loss of authority after consent revocation.

D/coworker_operator.rs:31 selects presence_unavailable. CRUD and configured responsibilities cannot establish worker activity. D/operator.rs:1371-1380 starts an automation trigger host, and D/automation_operator.rs:1491 describes admitting a READY Task. Occurrence admission is earlier than verified completion. A paused Coworker must fence new admissions even during an existing trigger and after restart.

## Feature-by-feature acceptance matrix

This is a risk and proof matrix. An open proof is not a claim that all related code is absent. Use the matching specs directory for each row and operations.csv for the service boundary.

| Feature | Current assessment | Next decisive demonstration |
|---|---|---|
|001 Conversation|Streaming reducer and supervisor exist. Publication and recovery depend on identity and event order.|Packaged first reply, cancel, late stop, reconnect, duplicate and foreign events, durable history with exactly one result.|
|002 Agents|One eligible factory. D/agents/matchmaker.rs:3-10 is advisory. Native tokens empty at U/conversations/ConversationsPage.tsx:1671 on the inspected send path.|Fresh install, real sign-in, expiry, denial, model discovery, native commands and watch for a stale descriptor after upgrade.|
|003 Workspace|Workspace root scan, resource indexing and cleanup paths exist. End-to-end context disclosure remains unqualified.|Select a root, pin a revision, change or revoke it before dispatch and inspect what the provider actually receives.|
|004 Relay|A second production route is prerequisite for an honest cross-provider demonstration.|OpenCode to another qualified agent and back with explicit context receipt, branch and cancellation. No implied hidden-state migration.|
|005 Safe Task|Blocked on planning and platform admission. See critical trace 3.|Run the same fixture on Linux and Windows, including rollback and interrupted effects.|
|006 Connections|D/connection_operator.rs:69-80 lists grants, disconnect and golden read. One route cannot establish universal connector coverage.|Real read, permission preview, approved write, independent read-back and reconciliation after timeout.|
|007 Artifacts|Markdown is the strongest path. Structured-text preview differs from managed format editing.|Draft, revise, compare, restore, export, reopen, verify external fidelity and attribution.|
|008 Workbench|Bounded helpers and consent modules exist. No verified live provider loop in this review.|Observe a real browser session, PTY resize, changes, pause and takeover. Revoking access stops input.|
|009 Coworkers|Versioned records exist. Presence endpoint uses unavailable handler.|Quick Create to Chat, private context scope, pause versus stop, restart and competing trigger admission.|
|010 Automations|Trigger host exists. Successful Task execution depends on 005.|One occurrence across duplicate delivery, sleep and restart. No duplicate effect or unsolicited notification.|
|011 Shell|Desktop UI, Tauri IPC and a previous Vite build exist. Release binaries predate fixes.|Fresh install and update, focus restoration, reduced motion, cold start, provider loss and offline recovery.|
|012 Co-edit|Control handoff requires ownership fencing across all live providers.|Human takeover races an agent callback. Old controller loses write authority until explicit return.|
|013 LiteSPM|Local CLI present. Verify version negotiation independently of MCP discovery.|Search, pin, preview, install, health probe, update and rollback in the actual selected agent.|
|014 History|Dedicated message operations appear in the target inventory. Composite reads can still serve Chat.|Search message bodies, paginate across a live turn, rename, archive, delete, restart and prove exclusion from retrieval.|
|015 Task control|Pause, resume and steering are separate from attempt cancellation.|Steer at a safe boundary, fence previous lead, cancel workers and reconcile completed outputs.|
|016 Intelligent UI|Table derivation is real. Rich components exceed the automatic publisher's output.|Run the chart, local calculation, typed action and saved-state fixture above with two agents.|
|017 Portability|D/backup_operator.rs documents an offline local recovery CLI. Do not expose destructive restore as generic HTTP just to raise route counts. U/settings/migration-importer.ts:52,409 exports at most 25 preview samples on this path.|Import 10,000 supported conversations with branches, retry, deduplicate, verify all IDs, restore independently and keep imported routines disabled.|
|018 Usage|D/agent_quota_observation_operator.rs:3 says no authoritative quota producer. Unknown remains a valid state.|Distinguish provider identity, entitlement, integration cap, shared pool and local budget. Prove no silent paid fallback.|
|019 Release|Architecture checks do not establish packaged parity. Last located implementation status reports 0/16 qualified.|Record executable hashes, OS, account route, provider version, fixtures, failure logs and recovery results for each release journey.|
|020 Learning|Context, Learning and draft storage contracts need runtime evidence.|Remember, correct, revoke, restart and guarantee that private or deleted knowledge cannot reappear in another scope.|
|023 MCP|Bridge catalog and IPC reads are real. Activation/invocation refusal blocks unrestricted composition.|Install a test capability, grant by scope and digest, invoke once, revoke, resume and reject stale access. Isolate any executable MCP App.|

## Architecture and protocols

Keep one authoritative conversation and event history. Use the native provider's own session ID only as a mapping scoped by workspace, binding, attempt and runtime generation. Capability discovery and consent are separate. A read-only unknown result is safer than inventing quota, execution success or UI state.

| Existing crate group | Responsibility to retain | Failure boundary to test |
|---|---|---|
|domain-conversation, domain-presentation|Canonical messages and source-bound projections|Commit survives renderer failure and restart without duplicating messages.|
|domain-task, domain-effects, domain-invocations|Plan, bounded calls and externally visible outcomes|Replayed identity rejects changed input and an ambiguous effect is reconciled before retry.|
|domain-workspace, domain-rag, domain-responsibility|Context and recurring work ownership|Revocation during retrieval and paused admission beat stale caches.|
|domain-environment, linux-process-scope, local-environment-staging, windows-local-security|Effective containment|The actual child workload receives only authorized roots and capabilities.|
|operator-ipc, storage-core, storage-sqlite|Local transport, durable transactions and projections|Malformed and duplicate requests, restart after commit, old schema upgrade and replay.|

### Provider documentation checked on December 12

- [OpenCode API](https://opencode.ai/docs/build/api) documents queued prompt submission. Wait for correlated completion before claiming success. Compare version-specific behavior against the pinned CLI. See D/agents/opencode_server.rs:112 and its foreign receipt test.
- [ACP initialization](https://agentclientprotocol.com/protocol/v1/initialization) negotiates versions, authentication and capabilities. A connected process does not guarantee supported modalities, permission prompts or a rich presentation format.
- [Codex App Server](https://developers.openai.com/codex/app-server/) supports rich client integration and server-initiated approval requests. Treat this as a separate candidate from Codex ACP. Prove bidirectional requests, denial, cancellation and recovery using a supported authentication route.
- [Anthropic guidance](https://code.claude.com/docs/en/legal-and-compliance) distinguishes an unmodified user-authenticated Claude Code binary from an SDK integration. Verify the applicable terms and credential route before offering either. Do not promise SDK coverage from a consumer login.
- [MCP Apps](https://apps.extensions.modelcontextprotocol.io/api/documents/overview.html) requires host rendering and message mediation. Tool discovery cannot provide this automatically. Preserve a text alternative and separate isolated executable views from declarative RichPresentation.

### Priority order

1. Build current binaries. Trace OpenCode onboarding through first answer and replay. Preserve the test input, model identifier, provider event order and committed output.
2. In parallel design terms, the two highest-value independent changes are a qualified second native route and an end-to-end typed presentation producer. Use the same sales fixture to compare their actual outcomes. Do not condition basic rich rendering on the second provider.
3. Unblock a single real Task, permissioned capability write and verified Artifact. Test failure and recovery before chaining actions.
4. Extend Workbench, Coworkers, automation, migration and professional formats against those proven boundaries. Keep experimental programmable execution, recommendations and remote runtimes behind their existing review process.

Go/no-go criterion: a new user should be able to connect an eligible agent, understand its limits, receive a source-grounded interactive answer, request a bounded real-world change, approve or decline it, reopen the edited result, then restart without losing history or duplicating work. Demonstrate this on each claimed platform and provider route before advertising parity.
