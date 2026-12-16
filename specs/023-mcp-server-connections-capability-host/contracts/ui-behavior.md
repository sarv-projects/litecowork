# Feature 023 UI Behavior Contract

**Status:** USER-DELEGATED TARGET / IN_REVIEW; flows F146/F147 define the intended UX, but no Feature 023 UI journey is integrated or served.

## Entry points

- Settings → Connections, reachable from More → Customize → Connections.
- A capability detail may offer Connect or Repair Connection when its owning provider contract supports it.
- No new permanent sidebar route. Opening the connection screen does not start a transport.

## Connection list

Each row shows user name, local stdio or remote Streamable HTTP, owning Workspace, connection state, last successful protocol revision, last check time, and whether capability calls are Core-mediated or provider-reported. Secret values are never shown. Actions are Connect, Disconnect, Revoke, Edit configuration and Refresh capabilities, each enabled only from the owner projection's allowed actions.

Loading shows a skeleton with no success state. Empty offers Add server and explains package installation remains in LiteSPM. Denied and offline results preserve the user's configuration. Stale status offers Refresh without connecting. Revoked connections remain distinguishable from merely disconnected connections.

## Add server flow

Canonical user flow: [F146](../../../docs/FLOWS.md#f146--connect-and-use-a-user-selected-mcp-server).

1. Choose Remote server or Existing local server.
2. Remote form: HTTPS endpoint, optional auth recipe; show host and transport policy before Connect.
3. Local form: executable picker, exact argument rows, approved working directory, environment variable names and SecretStore references. Explain that LiteCowork will launch this executable; do not accept a shell command or download/install control.
4. Show a review card with the exact destination/executable, requested scopes, credential location, Workspace and local process policy.
5. Save creates a disconnected Connection. Connect is a separate explicit action. If validation fails, retain safe fields but never echo credential values.

## Capability detail

Search and paginate tool/resource descriptors. Each tool shows source server, exact name/version/digest, declared schema, Trust-derived action class, required grant and whether the action is mediated or reported. “Available to agent” is a separate explicit scope control and appears only when the exact AgentModule supports it. No tool catalog dump is inserted into conversation by default.

## MCP App Workbench object

Canonical user flow: [F147](../../../docs/FLOWS.md#f147--open-an-authorized-mcp-app-in-the-contextual-workbench).

After a real tool result references a valid App resource, show a compact contextual open affordance. On open, reauthorize Connection, grant, Runtime and source invocation; then create the isolated view. The pane header shows server/tool, source result, connection state and Close. An App may request inline/fullscreen only if the host and App both declare it. The view cannot auto-connect, execute a tool, open external URLs, change Workspace, alter host settings, or mutate the Conversation.

ui/message inserts a visible editable draft in the normal composer; the user presses Send. ui/update-model-context appears as a pending context proposal with a preview and Apply/Discard actions; it is not sent until the user explicitly applies it through the owning Conversation context flow. Unsupported methods render a specific unavailable notice.

## Keyboard, motion and accessibility

All connection actions are keyboard reachable and use visible focus. Do not introduce a new global shortcut until Feature 011's shortcut registry verifies it is unused; Command/Ctrl+Enter is reserved to the reviewed diff-batch surface, not a generic connection action. Respect reduced motion. App status is announced without streaming every frame event to a screen reader. A frame failure does not steal focus from the Conversation composer.

## Restart and teardown

On app restart, Connections may be listed from durable projections, but all transport sessions and App frames start closed. Restore requires a fresh owner read, exact current Runtime identity, and explicit Connect/Open. Closing the App view destroys its frame state; it does not disconnect the server unless the user separately requests Disconnect. Revoke/Workspace switch tears down dependent views and prevents stale interactions.

## D12-PROGRAMS (draft review)

Keep pending calls visible after cancel. Offer repair for missing activation and quarantine incompatible snapshots.

- Work / Run reviewed program via `start_task_program` returns `ProgramView`. On failure, review activation.
- Work / Inspect execution via `get_invocation_program` returns `ProgramView`. On failure, refresh invocation.
- Work / Cancel or resume via `control_invocation_program` returns `ProgramView`. On failure, reconcile pending calls.

Acceptance check - Stop between dispatch and acknowledgement. Restart twice and prove one effective write and no unapproved replay.
