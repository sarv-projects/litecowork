# Motion and Transition System

See the [local implementation queue](IMPLEMENTATION-QUEUE.md) and [delivery checks](DELIVERY-CONTRACT.md) for outstanding work and separate holds.

Motion communicates domain change; it never invents work.

## Tokens

These v1 timing/easing values are normative. Changing them requires a design-system update;
semantic triggers and reduced-motion behavior remain invariant.

**Implementation status (2026-10-22).** None of these values exists as a CSS custom
property; they appear only as literals. Two declarations conform
(`styles.css:53,260` use `120ms cubic-bezier(.2,0,0,1)`), three violate:
`transition: transform 160ms ease` on the nav drawer (`styles.css:420`), and the looping
spinners counted under the rule below. Every semantic transition row in this document is
ABSENT from the stylesheets — the only `@keyframes` in the app are the two spinners and
the Needs-You border emphasis (`needs-you/task-attention-page.css:29-33`, which conforms).

```text
duration.instant = 80ms
duration.fast    = 120ms
duration.normal  = 180ms
duration.slow    = 280ms

ease.standard = cubic-bezier(0.2, 0, 0, 1)
ease.enter    = cubic-bezier(0, 0, 0.2, 1)
ease.exit     = cubic-bezier(0.4, 0, 1, 1)
```

No essential information depends on motion.

Interactive color/border/focus transitions use `duration.fast`; content/status transitions
use only the table below. Avoid spring physics, overshoot, parallax, continuous shimmer,
and looping progress animation. Indeterminate work is shown with a static label/icon and
an accessible busy state, not a decorative animation.

Implementation status (2026-10-22): two live violations remain —
`animation: suggestions-spin .8s linear infinite`
(`suggestions/suggestions-page.css:33`, keyframes at `:46`) and
`animation: automation-spin 900ms linear infinite`
(`automations/automations-page.css:70`, keyframes at `:97`). Both must become static
labels with an accessible busy state; their reduced-motion kill switches
(`suggestions-page.css:47`, `automations-page.css:116`) do not make the animated state
conform.

## Semantic transitions

Live text may show a nonanimated insertion caret only while new `turn.delta` frames are
actually arriving. It disappears immediately on a stream gap, stall, settled turn, or
reduced-motion preference. Heartbeats and elapsed time do not animate the caret or imply
new work. The Activity label remains static unless its source projection changes.

