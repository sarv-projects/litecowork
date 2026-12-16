# Presentation Runtime

## Purpose and authority

The Presentation Runtime turns authorized LiteCowork projections and bounded Agent
output into a consistent Operator experience. It is a rendering contract, not another
execution or persistence system.

```text
Conversation / Task / Artifact / Approval / Resource truth
                         │
                         ▼
              authenticated read projection
                         │
                         ▼
                PresentationProjector
                         │
                         ▼
                  PresentationItem
                         │
                         ▼
              Operator RendererRegistry
                         │
                         ▼
                 screen / Workbench
```

The owning domain services remain authoritative for durable state. The Operator may keep
ephemeral rendering state, but it cannot create a Task, resolve an Approval, mark an
Artifact verified, authorize a capability, or claim that an external action succeeded.
Those transitions require their owning commands and committed projections.

The PresentationProjector runs in the Operator/API projection boundary. It reads only
Workspace-authorized projections. RendererRegistry runs in the desktop Operator. Domain
providers own specialized editing behavior; LiteCowork owns the shell, source identity,
version selection, provenance display, and safe fallback behavior.

This document also defines the transport and Operator behavior for optional Rich
Presentations. Rich-response vocabulary and compilation are owned by
[`RICH-RESPONSE.md`](RICH-RESPONSE.md); host-only instruction delivery is owned by
[`HOST-GUIDANCE.md`](HOST-GUIDANCE.md). A `TaskPresentationSnapshot` remains a factual
read projection and is not a `RichPresentation`.

## User model

LiteCowork has one experience for technical and nontechnical users. It does not make users
choose between a simplified product mode and an advanced product mode. The same content
uses progressive disclosure:

1. **Outcome:** answer, decision needed, or finished Artifact.
2. **Activity:** a concise, truthful summary of current work and blockers.
3. **Work detail:** Steps, sources, workers, verification, and Artifact versions.
4. **Inspector:** Attempts, AgentSessions, Runtime/Environment, invocations, Effects,
   Evidence, leases, policy, and sanitized diagnostics.

The first three levels use plain-language labels and actionable next steps. Inspector
preserves technical detail for developers. Opening more detail never changes the Task,
worker, permission, or execution policy.

## PresentationItem value object

`PresentationItem` is an ephemeral/read-model value object. It is not an aggregate, domain
event, Artifact, or independent journal. Persisted ConversationMessages, Task projections,
Artifacts, UserRequests, Approvals, and Resources remain the source of truth.

```text
PresentationItem {
  item_key: string                 # stable within its source projection
  kind: PresentationItemKind
  payload_version: u32
  source_refs: SourceRef[]         # exact authorized source identity/revision
  occurred_at?: Timestamp
  order_key: string                # stable source order, not client arrival order
  status?: PresentationStatus      # display hint; owning domain status remains truth
  label?: string                   # plain-text accessible name
  payload: TypedPresentationPayload
  freshness: CURRENT | STALE | UNKNOWN
}

PresentationStatus =
  IN_PROGRESS | WAITING | NEEDS_USER | COMPLETE | INCOMPLETE |
  FAILED | UNAVAILABLE | UNKNOWN

PresentationItemKind =
  TEXT | ACTIVITY | TASK_CARD | USER_REQUEST | APPROVAL | ARTIFACT |
  CITATION | CODE | DIFF | TABLE | CHART | IMAGE | BROWSER | TERMINAL |
  MCP_APP | ERROR
```

`PresentationItemKind.MCP_APP` is a generic read-projection discriminator only. It is not
the canonical RichPresentation block kind, does not authorize fetching a `ui://` resource,
and does not mount an iframe. A real MCP App is a tool-originated Workbench object owned by
Features 008/023, bound to the exact Connection, CapabilityInvocation, resource digest and
Runtime incarnation. Until that owner path and its packaged sandbox checks are implemented,
the renderer must keep the semantic tool result available and show the app view as
unavailable. See `ACP-PRESENTATION-PIPELINE-LLD.md` §12.

Each kind has a closed, validated payload shape owned by its projection/provider
contract. Arbitrary HTML, script, shell commands, filesystem paths, credentials, provider
session handles, and unbounded binary data are not PresentationItem payloads. Large content
is read through its owning authorized Resource/Artifact/Workbench route. When a renderer is
absent the current build shows an explanatory plain-text fallback plus the committed
semantic message and a Retry action; no download fallback exists yet, and there is no
user-facing renderer disable setting yet.

