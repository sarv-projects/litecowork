# Feature 023 Tasks

**Package status:** USER-DELEGATED TARGET / IN_REVIEW. The user directed internal design decisions and implementation, but the package is not ACCEPTED/LOCKED and no task is VERIFIED.

## 023-T01 — Promote the MCP Connection and App host contracts

- **Status:** USER-DELEGATED TARGET / IN_REVIEW; NOT STARTED.
- **Depends on:** NONE.
- **Cross-package prerequisites:** Feature 006 Connection contract; Feature 011 authenticated IPC; Feature 016 semantic fallback. Feature 008-T29 consumes the contract promoted here and is not a prerequisite, avoiding a cross-package cycle.
- **Owner:** Connections, Capability Fabric, Security, Workbench, Operator/API.
- **Allowed paths:** this complete Feature 023 package; docs/CONNECTORS-WORKFLOWS.md; docs/CAPABILITY-FABRIC.md; docs/CAPABILITY-INVOCATIONS.md; docs/NETWORK-SECURITY.md; docs/CONTRADICTION-AND-ALIGNMENT-REGISTER.md; docs/LITECOWORK-BUILD-TASKS.md; docs/IMPLEMENTATION-MASTER-PLAN.md; docs/V1-PRODUCT-RELEASE-CONTRACT.md; docs/V1-FEATURE-SDD-REGISTER.md; docs/SPEC-TASK-TRACEABILITY.md; docs/FEATURE-AND-UI-CONTRACT-COVERAGE.md; docs/schemas/operator-api.openapi.yaml; docs/schemas/domain-event.schema.json; docs/schemas/error-codes.schema.json; docs/schemas/sqlite-v49.sql only after the storage shape is agreed; CURRENT-RUN.md.
- **Contract:** SPEC §§3–4, 8–11; Feature 006 Connection; docs/CONNECTORS-WORKFLOWS.md; docs/CAPABILITY-FABRIC.md; docs/CAPABILITY-INVOCATIONS.md; A-127/A-128.
- **Change intent:** define MCP transport profile as an extension of the existing Connection identity; choose the exact client implementation/source pin; define API/event/error schemas; reserve v49 only for the non-secret profile fields needed by an MCP Connection. Do not add a second Connection lifecycle or package inventory.
- **Acceptance:** one normative Connection and Invocation owner; target OpenAPI operations and UI actions have no parallel path; current code/SERVED evidence is distinguished from target behavior; cross-owner assumptions and formal-review gates are listed.
- **Command:** `python .specify/scripts/validate_feature_package.py` and `python scripts/audit_v1_contracts.py --strict`.
- **Evidence:** owner-contract and schema validators plus a route inventory showing target-only operations until mounted.
- **Stop:** if the design requires duplicated Connection or CapabilityInvocation state, retain the existing owner and rework the profile rather than creating a competing aggregate.

## 023-T02 — Register, connect, disconnect and revoke an MCP server

- **Status:** NOT STARTED; after T01 contract promotion.
- **Depends on:** T01.
- **Cross-package prerequisites:** Feature 006 ConnectionService/SecretStore; Feature 011 Operator identity; Network Security.
- **Owner:** Connections, Security, Runtime, Operator/API.
- **Allowed paths:** apps/litecoworkd/src; crates/domain-connections/; crates/storage-core/src; crates/storage-sqlite/src; docs/schemas/sqlite-v49.sql; adjacent focused tests; docs/CONNECTORS-WORKFLOWS.md; docs/NETWORK-SECURITY.md; this package; CURRENT-RUN.md.
- **Contract:** SPEC §§3–8; Feature 006 Connection/SecretStore; docs/NETWORK-SECURITY.md; AC-001, AC-002, AC-009.
- **Change intent:** implement remote Streamable HTTP and local stdio registration using typed configuration; validate the destination/executable and show it before network/process start; reuse Connection lifecycle and exact SecretRefs; make disconnect/revoke invalidate runtime observations and active App frames.
- **Acceptance:** no shell parsing, package installation, secret echo, untrusted redirect, private-IP bypass, hidden process launch or stale Runtime ownership; exact idempotency and version checks; denied requests create no partial Connection.
- **Command:** focused ConnectionService, SSRF, local-process denial and disconnect/revoke recovery tests.
- **Evidence:** focused storage/service tests, SSRF and local-process negative tests, and recovery/cleanup injection.
- **Stop:** if the exact OS process/network policy cannot be enforced, the transport remains unavailable for that release row.

## 023-T03 — Implement versioned MCP client transports