| Domain/UI change | Commit or observation required before motion | Motion |
|---|---|---|
| Conversation message appears | `conversation.message.added.v1` projection | Fade in 120ms, standard easing; no slide-in |
| Rich response enhancement appears | `rich.presentation.published.v1` plus blob digest/message binding verified by Operator | Upgrade the same committed message in place; reveal validated blocks with opacity 120ms; semantic text remains available throughout |
| Rich response fetch/compile fails | Typed unavailable/unsupported/integrity result | Keep semantic response; show a quiet textual fallback immediately, with no error animation or success-like transition |
| Media becomes visible | Authorized pinned Resource bytes resolve and pass digest check | Crossfade 120ms; no network fetch from model URL and no autoplay |
| Chart renders | Validated bounded data and renderer ready | Opacity 180ms only; no animated data growth or fabricated trend |
| Diagram playback begins | User presses Play on a bounded HIGHLIGHT_SEQUENCE diagram | User-controlled sequence; no autoplay, looping, or implication that Task work is live |
| Checklist item toggles | Local Operator UI action | Check state 120ms; reduced motion applies immediately; no Task/Evidence animation or domain event |
| Live response text extends | Current monotonic `turn.delta` received for an active turn | Append real text; optional nonanimated caret while frames arrive; never animate fabricated characters |
| Stream reconnects/resyncs | Snapshot/cursor accepted by Operator | Replace stale projection immediately; do not replay historical message, activity, or artifact entrances |
| Context-used disclosure opens | User action | Expand/collapse 120ms; reduced motion changes immediately; no retrieval animation |
| Artifact version history opens | User action against current Artifact projection | Expand/collapse 120ms; version rows remain ordered by committed version |
| Artifact compare/restore result | Exact adjacent-version responses validated / new ArtifactVersion committed | Clear prior comparison before loading; reveal both exact panes together after validation, or show fallback immediately; restore card appears only after new version commit |
| Artifact Save As | Owner selects exact managed version and native save completes | Native dialog owns selection; cancel changes no UI/domain state; show “Saved” only after verified bytes are written; no download animation or Artifact event |
| Renderer fallback appears | Renderer resolution returns unsupported/disabled | Static fallback with reason; no failed-renderer shake or success-like transition |
| Message expands to Task card | `task.created.v1` projection | Height + opacity, 180ms, enter easing |
| Default AgentBinding changes | `workspace.default_agent_binding.changed.v1` projection | Update selected label with 120ms fade; no automatic agent-switch animation |
| Desktop shell first hydration / right workspace New surface | Layout preferences and Workspace projection have resolved; current openability is read only from its owner | Show the New surface only after explicit open, saved show or an authorized object view makes the pane visible; route selection alone does not reveal it. Render it without an entrance animation: a distinct file/URL field followed by Terminal, Changes, Side chat and Files cards in that order. Keep all four cards visible and responsive at four/two/one columns; enable only Files in this build, and keep unserved cards disabled with concise prerequisites. Never animate a fake Computer frame or control. The owner-confirmed Computer tab may display fresh frames only after separate local-view consent; the persistent Take over/Stop run strip appears from active owner control state and does not steal focus. Reduced motion removes hover/color transitions and uses instantaneous status changes. Restore an object only after exact owner reauthorization. |
| Planning status appears | `agent.session.started.v1` for TASK_PLANNING | Opacity 120ms; no lane, spinner, or percentage |
| Workstream lane appears | persisted Step/Attempt projection reaches RUNNING | Height + opacity, 180ms, enter easing |
| Capability source attaches | activation/invocation reaches STARTING/DISPATCHED | Opacity 120ms; source text uses actual operation |
| Delegation branch appears | child Attempt committed | Height + opacity, 180ms; native subagent is labeled reported |
| Artifact version appears | ManagedBlob digest verified or ExternalResource pin validated, then ArtifactVersion committed | Opacity + 0.98→1 scale, 120ms, standard easing |
| Blocker/UserRequest enters view | corresponding durable record appears | Opacity 180ms; one border emphasis for 280ms, then static |
| Verification state advances | VerificationRun projection changes | Icon/fill 120ms; no continuous intermediate animation |
| Task pauses/resumes | committed pause/resume/lease events | Text/status change 180ms; old process is never depicted as restarting |
| Human/Agent control changes | control lease owner/epoch projection changes | Badge/label 120ms; never animate queued pointer input |
| Resource freshness changes | location/revision projection changes | Label + linked freshness icon 120ms |
| Imported Resource appears | Resource + initial revision/location and idempotency receipt commit | Add the catalog row with a 120ms fade; never animate on file selection or while bytes are being sent |
| Text preview appears | Authenticated exact-revision bytes pass digest/size checks and Tauri accepts allowlisted UTF-8 `text/plain` or Markdown within the requested 1 MiB bound | Reveal the inert plain-text panel with opacity 120ms; never render active content or animate a preview before verified response |
| Resource revision comparison appears | Both explicitly selected exact revision reads succeed for the same Resource | Reveal labeled side-by-side text panes with opacity 120ms; no changed-line animation or implied merge; a failure leaves the existing revision view unchanged |
| Markdown preview appears | Authenticated exact-version bytes pass digest/size checks and the bounded parser accepts the supported subset | Reveal the inert preview with opacity 120ms; fallback/raw-source changes are immediate and no source content is animated as executable markup |
| Saved Task presentation refreshes | A new finite authenticated snapshot for the same Task identity is validated | Keep existing rows stable; update only fields that changed. Freshness label may change at 120ms. Initial load, reconnect, or snapshot replacement does not replay historical item animations |
| Workspace instruction revision appears | `workspace.instructions.revision.created.v1` commits | Add the revision-history row with opacity 120ms; keep the editor's unsaved text unchanged until the user reloads or switches Workspaces |
| Instruction conflict comparison appears | stale-version response followed by successful latest-revision read | Reveal the latest saved text with opacity 120ms beside the preserved draft; never imply a merge or overwrite occurred |
| Saved Task objective editor opens/closes | Owner action on an eligible `READY`/unplanned Task | Show/hide immediately; no draft is represented as committed state |
| Task `Work details` disclosure opens/closes | User action on the loaded Task detail | Native disclosure, immediate; no Task/plan/status transition is implied, and reduced-motion behavior is identical |
| Pinned Task Resource preview disclosure opens/closes | User action on the loaded Task detail | Native disclosure, immediate; start the exact pinned read only after opening; no retrieval animation or Task transition is implied, and reduced-motion behavior is identical |
| TaskSpec history disclosure opens | User action on the loaded Task | Load exact revisions lazily; show rows only after identity/order validation; stale cached history gets a text notice with no row replay |
| TaskSpec revision appears | `task.spec.revised.v1` committed and the subsequent Task read confirms the current revision | Update objective/revision label immediately; on conflict keep the draft static and show Reload latest Task |
| Task lane fails | affected lane projects failure | Border/status update 180ms; no screen-wide flash |
| Handoff phase/location changes | each Handoff phase committed; target lease required for final location | Current phase label 180ms; “Saving progress…” only during checkpoint/transfer, target only after lease acquisition |
| Archived Workspace banner appears | `workspace.archived.v1` projection | Banner fade 180ms; persistent read-only state |
| Primary Coworker label changes | `workspace.primary_coworker.changed.v1` projection | Text/icon 120ms; no execution identity animation |
| Coworker is created or revised | committed `coworker.created.v1` / `coworker.revised.v1` | Card fade 180ms; revision history appears only after commit |
| Coworker pauses/resumes | `coworker.status.changed.v1` projection | Presence/status text 120ms; current Tasks do not disappear |
| Worker profile enabled/disabled | `delegation_profile.status.changed.v1` projection | Toggle label 120ms; never animate a host/session starting |
| Worker preparing | committed `delegation.admitted.v1` and child Attempt projection | Add branch at 180ms with “Preparing”; no activity spinner before session state |
| Worker becomes active | AgentSession ACTIVE observation/event | Change “Preparing” to “Working” at 120ms |
| Verification escalation | next Attempt committed after failed VerificationRun | Prior lane settles; new lane enters at 180ms; do not morph one worker into another |
| Goal evidence contribution changes | verified Task/Evidence projection update | Text/check state 120ms; no animated percentage unless a true quantitative definition exists |
| Goal status changes | `goal.status.changed.v1` | Status label 120ms; linked Task lanes do not transition |
| Suggestion proposed/resolved | `suggestion.proposed.v1` / `suggestion.resolved.v1` | Fade 180ms in; fade 120ms out after resolution commit |
| Suggestion snoozed/shown now | `suggestion.visibility.changed.v1` | Fade 120ms after the event commits; it may re-enter only when the persisted time arrives or owner clears snooze |
| Suggestion kind muted | `suggestion.preference.changed.v1` plus resolution events | Remove matching cards after the preference and dismissals commit; Settings label updates at 120ms |
| Warm preflight succeeds/fails | operational readiness observation | No prominent motion; concise static readiness label |
| Cost ceiling blocks new admission | committed Task/profile blocker projection | One 280ms border emphasis, then static blocker |
| Deadline preflight advances | actual check result | Update one check row at 120ms; never animate a made-up countdown/percent |
| Environment control changes | committed `EnvironmentControlLease` owner/epoch | Existing owner badge changes at 120ms after the epoch commits |