Status is a concise rendering hint mapped from the owning record; it is never written back
to that record. A generic `COMPLETE` item cannot mark a Task complete, and only a committed
Verification/Evidence projection can render a verified outcome.

`source_refs` identify the persisted message, projection record, Resource revision,
ArtifactVersion, UserRequest, or Approval that justifies the item. They do not grant access;
the server rechecks access when the source is opened. A renderer must show `UNKNOWN` when
the source cannot establish freshness or provenance.

## Projection and stream contract

The desktop currently also exposes a finite read-only Task snapshot at
`GET /v1/tasks/{task_id}/presentation`. It includes the committed Task card, its current
Plan Steps, and resolvable Artifact versions. SQLite reads these records from one
consistent read transaction, bounded to 100 Steps and 200 Task Artifacts; an over-cap
source set rejects the snapshot rather than returning a partial view. Unresolvable
current ArtifactVersions are omitted. `CURRENT` freshness means only that the included
persisted source records were read from the same SQLite snapshot. It does not assert
worker liveness, progress, verification, or external/provider freshness. This endpoint
is not a substitute for the specified snapshot-plus-stream cursor protocol and does not
contain transient turn text.

The desktop also exposes `GET /v1/tasks/{task_id}/progress` as a separate authenticated,
Workspace-owner-scoped, no-store read. Its current source projection is derived in the
same bounded SQLite snapshot from the Task, current-plan Steps, each Step's persisted
current Attempt, latest committed Task/Step/Attempt events, latest Evidence timestamp,
blockers, and newest resolvable ArtifactVersion. Terminal current Attempts can provide
the latest activity timestamp/source but are excluded from `active_workstreams`; those
contain only nonterminal current Attempts. The implementation does not yet ingest
CapabilityInvocation, provider-progress, or Environment-observation sources, so it does
not claim those are absent or live. Unknown event kinds can supply timestamp/source but
not a human summary. Over-cap source sets fail instead of silently returning a partial
progress view. Progress is a projection and does not mutate Task state.

The authenticated Operator stream remains the transport. Presentation subscriptions use
the same Workspace authentication, opaque resume cursor, resync marker, and projection
version rules defined in `API.md`.

After a valid `Subscribe`, the server sends `stream.ready` with the accepted Workspace,
projection version, initial opaque cursor, and finite `max_frame_bytes`. Presentation
updates carry their source identity, projection revision, and cursor; clients apply them
only after `stream.ready`. A resync-required response invalidates the prior cursor and
requires a fresh snapshot before later frames are accepted.

```text
StreamReadyFrame {
  type: "stream.ready"
  workspace_id: WorkspaceId
  projection_version: u32
  cursor: OpaqueStreamCursor
  max_frame_bytes: u32
}
```

The served `projection_types` are `conversation_presentation`, `task_presentation` and
`runtime_inventory`; all three are emitted by the local Operator and consumed by the
desktop (`presentation_operator.rs`, the runtime-inventory stream subscription, and the
client stream reducers).
Snapshot reads establish the current projection revision before stream deltas are applied.
Each update carries its source identity, projection revision, and cursor. The client
replaces an older item when the same `item_key` advances to a newer source revision; it
never orders items by network arrival time. The current desktop client opens one
Conversation presentation subscription or one Task presentation subscription per session
(a client-side limit; the wire schema allows up to 20 conversation IDs and 20 task IDs per
`Subscribe`). It emits a
fresh authorized snapshot after committed Workspace events, and per-item upserts are
emitted and merged by the client. Transient frame production is partial: the OpenCode
`TurnFramePublisher` produces bounded `TURN_DELTA` frames and the supervisor emits
`TURN_SETTLED` at CODE level, but these do not prove a live provider journey. `TURN_DELTA`
still lacks the `agent_session_id` required by the current Feature 001 task/API contract
(A-94), so full correlation is unresolved. `RICH_DRAFT` remains a target frame with no
producer in this build. Unsupported filters are rejected explicitly.

