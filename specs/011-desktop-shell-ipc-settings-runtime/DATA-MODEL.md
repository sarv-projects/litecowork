# Data model - Desktop Shell IPC Settings and Runtime Health

**Feature:** 011 | **Status:** ACCEPTED/LOCKED - owner-accepted 2026-11-09; authorizes implementation; not a claim of implementation or qualification. | **Updated:** 2026-11-09

Identity and durable state remain in the canonical domain owners. This package coordinates the shell and does not create a shadow settings database for domain policy.

## Records and authority

- Runtime and RuntimeIncarnation: Runtime lifecycle owner; process incarnation, serving/readiness/drain and recovery are distinct.
- Authenticated IPC session: OS peer identity from LOCAL-OPERATOR-IPC; WebView never supplies Principal.
- Local UI preference: appearance, density, zoom, reduced motion, rich-answer display, shortcuts, selected view layout, and up to two pinned More hub IDs only; no grants, credentials or domain settings. The RichPresentation display flag defaults on for older snapshots and changes only which committed projection the UI reads/renders, never the semantic message or provider request. `pinnedMoreGroups` defaults to an empty list when absent or invalid; its values are limited to the four known hub IDs and are validated independently so corruption does not discard unrelated valid preferences.
- Projects directory (UI projection only): a rendering of the authenticated existing Workspace list. A displayed row is an existing `Workspace`, not a `Project` record, child folder, membership relation or second security boundary. Selecting a row changes the active Workspace presentation context through the existing selector; domain reads and mutations still reauthorize in their owning services.
- Conversation navigation intent (ephemeral App state): `NEW_CHAT`, `OPEN_CONVERSATION(conversation_id)` or `OPEN_WORKSPACE(workspace_id)` exists only while completing a local page transition. It is not a durable record, request receipt or domain event. The existing Library dirty-draft guard must accept the route change before the intent is applied. `NEW_CHAT` and `OPEN_WORKSPACE` clear the selected Conversation and increment a local New Chat epoch so the Conversation page cannot immediately auto-select old history. No Conversation is created or sent until the owner composer submits.
- Narrow navigation drawer and trigger focus (ephemeral App/UI state): one shared drawer state is opened by the page-level Menu trigger, including a dedicated trigger in the Conversation header when its standard topbar is absent. The trigger reports `aria-controls`/`aria-expanded`; opening moves focus into the drawer, and Escape, backdrop or accepted route selection closes it and returns focus to the currently mounted screen trigger. If a route request is blocked by the Library dirty-draft guard, close the drawer without moving focus into inert content; Stay restores focus to the current screen's Menu trigger, while explicit Save/Discard completes the queued route with the drawer closed. This is not persisted and creates no domain/API state or authority.
- Settings category/search selection: presentation state only.
- Per-control map entry: semantic map class and link to exact owner operation/requirement; it is not a persistent settings value.
- NotificationPreference: existing notification owner; channels/classes/quiet hours must be separate from Needs You requests and delivery receipts.
- OS power assertion observation: native OS provider result with process/runtime owner, mode, active state, observation timestamp and release result; not a React boolean.
- Usage projection: defined by V1-TELEMETRY-USAGE-RESILIENCE-LLD; immutable inference leaves and separate quota snapshots remain Observability-owned, not Settings-owned.

## Relations and scope

Workspace is the security boundary for Workspace-owned settings and Usage. Runtime installation/auth observations are Runtime-local and may not be replicated as Workspace settings. Global display preferences are device/window local. Agent defaults are Workspace/AgentBinding scoped and affect future admissions. Coworker defaults are Coworker revision scoped. OS power assertions are host-process scoped. Settings navigation may carry a selected Workspace/Runtime hint but never an authenticated actor identity.

## Persistence and transactions

Local display preferences are loaded/persisted by App.tsx through settings/local-preferences.ts and applied to document.documentElement or the owning view. Mounted SettingsView edits the App-owned preference state; theme, density, text scale, reduced motion and the RichPresentation display flag survive reload when localStorage is available. Storage failures use safe defaults and do not imply domain persistence. The rich-answer flag affects only projection read/render policy; it does not modify the immutable turn `PresentationPreference`, semantic content, request body, provider behavior, grants or bindings. Domain settings use the owning service's existing versioned/idempotent transaction and receipt. OS operations happen outside SQLite and require a verified provider response plus release/cleanup behavior. Usage filters are local read selections; the Usage ledger/projections are never modified by dashboard navigation, filtering or refresh.

The Projects directory reads the already-owned Workspace projection and reuses the existing active-Workspace UI state. It persists no Project membership or content snapshot. A stale selection is cleared or treated as unavailable until the current authorized Workspace list confirms it; a Workspace switch cannot carry a Conversation selection across the boundary.

## Events, privacy and retention

