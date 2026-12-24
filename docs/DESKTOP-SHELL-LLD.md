# Desktop Shell, Settings, Sidebars, Interaction, Animation LLD (V1)

> **Canonical V1 screen contract:** [V1 UI Screen Contract](V1-UI-SCREEN-CONTRACT.md).
> Default launch = New Chat or last eligible Conversation, not Task-first Home.
> Left navigation, central native-agent composer and the visible compact right Workbench
> are one unified product surface. The screenshot-approved desktop composition is the
> normative launch layout; small windows may reflow the Workbench into its own route.
> No mandatory Coworker or Task, no fake terminal/browser execution, no extra global
> model router. A layout preference never restores expired grants or an old control lease.

Status NORMATIVE TARGET. Owners E02/E03/E08/E09/E10/E13. Authority: EXPERIENCE, DESIGN-SYSTEM, MOTION, PRESENTATION-RUNTIME, UI delivery. No speculative control is active until backed by Operator/UI ownership, entitlement and USER qualification.

## Window and navigation anatomy

~~~text
AppWindow
  GlobalTitleBar(WorkspaceSwitcher, Search, QuickEntry, Notifications, RuntimeStatus, WindowControls)
  AppGrid
    LeftRail(expanded or compact, resizable)
      NewSession, Search, RecentConversationList
      CoworkerRoster(expandable, per-item menu, add)
      Work, NeedsYou(count real), Automations, Library
      More(disclosure: Home/New Task, Discover, Dashboard, Goals, Notifications, Ideas)
      Settings, diagnostics/profile
    MainPane
      RouteOutlet(Home/Conversation/Coworker/Work/NeedsYou/Library/Automations/Discover/Settings)
      ConversationView when chat route
        ConversationHeader(agent/coworker, task state, continuity)
        SemanticMessageStream
        StickyAgentComposer
    RightWorkbench(resizable, closable, max, history)
      Start, Browser, Computer, Terminal, Artifact/Office, Code/Diff,
      Image/PDF, MCP App, Interactive Artifact Runtime, Task details
  GlobalOverlays(command palette, native palette, dialogs, toast, progress)
  AccessibilityLiveRegion
~~~

One right Workbench only; do not build another competing right "Inspector" pane. Inspector is a disclosure/tab in details. No Cowork versus Code top-level split; Code is a task preset. Clicking a Coworker opens its exact owned chat or an honest unavailable state, never another chat labeled as that Coworker.

## Shell state model

~~~ts
type DesktopLayoutState = {
  workspaceId:string; route:string; left:{mode:"OPEN"|"COMPACT"|"HIDDEN";width:number};
  right:{open:boolean;widthRatio:number;maximized:boolean;
    active:{kind:WorkbenchKind;objectId:string|null;revision?:string}|null;
    back:WorkbenchEntry[];forward:WorkbenchEntry[]};
  overlays:{kind:string;ownerId:string;openedFrom:string|null}[];
  density:"COMFORTABLE"|"COMPACT";theme:"SYSTEM"|"LIGHT"|"DARK";
  reducedMotion:boolean; textScale:number;
  focusReturnId:string|null; layoutEpoch:number;
};
type PaneStatus="READY"|"EMPTY"|"LOADING"|"PARTIAL"|"OFFLINE"|"NO_ACCESS"|"REVOKED"|"ERROR"|"STALE";
~~~

Persist user layout preferences by Workspace and window; do not persist grant/lease/authorization. Restore only after revalidating object access. Changing Workspace increments layoutEpoch; stale async results cannot render. An unsaved right-pane draft blocks destructive close/navigation and supplies Save/Discard/Stay. Application close while uncertain publish has locked retry state, not fake discard.

## Geometry and responsive behavior

- Left rail compact icon navigation with usable accessible labels. Open width user-adjustable; independent of right Workbench. New first-run shows Discoverable routes without inventing data.
- **Superseded geometry draft:** the 24% / 300–400 px panel and fixed 900 px switch described in this earlier draft are not the current target. They made the right workspace too narrow for the live laptop display and were replaced by the measured-width split described under **Right-side object workspace and computer control** below. Do not use this historical geometry for implementation.
- Current narrow behavior is based on measured main-content width, not a viewport breakpoint: keep the side-by-side split while it can preserve at least 420 CSS px for Conversation, a 6 px divider and 420 CSS px for the right workspace; below that, use a user-opened full-height overlay drawer. At 200/400% zoom no essential action is clipped.
- At most one high-priority modal; secondary menus/popovers dismiss safely. Overlays portal to window root to avoid clipping; focus restore after close; no loss of typed draft.
- Central chat scroll anchors: if user at bottom, stream keeps within threshold; if scrolled up, do not jump on new tokens; show "New messages" affordance. Large message virtualization retains stable anchor and accessible reading order.
- Split drag saves on commit/debounce; during drag content resize is throttled. Maximize/restore and route changes cannot overlay native browser video incorrectly. Handle DPI and multiple monitors.