Historical hydration, cursor resync, and initial page load render the current state without
replaying transitions. An animation is never queued from an earlier event after the latest
projection has advanced.
RichPresentation publication is a content-format upgrade, not new work. It never restarts
turn typing, animates each token, or animates system-state blocks as if the Agent caused
them. Reduced-motion mode displays the same content/state immediately without transforms,
fades, playback, or status pulse.

## Conversation rendering, activity grouping and attention (A-127 TARGET)

Provider/IPC event ingestion and view painting are separate. The bridge validates and
reduces every correlated event in order, advances the exact stream cursor and retains the
complete semantic text before scheduling a React paint. The view may coalesce successive
delta projections to one animation frame to reduce render churn, but it may not drop,
reorder, truncate, synthesize or debounce the underlying events. Flush immediately on a
sequence gap/resync, permission or UserRequest, owner control, failure, final response,
stop, cancellation or terminal settlement. A background/hidden WebView may defer painting;
it must resume from the latest validated snapshot/cursor and never invent missing text.
Measure latency on the qualified rows before setting a numeric render budget. The submitted
“Upstash Smooth Streaming” label was not verified as a pinned package or primary-source
recommendation in this review; do not add a runtime dependency from that name alone. The
product requirement is local paint coalescing after ordered event reduction, with measured
latency on supported builds. Do not use a typewriter effect, shimmer, artificial character
delay or percentage progress.

