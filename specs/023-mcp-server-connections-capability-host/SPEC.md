# Feature 023 — MCP Server Connections and Capability Host

**Status:** IN_REVIEW.
**Decision provenance:** USER-DELEGATED TARGET (2026-11-26); formal package acceptance, cross-owner ratification, implementation and qualification are separate.
**Target:** local desktop V1, extending the connectors/capability surfaces without changing the local-first, chat-first, BYOA-first product boundary.
**Change control:** once formally accepted, material changes require a versioned amendment. This user-directed design does not itself become domain-owner approval.

## 1. Problem and outcome

Users need a safe, consistent way to connect MCP servers and use their tools or interactive tool views without depending on LiteSPM package installation or a hosted connector router. Today generic server connection, capability mediation, and tool-linked App rendering do not form an end-to-end product path. Existing frame/message routes are not a functioning MCP Apps host.

The outcome is a user-visible connection flow that registers an exact server configuration, establishes a versioned MCP connection, shows discovered capability descriptions, and admits each use through the existing Connection, CapabilityGrant, CapabilityInvocation, Trust and Effect owners. When a tool result declares a linked ui:// resource, LiteCowork may open that resource as a separate contextual Workbench object after the exact server, resource, host model, and permissions pass validation. The ordinary semantic tool response remains usable if any interactive layer is refused, unavailable, or fails.

## 2. Goals, non-goals and out-of-bounds

### Goals

- Support Streamable HTTP for remote servers and stdio for an exact already-installed local executable, subject to separate provider and OS qualification.
- Pin the MCP Core revision per connection. Support the current 2026-07-28 stateless revision and the supported handshake-era revisions through explicit compatibility negotiation; never silently downgrade to legacy HTTP+SSE.
- Keep MCP Apps revision 2026-01-26 independently pinned from MCP Core.
- Reuse Feature 006 Connection and OS SecretStore lifecycle. Keep connection state, credential lifecycle and revoke semantics in that owner.
- Reuse Capability Fabric discovery, exact grants, CapabilityInvocation, Trust, Effects, approval and ambiguity reconciliation. Do not let a direct AppBridge call bypass those owners.
- Bind every discovered descriptor and App resource to the authenticated Connection identity, server revision, tool/resource URI, invocation, Runtime incarnation, Workspace, and relevant Task/Conversation scope.
- Keep providers optional. Native agents remain owners of their auth, reasoning and native tools. Passing direct server configuration to a native harness is reported as unmediated unless a qualified relay proves otherwise.
- Provide an accessible connection-management and App-view experience without adding another permanent sidebar destination.

### Non-goals

- Installing, updating, adopting or removing an MCP server package; LiteSPM owns those package operations, and Feature 013 remains deferred.
- Treating ACP as a universal UI tree, permission system, subagent feed, or proof that an agent supports a given MCP feature.
- Writing or rewriting a native harness configuration silently.
- Loading provider HTML or JavaScript into the main LiteCowork React tree, or accepting a parallel RichPresentation schema.
- Claiming that an ordinary native tool call is a LiteCowork-mediated Effect. Direct native calls stay outside LiteCowork Trust unless a qualified interception path proves otherwise.
- Treating MCP Roots, server-declared annotations, a connection, a tool list, or an installed package as authorization.

## 3. High-level design and system boundaries

### Components and responsibilities