- **Status:** NOT STARTED; after T02.
- **Depends on:** T01-T02.
- **Cross-package prerequisites:** pinned MCP Core source and compatibility matrix.
- **Owner:** Capability Fabric, Agent Runtime, Security.
- **Allowed paths:** apps/litecoworkd/src/capabilities/; crates/; Cargo manifests/lockfile; focused transport tests; Feature 023 package; docs/schemas only through T01 promotion.
- **Contract:** SPEC §§4, 6, 8; docs/NETWORK-SECURITY.md; AC-003.
- **Change intent:** implement bounded stdio and Streamable HTTP clients, protocol revision detection/pinning, cancellation, server identity and tool/resource observation. Use the selected maintained Rust implementation only after source/licensing review; never claim an SDK or revision that is not present in the lockfile.
- **Acceptance:** current stateless and supported handshake-era requests are correctly separated; no legacy HTTP+SSE auto-downgrade; malformed/deep/oversized messages fail closed without panic; no server response can change local authorization.
- **Command:** pinned protocol fixtures plus focused stdio/Streamable HTTP transport tests.
- **Evidence:** protocol fixtures from pinned schemas, transport denial, timeout, cancellation and reconnect tests.
- **Stop:** unsupported revision/feature is surfaced as unavailable, never guessed.

## 023-T04 — Discover and mediate MCP tools/resources

- **Status:** NOT STARTED; after T03.
- **Depends on:** T02-T03.
- **Cross-package prerequisites:** CapabilityBroker and CapabilityInvocation/Effect owners; Feature 005 authorization boundary when a Task is the actor.
- **Owner:** Capability Fabric, Trust, Invocation/Effect, Storage.
- **Allowed paths:** apps/litecoworkd/src; crates/domain-invocations/; crates/domain-effects/; crates/storage-core/src; crates/storage-sqlite/src; docs/schemas through T01; Feature 023 package; adjacent tests; CURRENT-RUN.md.
- **Contract:** SPEC §§3–8; docs/CAPABILITY-FABRIC.md; docs/CAPABILITY-INVOCATIONS.md; AC-004, AC-010.
- **Change intent:** validate tool/resource declarations, provide bounded search and exact selected schemas, bind each use to the Connection and Grant, and dispatch only through existing invocation/Effect paths. Resolve timeout and duplicate replay against exact receipts.
- **Acceptance:** tool annotations never reduce Trust classification; resources remain same-server and size bounded; exact replay returns the original receipt; timeout is UNKNOWN until reconciliation; revoked/changed descriptors cannot dispatch.
- **Command:** focused schema, authorization, duplicate replay, ambiguous dispatch and recovery tests.
- **Evidence:** adversarial schema/SSRF/authorization, duplicate, timeout-after-dispatch, revocation race and restart tests.
- **Stop:** do not expose a tool when its action cannot be classified or its actual call cannot follow the correct authority path.

## 023-T05 — Expose selected MCP capabilities through qualified AgentModules

- **Status:** NOT STARTED; after 001-T33 and 002-T20.
- **Depends on:** T04.
- **Cross-package prerequisites:** Feature 001-T33; Feature 002-T20; exact AgentControlDescriptor and per-module conformance.
- **Owner:** Agent Runtime, Capability Fabric, Security.
- **Allowed paths:** apps/litecoworkd/src/agents/; apps/litecoworkd/src/capabilities/; crates/agent-runtime/; focused adapter tests; Feature 001/002 task-owned files only when their allowed paths explicitly include them; Feature 023 package; CURRENT-RUN.md.
- **Contract:** SPEC §§3–8; Feature 001-T33; Feature 002-T20; A-127/A-128; AC-005.
- **Change intent:** pass only selected servers/capabilities through an explicitly qualified AgentModule route. A provider's native direct call is REPORTED unless a LiteCowork relay is proven to own and authorize every invocation. Never rewrite native config or infer availability from ACP.
- **Acceptance:** exact module descriptor is preserved; unsupported permission/continuation/concurrency/cancel behavior stays unavailable; relay IPC is scoped to one Runtime incarnation/session and cannot reach general Operator commands; credentials do not enter agent messages.
- **Command:** per-module adapter conformance and hostile sibling/process tests.
- **Evidence:** per-module conformance matrix, hostile sibling/process tests, cancellation and duplicate replay.
- **Stop:** if the relay cannot be isolated from the agent's general process authority, do not claim mediated dispatch; keep the provider-reported path distinct.

## 023-T06 — Implement the MCP Apps AppBridge data plane

- **Status:** NOT STARTED; Feature 008 owns the visible Workbench object in T29.
- **Depends on:** T03-T04.
- **Cross-package prerequisites:** Feature 011 Runtime incarnation/authenticated IPC; MCP Apps revision pin. Feature 008-T29 consumes this AppBridge contract and depends on the data plane; the data plane does not depend on the Workbench view.
- **Owner:** MCP Capability Host, Workbench, Security, Runtime.
- **Allowed paths:** apps/litecoworkd/src/skill_operator.rs and capability modules; crates/storage-core/src/skill.rs; crates/storage-sqlite/src/; apps/litecowork-ui/src/workbench/ only under Feature 008-T29; focused tests; Feature 023/008 packages; docs/CAPABILITY-INVOCATIONS.md; CURRENT-RUN.md.
- **Contract:** SPEC §§3–8; Feature 008-T29; pinned MCP Apps 2026-01-26; AC-006–AC-010.
- **Change intent:** bind actual tool metadata, exact ui:// resource, fetched bytes, Connection, invocation, frame, nonce, policy and runtime identity. Normalize only supported AppBridge methods and dispatch them through the same server and authorization owners.
- **Acceptance:** no untrusted HTML in the main UI; source WindowProxy and nonce are verified; no Tauri/Operator token, filesystem, cookies, credential, broad tool access or silent model-context update reaches the frame; teardown and semantic fallback work on Workspace change/restart/revoke.
- **Command:** protocol corpus, bridge hostile-message tests, and packaged WebView security tests per supported row.
- **Evidence:** hostile frame, wrong source, replayed nonce, changed resource, cross-server, unauthorized method, CSP and packaged WebView tests.
- **Stop:** Tauri's direct iframe or proxy model is not selected until exact WebView origin, sandbox and CSP behavior is proven on each supported OS.