## Interaction state reducer API (proposed frontend modules)

| Function | Inputs -> result | Invariant |
|---|---|---|
| routeTo | destination, Workspace epoch, dirty guard -> navigation | Keep unsent edits and correct owner identity |
| selectCoworkerChat | coworkerId, Workspace -> exact Conversation or empty | No unrelated fallback; cancel prior request |
| openWorkbench | object kind/ref, reason(USER_EXPLICIT/RESTORED) -> pane | Background results don't steal focus |
| pushWorkbenchHistory | active object -> bounded back/forward | Avoid duplicate adjacent entries; auth on revisit |
| resizeWorkbench | ratio/key delta -> clamped width | pointer/keyboard; persists on release |
| closeWorkbench | unsaved state -> closed or confirm | re-focus opener; stop no Task implicitly |
| toggleWorkbenchMax | prior ratio -> fullscreen/restore | preserve layout and scroll |
| hydrateLayout | saved prefs + permission probes -> safe state | show compact Start by default; restore only a still-authorized last tool; never restore old grants |
| openGlobalPalette | shortcut and surface priority -> overlay | native composer autocomplete takes priority when open |
| deriveSidebarCounts | authoritative projections -> counts/UNKNOWN | don't display zero for unavailable API |
| takeFocusForAlert | priority, user action -> focus | only for critical action; stream never autofocus |
| showToast | persisted receipt/operation -> deduped toast | never toast success before accepted receipt |
| handleGlobalStop | activity/Task/Automation scope -> confirmation | stop new admissions vs existing effects distinct |
| useScopedRequest | workspaceId, selectionEpoch, abort -> response | drop stale results on Workspace/Coworker switch |
| commitThemeSettings | OS preference/user choice -> tokens | no flash; high contrast supported |
| ensureAccessibleOverlay | modal focus root/trigger -> focus cycle | Esc safe; ARIA; no trapped focus after failure |

## Left sidebar UI control catalog

New session; conversation search/recent/pin/rename/archive/delete when supported; Coworker roster create/rename/settings/pause/archive; Work filters by active/needs you/finished; Needs You actual pending count; Automations list and create; Library Resources/Artifacts search; Discover packages/Connections; Settings navigation; Workspace switch; collapsed icons with keyboard accessible labels; global status. Every control needs loading, empty, error, permission-denied, stale-state and offline branches and deep-link validation.

Conversation search is permission-scoped and count-capped/virtualized; a missing search index differs from "no results." Archived Coworkers never route to active edit by accident. Delete/Archive changes do not cascade to independent Tasks, Artifacts or Memory without explicit impact approval.

## Settings IA (explicit owner map)

~~~text
Settings
 General: language, appearance, density, zoom, keybindings, notification quiet hours
 Workspaces: list/create/rename/roots/instructions/archive/default lead
 Agents: ACP/live registry + AgentModules, install/update/repair, native auth,
   AgentBinding, native config, default lead, session/model/effort/mode controls
 Local Models: discovery, compatibility shown only with specific agent; no fake provider
 Subagents: delegation profiles, worker capabilities, limits/cost/parallelism, version pinning
 Connections & Tools: LiteSPM-owned MCP, skills, apps, connectors, installations,
   connected accounts, per-Coworker assignments and exact permissions
 Browser & Computer: qualified Chrome/managed profiles/import/attach/takeover/site grants
 Memory & Knowledge: Workspace/Coworker-scoped sources, extraction controls, revoke
 Automations: triggers/overlap/retry/quiet windows/occurrence history
 Runtime: daemon status, startup/background policy, hardware, environment, cleanup
 Security & Privacy: data egress, grants, OS keychain, credentials presence, retention
 Notifications: classes, per-channel delivery, quiet hours, pending Needs You
 Appearance & Accessibility: theme, contrast, reduced motion, keyboard
 Storage & Backup: location, quotas, report, import/export and backup restore
 Usage & Monitoring: per-session/task/agent totals, price confidence, diagnostics, caches, resilience
 Terminal: default shell/profile, scrollback, integration, keep-alive, security/paste and UI
 About/Diagnostics: build, API/schema versions, OS, logs redacted, health, support bundle
~~~

Implementation may group panels visually but cannot hide necessary per-agent setup under a generic Provider picker. Each setting has canonical owner, current value/version, validation, cancel/reset, saved/error/pending feedback, keyboard flow and scope label (global/Workspace/Coworker/AgentBinding/Runtime). Some settings are V1 goals requiring new contracts; do not present speculative toggles as working.