| Component | Responsibility | Must not own |
|---|---|---|
| Connection Manager UI | Configure a server, show transport/auth implications, connect/disconnect, inspect exact capabilities and revoke | Credentials, package installation, authorization state machines |
| Typed Tauri bridge and Operator | Authenticate local caller, validate request IDs and scope, call the owning service | MCP protocol parsing in the UI, policy decisions |
| Feature 006 ConnectionService | Canonical Connection identity/status, auth attempt, SecretRef lifecycle, disconnect/revoke | MCP tool schemas or App iframe state |
| MCP Transport Client | Versioned protocol exchange, bounded framing, session/cancellation and server observations | Trust grants, domain Effects, transcript ownership |
| Capability Broker | Search/describe selected tool schemas and admit invocation | Unbounded tool dumps or native provider credentials |
| CapabilityInvocation / Effect owners | Durable admission, idempotency, authorization, receipt, timeout/UNKNOWN reconciliation | Assuming a returned tool result proves a write committed |
| AgentModule adapter | Expose only exact, freshly declared provider capabilities; preserve native control descriptors | Guessing universal ACP support or mutating harness config |
| MCP App Host | Fetch exact ui:// resource, create isolated Workbench view, mediate bridge requests | Direct daemon access, chat DOM, secrets, filesystem or silent context injection |
| Feature 008 Workbench | Display/close the App object and surface status, consent and recovery | Starting a server or granting a capability when a tab opens |

### Runtime topology

The UI calls the authenticated Tauri command. The command talks to the local Operator; the Operator resolves Workspace and Runtime identity and calls ConnectionService or CapabilityBroker. The MCP client connects to the configured server using stdio or Streamable HTTP. Local child processes use an explicit executable, structured arguments, bounded environment, exact working directory policy, and a complete process-tree lifetime owner. Remote HTTP uses the existing egress/SSRF and TLS rules. Secret material is resolved only for the exact provider operation and never crosses the UI, agent prompt, public event or ordinary log.

For an App view, the host reads only the ui:// resource named by the tool's validated metadata from the same server connection. It creates a separate untrusted view context. Every App-originated tools/call or resources/read is sent back through the same Connection identity and capability owners. The UI iframe never receives a general Operator token or raw SecretRef.

### Data flow

1. User selects Customize → Connections, or follows a contextual Connect entry point.
2. UI collects an exact transport configuration; local command is structured and never shell-parsed. Secret entry uses a trusted no-store form.
3. Host validates endpoint, Workspace, transport, server identity, executable, egress and credential policy before a connection attempt.
4. ConnectionService commits the canonical Connection and SecretRefs. Connection starts disconnected until explicit Connect succeeds.
5. MCP negotiation records protocol revision, server identity and bounded capabilities. Schemas are validated and shown in a paginated/searchable list.
6. A model-visible capability is made available only under explicit per-Connection/per-Workspace grants and an exact AgentModule exposure path. A native direct call is marked REPORTED unless a qualified LiteCowork mediation path owns it.
7. A tool invocation is admitted and reconciled through CapabilityInvocation/Effect owners.
8. If its result links an App resource, the host validates the metadata and may open a contextual Workbench object. Any App action returns to the same server and authorization path.
9. Disconnect, revoke, Workspace switch, Runtime change, user Stop or failed recovery tears down transport/session/iframe state according to the owner contracts. A tab restore reauthorizes; it never reconnects or starts by itself.

### Trust boundaries

- A remote endpoint, server response, tool schema, resource URI, HTML resource, AppBridge message and provider event are untrusted input.
- Remote origins are validated on every redirect and DNS resolution; private, loopback, link-local and metadata destinations are denied except for explicit local-only policies. TLS verification is mandatory.
- Local stdio commands are user-selected executable identities, not arbitrary shell strings. Server packages are never fetched or installed by this feature. The process has no implicit access to home credentials or LiteCowork IPC.
- Tool arguments are bounded and schema-validated but remain untrusted. Trust classifies actual action semantics; a server's annotation cannot lower risk.
- AppBridge calls are bound to the exact iframe window, nonce, frame record, Connection, invocation and server. CSP declarations are requested limits, not grants.
- Native harnesses may still perform direct actions outside LiteCowork mediation. UI and records label those as provider-reported observations.

## 4. Low-level design and protocol contracts

### MCP Core transport

