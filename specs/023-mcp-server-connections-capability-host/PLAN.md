# Feature 023 Implementation Plan

**Goal:** let users connect an exact MCP server, safely use explicitly authorized capabilities, and optionally view a tool-linked MCP App in the right Workbench.
**Architecture:** reuse the canonical Connection and CapabilityInvocation owners; add a versioned MCP transport/profile adapter and isolated MCP Apps host. Direct native calls remain provider-reported unless a qualified relay mediates them.
**Spec:** [SPEC.md](SPEC.md)
**Lifecycle:** USER-DELEGATED TARGET / IN_REVIEW; implementation order only, not package acceptance.

## Global constraints

- LiteSPM owns package install/update/adopt/remove; this feature never downloads an arbitrary MCP server.
- Connection, SecretRef, Trust, CapabilityGrant, CapabilityInvocation and Effect state have one canonical owner each.
- MCP Core 2026-07-28 and supported handshake-era revisions are pinned per connection; MCP Apps 2026-01-26 is pinned independently.
- Use stdio and Streamable HTTP only; no silent transport downgrade.
- Never treat ACP compatibility, tool annotations, MCP Roots, or a UI tab as authority.
- Main chat renders semantic content only; untrusted App content is isolated and AppBridge calls return to the host for authorization.
- Tests establish CODE. Real server, packaged desktop and exact OS/provider evidence are required for INTEGRATED and QUALIFIED.

## Phases and dependencies

1. **Contract alignment (023-T01):** reconcile Connection, Capability Fabric and AppBridge contracts; promote canonical OpenAPI/schema/error/UI behavior and reserve migration v49 only after the exact persistence shape is reviewed. No source route is claimed.
2. **Transport and registration (023-T02/T03):** implement remote endpoint validation, local executable configuration, ConnectionService integration, protocol revision handling and bounded framing. The user can inspect configuration before any connection is launched.
3. **Discovery and invocation (023-T04):** expose paginated capabilities; route calls through CapabilityBroker, CapabilityInvocation, Trust and Effect; implement exact replay/UNKNOWN reconciliation.
4. **Agent exposure (023-T05):** only after Feature 001-T33 and Feature 002-T20 exist. Test each AgentModule independently; preserve native controls and mark unmediated direct calls REPORTED.
5. **App host (023-T06, Feature 008-T29):** implement App resource association, narrow AppBridge, isolated Workbench object and semantic fallback. No route presence alone enables the surface.
6. **User journey and release evidence (023-T07/T08):** Settings/Customize connection management, denial/recovery tests, Windows/Linux packaged journeys, hostile-server and hostile-frame review.
7. **Package verification (023-T09):** close every feature task and evidence item; package verification is not a substitute for release-row USER qualification.

## Critical ordering

Feature 006 ConnectionService and SecretStore contract → 023 transport/profile → CapabilityBroker/Invocation → exact AgentModule exposure → 008 Workbench host → packaged Windows/Linux E2E. Feature 013 LiteSPM remains independent; it is not a prerequisite for user-supplied remote connections or already-installed local executables, and this plan does not bypass its deferred package lifecycle.

## D12-PROGRAMS (draft review)

Dependencies - 005, 011, 015. Commit admission, invocation and dispatch intent together. Route resume through invocation control only. Check activation, ABI, posture and grant before acquiring the next generation.

Before rollout verify the [draft integration checks](../../docs/schemas/drafts/dec12/README.md), then exercise the UI acceptance case on a packaged build. On rollback prevent new admissions, reconcile pending receipts and preserve committed results. No owner approval or status change.

## Cross-feature qualification review

Map this package to the [personal work journeys](../../docs/PERSONAL-WORK.md) and [execution tests](../../docs/PERSONAL-WORK-LLD.md) before promotion. These proposals do not change package approval or qualification.