A Task stream snapshot uses the existing `TaskPresentationSnapshot` fields and adds the
decimal `origin_sequence` captured in the same SQLite read transaction as the Task,
current-plan Steps, and resolvable Artifact versions. The outer opaque cursor binds
Workspace, local origin Runtime, Task ID, projection version, and this durable source
frontier. `projection_revision` follows the nonzero origin sequence as a monotonic ordering
value; the opaque cursor remains the only resume token. Replay returns a new authorized
full Task snapshot, not raw DomainEvents or a partial update. One Task ID is supported per
subscription in the first local adapter, and cursor mismatch, future position, or a replay
gap requires a resync marker and replacement snapshot. The desktop Task panel consumes
these authenticated full-snapshot frames and atomically replaces its saved projection;
finite snapshot reads remain a fallback, while progress is still read separately. The
controller resumes only from the last accepted opaque cursor and fences frames to the
selected Workspace, Task, and stream session. Packaged reconnect behavior remains to be
qualified.

Live assistant text may be sent as bounded, transient frames:

```text
TurnDeltaFrame {
  type: "turn.delta"
  workspace_id: WorkspaceId      # required by the stream schema; the client rejects its absence
  conversation_id: ConversationId
  turn_id: ConversationTurnId
  retry_ordinal: u32             # pins the active ConversationTurn try
  sequence: u64                 # monotonic within (turn_id, retry_ordinal)
  text_delta: string            # coalesced UTF-8 text, never a model-token frame
}
```

These frames:

- are not domain events, replicated data, or a final ConversationMessage;
- are discarded from the durable projection if the turn fails before message commit;
- cannot contain authorization material, SecretStore bytes, native/provider handles, or
  hidden reasoning; normal output safety/redaction policy still applies;
- are reconciled against the committed message after turn settlement;
- are not replayed as new activity after reconnect or historical hydration.

Activity the native agent reports during a turn is sent as a separate bounded transient frame:

```text
TurnActivityFrame {
  type: "turn.activity"
  workspace_id, conversation_id, turn_id, retry_ordinal   # same correlation as turn.delta
  sequence: u32                 # 1..200, monotonic per (turn_id, retry_ordinal)
  kind: TOOL | FILE | PERMISSION | TODO | STEP | CONTEXT
  status: STARTED | SUCCEEDED | FAILED | ASKED | UPDATED | ENDED | REDUCED
  call_ref: string | null       # sanitized correlation word, never a native handle
  label: string | null          # sanitized tool name, or the todo count; never a path, argument or output
}
```

Each frame is published only after its REPORTED record is stored (`conversation_turn_activity_records`,
read back by `GET /v1/conversations/{id}/turns/{turn_id}/activity`), so activity reconstructs after
restart. It is an observation of what the agent said it did, never a LiteCowork Effect, receipt or
grant. Tool progress is not recorded. The todo list carries a count only; item text is not captured.

The Operator/API contract advertises a finite maximum frame size and applies backpressure;
agents are not streamed one model token per frame. The UI keeps a bounded partial buffer.
If a sequence gap cannot be replayed by the active adapter, it discards the partial buffer,
shows the in-progress line as “Assistant · reconnecting response” followed by “This
response did not finish and is not part of saved history.”, and waits for the committed
message or a supported replay; it never concatenates text across an unknown gap.

Turn presentation uses exactly three client states — `STREAMING` while the turn is active,
`RECONNECTING` after an unreplayable gap, and `INCOMPLETE` when the turn ends without a
committed response after partial output was shown. On a committed settlement the transient
entry is deleted rather than transitioned to a committed state; the durable message comes
from the projection. These are
rendering states, not new ConversationTurn or ConversationMessage statuses. Retry follows
the existing ConversationTurn retry lifecycle. A new retry ordinal starts a separate
sequence scope and a visibly separate incomplete segment; its text is never appended to
the prior failed partial response.

On reconnect, the Operator first obtains the current authorized Conversation/Task
projection and cursor, then subscribes from that cursor. If the cursor is expired or the
projection version is incompatible, it replaces local state before accepting later
deltas. A transient delta is ignored if its turn is settled or its sequence does not
advance. Duplicate/out-of-order delivery cannot duplicate text. The committed
ConversationMessage supersedes transient text and remains the durable record.

The durable event journal does not store per-token updates, renderer state, scroll
position, panel layout, hover/focus, or animation frames. Domain events drive durable state
and domain motion. Presentation frames are transport-level projection data.

## RichPresentation transport and publication