Conversation display offers three device-local presentation modes: **Standard** keeps the
default readable spacing and normal public activity; **Compact** reduces spacing while
preserving all semantic answer text and controls; **Activity** exposes expanded public,
normalized activity beside the same answer. `Ctrl/Cmd+Shift+O` cycles these modes when focus
is not inside an editable control; the Shortcut registry and Settings list are the source of
truth. Use this instead of `Thinking` or `Verbose`: neither label may imply access to private
reasoning. Changing mode is presentation-only and creates no provider request, Conversation
event, Task state or authorization.

Consecutive public activity records may collapse to a summary such as “Agent reported 4
activity events” only when each record retains its exact source, status, timestamp/order and
turn/session correlation. Opening the group reveals the original records in order. Do not
label a provider report as a LiteCowork-mediated operation or verified work. Permission,
UserRequest, failure, cancellation and actionable Needs You records remain individually
visible and keyboard reachable. Diff counters are derived from the real VCS comparison for
the exact base/result revisions and digest; provider claims or Activity text cannot supply
`+N/-M` values.

Needs You may group cards visually by kind or source, but each request retains its own exact
identity, digest, action and authorization check. A grouped heading, select-all affordance or
batch animation never approves or resolves multiple requests. A taskbar attention badge is
optional, content-free, opt-in and derived from a fresh native-shell projection of actionable
items only; stale snapshots clear or mark the badge unknown, and no message text, provider
name or Workspace identifier is exposed through the OS surface. Implement badges only on
platforms where a supported native API is verified; lack of that API leaves the in-app
Needs You surface intact.

When Workbench diff comments are added, their visual anchor is the exact reviewed diff
revision and digest. If the source changes, clear the highlight immediately and mark the
comment draft stale until the user re-anchors it. Submitting a review bundle is a user action
through the owning Task steering or ordinary Conversation path; no animation or shortcut
implies acceptance, execution or approval.

### Workspace creation, policy change, and archive
Workspace creation appears only after `workspace.created.v1` commits. A replication-policy change updates its displayed label after `workspace.replication_policy.changed.v1`; it must not imply that previously replicated data was deleted. Archive enters a persistent read-only presentation only after `workspace.archived.v1` commits. Blocked archive requests show active Tasks/Automations without an archive transition.

### Initial planning
Show a quiet “Planning” status when a real TASK_PLANNING session becomes active. Do not create an animated work lane before PlanRevision promotion and Step/Attempt creation. When the first Attempt is created, add the lane using the normal dispatch transition.

### Automation revision
Editing an Automation may animate its revision-history entry after the immutable revision event. Existing pending/running occurrences keep their pinned revision; do not restart, retitle, or visually replay them because the current definition changed.

### Conversation -> Task
After `task.created.v1`, message area may expand/morph into Task card using normal duration + fade. If Task creation fails, do not animate materialization.

### Step/Attempt dispatch
Lane enters after `attempt.created.v1` and its RUNNING projection. Fade/height transition only; no decorative spinner before authoritative creation.

### Capability activity
Source card attaches to lane after activation/invocation starts. Text reflects actual operation (`Reading 14 issues`, `Updating B3:F22`).

### Delegation
Child branch expands only after host child Attempt is durable. Native subagent may show `reported child` style if merely reported.

### Artifact
New ArtifactVersion enters with fast fade and subtle 0.98 -> 1.0 scale. Never animate before content validation and version commit; a linked external Artifact
does not require a local blob.

### Library archive
After `artifact.library.archived.v1`, fade the item out of the default Library projection. Do not animate deletion of the external source or immutable versions.

### Verification
Indicator stages:

```text
○ -> ◔ -> ◑ -> ✓
```

Partial-fill states require actual verifier stage/progress observations; elapsed time
never invents fractional progress. A verifier exposing only RUNNING shows a static checking
icon/label until a result exists. Failed/inconclusive does not end with a checkmark, and a
passing individual check does not itself certify the whole Task.

### Needs user
Relevant lane pauses. A new approval/blocker card may use the one-time 280ms border
emphasis in the table, then stays static. Never pulse continuously.