- Supported transport baseline: stdio and Streamable HTTP. Legacy HTTP+SSE is not a fallback path because the 2026-07-28 Core revision deprecates it; any later compatibility support needs a separately reviewed versioned adapter.
- The client pins the negotiated Core revision for each connection. The 2026-07-28 stateless request envelope and header rules are distinct from the earlier initialize-handshake era. Compatibility fallback is explicit, bounded, source-versioned, and never changes a connected server's policy silently.
- OAuth authorization is for HTTP-based transports. stdio server credentials use only explicitly configured OS SecretStore references injected into the server process environment; no HTTP OAuth challenge is invented for stdio.
- Server-initiated requests and extensions are accepted only when the selected revision and client capability explicitly allow them. MCP Roots are not used as an access boundary; current protocol guidance deprecates them and they were never authorization.
- JSON-RPC message size, nesting, batch count, tool count, schema depth, resource bytes, redirects, timeout, concurrent calls and server process count have explicit hard limits in the transport owner. Invalid/deep JSON fails closed without panicking.

### Configuration and compatibility

- A saved profile contains a transport kind, bounded non-secret configuration, profile revision and digest. Credentials are represented only by owner-issued SecretRefs; values are requested just in time by the approved connection owner.
- Remote HTTP is HTTPS-only, follows the shared NETWORK-SECURITY policy and exposes the normalized destination and auth owner before connection. Local stdio configuration is an executable identity plus structured arguments and an explicit working-directory reference; there is no shell command field.
- A user must explicitly Connect or Launch after saving configuration. Reading, opening or restoring a Connection/App page does not start a process, authenticate, refresh a server, or invoke a tool.
- Core and MCP Apps revisions are negotiated and pinned independently. An unsupported revision, missing optional extension, stale profile, or changed executable identity remains unavailable until a user-reviewed repair or compatible adapter exists. No silent downgrade or cross-connection failover is allowed.

### Connection configuration

The canonical Connection remains the single connection identity and lifecycle. MCP-specific non-secret transport configuration is stored as a versioned one-to-one profile attached to that Connection; the profile has no independent Connected/Revoked state. Remote profiles contain a validated HTTPS endpoint and explicit auth recipe. Local profiles contain an absolute executable path, argument vector, approved environment references, and an allowed working-directory reference. They do not contain a shell string, environment values, raw tokens, or package-install instructions.

### Tool discovery and dispatch

Capability discovery returns a bounded page and permits search/description before invocation. The selected capability schema is canonicalized and digest-bound. Each invocation has an idempotency key, exact connection/profile version, agent/session or user actor, Workspace, requested inputs, authorization decision and durable receipt. After a timeout or connection loss, state is UNKNOWN until exact provider reconciliation; no blind replay of a consequential tool call.

The user must choose which tools are available to a Conversation or Coworker. Tool exposure is distinct from a grant to invoke it. ACP session setup may carry an MCP server list, but a module must declare and qualify that exact capability. If a provider uses the server directly, the action is not a LiteCowork Effect unless a reviewed relay routes it through Core. The daemon may expose a narrow local relay only after its session-bound IPC identity, cancellation, request bounds and sandbox behavior are proven; no broad daemon endpoint or reusable bearer token is passed to an agent.

### MCP Apps and AppBridge

- An App is associated only when a successfully observed tool includes the supported ui.resourceUri metadata and the exact linked ui:// resource is read from that same server.
- The host pins resource bytes/digest and source Connection; the digest is provenance, not a publisher signature. Changed bytes require visible review and a fresh view instance.
- Advertise only AppBridge methods actually implemented. The accepted protocol is versioned separately from MCP Core. App-only tool calls remain on the same server; cross-server calls are denied.
- ui/message creates visible editable composer text only; it never submits. ui/update-model-context is staged as a visible pending context proposal and is not silently injected into a future turn. Unsupported display modes are declined.
- The view is hosted outside the privileged React tree. Use the official desktop/native host path only after Tauri WebView security tests; use the official distinct-origin sandbox proxy path only for a web host. Never infer one platform's behavior from another.
- Bind messages to event.source === iframe.contentWindow, the frame nonce, expected JSON-RPC state, exact frame/Connection/session and strict message schemas. With an opaque iframe origin, origin alone is insufficient. Never weaken to wildcard acceptance from arbitrary windows.
- Default deny network, nested frames, forms, popups, downloads, clipboard, camera, microphone, geolocation, top navigation and storage. Any supported capability is a separate user-visible permission and CSP decision. Teardown on close/revoke/Workspace switch/Runtime change.
- On host failure, keep semantic Conversation content and tool result visible; show the App unavailable reason and allow retry only when owner state permits it.

