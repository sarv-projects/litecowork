# LiteCowork local V1 completion goal

**ACTIVE | 2026-12-12 | User direction recorded**

Finish the non-deferred product at the design and production boundaries. Use the [implementation queue](IMPLEMENTATION-QUEUE.md) for coverage, [delivery contract](DELIVERY-CONTRACT.md) for prioritization, [release contract](V1-PRODUCT-RELEASE-CONTRACT.md) for scope and [qualification matrix](release/QUALIFICATION-MATRIX.md) for proof. Reopen any row whose evidence is invalidated by a change. Preserve separate holds and do not silently turn a dependency into a deferral.

| Gate | Required exit evidence | Failure disposition |
|---|---|---|
| G1 HLD and LLD | Every active journey has a canonical service, scoped inputs and outputs, transaction, failure, cancel, restart and negative tests. Resolve conflicts in the owner package and register. | A generic cross-link or unresolved owner conflict keeps the journey open. |
| G2 Production contracts | Each in-scope operation maps to actual IPC, route, validation, service, storage, events and consuming UI. Exercise success, denial, conflict, replay and crash recovery with schema-valid fixtures. | Draft, unserved, unconditional failure and undocumented exceptions remain open. |
| G3 Experience | Exercise every in-scope flow in the rendered and packaged product. Record OS, build, viewport, keyboard, reduced motion, focus, loading, empty, error, recovery and evidence for each. | A reducer test alone cannot establish visual or input behavior. |
| G4 Viability | Real OS and agent route, scoped account, isolation, effects, resource budgets and independent artifact verification. Reproduce the adopted release journeys and record unsupported combinations. | A probe, test double, expired result or unverified provider remains open. |

## Continuation rule

For each unresolved row record the owner ID, last verified layer, exact failure, next executable check and evidence location. Continue independent rows if credentials, provider access or native hardware block another row. Retain historical outcomes against their original build. A passing aggregate validator only closes the assertion it actually checks. All four gates must have release evidence before completion.

## Starting evidence

The queue reconciles 429 package task identities. The composed router inventory previously recorded 204 documented routes, five exceptions and 43 target-only operations. Review the local subset of targets before signing off. First investigate the grounded retrieval response invariants, proposed-plan admission and stream ordering. Use the current run log for test results.

## December 12 local evidence on f6d39d63 plus working changes

- G1 open. Design-depth audit checked 410 files across 12 domains with zero structural findings. Review production boundaries and system behavior for each journey.
- G2 open. The full OpenAPI validator 0.9.0 in a temporary environment first rejected the nonexistent workspaceId path parameter on POST /artifacts. After correction, python -B scripts/validate_architecture.py passed including full validation. Requests emitted a dependency warning. Global workspaceContext security remains required. Retrieval now rejects empty explicit scope, empty grounded results and contradictory reasons. Notification state fields match the six SQLite values. Run python -B scripts/test_grounding_response.py and python -B scripts/test_delivery_payload.py (seven tests passed). Generated types check passed. The composed router still reports 43 target-only operations including holds. Next verify Q02 proposal acceptance and Q06 transactional send.
- G3 open. From apps/litecowork-ui, node scripts/check-rendered-ui.mjs passed on the local component harness. TypeScript passed. node --experimental-transform-types --test --test-concurrency=1 tests/*.test.ts tests/*.test.mjs passed 818/818, including 14 grounding tests. Repeat against packaged desktop, including accessibility, reduced motion and interruption.
- G4 open. No packaged native-agent execution or complete Windows/Linux qualification established. Prove isolation and verified output before promoting a route.