### Task pause/resume
On `PAUSE_REQUESTED`, show “Pausing safely” and update the visible stage only from
committed checkpoint/reconciliation/lease events. On `PAUSED`, settle to a static paused
state. If an Effect blocks pause, keep that blocker visible and do not run a completion
transition. Resume motion begins after TaskService accepts resume. Planning can resume
without an Attempt. An execution lane appears only after TaskService re-admits a retained
same-incarnation Attempt under a fresh higher-epoch lease or commits a new Attempt/lease.
Do not animate an old process waking up.

### Human control takeover
Show the current controller label and the committed control epoch change. During takeover,
indicate that queued agent input is being discarded; enable human controls only after the
new HUMAN epoch is active. Returning to the Agent shows fresh observation/reconciliation
before a new Agent epoch. Never replay cursor/input animations from an earlier epoch.

### Resource freshness and notifications
A Resource location changing to STALE/UNKNOWN updates its label and linked downstream
outputs after the projection event. A UserRequest arrival may use a brief badge/fade; a
NotificationDelivery acknowledgement never animates a Task into completion.

### Failure
Only affected lane transitions to failure state. No global red flash unless workspace-level catastrophic failure affects all work.

### Runtime handoff
Only show:

```text
This computer
Saving progress…
Cloud
```

when handoff phases actually progress. Never depict process teleportation.

### Worker/profile transitions

Enabling a DelegationProfile means “eligible for future selection”, not “running”. The
profile toggle changes after its committed status event without creating a branch. A
branch enters only after TaskService commits child Attempt admission; its initial text is
“Preparing worker”. Change to “Working” only after AgentSession ACTIVE is observed. If
startup fails, transition that branch to its typed failed/blocked state; do not show an
intermediate success pulse. A native subagent appears only as a reported child when its
harness emits that information, and is visually marked as harness-owned.

A profile rename updates the visible name only after its revision commits. A duplicate
profile card appears only after `delegation_profile.created.v1` is projected and carries
the committed `DISABLED` state; the card entrance never implies that a worker started.

When verification fails and policy admits another profile, preserve the failed Attempt in
history and add a separate next-Attempt lane. Do not animate the old card changing name,
model, or vendor. Quota-low prewarm and idle eviction are operational optimizations and
do not animate in the task canvas. Cost policy changes appear as a blocker/admission state
only when the Task/profile projection records that impact.

### Coworker, Goal, and Suggestion transitions

Coworker avatar/name setup may fade in after `coworker.created.v1`; presence is a quiet
text/icon update from current underlying Task/Runtime state. A paused Coworker does not
visually pause/cancel already running Task cards. Goal progress changes only after
accepted Task outcome/Evidence projections update; show a changed source count or
criterion state rather than interpolating a synthetic percentage. `goal.status.changed.v1`
updates the owner-controlled badge. Suggestion entry/removal follows committed proposal
and resolution events; accepting it transitions the proposal card to its resulting Task
card only after both states commit.

### Deadline preflight and control transfer

Deadline preflight checks appear as a short textual list whose items change only when a
check result is observed. Do not animate a countdown as proof that a site/action remains
available. For computer handoff, disable the outgoing controller until the control epoch
commits, then enable the new owner; returning to the agent includes a static “Checking
what changed” state until fresh observation and reconciliation complete.

## Runtime, Routine, and trigger presentation

Runtime recovery, AgentHost startup, and dependency waiting update static labels from
observed lifecycle state using `duration.fast`. Installation does not animate worker
startup. Routine creation/revision appears only after its event commits; saving an Operator
draft does not create a running lane. A due occurrence waiting for a laptop shows its
actual dependency blocker. Reconnecting or waking refreshes current state without replaying
missed worker animations. Quick Entry opens with a 120ms fade, with immediate display under
reduced motion; opening it never sends or captures context automatically.

RoutineHealth updates only after a terminal Task outcome, fresh dependency observation, or
drift Evidence is committed/projected. Change the outcome summary and state label directly;
never animate a synthetic health score. A `DRIFTED` badge appears with its blocker and
evidence link. Environment sharing-scope labels change only after
`environment.sharing_scope.changed.v1`; the Environment remains visibly SUSPENDED and does
not animate into use.

## Interrupted animations

UI state is always derived from latest projection. If a new state arrives mid-animation:
- cancel obsolete exit/enter sequence.
- animate from current computed visual state to newest state.
- never queue stale semantic animations.

## Reduced motion

When enabled:
- apply state changes immediately without transforms, fades, pulses, or continuous progress.
- retain textual status and icons.