## Per-control settings transitions

- Agent install/update: show version/channel/source/digest, compatibility/license and expected storage; download/verify/launch in owned installer boundary; preserve previous working version until replacement healthy; repair and rollback must not destroy native user configuration.
- Agent auth: prefer official native login. Secure API key entry uses native OS keystore broker, never plain frontend persistence. Auth canceled/expired is distinct from provider unavailable or unsupported option.
- Model/effort options: source from selected agent descriptor, never global hardcoding. New-session-only changes disclose when effective.
- Connection install vs activation vs authorization vs assignment vs invocation distinct. Deleting assignment does not uninstall package or revoke a different Workspace.
- Subagent profiles versioned; active Tasks retain old worker pins; configured price/quotas are estimates unless observed provider readings.
- Notifications/automation toggles do not silently authorize a standing action. Enabling a schedule reviews scope/when/where/budget/approvals and persists trigger readiness.
- Runtime "Start" means daemon serving, not execution-ready until actual policy/provider gates pass. "Stop safely" drains and preserves ambiguous effects.
- Workspace archive lists blocking Tasks/Automations/leases and preserves owner documents, using optimistic revision checks.
- Browser import and storage cleanups show dry-run and confirmation; never erase native Chrome default user data.

## Right pane surface state and actions

The Conversation route and the contextual right workspace are siblings in a bounded horizontal split inside the main content area. `.workspace-shell` owns the row; the Conversation flexes into the remaining width; a 6 px separator owns resize input; the workspace pane is the final column. The desktop pane defaults to 62% of the measured `.workspace-shell` width, with a 420 px minimum, a 1,600 px hard maximum and a dynamic cap that reserves at least 420 px for Conversation plus the divider. The UI measures the actual split container rather than assuming the navigation rail's width or using the outer `#main-content` measurement, so collapsed, expanded and responsive navigation layouts cannot skew the split. If no width preference exists, the default is recomputed from the live container after viewport changes; an explicit pointer/keyboard resize becomes a device-local preference and stays clamped to current bounds. When measured split width is below 846 px and both columns cannot retain their minimums, the right workspace becomes a full-height focus-managed drawer instead of squeezing Conversation. The layout must never place the right workspace below the Conversation in desktop split mode.

Current USER-DELEGATED A-156/T34 behavior: on wide layouts, an existing selected Conversation and an opened same-Workspace Task detail show the companion workspace by default; a saved Workspace-local `false` hides it, while saved `true` opens it on any wide route. Blank New Chat stays full-width by default. Exact active owner-authorized object tabs may show their view; stale/cross-Workspace Task context cannot. The narrow drawer remains user-opened. Historical A-155/T33 retained the generic New pane as closed on route selection and is superseded. The UI-only WORKBENCH_OBJECT_REGISTRY maps view identity, labels, chooser metadata and close fallback, not readiness or authorization. New tab is closeable beside object tabs and a safe sole-tab fallback. A-152 defines New as a file/URL search and **Terminal, Changes, Side chat and Files** cards in that order. All four are visible; only the currently served Files path is enabled, and unavailable cards show prerequisites. Desktop is a contextual Computer session view in the searchable `+` catalog and, only for a real owner-confirmed LIVE session with separate local-view consent, the object-tab strip. The grid responds to available width. The unified plus chooser retains all capabilities with owner-backed readiness/blocker state. The Computer LLD owns live frames, consent and the persistent global Take over/Stop run strip; this shell does not fabricate or control a Computer session. Search, tab selection and pane visibility grant no authority.

The width preference is device-local presentation only, versioned because the previous 300–400 px range was wrong for a large screen preview. Pointer drag and separator keyboard commands share one reducer path: ArrowLeft widens the right pane, ArrowRight narrows it, Shift changes the step, Home/End reach current bounds, and aria-valuenow/min/max/text track the effective value. Workspace resize keeps the user's preferred width but clamps it to measured `.workspace-shell` bounds; while no explicit width is saved, the 62% default follows that container. Double-click reset stores the computed default. Reduced motion snaps the width without changing focus or state. Local size/layout never restores native handles, provider sessions, authorization or capture permits.

Earlier A-133/A-135/A-138/A-139/A-140 route-visibility checks are historical. T34 renders the A-156 rule: existing Conversation and same-Workspace Task detail show New by default; blank New Chat stays full-width; saved hide/show remains explicit. The rendered check also covers live-container default sizing and persisted pointer resizing. The current rendered evidence and exact result are recorded in `CURRENT-RUN.md`. New-tab close/reopen/sole-tab behavior, quick-action order/readiness, draft retention, Task owner revalidation, Workspace isolation, keyboard/drawer behavior remain covered. Task detail continues to use the exact `get_task` identity before displaying its data. Browser-rendered checks establish CODE/UI only; they do not qualify the Tauri package, live Computer provider, or native Windows/Linux rows.

