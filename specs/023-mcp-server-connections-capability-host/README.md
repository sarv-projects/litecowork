# Feature 023 — MCP Server Connections and Capability Host

**Lifecycle:** USER-DELEGATED TARGET / IN_REVIEW (2026-11-26); not ACCEPTED/LOCKED, IMPLEMENTED, SERVED or QUALIFIED.
**Owners:** Connections, Capability Fabric, Security/Trust, Agent Runtime, Workbench, Operator/API.
**V1 intent:** give users a local-first way to connect a user-selected MCP server, discover bounded tools/resources, use only explicitly authorized capabilities, and open a server-provided interactive view in the contextual Workbench.

This feature realizes the existing MCP-first connector direction in CONNECTORS-WORKFLOWS.md. It does not create another Connection aggregate, package manager, CapabilityInvocation state machine, agent transcript, or general UI schema. LiteSPM retains discovery and package lifecycle for packages it owns. A user may register an already available remote server or an already installed local executable; LiteCowork does not download or install arbitrary packages.

## Navigation

- [SPEC](SPEC.md): HLD, LLD, protocol, trust, UX, error and recovery contracts.
- [PLAN](PLAN.md): staged implementation and release gates.
- [TASKS](TASKS.md): exact implementation ownership, file scopes and evidence.
- [DATA-MODEL](DATA-MODEL.md): Connection-linked configuration and runtime-only observations.
- [RESEARCH](RESEARCH.md): pinned MCP versions, protocol facts and alternatives.
- [WIRING](WIRING.yaml): service ownership and cross-layer call paths.
- [API/events](contracts/api-events.md), [errors/recovery](contracts/errors-recovery.md), [UI behavior](contracts/ui-behavior.md).

## Dependencies

- Feature 006 owns the shared Connection, authentication and SecretStore lifecycle.
- Feature 013 remains the separately deferred LiteSPM package lifecycle; this feature does not bypass that deferral or install packages.
- Feature 008 owns the contextual Workbench object and computer/browser/terminal surfaces. Feature 008-T29 consumes the MCP Apps host/data contract here.
- Feature 011 owns authenticated desktop IPC, Runtime identity and shell preferences.
- Feature 016 owns semantic Conversation content and RichPresentation. MCP Apps remain a distinct Workbench object.
- Feature 001/002 own Conversation dispatch and AgentModule behavior. Native provider use is exposed only by exact module capability; unsupported providers remain unavailable.

## Current evidence

The checkout has two served MCP App frame/message routes and storage records for a bounded frame descriptor. They do not fetch a tool-linked ui:// resource, bind a frame to a real server Connection and tool Invocation, or mount an AppBridge Workbench view. The ACP client currently sends an empty mcpServers list and has no production dispatch caller. These are CODE/SERVED plumbing observations only; no generic MCP server connection or MCP App journey is integrated.