### Security and trust boundaries

- The selected executable, remote server, protocol response, tool schema, resource URI/content, provider event and AppBridge message are untrusted input.
- Transport admission validates endpoint/executable identity, Workspace ownership, profile version, Runtime incarnation, egress policy and process isolation before external access.
- Schema validity, MCP annotations, Roots, successful launch and App display never confer capability authority. Trust and Effect authority is applied only when a call is actually mediated by LiteCowork.
- The main chat WebView never evaluates server HTML or generated JavaScript. The separate App host is denied privileged Tauri commands, direct Operator credentials, host DOM, parent storage, host cookies, filesystem access and unapproved network destinations.
- Credentials and native handles never enter UI state, model context, agent transcripts, public events, support bundles or ordinary logs.

## 5. UI/UX contract summary

No permanent sidebar destination is added. Connections live under More → Customize and existing Settings deep links; the exact entry is also available from an agent or capability detail. Connection rows show server name, local/remote transport, Workspace, auth owner, connection state, last verified protocol revision and whether tool use is mediated or provider-reported. Each action has loading, empty, stale, denied, offline, revoking, and recovery states. Secrets are never echoed.

The right Workbench opens the exact App object only after a real successful linked tool result, user consent where required, and successful reauthorization. It shows a compact server/tool/source header, current connection state and close/stop controls. The pane does not become a new content mode; users can continue the same chat, expand the object, or close it. Opening, selecting, restoring or expanding a tab never reconnects a server or replays a tool call.

## 6. State transitions, errors and recovery

Connection lifecycle remains the Feature 006 state machine. MCP transport observations are transient per Runtime incarnation and are reconciled into the existing Connection status contract. App frame lifecycle is separate and cannot set Connection or invocation state. Unknown transport or frame state is not success. Detailed states and owner actions are in contracts/errors-recovery.md.

## 7. Privacy and retention

Persist only user-selected non-secret configuration, Connection identity/status, exact descriptor digests and owner receipts. Tool arguments/results follow CapabilityInvocation retention and sensitivity rules. Never log secrets, cookies, raw auth bodies, arbitrary App HTML, raw unbounded tool schemas, native transcripts, or App state snapshots. MCP App view state is ephemeral unless a future owner contract explicitly adds a versioned, user-consented Artifact path.

## 8. EARS acceptance

- AC-001 WHEN the user registers a remote MCP server, THE SYSTEM SHALL validate the exact endpoint and egress policy before network access and SHALL create only the canonical Connection/profile records.
- AC-002 WHEN the user registers a local server, THE SYSTEM SHALL show the exact executable, arguments, environment references and working-directory scope before launch; it SHALL NOT parse a shell command or install a package.
- AC-003 WHEN connection succeeds, THE SYSTEM SHALL display the exact negotiated Core revision and bounded tool/resource catalog; invalid schemas, unsupported revisions and stale descriptors fail closed.
- AC-004 WHEN an MCP tool is invoked through LiteCowork, THE SYSTEM SHALL use CapabilityBroker and the canonical CapabilityInvocation/Effect authorization and reconciliation path.
- AC-005 IF an agent uses a direct native MCP server path without a qualified LiteCowork relay, THEN THE SYSTEM SHALL label the event provider-reported and SHALL NOT claim a LiteCowork Effect or Trust enforcement.
- AC-006 WHEN an App tool result links a ui:// resource, THE SYSTEM SHALL fetch the exact resource from the same server, bind it to its source invocation and show it only in the approved isolated Workbench host.
- AC-007 IF an App requests an unsupported method, server, resource, permission, display mode or cross-connection operation, THEN THE SYSTEM SHALL deny it, retain semantic content and report the specific unavailable capability.
- AC-008 WHEN an App sends ui/message or ui/update-model-context, THE SYSTEM SHALL create a visible draft or pending context proposal respectively; it SHALL NOT submit or silently inject either.
- AC-009 WHEN the user disconnects/revokes, changes Workspace, or the Runtime incarnation changes, THE SYSTEM SHALL stop transport, invalidate grants/leases as owned, tear down App frames, and prevent stale actions from settling.
- AC-010 WHEN dispatch is ambiguous, the host restarts, or a frame is replayed, THE SYSTEM SHALL return the exact stored receipt or reconcile the exact owner state; it SHALL NOT blindly repeat consequential work.
- AC-011 WHEN an App, transport or provider is unsupported, the semantic tool answer remains available and the UI explains the disabled surface without implying success.
- AC-012 Each release row SHALL pass packaged Windows and Linux denial, timeout, duplicate replay, cancellation, reconnect, restart, egress, local-process and hostile-frame checks before this feature is QUALIFIED.

