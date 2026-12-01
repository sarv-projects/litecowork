# Data model - Workbench Browser Terminal and Computer

> **Revision 1.1 scope revision (2026-11-12): IN_REVIEW / TARGET.** The user explicitly requested whole-laptop Computer observation and immediate manual takeover, rejecting the earlier browser-only substitution. Revision 1.0 owner acceptance (2026-11-09) and B-32 deferral below are historical authority for that revision; they are not acceptance of this extension. Implementation remains unchanged and Computer remains UNAVAILABLE. The revised owner design is [Computer observation and control LLD](../../docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md). No new provider, transport, route or qualification is approved by this documentation pass.

**Feature:** 008 | **Status:** IN_REVIEW (revision 1.1); revision 1.0 ACCEPTED/LOCKED - owner-accepted 2026-11-09; authorizes implementation; not a claim of implementation or qualification.

Identities and lifecycles stay in the canonical owner documents. This file lists the records this slice reads or commits. It does not authorize new tables by itself.

## Records

- Browser session epoch and consent.
- Terminal session bound to Environment id.
- Redacted handle refs.
- AvailabilityStatus.
- Ordered terminal CommandReceipt and QuiescenceReceipt (B-23).
- WorkbenchActivityItem read projection over committed events and receipts (no new table).
- RevisionDiff result computed on demand from exact ResourceRevision or VCS identities (no new table; not cached as evidence).

## Relations

Workspace is the security boundary. Child records carry workspace id. Runtime-local secrets, handles and private locators are excluded from replicated events and ordinary backups.

## Lifecycle

Create and settle through the transactions in WIRING.yaml. External effects happen after commit. Terminal states are explicit. Unknown is not success.

## Persistence and events

Use existing event names in [docs/EVENTS.md](../../docs/EVENTS.md). A new event type requires a same-change edit to EVENTS.md and `docs/schemas/domain-event.schema.json`.

## Retention

Follow the owner retention rules. Purge removes future visibility of payload bytes. Receipts of the deletion may remain.

## Migration

The blockers are ACCEPTED (2026-11-09). One new immutable SQLite migration is authorized for BrowserSession, BrowserControlLease, ChromeAttachConsent/epoch, BrowserActionReceipt, TerminalSession, CommandReceipt and QuiescenceReceipt. It is designed and promoted by 008-T01 (allocated `sqlite-v42.sql`) and implemented by T03 and T08. No migration exists yet.

## Current implementation boundary (2026-11-06)

- The current React Workbench is a view component. It is not the owner of BrowserSession, TerminalSession, EnvironmentControlLease, process identity, browser profile or consent.
- No active persisted BrowserSession/BrowserControlLease/TerminalSession owner record or production Operator route was found. Browser policy helper structs and target data names are not evidence that these owner records are persisted.
- Browser control epoch/consent and terminal shell/process fields remain target records governed by `docs/CHROME-BROWSER-LLD.md`, `docs/V1-INTEGRATED-TERMINAL-LLD.md`, `docs/ENVIRONMENTS.md` and `docs/TRUST.md`.
- Runtime-local browser CDP handles, Chrome profile paths, PTY handles, OS process handles, shell environment values and raw terminal bytes must never enter replicated domain events or public projections. User-facing projections expose opaque session/process references and redacted health only.
- Current UI-local terminal scrollback and browser URL do not have durable owner identity or replay semantics; they must not be treated as session records or Task Evidence.
- Job Object process containment records from `windows-local-security` are separate OS primitives. They become TerminalSession evidence only when the actual spawned shell process is attached and measured under the admitted Environment.
- No database migration exists yet. The accepted persistent session/lease schema still requires event/schema promotion and explicit migration/recovery design in the T01 change.
## Current implementation boundary checked 2026-11-06

- Workspace Resources and ResourceRevisions remain owned by Feature 003/ResourceStore. The Workbench Files pane consumes a Workspace-scoped Resource catalog projection and fetches exact ResourceRevision content for preview; it is not a native filesystem tree, Environment mount or shell working directory.
- `WorkbenchPanel` local React state currently owns iframe URL, selected tab, terminal scrollback/input/history and diff selection. These values are not durable BrowserSession, TerminalSession, BrowserControlLease or VCS/Artifact/Resource change records.
- BrowserMode, ChromeAttachConsent, BrowserControlLease and BrowserActionReceipt are target owner concepts. Current `browser_consent.rs` and `browser_control_service.rs` types/helpers are compiled but dead-code/unwired; no active Operator store writes a BrowserSession or control lease and no Chrome process consumes them.
- ComputerObservationConsent, ComputerObservationScope and ComputerAction policy values are compiled in `environment_computer_use.rs`; current provider availability is unsupported/unavailable and no capture/input provider or route exists.
- TerminalSession, shell profile identity, PTY/ConPTY process identity, output cursor, detach/reattach token and quiescence proof are target owner concepts. No current daemon record/store, PTY process, terminal session route or Tauri PTY bridge exists.
- Current iframe/terminal/diff state is ephemeral component state. Unmounting WorkbenchPanel discards it; changing Workspace remounts it. This is not persistence or restart recovery.
- EnvironmentControlLease `takeEnvironmentControl`/`returnEnvironmentControl` are OpenAPI target-only Task/Attempt operations; they are not browser-control APIs. `environment.control.lease.changed.v1` is a target event and is not emitted by the current Workbench.

