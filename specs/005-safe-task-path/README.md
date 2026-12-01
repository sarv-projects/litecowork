# 005 - Safe Task Path

**Status:** Revision 1.0 ACCEPTED/LOCKED; revision 1.1 IN_REVIEW with user-delegated implementation direction; neither status is whole-package verification or qualification.
**Revision:** 1.1 proposal | **Updated:** 2026-11-23
**Implementation state (2026-11-23; A-127 correction 2026-11-26):** Task create/read, spec revision, planning readiness and presentation are served. Feature 005-T12 adds a CODE/SERVED Conversation-to-Task path through the existing create command/route; it saves a READY Task with exact existing source-message provenance and no Attempt. Feature 001-T31 supplies same-snapshot owning-turn status and is DONE for its declared CODE/SERVED scope. Focused native-Windows storage, daemon parsing, Tauri request-payload, UI eligibility/cache, Conversation projection/parser, TypeScript, API and structural documentation checks pass (exact commands and counts in TASKS.md and CURRENT-RUN.md). The ambiguous-save cache remains process-local, so authenticated packaged UI, restart recovery and full acceptance remain open. T02 has consolidated shared Environment types and trust-checked Bubblewrap discovery (CODE only; it does not provision or attest a Task Environment). T06 has a bounded, handle-confined B-18 file replacement primitive with focused native Windows and WSL Linux CODE tests; its Linux POSIX ACL-copy branch still lacks capable-filesystem evidence, and no Task dispatch calls the primitive. A complete admitted Task execution path is not implemented. T14 has a partial Windows UNAVAILABLE implementation. B-35's MXC/PSEC direction is USER-DELEGATED for implementation; formal owner review, exact provider pin, full-policy enforcement and native Windows qualification remain separate. T17/T18 are not complete. T01 is IN PROGRESS under owner-directed A-70/A-87/A-88/A-90 implementation; cross-owner review remains pending. Migration v33 is wired for the durable AgentSession Environment binding and scope guards. T21 is a USER-DELEGATED TARGET for Attempt-private Git state and is not implemented; its prerequisite order places it before Linux E2E-04 qualification. The Feature 005 lane still has no attestation-producing provider or wired Task execution admission. See TASKS.md and docs/IMPLEMENTATION-STATUS.md.

**Current T04 update (2026-11-25):** the trusted Bubblewrap runner now has CODE for same-scope filesystem observation before held readiness: exact page-rounded tmpfs type/capacity, writable alias identity and canaries, and root/input `EROFS` checks. Exact current tests and the USER-DELEGATED safe-quota decision are recorded in TASKS.md and CURRENT-RUN.md. This does not change the preceding product boundary: no production Task Runtime caller, full attestation, Attempt admission, recovery path or native Linux qualification is available; revision 1.1 remains IN_REVIEW.
**Owners:** Task Runtime, Environments, Trust, Storage, Desktop UI. Accepted by the repository owner via [docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md](../../docs/OWNER-ACCEPTANCE-REVIEW-PACKET.md).

## User outcome

The owner may explicitly promote a completed Conversation exchange into a Task, accepts an immutable plan, and one isolated Attempt edits one approved file with a receipt that survives cancel and restart.

## Current truth

The active checkout contains the Rust daemon, Tauri desktop application and shared crates. Feature 005 revision 1.0 is ACCEPTED/LOCKED (B-17 and B-18 accepted 2026-11-09); owner-directed revision 1.1 is IN_REVIEW pending cross-owner review, with implementation authorized while that review proceeds. The A-115 promotion direction likewise remains pending cross-owner review. See [TASKS.md](TASKS.md) for per-task evidence. Task execution qualifies first on the Linux x64 row. The user-delegated Windows provider direction permits implementation of a complete, version-pinned candidate, but Windows Task execution stays visibly UNAVAILABLE until formal owner review and exact native Windows policy qualification. Its current implementation boundary is mapped in docs/IMPLEMENTATION-STATUS.md; do not infer qualification from a matching route, type or screen.

## Package

- [SPEC.md](SPEC.md)
- [PLAN.md](PLAN.md)
- [TASKS.md](TASKS.md)
- [DATA-MODEL.md](DATA-MODEL.md)
- [RESEARCH.md](RESEARCH.md)
- [WIRING.yaml](WIRING.yaml)
- [contracts/](contracts/README.md)

## Canonical owners

[Architecture](../../ARCHITECTURE.md), [Product](../../docs/PRODUCT.md), [V1 release](../../docs/V1-PRODUCT-RELEASE-CONTRACT.md), [Master plan](../../docs/IMPLEMENTATION-MASTER-PLAN.md), [Specification standard](../../docs/SPECIFICATION-STANDARD.md). Domain narrative: [RESEARCH.md](RESEARCH.md).