`ConversationMessage` is semantic truth. A `RichPresentation` is a separate immutable
read enhancement keyed to one committed Agent `ConversationMessage`; it is not embedded
in, or required to read, the message. The semantic answer is committed and exposed first.
Compilation may consume already validated turn output while streaming, but it must never
delay message persistence, turn settlement, or the first readable final response. The
compiler may publish a valid enhancement afterward. Failure, timeout, unsupported schema,
missing blob, or renderer failure leaves the semantic message complete and readable.

The rich aggregate has exactly one version-1 record per message:

```text
RichPresentation {
  presentation_id: PresentationId
  workspace_id: WorkspaceId
  conversation_id: ConversationId
  message_id: MessageId

  schema_version: u32
  renderer_contract_version: u32
  semantic_content_digest: Sha256Digest

  document_ref: BlobRef
  document_digest: Sha256Digest
  document_size_bytes: u64

  producer_agent_session_id?: AgentSessionId
  host_instruction_digest?: Sha256Digest
  host_skill_refs: HostSkillRef[]

  created_at: Timestamp
  version: 1
}
```

The document is canonical JSON using RFC 8785 JCS and a SHA-256 digest. It contains only
bounded typed blocks and references, never binary payloads or executable UI. Its
`semantic_content_digest` binds it to the exact message text projection defined in
`RICH-RESPONSE.md`. The publisher verifies Workspace, Conversation, message role, source
references, digest, size, and unique message binding in one StateStore transaction before
appending `rich.presentation.published.v1`. Message creation and RichPresentation
publication are separate aggregate commits/events: a renderer upgrade can arrive later
and never changes the Message identity or content. A prepared but unreferenced blob after
transaction failure is ordinary garbage-collection input.

`GET /v1/conversations/{conversationId}/presentation` returns an authorized bounded
`ConversationPresentationSnapshot`. The snapshot contains committed message summaries,
available RichPresentation refs, linked trusted projection refs, active-turn state, the
projection revision/cursor, and `origin_sequence`: the durable local event frontier read
in the same SQLite snapshot as the projection. `next_cursor` paginates semantic messages;
`stream_cursor` is an opaque cursor for the returned projection snapshot; `origin_sequence`
is the durable source frontier used to resume event delivery. They are separate values.
The response does not embed arbitrary presentation blobs.
`GET /v1/rich-presentations/{presentationId}` authorizes the exact Workspace/message link,
fetches the bounded document, and verifies its digest before returning it. The response
uses `no-store`; clients validate Workspace, Conversation, Message, schema version,
document size, digest, and every host-bound source reference before rendering.

Availability is explicit:

```text
RichPresentationAvailability =
    AVAILABLE
  | FETCHING
  | UNAVAILABLE
  | POLICY_OMITTED
  | UNSUPPORTED_VERSION
  | INTEGRITY_FAILED
```

For every state except `AVAILABLE`, the client renders the committed semantic message.
When the exact immutable document later becomes available, the client upgrades the same
message in place. Historical hydration, reconnect, and backup restore do not replay typing
or entrance animations. Missing RichPresentation data does not make a Conversation
unreadable or unrestorable.

### Durable versus transient frames

The existing `turn.delta` frame remains coalesced semantic text. Optional rich composition
uses `rich.draft` transport frames, never DomainEvents or projection events. Every draft is
bound to `(workspace_id, conversation_id, turn_id, retry_ordinal, agent_session_id,
draft_id)` with monotonically increasing sequence numbers. Frames are accepted only for
the currently active retry/session. Retry, settlement, cancellation, disconnect, and
resync fence old drafts. A draft can be discarded at any time without affecting the
message or turn.

The canonical Operator stream schema defines eight frame types:

```text
OperatorStreamFrame =
    STREAM_READY
  | PROJECTION
  | TURN_DELTA
  | TURN_SETTLED
  | TURN_ACTIVITY
  | TURN_PERMISSION
  | RICH_DRAFT
  | RESYNC_REQUIRED
```

The Conversation presentation stream type and reducer handle seven of these frames;
`TURN_PERMISSION` has its own exact-scope parser and reducer in the Conversation page.
Keep the permission path separate so pending native permission requests retain their
prompt-specific state and sequence checks.

