# Feature 023 Contract Index

**Status:** USER-DELEGATED TARGET / IN_REVIEW. These summaries do not promote APIs, events, schemas or UI behavior to served contracts.

## Canonical ownership

- Connection identity, authentication, SecretRefs and revoke lifecycle: Feature 006.
- Capability discovery and invocation authority: `docs/CAPABILITY-FABRIC.md` and `docs/CAPABILITY-INVOCATIONS.md`.
- Environment admission and local-process isolation: Feature 005 and `docs/ENVIRONMENTS.md`.
- Agent exposure and ACP/native adapter behavior: Features 001 and 002.
- Contextual MCP App Workbench object: Feature 008-T29.
- Authenticated desktop IPC, Runtime identity and navigation: Feature 011.
- Semantic answer and optional RichPresentation fallback: Feature 016 and `docs/ACP-PRESENTATION-PIPELINE-LLD.md`.
- Release qualification: Feature 019 and `docs/ACCEPTANCE-AND-E2E-PLAN.md`.

## Contract files

- [API and events](api-events.md): target operation shapes, existing route boundaries, identity checks and event privacy.
- [Errors and recovery](errors-recovery.md): user-visible failure behavior and durable retry/reconciliation rules.
- [UI behavior](ui-behavior.md): Connection Manager and Workbench entry points, states, consent and restart behavior.

Feature 023 must reuse these owner contracts. The canonical OpenAPI, event schema, error schema and migration are promoted only by 023-T01 after the exact shapes and cross-owner changes are reviewed. ACP support does not imply MCP Apps support, and a tab or connection does not imply authorization.