When an owner-confirmed Computer session is LIVE and independent local-preview consent exists, the wide right workspace shows the latest fresh selected display/window frame. Opening the pane or selecting a tab never starts capture. User dismissal is remembered for that Computer session, while an explicit **Show computer** action remains available. The persistent Computer-input control strip belongs in app chrome outside the pane; it is visible only for a live mediated input lease and separately offers **Take over** and **Stop run**. The current source does not serve the Computer session or control path, so it renders no frame or control. Browser header/lease control remains separate. Terminal shows its exact qualified Environment/process identity and does not start on pane open. MCP Apps and generated interactive Artifacts use distinct containment owners. No arbitrary script executes in the main app WebView. Inspector reveals exact Task/Attempt/Effect evidence on demand, without intimidating ordinary chat.

## Microinteraction and animation specification

Use existing MOTION tokens: instant 80ms, fast 120ms, normal 180ms, slow 280ms and prescribed easing. Semantic motion MUST be tied to real state transitions: rail expansion, Workbench open/close/max, page replacement, dropdown, command palette, new message commit, approval status, Task dispatch, blocker appearance, takeover epoch, Artifact version publish. No moving cursor implying an agent used a mouse when using structured APIs; no imaginary typing; no fake work percentages or ETA.

- Layout transitions use transform/opacity on composited layer where practical; avoid animating expensive large message lists or third-party browser frames. Respect prefers-reduced-motion and app setting: snap state without implying ongoing action.
- Stream text incrementally as actual content arrives; do not animate each character from stored messages. Reconnect restores committed projection without replaying animations.
- Overlay exit restores focus at state commit, not before the animation completes; stale animation callbacks carry layoutEpoch and are ignored.
- Skeletons only for bounded pending reads; timeout gives explicit unavailable state. Spinners can accompany true in-progress backend actions only.
- Error moves focus once and announces stable accessible summary; no flashing/shaking essential to understanding.
- Touch/pointer hit targets >= 44px for compact breakpoints; hover-only functionality always has click/keyboard equivalent.

## UI event contracts

Events are local frontend reducer actions until promoted to canonical API: NavigationRequested/Committed/BlockedByDraft; WorkbenchOpened/Closed/HistoryChanged; AgentSelectionRequested/Resolved; ComposerEligibilityChanged; NativePaletteOpened/Committed; PaneResizeCommitted; TakeoverRequested/Committed; RichContentFallbackSelected; ProviderConnectionRepairOpened; RoutineEnabled/Paused; AuthRepairRequested. Each has correlation id, Workspace epoch, revision and source control; only accepted durable domain actions cause canonical Events. Never log user draft content or secrets in UI telemetry.

## Visual/quality gates

- Snapshot images at desktop widths 1440/1280/1024/900/600/400; 100/200/400% zoom; light/dark/high-contrast; English + long RTL/Unicode; active long streams, deeply nested tools, large tables, 50 Coworkers, 100 connections.
- User can create chat, switch between two agents mid-draft, use native / @, open Workbench, take over browser, answer Needs You, restore draft and navigate Settings keyboard-only.
- Verify actual shell in Windows/macOS/Linux builds; browser/video/terminal focus, native context menus, resize and screen-reader announcements require real system tests.
- Every documented control crosswalks to a UI component, backend receipt/owner or an explicit unavailable/repair state. A greyed inert button without explanatory reason is a defect.


## Full Settings controls and data-flow acceptance ledger

Each row is a required user-visible operation, not an assumption that an existing endpoint already exists. The control owner MUST bind to a typed domain service/Operator command, record idempotency, error/rollback and scope. If backend contract not served, show explicit setup/unavailable reason rather than a clickable sham.