## 023-T07 — Build connection management and contextual App UX

- **Status:** NOT STARTED; no new permanent sidebar entry.
- **Depends on:** T02, T04, T06.
- **Cross-package prerequisites:** Feature 008-T29 and Feature 011 navigation/preferences.
- **Owner:** Desktop UI, Connections, Workbench, Operator/API.
- **Allowed paths:** apps/litecowork-ui/src/; apps/litecowork-ui/src-tauri/src/; generated types only from canonical OpenAPI; UI contracts/ledgers; Feature 023/008/011 packages; focused tests; CURRENT-RUN.md.
- **Contract:** contracts/ui-behavior.md; Feature 008-T29; Feature 011 navigation/preferences; AC-011.
- **Change intent:** add a discoverable Settings/More → Customize → Connections flow, exact configuration review, status and grants, and a contextual Workbench App object that never auto-connects on open/restore. Show host-mediation versus provider-reported provenance.
- **Acceptance:** loading, empty, validation, denied, offline, stale, disconnecting, revoked, App unavailable, semantic fallback and restart states are complete and accessible; no success wording without owner receipt.
- **Command:** rendered connection/App journey tests, `pnpm exec tsc --noEmit`, and focused keyboard/accessibility checks.
- **Evidence:** rendered user-flow tests and packaged UI/IPC run on Windows and Linux.
- **Stop:** show unavailable with the exact reason if transport, permission or frame-host owner path is missing.

## 023-T08 — Security and packaged MCP E2E qualification

- **Status:** NOT STARTED; qualification follows code integration.
- **Depends on:** T02-T07.
- **Cross-package prerequisites:** Feature 019 Windows/Linux release rows.
- **Owner:** Release Engineering, Connections, Capability Fabric, Security, Workbench.
- **Allowed paths:** tests/; scripts/; docs/release/evidence/; Feature 023 package; CURRENT-RUN.md.
- **Contract:** docs/ACCEPTANCE-AND-E2E-PLAN.md E2E-06/E2E-11; Feature 019 release matrix; AC-012.
- **Change intent:** qualify exact packaged server, transport, authorization, App host and recovery journeys independently on each supported Windows/Linux release row.
- **Acceptance:** packaged E2E covers connection, scoped discovery, one mediated read and one consequential operation when provider supports it, App display/fallback, revoke, Stop, timeout, duplicate, restart and reconnect. Exact OS/auth/server build is recorded. Linux and Windows rows are independent; neither is inferred from WSL/container.
- **Command:** packaged Windows and Linux E2E-06 plus hostile-server and hostile-frame qualification suites.
- **Evidence:** CODE + SYSTEM + owner USER artifacts per exact row; denial and recovery evidence; no secret-bearing logs.
- **Stop:** any unobserved, unsupported or host-blocked condition remains NOT_RUN/UNAVAILABLE.

## 023-T09 — Package VERIFIED for V1

- **Status:** NOT STARTED.
- **Depends on:** T01-T08.
- **Cross-package prerequisites:** required cross-owner review and exact Feature 019 Windows/Linux release-row evidence.
- **Owner:** Feature 023 package owners, Security, Release Engineering.
- **Allowed paths:** this Feature 023 package; docs/release/evidence/; CURRENT-RUN.md; release index/status records changed by the package verification workflow.
- **Contract:** root AGENTS.md evidence vocabulary; docs/IMPLEMENTATION-STATUS.md; Feature 019 release matrix.
- **Change intent:** reconcile each implementation task, cross-owner review and exact packaged evidence without promoting a target or a route to qualification.
- **Acceptance:** all tasks have reviewed evidence, no stale links or contract drift remain, packaged supported rows are independently qualified, and release matrix records exact outcomes.
- **Command:** feature-package and release-matrix validators plus required Windows/Linux packaged E2E evidence review.
- **Evidence:** reviewed task/evidence index with exact build, OS, provider, authentication and user-journey references.
- **Stop:** package verification never converts missing USER/OS evidence into a pass.


## December 12 implementation evidence and open work

The 18-tool LiteCowork gateway and the 13-tool upstream LiteSPM development bridge are separate. Do not bypass the gateway refusal with a direct unmediated capability invocation. Require independent grants and effect receipts.