## Revision 1.1 record/lifecycle mapping (IN_REVIEW / TARGET)

**A-142 UI visibility clarification:** the New tab is a start surface, not a concrete Workbench object. It is excluded from the active-object signal; after an auto-shown Conversation/Task companion pane loses its selected context, the pane returns to full-width blank chat unless an explicit saved visibility choice or concrete object tab keeps it visible. This is presentation-only state, not a new persisted record or permission.

The Computer LLD is the detailed owner refinement; do not create a second control lease. Proposed durable metadata: ComputerSession (Workspace, Runtime/RuntimeIncarnation, opaque selected target, capture generation, session revision, health, privacy-policy revision); independent local-view and agent-observation permits (authenticated audience/AgentSession, scope digest, expiry/revocation); reference to existing EnvironmentControlLease and transfer state; idempotent action intent/outcome and stop/purge receipts. Task/Attempt binds only agent mutation; ordinary local preview is not a Task. Observation-only attachment identity and Conversation vision authorization require T22 owner resolution.

The contextual tab strip, chooser query, selected tab, pane size, visibility and open-object references are UI layout state, not a new persisted domain aggregate or permission. Under USER-DELEGATED A-140, wide visibility remains local UI state: with no saved preference, selecting an existing Conversation or opening Task detail shows the workspace at New tab; blank New Chat remains closed/full-width; saved desktop true shows it and false hides it. The narrow overlay drawer remains user-opened and transient. Under A-141, New tab is closeable beside object tabs and remains the safe sole-tab fallback; the separate + chooser can select it again. Current A-152 defines New as a file/URL search field followed by Terminal, Changes, Side chat and Files cards. All remain visible; Files is the only openable card in this build. Desktop/Computer stays discoverable in + as a contextual session object, not a generic launcher; the real preview requires an owner-confirmed LIVE session and local-view permission. These placement, readiness-label and blocker values are presentation state. AC-027 owns future auto-selection of the actual Computer session only after its LIVE projection and local-view permit are verified; a user dismissal is respected for that session. The + chooser remains a separate object/action catalog. The global Take over/Stop run strip appears only when owner state confirms agent-owned mediated Computer input; it is not persisted pane state. No new layout entity, persisted preference, event, route, receipt or authority is introduced. Under A-130, the UI-only WORKBENCH_OBJECT_REGISTRY maps view kind, label, description, readiness, openability, chooser grouping, New group/order and tab fallback, with no provider, authorization or persistence authority. Resource tabs retain exact Workspace/Resource/ResourceRevision identity and owner rereads; stale/foreign references show owner errors. Contextual visibility and layout restore never revive provider handles, consent, leases, capture, input or execution authority.

Private incarnation state: OS target handles, permission bindings, capture buffers, encoder/decode queues, stream nonce, foreground/geometry map, pressed synthetic keys and physical-input detector. Never replicate/back up/log these values. Ephemeral frame metadata carries session/incarnation/capture generation/sequence/geometry/redaction revisions and age; pixels are neither a domain event nor a recording. Native display/window labels may be sensitive and are minimized. Explicit saved snapshots use existing reviewed ArtifactVersion/digest/retention, not a new screenshot store.

Lifecycle separates observation STARTING/LIVE/PAUSED/LOST/STOPPED from input owner/transfer state and permit status. These are proposed projection semantics for promotion, not an alternate Environment state machine. Revocation atomically fences new input/disclosure and commits audit/outbox; provider stop/queue purge happens outside SQLite and records its result. Source/geometry/incarnation change invalidates pending frames and inputs. Restart loses private handles and old cursors; reconcile durable intents before any new mutation, never restore agent input from layout state. No new migration number is assigned; T23 allocates an immutable migration after canonical promotion and collision check. Terminal profile defaults persist preference identity/version only, not credentials or authority; sessions pin actual profile/context and writer epoch.

## Revision 1.1 review-comment and MCP App object mappings (A-127/A-128; TARGET)