`STREAM_READY`, `PROJECTION` and `RESYNC_REQUIRED` are produced by the local Operator.
The OpenCode `TurnFramePublisher` also produces bounded transient `TURN_DELTA` frames and
the supervisor emits `TURN_SETTLED`. These frames are CODE-level and do not prove a live
provider journey. `TURN_DELTA` still lacks the `agent_session_id` required by the current
Feature 001 task/API contract (A-94); resolve that owner mismatch before claiming full
correlation. `RICH_DRAFT` remains a target frame with no producer in this build.

`rich.draft` events are `DRAFT_STARTED`, `BLOCK_OPENED`, `TEXT_APPENDED`,
`BLOCK_REPLACED`, `BLOCK_CLOSED`, `DRAFT_FINALIZING`, `DRAFT_PUBLISHED`, or
`DRAFT_FAILED`. The client bounds them exactly: 32 open blocks, nesting depth 8, 512 KiB of
draft bytes, 1000 frames and 200 blocks per draft, and a 1 MiB frame cap matching the
schema's `max_frame_bytes`; the queue-byte bound is owned by the Operator, not the client,
and is not implemented there. The client validates and bounds drafts but does **not
display** them in this build — no component reads the draft state and no producer emits
the frames. Text fragments are coalesced. A closed block's parent/order
cannot change; corrections append a replacement block. A sequence gap is replayed only
from a bounded draft snapshot when supported. Otherwise the client drops the ephemeral
rich draft and continues with ordinary text/message handling. Slow rendering never blocks
AgentSession reads or turn settlement.

## Conversation snapshot and commit flow

```mermaid
sequenceDiagram
    participant A as Agent turn
    participant C as ConversationService
    participant P as RichPresentation compiler
    participant B as BlobStore
    participant S as StateStore/EventStore
    participant O as Operator

    A->>C: semantic response accumulated
    C->>S: commit ConversationMessage and message event
    S-->>O: committed message projection
    O->>O: render semantic response immediately
    opt optional rich intent or deterministic enhancement
        A->>P: bounded presentation intent + semantic/source bindings
        P->>P: compile, validate, enforce policy/limits
        P->>B: write canonical immutable document
        B-->>P: verified BlobRef and digest
        P->>S: commit RichPresentation + publication event
        S-->>O: presentation available
        O->>O: validate and upgrade same message in place
    end
```

ConversationTurn success is determined by its committed ConversationMessage and existing
turn lifecycle. Optional RichPresentation compilation is not a prerequisite for turn
completion and cannot change Task completion, Effect reconciliation, Verification, or
Artifact state.

## RendererRegistry

```text
RendererRegistry {
  resolve(kind, payload_version, host_capabilities) -> RendererOffer
  render(item, authorized_source_reader) -> View
  fallback(item) -> PlainTextOrDownloadView
}
```

Built-in renderer families:

| Item | Default presentation | Workbench behavior |
|---|---|---|
| TEXT / CITATION | Accessible rich text and source links | Open exact source revision |
| ACTIVITY / TASK_CARD | Plain-language summary and real status | Open Live Desk/Task detail |
| USER_REQUEST / APPROVAL | Dedicated typed card and exact action | Resolve through owning service only |
| ARTIFACT | Type-aware card with version and verification state | Open supported preview/editor; show bounded recent history and, for supported plain text only, prepare an explicitly confirmed restore draft that publishes as a new version |
| CODE / DIFF | Syntax-aware code and reviewable change | Open read-only or provider-owned editor |
| TABLE / CHART / IMAGE | TABLE renders bounded data; renderer-v2 CHART has CODE/UI as host-generated static SVG plus exact keyboard-toggle data table; IMAGE remains an explanatory placeholder | Chart presentation is not provider-reachable until production publication/ingress is wired; image renderer remains target |
| BROWSER / TERMINAL | Explicitly labeled placeholder text today (“Browser controls are available from the owning Task.”) | Acquire applicable control/read lease before interaction (target) |
| MCP_APP | Placeholder text today (“Interactive app content is unavailable in this renderer.”) | Use the separate MCP App security contract |

### Source-bound metric profile (renderer contract v2)

The desktop METRIC component is implemented in CODE/UI but is not provider-reachable until a
production publisher and ingress exist. Each metric binds one finite numeric cell from an exact
committed semantic table slice. The host derives the measure label from its source header and
row; the canonical `semantics` object requires bounded `unit` and `time_interval`, a closed
`scale` and closed `aggregation`. The exact semantic summary must ground those declarations and
the exact source labels. The UI displays the unchanged number and declarations; it does no unit
conversion, rescaling or aggregation. This guards against adding meaning in the presentation,
but does not fact-check provider-authored semantic claims or implement T20/T24 derived metrics.
Missing/contradictory context falls back to the complete semantic answer.

