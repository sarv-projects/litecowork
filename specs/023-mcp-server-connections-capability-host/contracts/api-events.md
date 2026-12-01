# Feature 023 API and Event Contract

**Status:** target contract summary; canonical OpenAPI/schema promotion is owned by 023-T01. No routes below are claimed as served by this feature.

## API operations

All paths are beneath the authenticated local Operator API. Every mutating command uses Idempotency-Key, exact Workspace binding and version preconditions where the owner contract requires them.

| Operation | Request | Result | Owner and boundary |
|---|---|---|---|
| POST /v1/connections | typed Connection registration with either validated Streamable HTTP profile or exact stdio executable profile; no credential bytes | Connection receipt in DISCONNECTED state | Feature 006 ConnectionService; does not connect or launch |
| GET /v1/connections?type=MCP_SERVER | bounded cursor and status filter | redacted Connection page with transport and freshness | Feature 006 projection extended by Feature 023 |
| GET /v1/connections/{connectionId} | opaque Connection ID | redacted Connection and profile revision | Feature 006 |
| POST /v1/connections/{connectionId}/connect | exact Connection version and request ID | connection/transport observation receipt | ConnectionService + MCP transport owner |
| POST /v1/connections/{connectionId}/disconnect | exact version and request ID | disconnect receipt after transport teardown | Feature 006/Runtime owner |
| POST /v1/connections/{connectionId}/revoke | exact version, request ID and explicit user intent | revocation receipt; SecretRefs invalidated by owner | Feature 006 |
| GET /v1/connections/{connectionId}/mcp/capabilities?cursor=&limit= | bounded query, kind and cursor | page of exact observed tool/resource descriptors and digest | Capability Broker; descriptors are not grants |
| POST /v1/connections/{connectionId}/mcp/capabilities/refresh | exact profile version and request ID | refreshed descriptor observation | MCP client; no invocation |
| Existing CapabilityInvocation dispatch | exact capability ref, scope, input and idempotency key | canonical invocation/effect receipt | Existing Capability Fabric/Invocation route; no parallel execute route |
| Existing /v1/mcp-apps/frames and /messages | canonical frame/resource/invocation binding and normalized AppBridge envelope | frame descriptor or normalized host request | Current routes are partial CODE/SERVED plumbing; T01/T06 must align their schema and implementation before App support |

The current OpenAPI already contains GET /connections and GET by ID, plus partial MCP App frame/message routes. New operations remain target-only until the generated route inventory and mounted source agree.

## API validation

- Connection IDs, Workspace scope, Runtime incarnation, profile version and App frame identity are host-derived or checked against the authenticated owner projection.
- stdio executable, structured arguments, environment-name allowlist and working-directory scope are bounded; shell syntax is never accepted.
- HTTP endpoint parsing rejects credentials in URLs, non-HTTPS remote origins, unsafe redirects and prohibited address ranges under NETWORK-SECURITY.md.
- Tool schemas, App metadata, resources and bridge messages are validated against versioned strict schemas and byte/count/depth limits.
- App-only tool calls are constrained to the same Connection. No call may select an arbitrary server or URL.

## Events

Reuse canonical Connection lifecycle and CapabilityInvocation/Effect events. A transport observation may include opaque Connection ID, profile revision, protocol version, observed status and descriptor digest; it excludes endpoint credentials, tokens, raw arguments, raw App HTML and native handles. Any new event name must be added to docs/SCHEMAS.md and domain-event.schema.json in 023-T01. A frame open/close is not an invocation or Effect.

## Agent exposure contract

An AgentModule may receive selected server configuration only if its exact AgentControlDescriptor and conformance record declare the path. ACP session setup may carry MCP configuration but does not imply Trust mediation. A Core-owned relay is the only proposed path that could turn an agent tool request into a LiteCowork CapabilityInvocation; it must be session-bound, least-privilege and unable to reach general daemon IPC. Without that proof, display the operation as provider-reported and outside LiteCowork Effect guarantees.