| Category | Controls and handlers (implementation target) | Failure, safety, visual state |
|---|---|---|
| Global | changeAppearance, changeLanguage, setDensity, setReducedMotion, setTextScale, resetShortcuts | OS theme race, RTL, 400% zoom, bad shortcut conflicts |
| Workspaces | createWorkspace, renameWorkspace, selectWorkspace, archiveWorkspace, switchDefaultLead, changeReplicationPolicy | expected-version CAS, archived read-only, dirty draft guard, local/cloud policy truth |
| Roots | selectFolder, addWorkspaceRoot, setWatchPolicy, pauseRoot, rescanRoot, revokeRoot, viewIndexedResources | symlink and unauthorized path, offline root, canceled scan, changed revision |
| Instructions | editWorkspaceInstructions, compareRevisions, saveNewRevision, restoreAsDraft | version conflict, oversized UTF-8, unchanged draft, source provenance |
| Agents catalog | searchAgentRegistry, filterReady, inspectAgentModule, refreshAgentInventory, openNativeConfig | stale registry, unsupported OS, no module, expired offer |
| Agents install | previewAgentInstall, installAgent, updateAgent, repairAgent, selectVersion, rollbackInstall | signature/source/version, disk limit, busy session, native config preservation |
| Agents auth | openNativeSignIn, addSecureKeySlot, testNativeAuth, reauthenticate, signOutNative | native owner scope, failed OAuth, secret not persisted to React, revoked session |
| Agents defaults | createBinding, disableBinding, setWorkspaceDefault, setCoworkerDefault, setModelDefault, setEffortDefault, setModeDefault | agent-dependent descriptor, stale option, active Attempt pinning, new-session limit |
| Local models | discoverLocalServer, listAvailableModels, pairCompatibleAgent, checkHardwareReadiness | inventory only; no global provider abstraction; missing runtime/VRAM |
| Subagents | editWorkspaceDelegationSettings, setCoworkerDelegationPolicy, createWorkerProfile, cloneProfile, setWorkerCapabilities, setParallelLimit, setBudgets, changeRouting, archiveProfile | native-only vs host-worker strategy; exact same-Workspace profile revisions; native child model behavior only when supported; Coworker inherit/narrow override; future Task admissions only; capability checks, quota UNKNOWN, preserved Task revision |
| Connections | searchCatalog, filterKind, previewPackage, installPackage, connectAccount, assignCoworker, repairConnection | install != activate != grant, trusted publisher, remote auth, missing dependency |
| MCP | addLocalServer, addRemoteServer, showTransport, testServer, disconnectServer, setToolAllowlist | private process args redacted; weak server auth; stale manifest |
| Skills | previewSkill, inspectManifest, testSkill, addSkill, updateSkill, removeSkill | untrusted instructions, changed digest, non-authoritative text |
| Browser | discoverChrome, selectChromeChannel, createManagedProfile, previewBookmarkImport, commitImport, connectExistingChrome, detachSession | real Chrome version, consent, imported bookmarks not logins, screen fidelity |
| Browser grants | setSiteAccess, setObservePermission, setDownloadPermission, resetChromeProfile, deleteManagedProfile | per-origin scope, evidence, active lease/drain, precise deletion confirmation |
| Computer | selectDisplayTarget, setScreenObservationPolicy, grantDesktopUse, revokeDesktopUse, calibrateInput | OS permission, locked screen, cross-display DPI, wrong active window |
| Coworker identity | createQuickCoworker, editNameAndRole, chooseChief, pauseNewWork, pauseAllSafely, resumeCoworker, archiveCoworker | current tasks survive where pinned, no auto-connect, version conflicts |
| Memory | setLearningMode, listMemory, inspectSource, correctMemory, resolveConflict, forgetSource, deleteMemory | private default, scope, pending external purge, temporary chat exclusions |
| Knowledge | attachSource, selectFolderOrCloudResource, previewIndex, pauseIndex, removeSource, chooseRetrievalScope | source revision pin, unsupported parser, stale index, no automatic egress |
| Goals | createGoal, updateGoal, relateTask, inspectEvidence, archiveGoal | progress derived only from real sources; immutable user steering |
| Routines | createDraftRoutine, editRoutine, saveRevision, runOnce, inspectRuns, archiveRoutine | save != run, revision pin, missing resource policy |
| Automations | createAutomation, previewSchedule, setTrigger, setTimezone, chooseOverlapPolicy, reviewGrants, enable, pause, runNow, archive | DST, asleep host, missing connection, duplicate trigger, budget limits |
| Notifications | setQuietHours, muteClass, setDeliveryChannel, viewQueue, openRequest, acknowledge | event dedupe, quiet behavior, NeedYou count accurate |
| Runtime | inspectHealth, startDaemon, setStartupMode, stopSafely, inspectRecovery, viewActiveEnvironments | serving != execution qualified, drain in progress, writer quiescence unknown |
| Security | viewActiveGrants, revokeGrant, inspectCredentialPresence, rotateLocalSecret, viewEgressScope, setRetentionPolicy | no secret bytes, pending revoke on active Effect, version fences |
| Backup | previewBackup, exportWorkspace, verifyManifest, importBackup, previewRestore, confirmRestore | encryption ownership, collision, stale schema, no silent overwrite |
| Storage | inspectStorageUsage, previewSafeCleanup, pruneAgentBuildDebris, manageArtifactRetention | owner file vs generated build, active processes, no native session deletion |
| Usage & Monitoring | inspectUsageTotals, filterUsageDateRange, filterUsageAgent, inspectUsageConfidence, inspectCostPriceSource, inspectQuotaHealth, inspectFailureTimeline, exportUsageReport | native opaque usage UNKNOWN, estimates distinct from billed; currency separation; no raw secrets |
| Terminal | inspectShellProfiles, chooseDefaultShellProfile, previewCustomShellPath, validateCustomShellPath, setTerminalScrollback, setTerminalRetention, setShellIntegration, setTerminalPasteConfirmation, viewTerminalHealth, clearTerminalViewport | profile OS/Runtime pin, PTY owner, control epoch, no stealth command replay |
| About/Diagnostics | showVersion, exportRedactedLogs, runProviderDiagnostic, copyBuildInfo, openSupportDocs | sanitized, time-bound, no fake provider test success |

