# Account eligibility and consumption

Draft extension of [account routes](AGENT-ACCOUNT-ROUTE-MATRIX.md) and Feature 018. U01–U18. S001–S004 are policy leads. S106–S121 are user reports.

## Admission model

An opaque provider account can have several entitlements. Bind each integration route to an entitlement and policy revision with region, plan, auth method, permitted execution location, eligibility, evidence URL and next review. Reference shared or independent pool IDs only on evidence. An application cap constrains a route. A local Task, Coworker or Routine budget constrains user-authorized spend. Neither adds credit. Keep different units and reset windows separate.

Usage observations carry source, observed time, expiry, unit, window and confirmed, estimated or unknown confidence. Never infer a quota from authentication. Deduplicate usage by provider record identity and route. Show estimates separately and reconcile late actuals, including failed work. Local reservations coordinate LiteCowork jobs only.

## Decision example

Two routes share 40 units. Route A has 8 units of cap left and a Task allows 12. With aligned units and no outstanding holds, at most 8 are available to A. Reserve 6 atomically and a simultaneous A request for 4 must wait. Route B still shares the pool. Release unused holds once and reconcile uncertain consumption before reallocating. An unknown pool stays unknown. No optional premium job may assume capacity under protection mode.

Filter Matchmaker by valid account route, current profile, grants, modality and enforceable budget first. Rank eligible alternatives by selected quality, economy or speed and verified comparable results. Show sample size and explain missing data. Keep manual selection. Consent for a metered fallback binds route, maximum cost, scope and expiry. Denial leaves work paused or on its original route.

## Controls and proof

Usage shows agent, account alias, subscription/API/free/local route, pool, cap, reset, freshness, failed-attempt consumption and cost per verified outcome. Provide Protect my subscription, defer optional work and deterministic-first controls. Simulate shared and independent pools, stale policy, concurrent resets and duplicate usage receipts. Test that no automatic switch creates a paid request without consent.

## Candidate interface and recovery

DRAFT / TARGET under 018 / 002 - U01-U18. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - getBindingEntitlement

**Records** - EntitlementView, Constraint, Balance

### Interaction and ownership

Usage joins the binding to its current account route and quota observation. Return only owner-visible opaque references. A missing constraint means no evidence of a limit, never unlimited capacity. Use integer quantities in declared smallest units. Display observation freshness separately from eligibility.

### Transaction and recovery

The read endpoint cannot reserve funds. At Task admission lock shared windows in deterministic order, recheck policy, units, expiry and independent budget rules, then persist all holds with one request identity or none. Charge actuals once per provider record. A reset cannot release a hold against another window.

### Acceptance case

Two simultaneous requests for six under an eight-unit cap admit at most one. Duplicate receipts cannot double charge. Unknown eligibility or expired consent cannot trigger paid fallback.