### Static chart target profile (renderer contract v2)

The renderer-v2 CHART component is implemented in desktop CODE/UI and exercised with focused
model/parser and rendered Chrome checks. The table-only post-settlement publisher is CODE; structured provider intent is not wired, so METRIC/CHART/SAFE_CALCULATOR are not provider-reachable. Its profile is a host-
rendered SVG for BAR, LINE and AREA bound to one exact committed semantic TABLE slice. The
document provides a zero-based category-column index and 1–6 unique numeric-series column
indexes; series labels come from source headers and row order is preserved. Categories are
non-empty strings, values are finite JSON numbers, and all indexes must be in-range and distinct.
Malformed chart geometry falls back to the same independently verified table; a source binding,
message or digest failure keeps the complete semantic answer. The chart and keyboard-accessible
table view use identical rows and values. No model SVG, script, CSS,
external URL, chart-library configuration or free-form axis expression is interpreted.
| ERROR | Safe message, source, recovery action | Open the owning domain's recovery flow |

Renderer selection uses declared item kind/version and Operator capabilities, not
untrusted MIME labels alone. An unsupported renderer produces an explicit fallback; it
does not drop the item or convert it to executable content. The registry is a static map
in this build: there is no user-facing renderer enable/disable setting, so “disabled after
refresh” is target behavior, not current behavior.

Rich-text, code, table, and image renderers treat payloads as untrusted. They do not execute
inline HTML/script, load remote assets implicitly, or navigate `javascript:`, `file:`, or
other disallowed schemes. External navigation follows the Operator's URL confirmation and
egress rules. Approval/UserRequest actions remain in LiteCowork's built-in typed controls;
a plugin renderer cannot substitute an action surface or resolve those records itself.

MCP Apps remain isolated iframe content under `NETWORK-SECURITY.md`, `SECURITY.md`, and
`CAPABILITY-INVOCATIONS.md`. They receive no host DOM, cookies, local storage, filesystem,
or native IPC. Any action returns through the authenticated capability protocol and
existing Trust/effect controls. The frame can request a display mode; the Operator decides
whether inline, panel, or fullscreen is allowed.

## Workbench and Artifact versions

The Workbench is a contextual shell, not a single editor implementation. It preserves the
selected Artifact ID, immutable ArtifactVersion, dirty state, source/provenance, and current
renderer across panel changes. Supported renderers may include documents, spreadsheets,
slides, PDFs, images, code/diffs, tables, browser/terminal environments, and MCP Apps.

Editing belongs to the qualified provider/renderer. Publication calls ArtifactStore with
the expected Artifact aggregate version and creates a new immutable ArtifactVersion and
ResourceRevision. A stale publication preserves the draft and requires explicit rebase or
merge. Closing a dirty view asks whether to keep editing, publish, or discard the local
draft; it never silently publishes or destroys a committed version.

Version history lists immutable versions, author/source, Task, verification state, and
creation time. Compare is offered only when the renderer can compare that content kind.
“Restore this version” republishes the selected prior content as a new current version
after the normal expected-version check; it never moves the current pointer backward or
deletes intervening versions.

Provider loss leaves committed Artifact versions readable wherever local content and a
qualified fallback renderer are available. The UI distinguishes preview unavailable,
content unavailable, and provider unavailable. It never implies that a missing renderer
means the Artifact was deleted.

Current desktop scope is narrower than the target above: the Workbench can edit and
restore only managed UTF-8 `text/plain` content up to 1 MiB. Restore uses the existing
user text-append operation to create a new immutable version after explicit confirmation
and publication; it does not support external content or other media types, and the
current append provenance has no dedicated restored-from relation. Managed Markdown and
committed semantic answers use a bounded preview-only renderer for headings, paragraphs,
quotes, nested ordered/unordered lists, GFM tables, horizontal rules, fenced code, inline
emphasis/code, and owner-confirmed HTTPS links. Unsupported syntax falls back to literal
text for that block while sibling blocks continue to render. Code is visible before
optional lazy syntax highlighting; highlighting returns React text/token nodes, never
HTML. A code-copy control writes only after a user click and reports clipboard denial
without claiming success. Raw HTML is never interpreted, remote images are never loaded,
and TEXT_SLICE uses the same renderer as the complete semantic answer. Parser and
highlighting limits are defined by Feature 016 T18 and its UI behavior contract. This is
not a full CommonMark renderer or an editor. Managed
text comparisons also offer a bounded literal line-diff display (400 lines per side,
160,000 line-pairs, and 16,384 characters per line). Larger inputs retain the existing
side-by-side renderer. This diff does not claim semantic change analysis and creates no
Artifact version or other durable state.