Use existing event names in docs/EVENTS.md. New durable domain events require same-change EVENTS.md, JSON Schema, OpenAPI/Operator and migration. Never emit events for hover, filter changes or local preview. Do not log notification payloads, secret bytes, prompts, native transcripts, raw CLI arguments or private paths. OS assertion observations contain only the minimum process/mode/status metadata. Usage local readers extract counters/model/response IDs/timestamps only and never ingest prompt/completion/reasoning content.

## Revision 1.0 gap records

- StopPreview: a computed read over owner records (turns, Attempts, Effects, leases, provider references, cleanup); not persisted.
- Runtime stop request: idempotency receipt and incarnation transition rows already used by `persist_incarnation_transition` in `apps/litecoworkd/src/runtime.rs`.
- PowerAssertion observation: process-scoped, not replicated, cleared at restart.
- Workspace name (existing `workspaces.name`): owned by the Workspace aggregate; rename is a versioned mutation with event and receipt.
- Local preferences: validated device-local localStorage snapshot, never synced, never a grant.

## Migration

No migration is needed for revision 1.0: rename reuses `workspaces.name` and `version`; stop, keep-awake and preferences add no SQLite table. Feature 011 must not create shadow copies of Workspace, AgentBinding, Coworker, Trust, Runtime or Usage owner records.

## Revision 1.1 navigation proposal (A-126; TARGET / IN_REVIEW)

This proposal creates no durable domain entity or SQLite table. Feature 011 revision 1.0 remains ACCEPTED/LOCKED.

- `NavigationDestination` is local shell metadata: stable internal route/action ID, display label, optional More group, current owner link and visibility. It is not an authorization or capability record.
- `PinnedHubPreference` is a bounded, device-local preference for at most two More groups. It contains no Workspace permission, credential, provider handle or domain status. Corrupt data resets to default; failed writes are session-only.
- The current T24 field name is `LocalPreferences.pinnedMoreGroups`; its IDs are `automations`, `customize`, `library` and `overview`. Pinning adds a duplicate shortcut disclosure to the rail while preserving the full route in More. It creates no domain transaction or authorization change.
- T25 now replaces the Conversation-only Recent Chats projection with the owner-backed Recents page and mixed rail preview. Work remains a direct More destination because its full Task workflow is distinct from the Tasks filter. T26 now places notification history/policies inside Needs You > Delivery & updates; `Notifications` remains an internal compatibility alias, not a second More destination. These routes are not duplicated records or new state machines.
- The implementation's `RecentItem`, `RecentSourceState` and `RecentSourcesSnapshot` are ephemeral UI projection types. An item retains owner kind/ID, Workspace ID, display label, owner creation timestamp, current owner version where supplied, Task status or Artifact library status. Kind plus owner ID determines the existing typed deep link; source state retains status, failure, cursor and load-more activity; the snapshot binds the in-memory projection to selected Workspace, Runtime readiness and generation. They are never persisted as a LiteCowork “recent item” record.
- **T25 CODE/UI boundary (2026-11-27):** the UI composes bounded existing Conversation, Task, Goal and Artifact reads. Every query uses the current selected Workspace through authenticated Tauri/Operator owner paths; Conversation, Task, Goal and Artifact page sizes are capped at ten for this projection. Per-owner cursors remain separate. Opening a row re-reads the exact owner detail before navigating. These UI-local state types do not cross IPC and add no domain persistence, authority or recovery journal.
- `NeedsYouSectionState` remains two UI-local sections over distinct owner records: Decisions & approvals and Delivery & updates. No common action/inbox entity is created; no composite count is durable or synthesized without exact owner identity/deduplication/freshness.
- **T26 CODE/UI boundary (2026-11-27):** the selected tab is ephemeral App/UI state, not a persisted domain value. Delivery history/policies mount when first visited and remain mounted while the selected Workspace remains active, preserving filters and unsaved local policy drafts across tab switches. Workspace-key remount clears that child state. Tab changes call no owner mutation; opening Delivery may perform only its existing authenticated reads. No notification sender, retry action, shared action record, count, event, API or migration is added.
- Quick access has no Feature 011 search index. It can fan out only to existing owner search/read operations; each owner remains responsible for Workspace scope, deletion/revocation filtering and cursor semantics.

All composed reads use the existing authenticated Operator principal and active Workspace selection; the UI cannot broaden owner scope. The exact view and recovery behavior is defined in [SPEC §17](SPEC.md#17-revision-11-proposal--compact-navigation-recents-and-attention-composition) and [Workspace Experience Revision §11](../../docs/WORKSPACE-EXPERIENCE-REVISION-2026-11.md). If these UI-only types ever need to cross IPC or persist as domain data, stop and promote the contract through the owning feature and `docs/schemas`; do not serialize this proposal as an API by convenience.
