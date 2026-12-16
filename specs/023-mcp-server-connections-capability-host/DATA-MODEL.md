# Feature 023 Data Model

**Status:** TARGET / IN_REVIEW. No migration is wired by this design.

## Identities and ownership

- Canonical identity is the existing Feature 006 ConnectionId, scoped to one Workspace.
- MCP transport configuration is a versioned one-to-one Connection profile. It has no separate Connected/Revoked state and cannot outlive the Connection.
- Secret material remains in OS SecretStore under opaque SecretRefs. The configuration stores references only.
- Server process/session identity is Runtime-incarnation-local. A restart creates a fresh transport and fresh observation; it does not reuse an old session handle.
- Tool/resource descriptors are observations bound to ConnectionId, profile revision, MCP Core revision, exact server identity and observation time. They are not grants.
- Tool use uses canonical CapabilityGrant, CapabilityInvocation and Effect records. No second invocation table or receipt state machine is introduced.
- MCP App frame records bind a resource view to source Connection, tool/resource, invocation, resource digest, Workspace, Runtime incarnation and host policy. Frame lifecycle never mutates Connection, CapabilityGrant, Invocation or Effect state.

## Versioned transport profile

The non-secret profile has a transport discriminator:

- Streamable HTTP: validated origin/endpoint, allowed redirect policy, auth recipe reference, server display hint and selected egress policy revision.
- stdio: absolute executable identity, structured argument vector, authorized working-directory reference, exact allowed environment names and SecretRef bindings. It has no shell string, environment values, credentials, package installer command or implicit home-directory access.

The profile is replaced through a versioned owner operation. Each change invalidates prior descriptor digests and active App frames. A request carrying a stale profile version is rejected before process or network effects.

## Ephemeral observations

Transport process handles, protocol session state, in-flight JSON-RPC IDs, observed server capabilities, tool schemas and resource lists are scoped to a Runtime incarnation. Persist only bounded owner-required descriptor digests and receipts. Never persist raw access tokens, private harness transcript, arbitrary App-local state or unbounded server responses.

## Lifecycles

- Connection lifecycle is Feature 006's existing state machine.
- Transport: DISCONNECTED → CONNECTING → READY; on failure DEGRADED/UNKNOWN; disconnect/revoke/restart invalidates the session. These are transport observations, not a parallel durable Connection state machine.
- Capability descriptor: OBSERVED → VALIDATED → EXPIRED/INVALIDATED; a changed digest requires re-review before invocation.
- Invocation and Effect lifecycles remain with their canonical owners, including AMBIGUOUS/UNKNOWN reconciliation.
- App frame: PROPOSED → VALIDATING → READY → ACTIVE → CLOSING → CLOSED, or FAILED/REVOKED. Frame lifecycle is ephemeral and bound to its source invocation.

## Migration

Migration v49 is a provisional reservation after current wired v40 (`v39`/`v40` wired 2026-12-06) and unwritten v41–v48 reservations (W0-19 shift). T01 must choose whether a dedicated one-to-one transport-profile table is required after Feature 006's wired Connection shape is settled. If required, v49 may store only non-secret profile fields, ConnectionId, profile revision, digest, timestamps and immutable audit metadata. If the existing Connection storage can own these fields without duplication, do not add a separate table. No migration is assigned or wired until T01 resolves the exact shape.

## D12-PROGRAMS (draft review)

Bind program digest and engine revision to one invocation. Journal position advances monotonically. Keep VM snapshots private and exclude them from ordinary backups. Retain receipts until reconciliation.

[Candidate records](../../docs/schemas/drafts/dec12/records.schema.json) - ProgramStart, ProgramLimits, ProgramControl, ProgramView. No migration number assigned.