## Context-use presentation

Context assembly and authorization are defined in `CONTEXT.md`. The Operator may show a
compact “Context used” disclosure for a Conversation turn or Task planning/execution
projection. It lists only context actually resolved and attached, grouped into explicit
attachments, Workspace/Coworker instructions, selected ContextDocuments, and retrieved
provider sources. Each source opens its authorized exact revision when available.

The collapsed view uses human-readable source names and a short count/summary. Expanded
source details show scope, freshness, retrieval time, and any available exact revision or
digest; opaque identifiers are reserved for Inspector/copy-diagnostics. This keeps ordinary
use legible while preserving technical auditability.

The disclosure must not imply that all available Resources or all past Conversations were
read. It reports retrieval source, scope, revision/digest where available, and freshness
limitations. If a provider cannot identify a source, show that limitation. Revoked or
deleted context is not displayed as currently usable; historical provenance can remain in
the Task Inspector without restoring content. Context inspection is read-only; edits,
revocation, and deletion go through ResourceService.

## Failure and recovery behavior

| Condition | Presentation behavior |
|---|---|
| Projection cursor expired | Replace from a fresh snapshot; no historical animation |
| Late or duplicate delta | Ignore unless turn and monotonic sequence are current |
| Turn fails before message commit | Mark transient response incomplete/failed; do not present it as a saved answer |
| Source revision is stale/conflicted | Label it and open the revision-resolution flow |
| Renderer missing/disabled | Show a safe text/download fallback and exact limitation |
| Permission revoked after a view opened | Stop future reads/actions, clear protected live content, retain authorized provenance only |
| Artifact publication conflict | Preserve the dirty draft and offer compare/rebase; do not overwrite |
| MCP App unavailable/incompatible | Show its ordinary tool/resource result and compatibility explanation |
| Operator offline | Show last projection time and disable authority-requiring actions |

## Verification requirements

Presentation conformance covers stable ordering, reconnect/resync, stale source labels,
duplicate/reordered transient deltas, late terminal frames, renderer fallback,
authorization revocation, dirty Artifact conflicts, and MCP App denial. UI acceptance covers
keyboard-only navigation, screen reader labels/announcements, reduced motion, zoom/reflow,
long content, offline state, and one nontechnical plus one technical owner workflow. A
browser component test does not qualify the Tauri desktop shell or its OS integrations.

## Coworker chat/Workbench and rich results target

A Coworker conversation uses the identical ConversationMessage semantic truth and optional validated RichPresentation contract as ordinary sessions. Running Automations and child Tasks generate concise linked updates under the Coworker and distinct Run timelines; they must not inject whole native agent transcripts into chat history. The right Workbench opens exact committed ArtifactVersions, preserves unsaved edits across Coworker navigation, and shows honest fallback for unsupported editors/preview types. Optional rich blocks cannot implement permissions, approve a connection, start a responsibility, fake Work, store memory or replace authoritative Tasks. All add-connection and confirmation controls are host-owned and attached to real action endpoints only.


## Unified Workbench host contract — 2026-10-10

The right Workbench shell is the common host for exact ArtifactVersion/File previews, validated RichPresentation expansions, Browser/Computer control surfaces, eligible Terminal sessions, and sandboxed MCP Apps. Opening a Workbench surface is a user navigation decision, not proof that the associated capability was invoked. Background results remain inline until the user opens them.

The shell maintains bounded navigation history of exact object/provider refs and remembers layout separately from authorization. Reopen/restart re-resolves each ref and may fall back to Start, Locked, or Revoked. Surface providers cannot add global toolbar commands outside the host allowlist. Dirty editable Artifact state blocks destructive navigation with Save/Discard/Stay; Browser/Computer control uses actual lease epoch; Terminal shows real process identity/state; MCP Apps retain sandbox/origin constraints.