**Settings page controller pattern**:

~~~ts
type SettingsMutation<T> = {
  // UI scope is a *selection hint*, never the authenticated actor identity.
  scope:{workspaceId?:string;coworkerId?:string;bindingId?:string;runtimeId?:string};
  operation:string; draft:T; expectedVersion:number; idempotencyKey:string;
};
async function submitSettingsMutation<T>(mutation:SettingsMutation<T>) {
  const validation = validateClientSchema(mutation);
  if (!validation.ok) return showFieldErrors(validation);
  const decision = await preflightRequiredPermissionAndImpact(mutation);
  if (!decision.allowed) return showRepairOrConfirm(decision);
  // Operator uses authenticated OS-peer/HTTP Principal, X-Workspace-ID, If-Match,
  // and a stable Idempotency-Key mapped to domain RequestId. IPC request_id is correlation only.
  const response = await scopedOperatorCommand(mutation);
  if (response.isAmbiguous) return lockPendingAndReconcileSameIdempotencyKey(mutation);
  if (response.isConflict) return preserveDraftAndShowCurrentVersion(response);
  return refreshExactOwnerAndConfirmReceipt(response);
}
~~~

Every row has busy/empty/unavailable/error/permission denied/success and optimistic conflict states, keyboard labels, focus strategy and tests. A UI change can update a local preference without a server write only if that choice grants no authority and is explicitly scoped to the current window.

## Fine-grained left rail and right Workbench behavior

| Input | Context | Deterministic expected result |
|---|---|---|
| Ctrl/Cmd+K | outside native editor autocomplete | global route/Resource search with appropriate authorization; never executes slash |
| Type / in composer | selected native harness declares it | filtered native slash palette; custom command collision preserves native behavior |
| Type @ in composer | native descriptor declares reference kinds | @file or @agent palette sourced from compatible harness; no global guess |
| Ctrl/Cmd+Enter | eligible composer, IME idle | immutable turn submit exactly once |
| Enter | palette open | choose highlighted entry; don't send |
| Escape | nested palette/dialog | close highest safe overlay; if pending side effect cannot discard |
| New session | left rail | ordinary chat with selected default binding. Blank New Chat starts full-width with the pane closed. Selecting a Conversation or opening Task detail alone also leaves the wide pane closed; saved `true` opens, saved `false` hides, and an exact active owner-authorized object may show its own view when there is no saved preference. New tab is closeable while another object tab is open; it can be reopened from `+` and returns as the sole-tab fallback when no object remains. Ordinary turn status/activity stay in the Conversation. The right pane and conversation remain a real side-by-side split at desktop widths; the narrow overlay drawer remains user-opened. |
| Coworker click | left roster | exact owner-revision chat, or honest owner API unavailable |
| + new Coworker | left roster | Quick Create; not forced multi-page wizard |
| Collapse rail | desktop shell | icons retain visible focus/tooltip and accessible names |
| Open Browser | right Start | require qualified provider and explicit mode; no unauthorised auto-open |
| Open file | message or Library | authorized exact version in Workbench; unsaved draft guard |
| Take control | live Browser/Computer | wait for epoch-fenced ownership transfer; pending state until receipt |
| Return to agent | browser/computer | fresh state capture/revalidation, old actions invalidated |
| Workbench back | panel history | reopen exact authorized object; no navigation if dirty unresolved |
| Workbench close | panel header | chat restored, active Task not automatically stopped |
| Workbench maximize | panel header | content area without global app chrome loss, restore exact ratio |
| Resize divider | pointer/key | immediate bounded visual change; pointer and keyboard (arrows, Shift+arrows, Home/End) share one path; accessible current/min/max; persist versioned device-local preference; reset to 62% default |
| Archive Workspace | Settings | show dependencies and explicit confirmation; exact CAS and current Task blockers |
| Pause all safely | Coworker/Global | fence new admission and request running work safe stop; actual pending status |

## Animation event timeline examples

~~~text
Agent picker clicked -> 80ms menu open -> selected binding -> controls in LOADING
fresh descriptor acknowledged -> one atomic 180ms crossfade of dependent model/effort/commands
draft incompatible -> static persistent inline warning, no further animation
user resolves tokens -> real ELIGIBLE state, send enabled

