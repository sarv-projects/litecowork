# 008 - Workbench Browser Terminal and Computer

> **Revision 1.1 scope revision (2026-11-12): IN_REVIEW / TARGET.** The user explicitly requested whole-laptop Computer observation and immediate manual takeover, rejecting the earlier browser-only substitution. Revision 1.0 owner acceptance (2026-11-09) and B-32 deferral below are historical authority for that revision; they are not acceptance of this extension. Implementation remains unchanged and Computer remains UNAVAILABLE. The revised owner design is [Computer observation and control LLD](../../docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md). No new provider, transport, route or qualification is approved by this documentation pass.

**ID:** 008
**Status:** IN_REVIEW (revision 1.1); revision 1.0 ACCEPTED/LOCKED
**Owners:** Desktop shell, Environments, Browser provider, Trust, Desktop UI
**Updated:** 2026-11-12 (explicit user scope revision; provider choices remain recommendations)
**Revision:** 1.1 IN_REVIEW; historical 1.0 (revision 1.0 adds V1 gap coverage per owner acceptance 2026-11-09: Workbench Activity view, exact-revision/VCS Diffs, Linux-row-first terminal with Windows UNAVAILABLE until Feature 005 B-35, explicit Computer UNAVAILABLE; AC-013 to AC-017)
**Owner acceptance:** accepted 2026-11-09 by the repository owner (sarv-projects) via [docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md](../../docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md) (PR #1), including each scoped caveat as a binding condition. Acceptance authorizes implementation; it is not a claim of implementation, SERVED, INTEGRATED or QUALIFIED status.
**Change control:** this is a locked contract. Any change to a locked decision, interface or acceptance criterion requires a new revision and renewed owner approval (docs/SPECIFICATION-STANDARD.md §7).
**Target release:** V1 local desktop
**Dependencies:** root ARCHITECTURE.md, docs/V1-PRODUCT-RELEASE-CONTRACT.md, docs/IMPLEMENTATION-MASTER-PLAN.md, and the owner documents named in RESEARCH.md. Feature 001 remains the Conversation send authority.

## 1. Problem

A WebView is not Chrome. A terminal tab is not an Environment. Computer use without consent and epoch revocation is unsafe. The Workbench must show real objects only.

Observable outcome: The owner uses the right Workbench to finish real browser and terminal work, takes over and returns control, and a stale handle cannot act.

## 2. Goals

- Ship one context-aware Workbench bound to Conversation or Task.
- Qualify browser session epochs with takeover and return.
- Bind terminal PTY lifetime to an admitted Environment process tree.
- Revoke stale browser and terminal handles on epoch change or Runtime restart rules.
- Show a truthful Workbench Activity view sourced only from committed records (revision 1.0 gap coverage).
- Show Diffs computed only from exact immutable ResourceRevision pairs or exact VCS revisions, with true counts (revision 1.0 gap coverage).
- Specify a real selected laptop display/window in Computer, separately authorized for local observation, agent disclosure and mediated input; retain truthful UNAVAILABLE until promoted and qualified.
- Keep Terminal unavailable without its required admitted Environment/provider; specify manual vs agent ownership and defaults without bypassing B-35.
- Provide one general-purpose object workspace shell: contextual tabs name open work objects and a searchable **+ / New tab** chooser discovers eligible objects and entry points. This is a revision 1.1 TARGET proposal; it does not add provider readiness, an external-app handoff, a second session owner, or authority when a tab is selected.
- Keep that object workspace inside the ordinary Conversation/Project shell so the user can move from asking to inspecting a file, comparing a revision, watching an authorized Computer session, using an eligible Browser/Terminal view, or reviewing a deliverable without switching into a separate LiteCowork product mode. This universal navigation direction is TARGET / IN_REVIEW; each object still uses its own owner, permission, lifecycle and availability contract.

## 3. Non-goals

- Claiming Tauri WebView is Google Chrome.
- Headless browser pretending to be the same visible session.
- Terminal that executes shell startup scripts during discovery.
- Computer use without an explicit consent epoch.

## 4. Current evidence

The active checkout has a substantial Workbench presentation component and compiled browser-control/computer-policy primitives, but the user-facing Browser, Terminal and Diffs panes are not integrated with the intended provider/runtime owners. The current UI is materially more simulated than the normative owner LLDs. The following matrix is a source/route/UI crosswalk, not owner acceptance or release qualification.

| Capability | Current source/route evidence | Limitation / release meaning |
|---|---|---|
| Workbench shell and Files | CODE/UI: `WorkbenchPanel` is mounted as a resizable/collapsible right pane. Files view reads the current Workspace Resource catalog and exact preview selected by the Library/resource path | This is a Resource list/preview, not a native filesystem tree or Environment mount. Resource membership/content is governed by Feature 003; the Workbench does not own local filesystem authority. |
| Browser preview | CODE/UI: `WorkbenchPanel` holds a URL and renders it in an HTML `<iframe sandbox=...>` with an external-browser fallback affordance | This is an embedded WebView/iframe preview, not Chrome/Chromium provider, persistent browser session, Playwright/CDP controller or agent-controlled browser. The URL/default local health endpoint and iframe state live only in React component state. Switching tabs unmounts the iframe; closing the pane or changing Workspace remounts the component. |
| Browser consent and control policy | CODE: `browser_consent.rs` has managed-profile marker/consent/version guardrails; `browser_control_service.rs` has pure actor/lease/epoch/stale-input admission and takeover decisions with unit tests | `main.rs` explicitly compiles both modules with `allow(dead_code)` and says no Operator route, provider or Chrome process is connected. No composed browser session/command/takeover/return route or durable owner store exists. The policy helper does not dispatch or acknowledge a provider action. |
| Existing Chrome safety | CODE: default Chrome profile is refused; Connect Existing Chrome is consent/high-trust/version gated; policy candidates require a LiteCowork-managed profile and Chrome 144+ | These are policy decisions/helpers, not an attach provider or user flow. No Chrome attach/managed-launch process or visible consent/revoke UI is connected. |
| Terminal UI | CODE/UI: `TerminalPane` shows a status-only unavailable notice and no shell input/output | No PTY/ConPTY or Tauri terminal command is served; the notice names the missing qualified Windows Environment provider on Windows or missing admitted Environment on Linux. |
| PTY/ConPTY lifecycle | No daemon TerminalSessionService, PTY broker, ConPTY spawn bridge, terminal Tauri command, session routes or terminal process registry was found in the active source | `windows-local-security` contains Job Object process containment primitives, but there is no Workbench terminal process using them. `WorkbenchPanel`'s local scrollback survives switching tabs only while the React component remains mounted; closing the pane unmounts it and Workspace key changes remount it. No process persists, detaches, reattaches, or survives UI unmount/restart. |
| Shell profiles and Environment binding | Owner target `V1-INTEGRATED-TERMINAL-LLD` defines shell discovery/profile selection and exact Environment binding | The current Workbench hardcodes a Windows pwsh/ConPTY label, does not discover executable profiles, does not select a shell, does not require Environment admission, and has no per-tab Environment/process identity. No startup-script-safety discovery implementation is wired. |
| Diffs/Review | CODE/UI: `ReviewPane` renders “Nothing to review yet” and says changes are never inferred from document text | No real VCS or immutable-revision diff producer is connected; no fabricated diff/count is shown. |
| Activity | CODE/UI: a dedicated Activity launcher/tab and status-only empty state are rendered | No Activity source/route is served; the empty state explicitly says no recorded Activity source is served. It does not fall through to Review or fabricate timeline rows. |
| Computer use | CODE/UI: `environment_computer_use.rs` contains policy-only consent/scope/sensitive-region checks; Workbench shows a status-only unavailable message | The probe never reports READY; no capture/input backend or route exists, and no action control is rendered (accepted B-32). |
| Environment control/takeover APIs | OpenAPI types define `takeEnvironmentControl` and `returnEnvironmentControl`; the composed route inventory classifies both as target-only | No server handler or Workbench call site. Browser policy takeover functions are pure helpers and are not connected to an EnvironmentControlLease store, provider or UI. |

Feature 008 revision 1.0 was ACCEPTED/LOCKED (owner acceptance 2026-11-09); revision 1.1 is IN_REVIEW with the explicit scope change in section 5a. Current implementation is partially truthful about unavailable capabilities: Activity has an explicit empty state, Terminal and Computer are status-only, Review has no synthetic diff, and Browser remains an embedded preview. No Browser, PTY/ConPTY, Activity data or Computer provider is qualified.

**Source re-check 2026-11-11 (register A-51 remediation and T02 implementation).** The Terminal UI, Diffs/Review and Browser rows above describe the pre-A-51 component. The current `apps/litecowork-ui/src/workbench/WorkbenchPanel.tsx` exports `TerminalPane` ("Terminal execution is unavailable" notice, no input, no output, no ConPTY/Job Object labels) and `ReviewPane` ("Nothing to review yet", no synthetic diff or counts); the Browser `browserUrl` starts empty and the pane is labelled "Embedded page preview" with no containment claim. `apps/litecowork-ui/tests/workbench-truthfulness.test.mjs` asserts the absence of fabricated process, diff and containment strings. The Activity tab now has its own status-only empty state, and Computer use is shown only as unavailable status text. Terminal and Review no longer render sample process output or synthetic diffs. No browser, terminal, activity-data or diff producer route exists. These UI changes improve truthful availability; they do not add provider capability or qualification.

## 5. LOCKED and FLEXIBLE decisions

### LOCKED

- Browser provider and presentation adapter are separate (CHROME-BROWSER-LLD).
- UNAVAILABLE is not a browser mode.
- Terminal UI does not own a privileged shell (V1-INTEGRATED-TERMINAL-LLD).
- Workbench is views over authorized objects (release contract).
- Stale handles cannot act (master plan P7).

### FLEXIBLE

- Module file layout and private helper names, provided the transactions and secret boundaries stay intact.
- Presentation copy, provided state distinctions remain visible.

### Decisions recorded (formerly open)

The three questions below were the open decisions; each is now ACCEPTED (2026-11-09) with the resolution in the table that follows.

- B-22: Which exact browser provider/distribution and visible-surface mode is first on the GA OS/build? Choose managed Chromium or consented connect-existing Chrome (not both by assumption); pin engine/channel/version, launch/profile policy, storage/retention, downloads, network restrictions, session lifecycle and the provider-to-view/presentation adapter.
- B-23: Which exact terminal provider, OS/build, shell executable/profile and Environment binding is first? Define PTY/ConPTY implementation, exact spawn argv/environment allowlist, working-directory root, Job Object/cgroup process-tree limits, resize/encoding, output/backpressure, process identity, detach/reattach, stop/quiescence and Runtime-restart semantics.
- B-32: Is Computer use in V1 or explicitly deferred? If included, select the exact native provider/platform permission flow and supported actions/capture scopes; if deferred, expose no disabled/fake Computer surface and keep the module unavailable.

### Blockers (ACCEPTED 2026-11-09; implementation obligations remain)

- B-22: Desktop shell, Browser provider, Environments and Security must accept one browser provider/mode for the declared GA OS/build, including an executable versioned provider, isolated profile strategy, actual visible surface, consent/revoke, lease persistence, action dispatch, observation, takeover/return and exact stale-epoch rejection. Current browser policy code is not a provider.
- B-23: Desktop shell, Environments and Security must accept one real PTY/ConPTY implementation and shell profile, tied to a qualified Environment. Acceptance requires a real process, exact executable/argv/cwd/allowlisted env, per-session process-tree containment, bounded streaming, resize, explicit stop, detach/reattach and quiescence/lost-session proof on UI close, Runtime restart and crash.
- B-32: Product and Desktop shell must decide Computer-use scope. If same V1 milestone, Environments/Trust must supply an exact OS provider with explicit capture/input permission, scope, excluded sensitive regions, revocation and per-action authority; current code explicitly has no capture or injection backend. Otherwise defer the surface and state it as unavailable.

### Historical revision 1.0 ACCEPTED DECISIONS (owner-accepted 2026-11-09)

The repository owner accepted these resolutions on 2026-11-09 via [docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md](../../docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md), including the riders recorded in each row. The register [docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md](../../docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md) is updated by the orchestrator. Browser, terminal and computer-use remain three independent qualification axes.

| ID | Topic | ACCEPTED resolution and architectural contract | Canonical authority and consequence |
|---|---|---|---|
| B-22 | First real browser mode on the GA OS/build | **ACCEPTED (2026-11-09): `MANAGED_CHROMIUM` with a LiteCowork-managed isolated profile as the first qualified browser mode, not `CONNECT_EXISTING_CHROME`.** The provider launches a version-pinned Chromium under a dedicated managed profile directory; it never copies the user's default profile, cookies, history or login state, and ambient CDP discovery against the default user directory is DISABLED. The visible-surface adapter (`LIVE_INTERACTIVE` or `OBSERVATION_FRAMES`) is separate from the provider session identity. Consent is recorded before any agent action, Take control is an atomic epoch transfer that fences queued agent input, and Return requires explicit confirmation plus a fresh observation. `CONNECT_EXISTING_CHROME` stays a later, separately consented mode. **Owner-requested refinement (2026-11-11):** Workbench observation shows only the managed browser tab viewport as ephemeral bounded frames; the persistent browser Take over control transfers browser input authority after epoch fencing and is distinct from Feature 012 Conversation Take control. Whole-desktop capture/input remains deferred under B-32. Adapter rule (docs/REFERENCE-IMPLEMENTATIONS.md, REF-BROWSER-HARNESS): browser-harness `get_ws_url()` ambient-CDP discovery, generic `handle()` CDP passthrough, default-profile discovery, cookie sync and task-text telemetry are DISABLED or replaced by provider-owned sessions and allowlisted typed methods. The managed browser does not need an admitted Task Environment, so it may qualify on the Windows x64 row first. | [CHROME-BROWSER-LLD.md](../../docs/CHROME-BROWSER-LLD.md), [TRUST.md](../../docs/TRUST.md). The exact Chromium channel/version, profile policy and provider transport are promoted into the owner contract by the first implementation task; until then no browser route is served. |
| B-23 | First real terminal provider, shell profile and Environment binding | **ACCEPTED (2026-11-09): One daemon-owned PTY/ConPTY provider bound to an admitted Environment, with a discovered default shell profile and no startup-script execution during discovery.** The provider spawns exactly one process tree per terminal tab under the admitted Environment, with exact shell executable/argv/cwd and an allowlisted environment, a process-tree containment receipt (Job Object on Windows, cgroup on Linux), bounded scrollback/backpressure, resize and stdin bridged to Tauri. Tab switch/detach/reattach never respawns or kills the process; explicit Stop terminates the owned tree; UI close, Runtime stop and crash yield exact QUIESCENT or LOST/UNKNOWN evidence. Discovery performs bounded executable/version probing only and never sources rc files or scrapes secrets. The command-receipt shape and timeout-as-receipt doctrine are informed by OpenHands (RESEARCH.md). **B-17 rider (binding):** Linux bubblewrap is the first Environment provider, so the terminal qualifies on the Linux x64 row first (PTY via `openpty`, cgroup/process-scope lifetime). On the Windows x64 row the Terminal stays visibly UNAVAILABLE, naming the missing Windows Environment provider, until Feature 005 blocker B-35 (AppContainer + restricted token + Job Object + WFP egress, all four dimensions ENFORCED and attested) qualifies; a Job Object alone is process lifetime only and never an isolation claim. | [V1-INTEGRATED-TERMINAL-LLD.md](../../docs/V1-INTEGRATED-TERMINAL-LLD.md), [ENVIRONMENTS.md](../../docs/ENVIRONMENTS.md). The exact OS/shell/PTY implementation is promoted into the owner contract by the first implementation task; the Terminal pane stays unavailable until a real admitted session exists. |
| B-32 | Computer-use milestone and takeover boundary | **ACCEPTED (2026-11-09): Defer Computer use from the first V1 milestone and keep the surface explicitly UNAVAILABLE.** No disabled-but-ready computer button, synthetic cursor or capture control is rendered; `probe_computer_provider()` continues to report UNSUPPORTED/UNAVAILABLE on the supported targets. If Product later includes it, Environments/Trust must supply an exact OS capture/input provider with explicit permission flow, scope, excluded sensitive regions (password/payment/CAPTCHA/MFA remain human-only), revocation and per-action authority sharing the same consent epoch as the browser. | [ENVIRONMENTS.md](../../docs/ENVIRONMENTS.md), [TRUST.md](../../docs/TRUST.md). Keeping the surface explicitly UNAVAILABLE is the accepted V1 position; any later inclusion requires a new revision, a promoted provider contract and renewed owner approval. |

These revision 1.0 decisions are historically owner-accepted; revised scope is IN_REVIEW. Implementation and qualification status are unchanged and tracked in §4 and docs/IMPLEMENTATION-STATUS.md; no provider, route or OS process exists yet.

## 5a. Revision 1.1 scope and decision boundary (2026-11-12)

The user's correction explicitly changes requested design scope: Computer shows the laptop display and native applications, not just the managed browser viewport. B-32's 2026-11-09 deferral and the 2026-11-11 browser-only refinement below remain historical decisions; they no longer describe the requested revision 1.1 target. Renewed owner review and canonical machine promotion remain gates. Revision 1.0 AC-016 and its no-capture-route tests describe the current implementation baseline; revised design acceptance is AC-020 onward. Do not claim both as active release promises for the same revision.

- Explicit system source selection, ephemeral actual laptop preview and persistent immediate manual takeover with separate Return. Ordinary local observation requires no Task.
- Local view, agent frame disclosure and agent input are independent permits. USER input ownership does not prohibit separately authorized local observation. Existing EnvironmentControlLease owns input arbitration; no parallel computer lease authority.
- Windows.Graphics.Capture is the recommended first observation spike; compare Desktop Duplication. Native Linux portal/PipeWire and later macOS qualify independently. Binary bounded local transport is recommended; codec, versions, numerical performance parameters and final transport are not accepted/pinned choices.
- Agent mutation requires live Task/Attempt/Environment and Trust/Effect authority. Desktop capture is not an isolated Task environment and does not clear Windows B-35 or authorize an agent host terminal.
- One compact Workbench retains object tabs and a **+** menu for Computer, Browser, Terminal, Files, Canvas and other supported views. Tool selection never grants authority or silently starts capture/processes. Canvas uses existing exact-version Artifact/editor authority and never executes model scripts in chat.
- Historical A-155/T33 right-workspace visibility refinement (superseded by current USER-DELEGATED A-156/T34; revision 1.1 IN_REVIEW): at that checkpoint route selection alone kept the pane closed. Current selected-work visibility is specified by AC-036 and A-156: selected existing Conversation and same-Workspace Task detail show the companion workspace unless saved `false`; blank New Chat stays full-width by default; saved `true` opens on wide routes. The narrow drawer remains user-opened.

The detailed owner refinement is [Computer observation and control LLD](../../docs/COMPUTER-OBSERVATION-AND-CONTROL-LLD.md). [Integrated Terminal LLD](../../docs/V1-INTEGRATED-TERMINAL-LLD.md) defines defaults, process/input ownership and manual-terminal gates. The package records mappings, not duplicate API/state-machine authority.


### A-154 Responsive right-workspace correction (2026-11-28; USER-DELEGATED CODE/UI; 008-T32)

The New action grid uses a container query against the measured card-content width, not the application viewport: four columns above 639 CSS px; two columns from 320 through 639 CSS px; and one column at 319 CSS px or narrower. The 350 px side drawer leaves a measured 309 px card container after its inner padding and gap, so the prior 299 px one-column threshold incorrectly kept cramped two-column cards. Keep all four actions visible and in their existing order at every width. The Computer setup tab renders exactly one setup/status card; do not stack a generic unavailable panel that repeats the same blocker. This correction is USER-DELEGATED UI direction and CODE/UI only. It changes no provider, route, API, event, schema, migration, permission, session or authority; live capture and takeover remain unserved and unqualified.

## 5b. Browser Settings competitor-derived refinement (2026-11-17; TARGET / IN_REVIEW)

The target Settings inventory names one **Browser & Computer** category; it is not a currently mounted Settings screen. If owner review accepts that target IA, keep Browser and whole-computer controls in separate sections. Group Browser settings around provider/profile readiness, effective site access, profile data/downloads, non-secret import, and privacy/diagnostics. A Workspace preference may be shown only for a provider whose Feature 001/002 owner path verifies that LiteCowork can provision and mediate the relevant Browser tools for new AgentSessions; ACP alone is not that capability evidence. If a provider does not expose the verified capability, omit the control for that provider. Where supported, the preference applies at the next session start. It does not create a BrowserSession, consent to observation, share the local preview, grant input, or control native-harness tools that LiteCowork does not mediate. Existing sessions and grants remain visible until separately revoked/stopped.

The UI must use an opaque profile reference, disclose only provider-attested persistence/ephemeral semantics, and state the exact deletion scope the qualified provider can perform. Import remains staged and limited to approved bookmarks/preferences exports; credentials, cookies, authenticated session state, history and extensions are rejected. The Browser owner returns the effective site-policy outcome with the relevant contributing sources/reasons (Runtime/provider readiness, Workspace restriction, profile/origin policy, Browser permission and observable native/OS permission); the UI does not invent a universal precedence rule or present that policy result as action authorization. At dispatch, the action owner rechecks current Runtime/Environment, applicable Task/Attempt, grants, control lease and Effect policy. A site rule may govern whether a page can request camera/microphone access, but does not grant OS access; show native permission status only if the qualified provider can observe it, otherwise report that status as unavailable. Site access separates origin/capability policy from session consent, agent observation and input lease. Existing-Chrome connection remains a separate per-session Workbench journey with explicit user and Chrome confirmation, high-trust disclosure, version/integrity checks, cancel/deny and detach/revoke states; no Settings preference attaches to Chrome. No Settings route, operation ID, event, schema, migration or provider behavior is allocated by this revision. Keep controls absent while their owner path is unavailable. Full screen states, validation, errors and recovery are in the [UI behavior contract](contracts/ui-behavior.md); source comparison and rejected alternatives are in [RESEARCH.md](RESEARCH.md#browser-settings-competitor-screenshots-and-source-cross-check-2026-11-16-design-research); component edges are target-only in [WIRING.yaml](WIRING.yaml).

## 5c. Revision 1.1 diff review and MCP App objects (A-127/A-128; USER-DELEGATED TARGET)

The Workbench may display exact VCS review comments and authorized MCP Apps as contextual objects. These object types have different owners. A VCS comment is a revision-bound user note; it cannot approve a write, grant Trust, or become a patch. An MCP App is a server-supplied interactive tool view; it is not model-authored RichPresentation, does not execute in the main React tree, and gains no LiteCowork authority from being displayed. Both remain TARGET / IN_REVIEW until their owner tasks promote interfaces and packaged denial/recovery evidence exists.

**Diff review flow:** Feature 008's VCS owner binds each draft comment to one base revision, result revision, diff digest, repository-relative path, old/new side, line range and selected-range digest. Drafts remain local until the user opens an explicit batch preview. If the source snapshot changes, show each comment as stale and require an explicit re-anchor or discard; never silently follow a nearby line. A reviewed batch on a running Task is one Feature 015 typed `CHAT_ONLY` request tied to the exact Attempt and worktree with a durable idempotent receipt. For Conversation context, the bundle remains an ordinary editable composer draft; it can only be sent after the active turn settles and by explicit Send. `Ctrl/Cmd+Enter` is reserved for the batch preview's single reviewed-send action, with a visible-button and shortcut-conflict fallback. It is disabled in comment editors and never approves or executes an operation.

**MCP App flow:** A user or authorized tool opens the exact tool Invocation's `ui://` resource in a Workbench tab. The host binds its server/Connection, Workspace, Runtime incarnation, Invocation, resource URI and digest. It preserves the semantic tool result in the Conversation. The host implements the pinned MCP Apps protocol through a Tauri/WebView path proven on each OS: the stable specification has distinct desktop/native and web-host sandbox designs, so do not infer the right path from the framework name. The View receives a narrow AppBridge only; every tool/resource operation returns through existing CapabilityInvocation/Effect/Connection authorization and receipt owners. `ui/message` creates a visible editable composer draft and cannot auto-send. Changed resource, stale authorization, failed sandbox checks or unsupported platform yields an unavailable/update-review state while the ordinary result stays readable.

MCP Apps require a qualified MCP transport/Connection and its actual authorization broker; they do not make Feature 013/LiteSPM package lifecycle available. The right pane has no freeform URL-to-iframe shortcut for MCP Apps, and generated agent HTML/JavaScript remains prohibited. The normative RichPresentation schema remains unchanged and continues to reject `MCP_APP` blocks.

## 5d. One contextual object registry for the right workspace (A-130; USER-DELEGATED TARGET)

The right-side workspace is an object workspace, not a permanent row of specialist tools. A UI-only `WORKBENCH_OBJECT_REGISTRY` is the single presentation mapping for chooser entries, view/object labels, tab identity construction and deterministic close fallback. Static entries identify their owner, view kind, short description and current openability; exact Resource, Artifact, Browser, Computer, Terminal, Activity, Diff, presentation and MCP App references carry their owner-issued identity and immutable revision/digest where applicable. Resource tab identity includes the exact Workspace, Resource and ResourceRevision identities. The registry has no grant, capability, provider-readiness authority, native handle or persistent session state.

Chooser metadata is not evidence that an object is usable. The exact owner response supplies current availability and authorized references. On open, restore or selection, the caller re-reads/reauthorizes that exact object against the current Workspace; foreign, revoked, missing, stale or unsupported objects remain closed with an owner-derived reason. Closing an active tab selects the nearest remaining left tab, then the first remaining tab, then the empty Start state; closing an inactive tab preserves the active object. Closing the pane is separate and preserves only safe in-memory view identity for the same Workspace. Workspace change clears references. No layout restore revives provider handles, session identity, consent, lease or authorization.

The `+` chooser lists currently openable objects first. Unserved object kinds remain discoverable with their concrete blocker. Computer is a deliberate surface exception: the Desktop entry opens a harmless idle setup tab even while its capture action is unavailable; the tab exposes **Choose screen** as disabled until the qualified native provider and owner route are served. Opening the surface, searching, or selecting it never starts capture, opens a picker, grants local consent, or creates a session. Once the owner path is served, the explicit Choose screen flow must use the system picker and separate local-view consent before committing capture intent; only the owner-confirmed LIVE projection can supply a real frame. Other unserved object kinds remain disabled and do not occupy tabs. The persistent Take over/Stop run control strip remains in app chrome outside the pane and appears only with real owner-backed run/input state. Sending a chat message is neither control action. This UI direction is recorded under A-130/A-153; T32 may expose the idle setup only and does not serve Computer capture/input, a new provider, API, event, schema, migration or qualification. Feature 008 revision 1.1 remains IN_REVIEW.

## 5e. Right workspace New tab interaction (A-130/A-134/A-140; USER-DELEGATED TARGET / CODE-UI)

On a wide layout, selecting an existing Conversation or an owner-validated Task detail makes the companion workspace available beside that work, starting at **New tab** when no object tab is open. A blank New Chat remains full-width by default. A saved Workspace-local wide-layout preference takes precedence: `true` shows the workspace and `false` hides it. On narrow layouts, the overlay drawer remains explicitly user-opened and is independent of the wide preference. Under user-delegated A-141, New tab has a close control while another object/resource tab remains; closing it selects a remaining object without closing it, and the sole-tab New tab is the safe fallback reopened through `+`. Under A-142, New tab is a start surface rather than an active work object: it does not by itself keep a contextually auto-shown pane visible after the selected Conversation/Task context is cleared. An explicit saved visibility choice still wins. Tab selection is presentation state; it never changes Conversation/Task ownership or dispatch state.

Historical A-145/A-146/A-148/A-149/A-150/A-151 New-tab compositions are retained for change history. A-151 briefly placed Desktop in the New card row and moved Side chat to `+`; A-152 restores the reference New row. A-153 corrects the separate Desktop entry: New still shows Terminal, Changes, Side chat and Files after the file/URL field, while `+ > Desktop` opens an idle Computer setup tab with a disabled Choose screen action until the native provider and owner route exist. This distinction keeps Desktop out of generic launch cards but gives the user a real route to the Computer surface. Opening the tab itself is not capture, system-picker invocation, or consent. Once served, only an explicit source selection plus separate local-view consent may start capture, and only a current owner-confirmed LIVE session can show its frame. The New-tab search and plus chooser remain separate entry points: the former is a concise file/URL opener, while `+` remains the object/action catalog with app discovery and readiness. Exact Resource, manual HTTP(S) preview, unsupported-scheme rejection, owner readiness and no-authority rules remain.

The New cards are specific to that surface; they are not permanent toolbar buttons or a replacement for the searchable `+` chooser, which lists all object types and keeps unavailable entries discoverable with blockers. A-152 keeps the four reference actions **Terminal, Changes, Side chat, Files** on New. A-153 defines Desktop as a contextual Computer setup/session surface in the chooser, not a generic New launch action. The surface can be opened to explain the flow, but its **Choose screen** action stays disabled until the native provider and owner route are served. Exact Resource matches open only the owner-returned Workspace/Resource/ResourceRevision. A valid HTTP(S) address opens the existing manual iframe preview, clearly labeled as user-controlled preview with no agent-control or managed-browser claim. Unmatched non-URL text opens Files filtered to that query; other URL schemes fail closed. The `+` chooser retains its broader file/URL/app search; opening `+` focuses its own field. Opening an unavailable action creates no provider session, Environment, consent, grant or process; opening the Computer setup is local view state only. A-140/A-146/A-152/A-153 are user-delegated UI direction, not Feature 008 owner approval or qualification of missing providers.

When a qualified Computer session is actually LIVE and a separate local-view permit is active, the same right workspace may auto-select the real Computer object without starting capture, changing chat focus/scroll/draft, or persisting authority. A persistent control strip in app chrome offers **Take over** and **Stop run**. Take over closes the LiteCowork-mediated Computer input fence and moves Computer control to the user while the conversation/Task remains independently governed; it is not a cancellation receipt. Stop run requests cancellation of the active turn/Attempt and waits for owner-reported quiescence. If the provider cannot safely suspend/resume or report quiescence, the UI states the narrower supported behavior and keeps unresolved work in Needs You. A registered out-of-app emergency trigger must close the same input fence when LiteCowork is backgrounded. These actions remain absent until their real owner paths are served. Terminal remains idle unless the user explicitly opens a real Environment-bound terminal.

**A-147 chooser remains current after A-150:** the + chooser places Files, Terminal, Changes, Canvas, Side chat and Desktop/Computer directly under its own search field, with unavailable entries disabled and owner blockers available. Activity, Browser preview and Subagents remain in collapsed More views. Search, blocker accessibility, New-tab reopen and Files-filter behavior remain. The New-tab file/URL field is a separate opener, not a second chooser. This is USER-DELEGATED discoverability direction, not package owner acceptance.

## 6. High-level design

Right Workbench hosts authorized object views selected through the UI-only `WORKBENCH_OBJECT_REGISTRY`; the registry maps display/open behavior but does not authorize an object. Browser, Computer observation and PTY are separate provider lanes. Capture/disclosure permits are separate from input leases; the existing Environment control authority serializes mediated OS input for the physical desktop. Browser CDP-only control retains its browser lease; OS input shares desktop arbitration. Terminal opens only in its admitted context. The diagram below records revision 1.0 context; revision 1.1 adds the Computer LLD lane.

### Feature-specific component diagram

```mermaid
flowchart TD
  UI[Workbench right pane views] --> OP[Authenticated Operator]
  OP --> BGW[Browser lease gateway B-22]
  OP --> TSS[TerminalSessionService B-23]
  OP --> CU[Computer-use policy B-32 deferred]
  BGW --> LEASE[(EnvironmentControlLease epoch store)]
  BGW -. outside SQLite .-> BROW[Managed Chromium provider + isolated profile]
  TSS --> ENV[Admitted Environment]
  TSS -. outside SQLite .-> PTY[One PTY/ConPTY process tree per tab]
  PTY --> CONTAIN[Job Object / cgroup containment receipt]
  BROW -->|untrusted screenshots/DOM| BGW
  PTY -->|ordered command receipts| TSS
  BGW --> DB[(SQLite epoch/receipt/audit)]
  TSS --> DB
  DB --> UI
```

Browser, terminal and computer-use are three separate providers. The managed Chromium process and the PTY process both live outside SQLite; only epoch transitions, receipts and audit rows commit inside the transaction.

### Trust boundaries

The desktop UI is untrusted; the authenticated Operator is the only command path. Screenshots, page text and terminal output are untrusted observations, never authorization. The managed browser profile is isolated: no default-profile copy, no ambient CDP discovery, no cookie/history/login import; password/payment/CAPTCHA/MFA stay human-only. The raw CDP handle and the PTY handle never enter events, snapshots or logs; the model receives a capability grant, not the handle. SQLite transactions make no network or process call.

### Actor sequence (target)

1. Owner opens the Workbench bound to a Conversation or Task; unqualified surfaces render UNAVAILABLE rather than a fake Chrome/terminal.
2. Owner starts a managed browser epoch; consent and session epoch are recorded before any agent browser action.
3. Agent acts under epoch n; every action rechecks session/tab generation, principal, control epoch and lease.
4. Owner takes over; the epoch advances to n+1 atomically and queued agent input is fenced/discarded.
5. Owner returns control with explicit confirmation; the epoch increments again and the agent replans from a fresh observation.
6. Owner opens a terminal; one real PTY/ConPTY process spawns in the admitted Environment with a containment receipt; tab switch/detach/reattach does not respawn or kill it; Stop terminates the owned tree.
7. Provider loss marks the epoch LOST/RECOVERING/AMBIGUOUS and reconciles in-flight actions before any retry.

### Ownership

| Owner | Responsibility | Excluded responsibility |
|---|---|---|
| Desktop UI | Honest availability states, consent/takeover affordances, never label a WebView as Chrome | Owning the provider process or lease authority |
| Operator | Auth, Workspace scope, epoch/lease validation | Native process custody |
| Browser lease gateway (B-22) | Consent, epoch transfer, stale-epoch rejection, action dispatch outside SQLite | Copying the user's Chrome profile |
| TerminalSessionService (B-23) | PTY/ConPTY spawn, one process tree per tab, containment receipt, streaming, stop | Executing shell startup scripts during discovery |
| Computer-use policy (B-32) | Consent/scope policy; stays UNAVAILABLE until a provider is qualified | Capture/input without an OS provider |
| Storage | Atomic epoch/receipt/audit commits | External process/network calls |

Trust boundary: the desktop UI is untrusted; the authenticated Operator is the only command path; native credentials and OS handles stay outside public events; SQLite transactions do not perform network or process calls.

## 7. Low-level design

Takeover keeps the EnvironmentControlLease ACTIVE, moves control from AGENT epoch n to HUMAN epoch n+1, and rejects the old epoch. The browser process may stay up. Return requires explicit confirmation and another epoch increment. Handle presentation to the model is a capability grant, not the raw CDP or PTY handle in events.

Ordering: authorize, compare expected version, commit the durable receipt, then perform any external call, then reconcile. Payload fields below are accepted target interfaces (not yet in source) until the canonical owner document and machine schema are promoted together.

### 7.1 Existing signatures (CODE)

Observed in the active source; existence is CODE evidence, not SYSTEM/USER qualification.

- `browser_consent.rs` and `browser_control_service.rs`: pure policy/admission helpers (managed-profile marker, consent, high-trust, exact major-version match, Chrome 144+ for connect-existing; actor/lease/epoch/stale-input admission and takeover/return decisions). Compiled with `allow(dead_code)`; the only call sites are unit tests. They do not dispatch a provider action.
- `environment_computer_use.rs`: policy boundary with `probe_computer_provider()`; every capture/input request is refused; capability flags are false.
- `WorkbenchPanel.tsx`: iframe browser preview, Resource Files preview, honest unavailable Terminal/Review panes (per register A-51).
- Not served: no BrowserSession create/list/get/navigate/capture/action/control-lease route, no TerminalSession/profile/PTY route, no Computer-use route. `takeEnvironmentControl`/`returnEnvironmentControl` are target-only Environment operations, not BrowserControlLease handlers.

### 7.2 Accepted target signatures (not yet in source)

Every signature below is an accepted target interface (not yet in source). It is promoted only when CHROME-BROWSER-LLD / V1-INTEGRATED-TERMINAL-LLD and the OpenAPI/schema change together.

```rust
// Accepted target (not yet in source): atomic browser control epoch transfer (B-22, AC-003/AC-004).
pub struct TakeBrowserControl {
    pub principal_id: String,
    pub workspace_id: String,
    pub session_id: String,
    pub expected_epoch: u64,          // stale epoch => rejected
    pub expected_session_version: u64,
}

// Accepted target (not yet in source): daemon-owned terminal session bound to an admitted Environment (B-23).
pub trait TerminalSessionService: Send + Sync {
    fn open(&self, env_id: &str, profile: ShellProfile) -> Result<TerminalSession, TerminalError>;
    fn write_stdin(&self, session_id: &str, bytes: &[u8]) -> Result<(), TerminalError>;
    fn resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<(), TerminalError>;
    fn stop(&self, session_id: &str) -> Result<QuiescenceReceipt, TerminalError>; // QUIESCENT | LOST | UNKNOWN
}

// Accepted target (not yet in source): ordered terminal command receipt (B-23), informed by OpenHands RESEARCH.
pub struct CommandReceipt {
    pub session_id: String,
    pub order: u64,                    // monotonic; persisted before publication
    pub exit_code: Option<i32>,        // None => still running; -1 => timed out
    pub timed_out: bool,
}
```

Typed errors (accepted target, not yet in source): `BrowserControlError::{StaleEpoch, LeaseLost, ConsentMissing, ProviderUnavailable}`; `TerminalError::{EnvironmentNotAdmitted, SpawnFailed, ContainmentUnavailable, Lost}`. The existing source enum `browser_control_service::BrowserControlError` already carries reason codes; promotion maps onto it rather than creating a parallel enum.

Gap-coverage targets (revision 1.0), also accepted target interfaces (not yet in source):

- `WorkbenchActivityItem { workspace_id, source_event_id, actor_kind, assurance, occurred_at }`: a read projection over committed domain events and receipts. `source_event_id` always names a committed record; `assurance` is COMMITTED, OBSERVED, REPORTED or UNKNOWN (AC-013).
- `RevisionDiffRequest { workspace_id, base: DiffSource, head: DiffSource, max_lines }` where `DiffSource` is `ResourceRevision { resource_id, revision_id, sha256 }` or `VcsRevision { repo_ref, commit }`. Over-bound input returns a typed TOO_LARGE result, never a partial count (AC-014).

## 8. Data

See [DATA-MODEL.md](DATA-MODEL.md). This feature does not create a second source of truth beside the domain owner.

## 9. Wiring

See [WIRING.yaml](WIRING.yaml). Requests enter through the Operator. External calls sit outside transactions.

## 10. Security

Consent is explicit per epoch. Network and filesystem remain Environment policy. Screenshots and page text are untrusted input. Handles are redacted from logs.

## 11. Errors and recovery

Provider crash marks the epoch lost. Restart does not replay a half-applied browser action without reconciliation. Closing the window does not by itself kill the Runtime, but sleep and shutdown follow RUNTIME-LIFECYCLE.

Races use compare-and-swap or a single-writer occurrence identity. Timeout after an external effect reconciles. Duplicate retries return the original receipt when the idempotency key matches and fail when the payload conflicts.

## 12. Crash and restart

Reload the last committed owner records. Do not infer success from an intent. Reconcile in-flight external work before a new side effect. Cancellation fences late results.

## 13. Configuration and compatibility

Unqualified operations expose truthful availability and repair. Computer stays UNAVAILABLE in the current build; revision 1.1 requests its actual laptop view subject to review, promotion and qualification.

OS qualification is per native desktop. WSL2 does not qualify Windows or Linux GUI behavior.

Release-matrix rows (accepted 2026-11-09): row 1 is Windows x64 (`x86_64-pc-windows-msvc`) with OpenCode v2.0.32; row 2 is Linux x64. Browser (`MANAGED_CHROMIUM`) may qualify on row 1. Terminal qualifies on row 2 first under a bubblewrap Environment and is UNAVAILABLE on row 1 until Feature 005 B-35. Computer is UNAVAILABLE on every row.

## 14. Observability

Log ids, versions, statuses and denial reasons. Do not log secret bytes, native handles, private locators or raw credentials. Audit commits include actor, workspace and receipt id.

## 15. Historical revision 1.0 EARS acceptance (current implementation baseline)

Positive:
- **AC-002:** WHEN the owner starts a managed browser epoch, THE SYSTEM SHALL record consent and a session epoch before any agent browser action. Verify: consent/epoch-ordering test.
- **AC-005:** WHEN a terminal opens, THE SYSTEM SHALL spawn one real PTY/ConPTY process in the admitted Environment, persist its exact session/process identity, and SHALL NOT merge tabs or process trees across Environments. Verify: PTY spawn/containment test.

Negative:
- **AC-001:** WHEN no qualified browser provider exists, THE SYSTEM SHALL show UNAVAILABLE and SHALL NOT label a WebView as Chrome. Verify: unavailable-state labeling test.
- **AC-004:** IF a stale epoch handle is presented, THEN THE SYSTEM SHALL reject it. Verify: stale-epoch rejection test.

Concurrency:
- **AC-003:** WHEN the owner takes over, THE SYSTEM SHALL atomically advance the control epoch and fence/discard queued agent input; the agent SHALL perform no further browser action until a separate confirmed return to a fresh observation or the session is closed. Verify: atomic takeover/fence test.

Boundary:
- **AC-006:** WHEN shell profiles are discovered, THE SYSTEM SHALL perform bounded executable/version discovery without executing profile startup scripts, sourcing shell rc files, or scraping environment secrets. Verify: discovery-safety test.
- **AC-009:** WHEN a terminal command finishes or times out, THE SYSTEM SHALL emit an ordered command receipt with the exact exit status (timeout recorded as `exit_code = -1`) and SHALL NOT fabricate a successful exit code. Verify: command-receipt and no-fabrication test.

Recovery:
- **AC-007:** WHEN the Runtime loses the provider, THE SYSTEM SHALL mark the epoch lost and reconcile in-flight actions before retry. Verify: provider-loss reconciliation test.
- **AC-010:** WHEN the terminal UI closes, the Runtime stops or the process crashes, THE SYSTEM SHALL record exact QUIESCENT or LOST/UNKNOWN evidence and SHALL NOT claim continuation without a surviving process. Verify: close/stop/crash evidence matrix.

Security:
- **AC-008:** WHEN a managed browser launches, THE SYSTEM SHALL use an isolated LiteCowork-managed profile, SHALL NOT copy the default profile/cookies/history/login state, SHALL NOT perform ambient CDP discovery against the default user directory, and SHALL keep password/payment/CAPTCHA/MFA human-only. Verify: profile-isolation and human-only-field tests.

UI and accessibility:
- **AC-011:** WHEN the Workbench renders, THE SYSTEM SHALL present browser/terminal/computer availability as keyboard- and screen-reader-accessible states and SHALL NOT render a disabled-but-ready Computer control while B-32 is deferred. Verify: Workbench render + a11y test.

Gap coverage (revision 1.0):
- **AC-013:** WHEN the Workbench Activity view renders, THE SYSTEM SHALL list only committed domain events, receipts and provider observations for the bound Conversation or Task with actor, timestamp and assurance level, SHALL show an explicit empty state when none exist, and SHALL NOT render synthetic progress, token or process traces. Verify: Activity projection and render test.
- **AC-014:** WHEN Diffs renders a change, THE SYSTEM SHALL compute it from two exact immutable ResourceRevision identities (with digests) or two exact VCS revisions, SHALL display the true added/removed counts and source identities, and IF a source is missing, binary, uncommitted or over the bound THEN SHALL show a typed unavailable state instead of an inferred diff. Verify: exact-revision diff and over-bound test.
- **AC-015:** WHILE the current release-matrix row has no qualified Environment provider (the Windows x64 row until Feature 005 B-35), THE SYSTEM SHALL render the Terminal as UNAVAILABLE naming that prerequisite and SHALL NOT spawn a shell outside an admitted Environment. Verify: per-row terminal availability test.
- **AC-016:** WHEN the Workbench renders on any V1 release-matrix row, THE SYSTEM SHALL present Computer use as explicitly UNAVAILABLE with its reason, SHALL mount no capture or input route, and `probe_computer_provider()` SHALL NOT report READY. Verify: Computer unavailable render and route-inventory test.
- **AC-017:** WHEN the Runtime restarts, THE SYSTEM SHALL mark browser and terminal sessions of the previous incarnation LOST or RECOVERING and SHALL reject every handle, epoch or cursor issued by that incarnation. Verify: incarnation-fencing restart test.

Performance:
- **AC-012:** WHEN terminal output is high-volume, THE SYSTEM SHALL apply bounded scrollback/backpressure and SHALL NOT block the Operator or other tabs. Verify: backpressure/throughput test.

Owner-approved additions (2026-11-09):
- **AC-018:** WHEN the Browser preview iframe renders (task P-06), THE SYSTEM SHALL NOT combine `allow-scripts` with `allow-same-origin` in its sandbox attribute, and a guard test SHALL fail if any iframe in the source carries that attribute pair. Verify: iframe sandbox guard test.
- **AC-019:** WHEN the Workbench shows a Git worktree and diff or runs a GitHub pull-request operation (task P-13), THE SYSTEM SHALL compute the diff from the real VCS with true added/removed counts and SHALL run PR operations only through a Feature 006 brokered Connection on explicit user action, never auto-opened or self-approved by an agent and never exposing tokens or arbitrary URLs. Verify: worktree/VCS diff and user-invoked PR-op test.
- **AC-031:** WHEN the owner adds a line comment to an exact VCS diff, THE SYSTEM SHALL bind it to exact base/result revisions, diff digest, repository-relative path, side, line range and selected-range digest; IF that snapshot changes before review, THEN the owner SHALL explicitly re-anchor or discard before submission. Verify: anchor integrity, rename, stale snapshot, batch bounds and draft-recovery tests.
- **AC-032:** WHEN a qualified MCP tool supplies a negotiated `ui://` view, THE SYSTEM SHALL render it only in the authorized contextual Workbench host and route every bridge action through the existing CapabilityInvocation/Effect/Connection owner; IF host origin/sandbox, authorization, resource digest, CSP or platform proof is unavailable, THEN it SHALL leave the semantic result available and the view unavailable. Verify: packaged per-row sandbox/bridge denial, semantic fallback and teardown tests.
- **AC-033 (A-137 object-first Conversation/right-workspace boundary, USER-DELEGATED TARGET / IN_REVIEW):** WHILE an ordinary text-only Conversation turn is nonterminal, THE SYSTEM SHALL keep transcript, Stop responding and Feature 001's bounded REPORTED activity in the central Conversation and SHALL NOT auto-create or open a duplicate Run activity side tab. WHEN the user explicitly opens an activity detail or a concrete owner-backed object is created/selected, THE SYSTEM SHALL show only that exact current-Workspace object after its owner read and reauthorization. A LIVE Computer session may auto-select its exact Computer object only under AC-027's separate local-view consent and current provider confirmation. IF the provider exposes child work, THE SYSTEM SHALL show it only through a correlated public projection; ACP alone does not imply a subagent list. Take over remains a Computer input-fence operation and Stop run remains a separate owner cancellation/quiescence operation. Verify: rendered active text-only turn does not open a side tab, chat still exposes its Stop control, explicit side-panel open remains available, real-object selection follows its owner, Computer consent/dismissal follows AC-027, and no API/receipt/authority is inferred. This is a UI composition only and adds no domain schema, API, event, receipt or authority.

## 16. Executable acceptance command

```bash
python3 .specify/scripts/validate_feature_package.py specs/008-workbench-browser-terminal-computer
```

Further gates after ACCEPTED/LOCKED are the cargo filters named in TASKS.md. They are not evidence until run on a recovered source tree.

## 17. Out-of-bounds

- Do not automate the user's everyday Chrome profile by default.
- Do not treat WSL as proof of native Windows terminal qualification.

## 18. Assumptions and open questions

- Browser provider, terminal provider and Computer-use provider are separate qualification decisions. A mode/policy enum or UI control does not prove an OS process/provider exists.
- B-32 deferral belongs to accepted revision 1.0. Revision 1.1 requests Computer inclusion; until its gates pass, current helper and UI remain UNAVAILABLE/UNSUPPORTED.
- The current Review pane is an honest empty state, not a VCS/evidence diff. Activity is now a rendered status-only Workbench tab (2026-11-11 CODE); its placement follows the accepted V1 screen contract, and no fabricated timeline is shown.
- Archive UI is not served evidence.

Each blocker has the owners named above. The owner decisions are recorded (ACCEPTED 2026-11-09). Historical implementation tasks: 008-T01 through 008-T21; revision 1.1 extends with T22 through T27 in TASKS.md.

## 7a. Owner facts and implementation crosswalk checked 2026-11-06

Read from CHROME-BROWSER-LLD, V1-INTEGRATED-TERMINAL-LLD, and STATE-MACHINES.

- AvailabilityStatus is READY, NEEDS_SETUP, UNAVAILABLE, OFFLINE, or UNKNOWN. BrowserMode is MANAGED_CHROMIUM, CONNECT_EXISTING_CHROME, MANUAL_ONLY, or HEADLESS_TASK. HEADLESS_TASK handoff to a visible browser is a new surface.
- BrowserControlOwner is AGENT, USER, NONE, or TRANSFER_PENDING. Session health is STARTING, READY, DEGRADED, DISCONNECTED, RECOVERING, or CLOSED. viewMode is LIVE_INTERACTIVE, OBSERVATION_FRAMES, EXTERNAL_WINDOW, or UNAVAILABLE. BrowserActionReceipt.state is REJECTED, ADMITTED, IN_PROGRESS, APPLIED, AMBIGUOUS, or BLOCKED. The command actor field is caller intent. Authority comes from the authenticated principal plus the control lease.
- Take control is an atomic epoch transfer. Return requires explicit confirmation, increments the epoch, and the agent replans from a fresh observation. Closing the side pane does not close the browser or cancel the Task. A matching URL after restart is not proof that a pre-crash write succeeded.
- Password fields, payments, CAPTCHA, permission prompts, and MFA require a human. Copying encrypted cookies or importing history, passwords, or login state is forbidden. Chrome remote debugging against the default user directory and Playwright automation of the default Chrome profile are forbidden.
- reconcileBrowserAction leaves UNKNOWN ambiguous and does not submit the same form twice. detachBrowserSession does not kill a user-owned Chrome profile.
- shellProcessState is STARTING, ACTIVE, EXITED, RECONNECTING, LOST, DETACHED, or STOPPING. ownerKind is USER_MANUAL, TASK_ATTEMPT, or PROVIDER_PRIVATE. An unauthorized root is rejected. Silent fallback to home is forbidden. Closing the terminal view is not Stop Task. A manual terminal history does not become Task Evidence automatically.
- OpenAPI `takeEnvironmentControl` and `returnEnvironmentControl` exist as TARGET_ONLY Task/Attempt Environment operations; they are not served and are not BrowserControlLease handlers. No browser-session or terminal-PTY operationId/route is currently served. `environment.control.lease.changed.v1` remains a target event contract; do not report it as emitted by the current Workbench.


## 7b. Current source and visible Workbench boundary — 2026-11-06

- The composed Operator has no BrowserSession create/list/get/navigate/capture/action/control-lease route, no TerminalSession/profile/PTY route and no Computer-use capture/input route. `takeEnvironmentControl` and `returnEnvironmentControl` are target-only Environment operations, not served BrowserControlLease handlers.
- `browser_consent` and `browser_control_service` compile policy helpers but are not wired to a route, browser provider or Chrome process; their call sites are tests. Consent rules refuse default Chrome profiles and require a managed-profile marker, explicit consent/high-trust acknowledgement, exact major-version match and minimum Chrome 144 for the connect-existing candidate. They do not create a session or deliver browser actions.
- `environment_computer_use` is a policy boundary only. No capture/input provider is wired; requests are refused. On Linux with a display the provider probe still reports unsupported because desktop-portal/remote-desktop paths are unqualified; non-Linux is unsupported and headless Linux is unavailable. Capture/input capability flags remain false.
- The visible Files pane lists Workspace Resource projections and exact ResourceRevision previews; it is not a native filesystem or Environment browser. The Browser pane is a sandboxed iframe with local React URL state that starts empty and is labelled Embedded page preview. It is not a Chrome provider; tab switch unmounts it and pane/Workspace changes reset state.
- Historical A-51 finding: the earlier Terminal pane fabricated command output and process/containment labels. Remediated in the current UI (2026-11-11 CODE): Terminal now displays only an unavailable notice and runs no command; PTY/ConPTY service, Tauri route, session records, streams, process identity and Stop remain unimplemented.
- Historical A-51 finding: Diffs fabricated a sample patch and Activity fell through to Diffs. Remediated in the current UI (2026-11-11 CODE): Review is an honest empty state, Activity has a separate status-only empty state, and Computer use shows only an unavailable status message. No VCS/ResourceRevision diff, Activity data route or Computer provider is connected.
- `windows-local-security` Job Object helpers are not a PTY/ConPTY provider and do not prove a terminal process was admitted to an Environment. No terminal session store, shell-profile registry, process spawn, resize/stdin/stdout bridge or explicit Stop operation was found.
- The current Workbench right pane is keyed by Workspace and unmounts on close. Its view-local browser and terminal state is therefore lost on pane close or Workspace change. This is distinct from the target contract where detach/reattach must not own or restart a provider process.
- The UI contract and RESEARCH.md contain the exact current source crosswalk. B-22 (browser provider/mode), B-23 (PTY/ConPTY and shell profile) and B-32 (Computer-use deferred, UNAVAILABLE) were ACCEPTED on 2026-11-09. Synthetic command execution and ungrounded success/containment claims were removed under register A-51 (verified in source 2026-11-09); no real process is wired yet.

## 19. Requirement traceability

| Requirement | Canonical contract | Task | Acceptance | Verification method |
|---|---|---|---|---|
| WebView is not Chrome | CHROME-BROWSER-LLD | 008-T02, 008-T06 | AC-001 | Unavailable-state labeling test |
| Consent before agent action | CHROME-BROWSER-LLD, TRUST | 008-T03, 008-T05 | AC-002 | Consent/epoch-ordering test |
| Atomic takeover fences input | CHROME-BROWSER-LLD | 008-T05, 008-T07 | AC-003 | Atomic takeover/fence test |
| Stale epoch rejected | CHROME-BROWSER-LLD | 008-T03, 008-T05 | AC-004 | Stale-epoch rejection test |
| One PTY per Environment | V1-INTEGRATED-TERMINAL-LLD, ENVIRONMENTS | 008-T09, 008-T12 | AC-005 | PTY spawn/containment test |
| Safe profile discovery | V1-INTEGRATED-TERMINAL-LLD | 008-T09 | AC-006 | Discovery-safety test |
| Provider loss reconciliation | CHROME-BROWSER-LLD, FAILURE-RECOVERY | 008-T07 | AC-007 | Provider-loss reconciliation test |
| Isolated managed profile (B-22) | CHROME-BROWSER-LLD, TRUST | 008-T04 | AC-008 | Profile-isolation / human-only tests |
| Ordered command receipt (B-23) | V1-INTEGRATED-TERMINAL-LLD | 008-T08, 008-T10 | AC-009 | Command-receipt / no-fabrication test |
| Close/stop/crash evidence | V1-INTEGRATED-TERMINAL-LLD, RUNTIME-LIFECYCLE | 008-T13 | AC-010 | Close/stop/crash evidence matrix |
| Accessible availability states (B-32) | DESKTOP-SHELL-LLD; contracts/ui-behavior.md | 008-T02, 008-T06, 008-T11 | AC-011 | Workbench render + a11y test |
| Bounded terminal backpressure | V1-INTEGRATED-TERMINAL-LLD | 008-T10 | AC-012 | Backpressure/throughput test |
| Truthful Activity view (gap) | V1-UI-SCREEN-CONTRACT, EVENTS | 008-T14 | AC-013 | Activity projection and render test |
| Exact-revision / VCS Diffs (gap) | V1-UI-SCREEN-CONTRACT, Feature 003 ResourceRevision | 008-T15 | AC-014 | Exact-revision diff and over-bound test |
| Terminal per-row availability (B-17/B-35 rider) | ENVIRONMENTS, V1-INTEGRATED-TERMINAL-LLD | 008-T11, 008-T12 | AC-015 | Per-row terminal availability test |
| Computer explicitly UNAVAILABLE (B-32) | ENVIRONMENTS, TRUST | 008-T02 | AC-016 | Computer unavailable render and route-inventory test |
| Prior-incarnation handles fenced | RUNTIME-LIFECYCLE, CHROME-BROWSER-LLD | 008-T07, 008-T13 | AC-017 | Incarnation-fencing restart test |
| Browser iframe sandbox guard (P-06, owner approval 2026-11-09) | CHROME-BROWSER-LLD, register A-51 | 008-T19 | AC-018 | Iframe sandbox guard test |
| Git worktree, VCS diff and user-invoked GitHub PR ops (P-13, owner approval 2026-11-09) | ENVIRONMENTS, Feature 006 Connection broker | 008-T20 | AC-019 | Worktree/VCS diff and PR-op test |
| Exact-revision diff comments and reviewed batch steering | Feature 015 typed comment/steering receipt; ENVIRONMENTS | 008-T28 | AC-031 | Anchor integrity, stale snapshot, re-anchor/discard and bounded batch tests |
| Contextual MCP App host with semantic fallback | Feature 023 AppBridge; CapabilityInvocation/Effect; MCP Apps 2026-01-26 | 008-T29 | AC-032 | Packaged frame isolation, bridge authorization, denial and semantic fallback tests |
| Chat-first active-turn / contextual right-workspace boundary | Feature 001 central Conversation status, Stop and bounded REPORTED activity; concrete Workbench owners | 008-T30 | AC-033 | Text-only active run does not auto-open duplicate tab; owner object and Computer consent paths remain exact |


| Idle Desktop setup discoverability with capture still gated | Computer capture/consent owner path and Workbench UI registry | 008-T32 | AC-034 | Desktop opens an idle setup tab; Choose screen disabled; no picker, capture, frame or session side effect |

## 20. Revision 1.1 EARS acceptance and traceability (TARGET / IN_REVIEW)

- **AC-020:** WHEN the owner selects a laptop display through the system picker, THE SYSTEM SHALL show that actual display in Computer with source/freshness/privacy state and SHALL NOT substitute a browser-only tab. Cancel or denial SHALL grant nothing. Verify: native display/window/source-denial matrix (008-T23/T24).
- **AC-021:** WHILE USER owns input, THE SYSTEM SHALL allow independently permitted local observation, SHALL disclose no frames to an agent without its separate permit, and SHALL revoke queued disclosures on Hide from agent. Verify: permit cross-product, expiry and revocation races (008-T23/T24).
- **AC-022:** WHEN Take over is requested from the in-app strip or a qualified out-of-app trigger, THE SYSTEM SHALL immediately fence new mediated agent input independently of capture/model queues, discard queued old-epoch input and report USER only after provider-confirmed transfer; already dispatched unknown input SHALL remain ambiguous. The out-of-app trigger SHALL work while the target application is foreground and LiteCowork is backgrounded; if no qualified trigger is available or it is lost, THE SYSTEM SHALL refuse mediated Computer input. Verify: last-hop fence, foreground/background takeover, shortcut conflict/registration loss, response-loss, provider stall and two-window races (008-T25).
- **AC-023:** WHEN Return to agent is confirmed, THE SYSTEM SHALL revalidate grants/session/Attempt/provider and fresh geometry/observation in a new epoch, and SHALL NOT replay stale clicks, shell commands or submit user edits. Verify: stale target/incarnation/geometry and return-denial cases (008-T25).
- **AC-024:** WHEN capture is slow, hidden, revoked, locked or over-bound, THE SYSTEM SHALL retain bounded queues, label stale/paused status, stop unauthorized disclosure and wipe released buffers; it SHALL NOT persist frames into chat/Activity by default. Verify: slow-consumer, lock, source removal, restart, privacy and sustained-load measurements on exact laptop build (008-T24/T27).
- **AC-025:** WHEN a terminal is opened, THE SYSTEM SHALL resolve a validated OS/Runtime default profile, show its actual admitted context and input owner, keep agent tabs read-only until confirmed takeover, and SHALL NOT grant an agent the manual user's host shell. Verify: default resolution, two-window stdin, partial-line ownership and B-35 denial tests (008-T26).
  - **AC-026 (revision 1.0 visibility clause superseded in user-delegated revision 1.1):** WHEN the owner selects +, switches Workbench object tabs or reopens the Workbench, THE SYSTEM SHALL preserve live provider identity and unsaved Canvas/editor drafts without auto-starting capture/shell or reviving stale authority. A-155/AC-035 records the historical closed-on-selection direction; current selected-work visibility is defined by A-156/AC-036 and AC-030. Under A-141, New tab SHALL have a separate close control whenever an object tab remains, closing it SHALL select a remaining object without closing that object, and the sole remaining New tab SHALL not be removable; + SHALL reopen New tab independently of adding an object view. Under A-142, New tab SHALL NOT count as an active Workbench object for default visibility after Conversation/Task selection clears; a concrete view/Resource tab may keep the pane visible, while saved visibility still wins. A-152 defines New as a file/URL opener above four visible action cards ordered Terminal, Changes, Side chat, Files. Cards SHALL remain visible regardless of service readiness; only currently served owner paths are enabled. Cards SHALL show available/unavailable state and a user-understandable prerequisite; activation SHALL pass the normal openability/owner guard and SHALL NOT create a fake tab or runtime. At 640 CSS px content width use four columns; at 639 px and below use two; at 319 px and below use one. Center the content in free space and allow scrolling. Search SHALL resolve exact Resource matches through the Resource owner, allow manual HTTP(S) preview only, reject unsupported schemes and route unmatched non-URL text to Files filtering. The + chooser SHALL retain its searchable file/URL/app catalog and owner readiness/blockers. A-153 is the one safe surface exception: Desktop/Computer selection SHALL open only an idle explanatory setup tab; the tab's Choose screen action SHALL remain disabled until the native capture and consent owner route is served. Opening/selecting the tab SHALL NOT invoke the system picker, start capture, create a session, grant consent/permission or create a provider. All other unavailable actions remain disabled. A real Computer preview SHALL appear only for an owner-confirmed LIVE session with separate local-view permission. When those facts are confirmed, AC-027 SHALL select that Computer object without focus, Conversation-scroll or draft loss and SHALL respect per-session dismissal. If session freshness or consent is lost, no live frame or active claim is shown. While owner state confirms agent-owned mediated Computer input, the target global Take over/Stop run strip SHALL remain reachable outside captured content and while the pane is collapsed. Take over SHALL fence mediated input without claiming cancellation of reasoning; Stop run SHALL separately request cancellation from the Conversation/Task owner and report settled only after owner-confirmed quiescence; sending a message SHALL do neither. The New search field and `+` catalog have separate entry roles; both preserve no-authority rules. Task content remains gated by its exact owner read. On narrow layouts, the overlay drawer remains user-opened and does not inherit the desktop preference. Verify search routing and scheme rejection, exact card order/readiness, responsive layout, chooser order/blockers, no provider side effect, idle Computer setup/no-capture, focus/draft preservation, Computer control separation and native control-strip owner behavior (008-T26/T27/T32). Revision 1.1 remains IN_REVIEW; these clarifications are USER-DELEGATED, not owner ratification.
- **AC-027:** WHEN an already-authorized Computer session becomes LIVE and local preview is permitted, THE SYSTEM SHALL show its Computer tab in the visible Workbench with the newest eligible frame, SHALL NOT start capture or grant agent disclosure/input by selecting the tab, and SHALL NOT move keyboard focus, alter Conversation scroll, or discard the composer draft. IF the owner deliberately dismisses the view for that session or has explicitly hidden the wide pane, THE SYSTEM SHALL respect that choice while keeping the persistent control strip and an explicit **Show computer** entry available. IF local preview is denied or revoked, THE SYSTEM SHALL show status only and no frame. Verify: authorized-live auto-selection, no-focus/no-send side effects, dismissal suppression, stale-frame labeling and local-view denial/revocation (008-T26/T27).
- **AC-028:** WHEN the owner opens the object chooser, THE SYSTEM SHALL show only object types and actions supported by current owner contracts, with readiness and missing prerequisites; selecting or restoring an object SHALL reauthorize it in its current Workspace and SHALL NOT start a provider/process, begin capture, grant permission or dispatch work. The open tabs SHALL be object references, not a permanent tool inventory, and SHALL preserve the selected object's identity and eligible local draft across tab switches. Verify: eligible/unavailable chooser states, foreign/revoked/stale object references, tab close/restore, keyboard/focus/composer preservation, and no-side-effect provider spies (008-T22/T26).
- **AC-029:** WHEN an agent status view is offered, THE SYSTEM SHALL show only provider-reported, correlated public status supported by the connected native harness and SHALL NOT infer a universal subagent capability from ACP or expose private transcripts/reasoning. Verify: missing/late/unmatched provider events, provider disconnect and unsupported capability fallback to ordinary Conversation status (008-T22/T26).
  - **AC-030 (A-126/A-131/A-132/A-133/A-135/A-137/A-138/A-139/A-140/A-141/A-142/A-143/A-144/A-145/A-146/A-147/A-148/A-149/A-150/A-151/A-152/A-153/A-154/A-155/A-156; USER-DELEGATED UI refinement, Feature 008 revision 1.1 IN_REVIEW):** WHEN the owner opens the contextual Workbench's New tab, THE SYSTEM SHALL show a file/URL search field and a **New** group of four cards ordered Terminal, Changes, Side chat, Files. Cards SHALL remain visible independent of readiness, while only current owner-backed paths are enabled and unavailable cards state their prerequisite. The New content SHALL use four columns above 639 CSS px, two columns at 639 and below, and one at 319 and below; it SHALL center in free space and scroll if necessary. New-tab search SHALL open exact Workspace Resource matches through their owner, accept manual HTTP(S) preview only, reject other schemes and route unmatched non-URL text to Files filtering. WHEN the owner opens the separate plus chooser with no query, THE SYSTEM SHALL retain the direct order Files, Terminal, Changes, Canvas, Side chat, Desktop/Computer; it SHALL expose owner-backed readiness and blockers. A-153 makes Desktop's entry open only the idle setup surface; its Choose screen action remains disabled until its native owner path is served. Other unavailable actions remain disabled. Activity, Browser preview and Subagents SHALL remain in searchable collapsed More views. Closing New tab SHALL retain the existing safe fallback/reopen behavior. Selecting, searching or restoring an unavailable action SHALL NOT create a provider, process, capture, permission, grant, fake runtime or authority. Opening Desktop setup is view-local state only; it never invokes the picker or starts capture. Desktop is not a generic New-tab launch action. With no saved preference, selecting an existing Conversation or opening a same-Workspace Task detail SHALL open the companion workspace; blank New Chat stays closed, and an exact current-Workspace object tab may also make the pane visible. Saved `true` explicitly opens the pane; saved `false` suppresses contextual auto-open, including Computer preview, while the live Computer control strip and **Show computer** entry remain available outside the pane. The narrow drawer remains user-opened. A real Computer preview and the global Take over/Stop run strip remain governed by AC-020..024 and AC-027 and SHALL render as active only from their owner-confirmed session/input state. When a LIVE session and separate local-view permit are confirmed, AC-027 SHALL select the Computer object without stealing focus, moving chat scroll or dropping the composer draft; the user's per-session dismissal SHALL be respected. Take over and Stop run remain distinct controls. Verify keyboard/accessibility, New field routing and scheme rejection, exact card order/readiness, responsive layout, chooser ordering/search/blockers, route-selection visibility, saved true/false, narrow drawer, idle setup/no-capture, focus and draft preservation, and owner-confirmed Computer control behavior (008-T34). This is USER-DELEGATED direction and not Feature 008 owner acceptance or native/provider qualification.

**AC-034 (A-153 safe Desktop setup entry, USER-DELEGATED TARGET / CODE/UI; revision 1.1 IN_REVIEW):** WHEN the user selects **Desktop** from the right-workspace `+` chooser while the Computer capture/consent owner path is unavailable, THE SYSTEM SHALL open an idle explanatory Computer setup tab with one focused setup/status card, **Choose screen** disabled and a clear statement that no screen is being captured. THE SYSTEM SHALL NOT duplicate the same unavailable-provider explanation in a second blocker card. Opening/searching/selecting this view SHALL NOT invoke an OS picker, start capture, create a ComputerSession/provider, request or grant consent, or display a frame. WHEN the native capture and consent route later becomes available, enabling Choose screen SHALL still require current owner readiness and an explicit user action; actual capture SHALL start only after the exact source is selected and separate local-view consent is confirmed under the Computer LLD. Verify: chooser-to-tab rendered test; one setup/status card; disabled action state; no duplicate blocker card; no image/canvas/frame; no provider/session invocation; explicit source-selection and consent denial/race/recovery under the owning Computer task. This accessibility correction is a UI-only exception to disabled unavailable object actions; it does not make the Computer provider available or qualify E2E-08.

Canonical authority for AC-020..024 and AC-027 is the Computer LLD under ENVIRONMENTS/TRUST; AC-025 uses Integrated Terminal LLD; AC-026/028/029/030/034 use Desktop shell and the relevant Conversation/Artifact/native-provider owners. 008-T22 records review, 008-T23 promotes machine contracts, and 008-T27 records exact cross-layer qualification. Release review explicitly reconciles historical AC-016 with newly selected Computer rows. The idle A-153 setup tab is CODE/UI only and does not make Computer capture available; until the provider and owner paths are served, Computer remains UNAVAILABLE. A-153 changes UI discoverability only; it does not implement Computer capture/control or qualify Feature 008.

**AC-035 (A-155 historical visibility decision; superseded by A-156):** The prior direction kept the wide companion pane closed on selected Conversation/Task routes. That behavior is retained only as history and is no longer the current target.

**AC-036 (A-156 selected-work companion workspace, USER-DELEGATED TARGET / IN_REVIEW):** WHEN an existing Conversation is selected or a Task detail owned by the current Workspace is opened, THE SYSTEM SHALL show its companion right workspace by default on wide layouts. WHEN blank New Chat is selected with no saved preference and no active Workbench object, THE SYSTEM SHALL keep the chat full-width. A saved `true` shows the workspace on wide routes; a saved `false` suppresses automatic Conversation, Task, object and Computer-pane visibility. The narrow drawer remains explicitly user-opened and is independent of the wide preference. A same-Workspace exact owner-authorized Workbench object may select its own view; stale or cross-Workspace Task context SHALL NOT. Ordinary Conversation status, Stop and reported activity remain in the central transcript. A real Computer view still requires an owner-confirmed LIVE session and a separate local-view permit under AC-027; its control strip stays reachable outside the pane and while collapsed. Take over fences LiteCowork-mediated Computer input without cancelling reasoning, Stop run separately requests Conversation/Task cancellation and settles only after owner-confirmed quiescence, and sending a message does neither. Preserve composer draft, focus and scroll. Verify selected/blank/text-only Conversation, same/cross-Workspace Task, saved true/false, exact object, owner reauthorization, narrow drawer, and Computer consent/dismissal cases (008-T34). This is user-delegated shell presentation direction, not package acceptance, provider integration or platform qualification. It creates no API, event, schema, migration, route, provider, capture, permission or authority. Feature 008 revision 1.1 remains IN_REVIEW.


## December 12 review — proposed checks

Compare isolated managed, separately consented tab and clean headless profiles. Keep credentials partitioned. Prefer API, native, DOM, accessibility then vision when authorized. Changing method cannot widen authority. Takeover transfers input, pause holds work, interrupt ends an action and Stop requests termination. Verify PTY cleanup, live diff, frames and redacted evidence.

[Review checklist](../../docs/UPGRADE-CROSSWALK-2026-12.md) — B01, B02, B03, B04, B05, B06, B07, B08, B09, B10, B11, B12, B13.