## Run-context card is host-bound presentation

The Automation/Task Continue experience may render a host-owned run-context card containing
committed Task status, trigger provenance, Artifact/Evidence refs and blockers. These fields
come from Core projections, not model-authored rich content.

The card is not a fabricated ConversationMessage and cannot contain invented historical
assistant turns. If rich presentation fails, the same run context remains available as
ordinary trusted host UI plus semantic conversation content.

## V1 detailed design integration — 2026-10-12

Renderer-type coverage, source event normalization, semantic answer authority, markdown/terminal/diff/native fallback and Workbench media constraints are expanded in RENDERING-CONFORMANCE-LLD.md. Native provider output unknown to the registry must remain accessible as bounded safe fallback; renderer failure cannot hide committed message, verify Task or authorize an Effect. Browser view only reports live when provider delivers a qualified actual interactive surface.

## Intelligent UI and image content contract

Do not use RichPresentation v1 as an executable UI container. The versioned declarative interaction target, generated-image reference policy, and evidence required for live chat rendering are defined in [Intelligent UI and Image Content](INTELLIGENT-UI-AND-IMAGE-CONTENT.md). Static presentation, image Artifacts, and isolated interactive apps remain separate output routes.

### Saved Views in Library — TARGET, owner direction recorded 2026-11-17

The owner selected Saved Views for V1 and directed a Feature 007 B-21 amendment. Feature 007 revision 1.1 proposes an ArtifactVersion-backed, non-executable snapshot of one eligible committed RichPresentation, with exact Conversation/message/presentation lineage and a semantic fallback. It preserves declared defaults unless the user explicitly opts to save compatible numeric inputs into immutable ArtifactVersion content. The component remains transient and non-submitting under B-40; values are not sent to an agent or included in events/receipts. Saved Views live as a filter/group inside Library, use explicit Save/Open/Update/Archive actions, and add no permanent navigation destination or second store. The detailed contract is [Feature 007 Saved View](../specs/007-professional-artifacts/contracts/saved-view.md).

This is TARGET only. A-84 records user-delegated implementation direction; cross-owner review, formal Feature 016 T01 acceptance, canonical API/schema promotion, handlers, projection, receipt recovery and packaged qualification remain open. The current source has no Saved View route or Library control; capability-based UI must remain unavailable until the owning path is served, reauthorized and recoverable. Implementation code alone does not establish qualification.


## Intelligent UI 2.0, bidirectional state & semantic voice amendment - 2026-11-29 (TARGET / PROPOSED; B-48)

Extends this owner per [`EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md`](EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md) (`DEC-10`, `CA-011`, `CA-021`); target design only, gated behind Wave W0 closure:

- **4 Rendering Routes & 7 Presentation Levels:** Route rendering cleanly across (1) automatic semantic rendering, (2) declarative `RichPresentation`, (3) MCP Apps (isolated renderer + mediated bridge), and (4) isolated generated applications (`InteractiveArtifactRuntime`), spanning Levels 1–7 from semantic text through persistent executable personal applications without granting arbitrary model JS desktop privileges.
- **Bidirectional Typed State (`InterfaceDocument`, `InteractionEvent`, `PresentationAction`):** Generated surfaces bind to canonical typed tool/resource results (`CA-011`) and emit host-validated `InteractionEvent`s (`surface_id`, `surface_revision`, `control_id`, `expected_state_revision`). Every `PresentationAction` (`LOCAL_STATE`, `DRAFT_PROPOSAL`, `AUTHORIZED_COMMAND`) traverses the exact same Trust/EffectHost boundary as a native agent tool call; trusted approval/runtime chrome is never spoofable.
- **Reverse Tool-to-Interface, `SemanticAnnotation` & `VoiceEvent` (`CA-021`):** Auto-generate direct forms/boards from installed MCP input schemas; resolve visual/chart/document annotations to typed resource references (`TextRange`, `DocumentRegion`, `UIElementReference`, `ChartDataReference`, `ImageRegion`); project surfaces across Desktop, Mobile, TUI, and Voice where `VoiceEvent` consumes only trusted semantic summaries (never raw tool output; never authoritative approval).

## Personal work review (2026-12-12)

Surface the active sources, waiting reason, next check and verified outputs. Preserve focus on review and expose sensitive payloads only inside authenticated views. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