Side panel opened -> local layout preference -> bounded split transition <=180ms
content may still be LOADING, with state announcement; no background focus steal
drag/keyboard resize -> preserve 420px conversation minimum; on release save preference
close -> view detach only; <=180ms split transition + restore opener focus

Browser Take control pressed -> label TRANSFER_PENDING (no fake cursor)
lease epoch committed -> 120ms status indicator change, human input becomes enabled
Return -> fresh observation/check -> owner AGENT, stopped stale actions not replayed

Task starts -> persisted RUNNING/Attempt event -> activity appears once
reconnect -> authoritative snapshot replaces provisional frames with no repeated animation
Task finishes -> verified result event -> final status transition; no fake confetti
~~~

Transitions must be interruptible (Workspace/route change cancels in-flight animation), driven by state rather than timeouts, and atomic with actual ARIA status updates. Focus is not moved to streaming text. Reduced-motion variant replaces fades/slides with instantaneous state changes while maintaining the same semantic announcements.

## Audit-completed control crosswalk

The 30 Settings groups and 187 named operations above now have a one-per-control owner/scope/mutation-class/failure crosswalk in [V1-SETTINGS-CONTRACT-LEDGER.md](V1-SETTINGS-CONTRACT-LEDGER.md). Non-Settings titlebar, left rail, composer, main pane, right Workbench, browser, computer and overlay actions are mapped to 35 UI interaction groups in [V1-UI-ACTION-STATE-LEDGER.md](V1-UI-ACTION-STATE-LEDGER.md). These ledgers give design accountability, not assurance that every handler is served. Any existing canonical Operator, Trust and Task contract overrides inferred handler names.

## Usage, memories, terminal and agent registry surfaces — V1 expansion

Render read-only Usage/Health/Logs/Cache summaries and cost confidence from [V1 Telemetry/Usage LLD](V1-TELEMETRY-USAGE-RESILIENCE-LLD.md); never report missing native usage as $0. Agent cards follow [V1 Agent Discovery LLD](V1-AGENT-DISCOVERY-AND-CATALOG-LLD.md) for official bundled logos and independent status chips. Memory UI follows [V1 Agent Memory Fast Path](V1-AGENT-MEMORY-FAST-PATH-LLD.md); native agent memory remains owned by the harness. Right Workbench terminal follows [V1 Integrated Terminal LLD](V1-INTEGRATED-TERMINAL-LLD.md): shell picker, PTY tabs/splits, OS/Environment badge, Stop/Detach distinct from Task Stop, consented control transfer and truthful reconnect. Inspired by OmniRush/OmniRoute screenshots as reference only; no copied product UI. New controls are target until served/qualified.

## Compact shell revision - 2026-11-12

Use [Workspace experience revision](WORKSPACE-EXPERIENCE-REVISION-2026-11.md) sections 2, 3 and 6 for the revised shell structure: four persistent workspace destinations, compact Needs You, footer Settings and collapsed More. All existing Page identifiers and requestPageNavigation dirty-draft/focus guards remain. More is a native keyboard-operable disclosure; opening it is local UI state with no new Operator route. Active secondary pages are revealed and labelled. A closed panel is not repeatedly reopened by provider traffic. View tabs reference authorized owner objects and never persist a lease or native handle. Computer observation and input use Feature 008's revised owner contract; a browser view alone does not satisfy Computer.

## Right workspace and New tab — A-156/T34 selected-work visibility; A-152 composition (2026-11-29)

**A-147 plus-menu refinement (updated by A-153):** keep the unified search first and direct quick actions compact. The chooser places Desktop/Computer after Files, Terminal, Changes, Canvas and Side chat. Selecting Desktop opens only the idle setup explanation; its provider action, **Choose screen**, remains unavailable until the Computer owner path is served. Keep readiness visible and detailed blocker text accessible. Activity, Browser preview and Subagents remain under collapsed searchable More views. If New tab is closed, its reopen action appears after the catalog; unmatched non-URL text offers a Files-filter action. No chooser action creates provider readiness or capture authority.

On wide layouts, selected existing Conversation and same-Workspace Task detail show the companion workspace unless saved `false`; saved `true` opens it on wide routes. Blank New Chat remains full-width, and the narrow drawer remains user-opened. A-152's New surface has a file/URL field above Terminal, Changes, Side chat and Files cards. All four remain visible, but unavailable actions are disabled with a concise prerequisite; Files is the only enabled card in this build. Desktop/Computer remains out of generic New actions. A-153 makes it selectable from the searchable `+` catalog only to open an idle setup tab; screen selection and live preview still require the Computer owner path, an owner-confirmed LIVE session and separate local-view consent. The layout reflows from four to two to one columns. The separate plus chooser remains the full searchable object/action catalog with owner blockers. AC-027 selects a real session without stealing focus, moving Conversation scroll or discarding the composer draft and respects per-session dismissal, except that an explicit saved hide suppresses pane auto-open. The Computer LLD defines the persistent global control strip while mediated input is agent-owned; Take over fences input, Stop run requests owning Conversation/Task cancellation and waits for quiescence. Sending a message does neither. Exact Resource reads and HTTP(S)-only manual preview remain unchanged. Search, tab selection and visibility create no provider or authority.

