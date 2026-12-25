# ADR 0029: Six-Layer Idempotent Redact-on-Write, `all()`-Target `ALLOW`, and Two-Phase Workspace Publication

- **Status:** ACCEPTED (V1 Release Scope — Owner-Directed 2026-12-25; additive to locked V1 baseline contracts)
- **Date:** 2026-12-24
- **Related:** `docs/TRUST.md`, `docs/SECURITY.md`, `docs/FAILURE-RECOVERY.md`, `docs/TESTING.md`, `docs/schemas/drafts/sqlite-v46-byoa-next-gen.sql`

## Context

As LiteCowork expands toward higher-autonomy workflows, multi-path tool calls, persistent memory, and multi-target workspace edits, three subtle safety and crash-recovery classes require architectural enforcement rather than best-effort convention:

1. **Multi-target permission smuggling:** If an `ALLOW` rule matches whenever *any* target path in a multi-path tool call falls inside an allowed directory, an agent can smuggle a sensitive path alongside an allowed path.
2. **Secret persistence in checkpoints & logs:** Post-hoc log scrubbing leaves raw tokens in SQLite turn checkpoints, tool outputs, and memory snapshots.
3. **Partial-write workspace corruption:** If the daemon or host crashes mid-publication while mutating workspace files or Git refs, naive restarts either overwrite user work or leave orphaned temporary files with ambiguous state.

## Decision

1. **`all()`-Target `ALLOW` & Policy Control-Plane Hard Denies:**
   - Enforce deterministic precedence `DENY (3) > PROMPT (2) > ALLOW (1)`.
   - Require `bool(resource_matches) and all(resource_matches)` for `ALLOW` rules; keep `any(resource_matches)` for `DENY` and `PROMPT`.
   - Hard-deny autonomous agents and auto-reviewers from executing `permission.rule.create`, `permission.profile.modify`, or any `policy_control_plane`-tagged operation.
   - Restrict automated review modes to an explicit allowlist of bounded operational verbs; destructive, credential, external-send, hook, and arbitrary script-execution risk tags always prompt.

2. **Six-Layer Idempotent Redact-on-Write (`domain-redact`) & Boot-Popped Local Control:**
   - Run a 6-category deterministic redaction pipeline (`Entropy`, `VendorRule`, `ProviderToken`, `CredentialedUri`, `ConnectionString`, `CredentialValue`) before persisting turn checkpoints, events, or logs, replacing matches with `[REDACTED]`, honoring `${VAR}` / placeholder negative exclusions, and recording per-category `RedactionCounts` in `redaction_audit_tallies`.
   - Pop the desktop local-control bootstrap secret from process `environ` once at daemon startup (`capture_local_control_capability`) before loading routers or spawning child processes; enforce loopback-only + constant-time comparison and fail closed (`503`) if unconfigured in desktop mode.

3. **Two-Phase Workspace Publication & 7-Tier Memory Reconciliation:**
   - Track workspace publication via `workspace_physical_targets` (`write_epoch`, `receipt_cursor`, `settled | writing | recovery_required`) and `workspace_publication_temporaries`. On startup after a crash in `writing`, transition to `recovery_required` and clean orphaned temporaries instead of blindly replaying coroutines.
   - Rank memory entries across 7 `source_trust` tiers (`user_confirmed` → `legacy_unverified`) and route lower-trust conflicts through `memory_trust_reconciliation` (`memory_change_review`) before mutating higher-trust memory.

## Consequences

- **Positive:** Eliminates multi-path `ALLOW` smuggling, prevents raw secrets from reaching disk checkpoints, prevents self-modifying policy escalation, and makes mid-write crashes deterministically recoverable.
- **Negative / Trade-offs:** Adds minor per-write CPU overhead for 6-layer redaction and requires explicit owner reconciliation when a crash interrupts an in-flight publication epoch.
- **Invariants Preserved:** Default-DENY on unknown facts, non-bypassable Trust boundary, and immutable V1 schema guarantees remain intact.