`WorkbenchDiffSnapshot` is an immutable VCS-owner projection, not a Workbench-owned file copy. It identifies the repository/worktree owner, Attempt where applicable, exact base and result refs/digests, canonical diff digest and bounded file/line mappings. `DiffReviewCommentDraft` holds only user-authored path/side/line-range/range-digest/body data in the existing draft owner; it carries no grant or executable patch. Before send, one `TaskReviewCommentBatch` in Feature 015 binds comments to the exact Task/Attempt/worktree/diff snapshot and becomes part of its canonical TaskControl receipt/event. Conversation-bound review remains an ordinary user-visible draft. No standalone comment table is introduced without an owner-proven retention/query need.

`McpAppWorkbenchView` is a contextual reference to an existing authorized CapabilityInvocation, Connection/server identity, exact `ui://` resource URI and fetched content digest, Workspace, Runtime incarnation, protocol revision and ephemeral frame instance. The durable CapabilityInvocation/result remains the provenance record; frame handle, nonce, message queues, loaded HTML and view-local app state remain Runtime-local and are not backed up or restored. Changed resource digest requires explicit refresh/review; restart tears down the frame and requires reauthorization before reopen. This adds no LiteSPM package, RichPresentation block, independent grant or new domain authority. Machine record/receipt names and storage are promoted only by 008-T23/T29 with the Capability Invocation owner.

### Historical A-148 New-tab card layout state (its cards return under A-150)

Historical A-148 state only: the New heading and responsive Terminal to Changes to Side chat to Files cards were transient presentation of the registry, with no persisted entity, event, route or authority. A-150 restores the cards with a file/URL field and readiness labels; A-148's test evidence covers only its earlier layout.


### Historical A-149 New-tab empty state (superseded by A-150, then A-151; no data-model change)

The A-149 Files-only New-tab composition and its search-free empty-state copy were presentation state, superseded by A-150 after the user identified the mismatch with the supplied reference. They created no persisted entity or authority. The searchable chooser continued to represent unavailable tools and Desktop/Computer. No start-tab click, chooser selection or layout restore creates a Computer session, local-view consent, capture handle or control lease. A live-frame owner projection and the global Take over/Stop run controls remain owner-backed session/runtime projections and must not be persisted in layout state. No table, event, preference, route or migration is added.

### Historical A-151 Desktop-first New-tab launcher (superseded by A-152; no data-model change)

At the A-151 checkpoint, New used a file/URL search field and registry-backed cards ordered Changes, Desktop, Terminal and Files. That placement is superseded by A-152. No new data entity or authority was introduced at either checkpoint.

### A-152 Reference-corrected contextual New actions (USER-DELEGATED UI direction; no data-model change)

New reuses the existing local start-tab identity, a file/URL search field and four registry-backed cards ordered Terminal, Changes, Side chat and Files. All remain visible; openability is a separate current owner-readiness fact, with only Files enabled in this build. Desktop/Computer remains a contextual object in the `+` chooser and live object-tab strip, not a generic New launcher action. Chooser/search strings and responsive card state are local presentation state, not domain data. A real screen requires an owner-confirmed LIVE Computer session and separate local-view consent; AC-027 governs future session-driven selection and dismissal. No launcher or chooser action creates a Computer session, consent, capture handle, control lease, provider or process. No table, event, preference, route or migration is added.

### A-153 Idle Desktop setup tab (USER-DELEGATED UI direction; no data-model change)

The `+ > Desktop` action opens only a local UI tab with the idle Computer setup explanation. The UI registry separates `surfaceOpenable` from provider-action `openable`; this is presentation state and is neither a Computer session nor a readiness fact. The **Choose screen** action stays disabled until the Computer capture and consent owner path is served. Opening the tab does not invoke the picker or create consent, a session, capture, provider, process, permission, frame or durable row. No schema, event, route, preference, receipt or migration is added. Once capture is implemented, session, consent and control state continue to belong to the existing Computer owner contracts, never the pane layout model.


### A-154 Responsive New-card layout (USER-DELEGATED UI direction; no data-model change)

The four/two/one-column New-card layout is a local container-query presentation detail: four columns above 639 CSS px, two columns from 320–639 CSS px, and one column at 319 CSS px or below. The 350 px drawer's measured card container is 309 px. No durable preference, event, row, migration, provider session or authority is introduced. The Desktop setup remains one local status card; live Computer state belongs to the existing Computer owner and is not represented by this layout data.

### Historical A-155 route-independent pane visibility (superseded by A-156; presentation-only, no data-model change)

The pane uses the existing Workspace-local visibility preference and transient active-object tab reference. A selected Conversation/Task route is not persisted as a Workbench object and no longer auto-opens the generic New surface. Explicit open/close changes only the existing local preference; exact object authorization remains with its owner. A saved false suppresses auto-open, including AC-027 Computer preview; any active control lease, Take over/Stop and Show computer state remains owner-derived and outside layout persistence. No table, event, receipt, migration, API or authority is added.