## Coworker truthful activity target

Switching Coworkers updates the selected identity only after an actual navigation state change and preserved draft decision. Conversation streams animate only while a provider turn is truly active. Memory auto-learning uses at most a quiet temporary indicator after committed changes, not each extracted candidate. Standing responsibility status and trigger activity derive from real event/Task projections; do not pulse while a machine sleeps or invent heartbeats. Reconnect rehydrates exact committed Task/Conversation/Notification state without replaying old typing, notifications, or completion animations. Workbench open/close honors unsaved draft, reduced motion and explicit user control.

## V1 detailed design integration — 2026-10-12

DESKTOP-SHELL-LLD.md makes the existing 80/120/180/280ms motion tokens concrete for sidebar open/close, Workbench resize/max, native command palette, streaming commit, takeover and layout restoration. All motion corresponds to a true state or user action; reconnect and persisted messages do not replay typing animation. prefer-reduced-motion and keyboard/focus tests required. Browser video and large lists are not continuously re-animated.

## Interactive Artifact Runtime feedback

The host app animates only observed supervisor state: show Starting after the start command is accepted, Running after the exact-version renderer handshake, Stopping after Stop is accepted, and Stopped only after process-tree quiescence. A timer, renderer-authored progress label or success animation never substitutes for an observation. Keep Run/Stop controls stable outside the untrusted renderer; the preview-to-app transition follows an owner action and does not auto-open on Artifact arrival. On reduced motion, switch states immediately while preserving focus, text status and screen-reader announcements. See [Interactive Artifact Runtime](INTERACTIVE-ARTIFACT-RUNTIME.md).

## Workbench New launcher and Desktop setup (A-153)

The New tab renders the file/URL search and four current core actions (Terminal, Changes, Side chat, Files) immediately. Desktop remains out of that generic launch row. In the separate `+` catalog, opening Desktop reveals a static idle setup tab with **Choose screen** disabled while its native provider and consent route are unserved. Do not animate the idle setup entrance, stagger cards, pulse a fake capture state or imply that an unavailable action is starting. Files may use the existing short hover/focus color and border feedback; disabled cards and Choose screen remain visibly unavailable and cannot be activated. A real Desktop frame requires an owner-confirmed LIVE Computer session and separate local-view consent; opening the idle setup tab invokes no system picker and starts no capture. Reflow from four to two to one columns at the documented container widths; reduced-motion preference removes nonessential transitions. Opening the pane, chooser or idle setup is a user navigation action, not provider progress.


### A-154 responsive reflow

The New action cards reflow by container width: four columns above 639 CSS px, two from 320–639 px, and one at 319 px or below. The 350 px drawer's 309 px card area therefore uses a readable single column. Reflow is immediate and does not animate the grid or move focus. Existing 120 ms hover feedback remains, and `prefers-reduced-motion: reduce` removes that nonessential transition. The Desktop setup remains one status card.


## December 12 review — proposed checks

Keep the composer focused as the side pane opens. Preserve scroll anchors during streamed layouts and activity expansion. Announce agent preparation, eligibility, transfer and completion once. Avoid invented percentages. Reduced motion skips transitions and preserves final focus, status and controls.

See [Desktop experience and performance experiments](DESKTOP-PERFORMANCE-BUDGETS.md).


## December 12 implementation review

Use the proposed Home, approval, stream and Workbench timings as test inputs. Confirm reduced-motion and focus behavior against existing canonical tokens. See [delivery details](V1-EXECUTION-BLUEPRINT.md).

## Personal work review (2026-12-12)

Surface the active sources, waiting reason, next check and verified outputs. Preserve focus on review and expose sensitive payloads only inside authenticated views. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.

## BYOA Next-Gen UI & Motion companion (2026-12-18)

UI surfaces, accessibility contracts, and `MOTION.md`-compliant transitions for BYOA next-gen capabilities (Floating Orb, Ghost Cursor, Voice Waveform HUD, Context X-Ray, Semantic Diff, Change Tour Deck, Dawn Triage Deck, Screenshot Mosaic Editor, Adaptive Streaming Veil) are documented in [BYOA-NEXT-GEN-UI-AND-MOTION.md](BYOA-NEXT-GEN-UI-AND-MOTION.md). All transitions strictly reuse canonical timing/easing tokens and respect `prefers-reduced-motion: reduce`.