## 9. Executable acceptance command

The command below checks the feature package and current canonical route inventory. It is structural evidence only; it does not establish a live MCP connection, packaged App isolation, integration or release qualification.

```bash
python .specify/scripts/validate_feature_package.py
python scripts/audit_v1_contracts.py --strict
```

## 10. Assumptions

- The user is operating a local desktop LiteCowork instance and explicitly chooses each Connection, transport and capability scope.
- The Connection owner can represent a server profile without making an MCP-specific parallel Connection lifecycle.
- The host may expose semantic tool results even when MCP Apps are disabled or unsupported.
- A provider that cannot prove exact permission, dispatch, cancellation or recovery behavior remains unavailable for that operation; it is not silently substituted with another protocol route.

## 11. Requirement traceability

| Acceptance | Owning task | User-visible surface / contract |
|---|---|---|
| AC-001–AC-002 | 023-T02 | F146; Connection Manager Add/Review/Connect |
| AC-003 | 023-T03 | F146; negotiated version and bounded capability list |
| AC-004 | 023-T04 | Capability detail; canonical invocation/Effect receipt |
| AC-005 | 023-T05 | Agent capability exposure and provenance label |
| AC-006 | 023-T06, 008-T29 | F147; authorized contextual Workbench App host |
| AC-007 | 023-T06, 008-T29 | F147; unsupported bridge operations are denied with semantic result retained |
| AC-008 | 023-T06, 008-T29 | F147; isolated App frame and no host-secret exposure |
| AC-009 | 023-T02, 023-T06 | Disconnect/revoke, Workspace switch and Runtime recovery |
| AC-010 | 023-T04, 023-T06, 023-T08 | Exact replay, ambiguous dispatch and packaged restart journey |
| AC-011 | 023-T07 | Connection and App unavailable states with retained semantic result |
| AC-012 | 023-T08–023-T09 | Windows/Linux packaged evidence and package verification |

## 12. Open design items

The target choices are delegated but remain subject to formal owner review: exact Rust MCP client library/source pin; durable transport-profile schema and migration v49; local-process isolation profile and Windows/Linux support rows; whether any ACP AgentModule can safely receive the LiteCowork relay; the exact Tauri WebView frame isolation strategy; and which AppBridge methods are shipped first. Unsupported items stay unavailable until their decision and evidence are complete.


## December 12 review — proposed checks

Test lifecycle, tool name collisions, revoked activation, isolated rendering and asynchronous recovery. Keep VM experiments separate from accepted gateway names.

[Review checklist](../../docs/UPGRADE-CROSSWALK-2026-12.md) — M02, M03, M04, M05, M06, M09, M10, M11, UI03.

## D12-PROGRAMS (draft review)

See [data ownership](DATA-MODEL.md), [plan](PLAN.md), [control and recovery](contracts/ui-behavior.md) and [candidate wiring](WIRING.yaml).

- [ ] Stop between dispatch and acknowledgement. Restart twice and prove one effective write and no unapproved replay.