**A-153 Computer setup reachability correction (2026-11-28; USER-DELEGATED CODE/UI):** the right `+` chooser may open a local, idle Desktop setup tab even while Computer capture is unavailable. The registry distinguishes a renderable setup surface from an openable provider action. The tab shows one concise setup/status card with a disabled **Choose screen** control and states that no screen is being captured; it does not repeat the blocker in a second card. It makes no owner call and opens no OS picker, capture, ComputerSession, consent or permission. A real preview still requires the Computer owner to confirm a LIVE session and separate local-view consent; this UI exception adds no route, session, schema, authority or qualification.

**A-154 narrow drawer layout:** query the New-card container, not the window. Four columns apply above 639 CSS px, two from 320–639 px, and one at 319 CSS px or below; the 350 px overlay drawer's content measures 309 px. This avoids squeezed cards while keeping all four actions reachable. Render exactly one Desktop setup/status card. The breakpoint and duplicate-notice correction are presentation-only and do not make the Computer provider available.

**Historical A-140/A-141/A-142/A-145/A-148/A-149/A-150/A-151 New-tab compositions (superseded by A-152; current New behavior follows above).**

**Historical A-146 unified plus search placement correction. The unified plus chooser remains current; New-tab composition follows A-152 above.**

Entering a Resource name selects only the exact Workspace Resource revision returned by its owner. A non-URL query opens Files with that text as its filter. An HTTP(S) address opens the existing manual iframe preview, with the UI disclosing that it is not an agent-controlled Browser session. `file:`, script and all other schemes are rejected before navigation. URL navigation remains a user action and does not grant an agent website access. Failed Resource loading remains visible in the Files owner's status; the New tab must not fabricate a result.

A qualified, owner-confirmed LIVE Computer session may select its real Computer tab only while a separate local-preview permit is active. This shows the selected real screen in the same right workspace; it does not start capture on tab open. The host chrome outside the pane carries persistent **Take over** and **Stop run** controls: Take over closes the LiteCowork-mediated input fence and does not cancel the Conversation/Task; Stop run requests run cancellation and reports quiescence only from its owner. A native/global emergency trigger must close the same input fence while LiteCowork is backgrounded. These Computer controls remain absent until the capture, consent, input-lease, cancellation and emergency-trigger owners are served and qualified. Terminal remains idle until the user explicitly opens a real Environment-bound session; this New tab neither starts nor simulates a terminal.

## Personal work review (2026-12-12)

Surface the active sources, waiting reason, next check and verified outputs. Preserve focus on review and expose sensitive payloads only inside authenticated views. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.

## IPC Parity, Needs-You Triage, Privacy Curtain & Brief-on-Return (2026-12-18 — P0/P1 TARGET)

All desktop shell upgrades below are 100% BYOA-compatible:

- **Compile-Time Tauri IPC Manifest & Pre-Decode Origin Auth (P0):** Replace ad-hoc `generate_handler![]` registrations with a single compile-time IPC manifest + modular `command_group!` routing and pre-decode origin authentication, verified by a 3-way IPC parity script (eliminating dead Tauri commands).
- **5s Renderer-Ack Quit Watchdog (P0):** Enforce `APP_QUITTING` + 5-second flush ACK watchdog so a wedged renderer never blocks OS quit.
- **Canonical Needs You Triage (`Ctrl+Tab`):** Global shortcut cycling pending items in strict priority order: `plan_review > permission > choice > question`, with focus-aware OS notification suppression when the user is already viewing the active conversation.
- **Zero-LLM Brief-on-Return:** Deterministic SQLite/event summary banner generated with **zero LLM tokens** when the user returns after inactivity, showing completed tasks, pending approvals, and blocked items.
- **Windows Privacy Curtain (`WDA_EXCLUDEFROMCAPTURE`):** Toggleable capture-exclusion flag on sensitive windows and overlays alongside `<PrivacyMask>` text masking.
- **Transparent MCP Apps Inline-View Gateway:** Inject `io.modelcontextprotocol/ui` capability on stdio MCP servers so interactive MCP App views render inline inside the pre-warmed sandboxed iframe host (`BYOA-NEXT-GEN-UI-AND-MOTION.md`).
