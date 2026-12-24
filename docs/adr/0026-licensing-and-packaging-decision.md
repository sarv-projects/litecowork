# ADR 0026: Licensing and packaging decision

- **Status:** ACCEPTED (2026-12-24 owner sign-off on register item B-44).
- **Owner:** Feature 019 (Product decision).

## Context

V1 is a local desktop product. A release build needs a recorded licensing and packaging decision (B-44, specs/019 SPEC section 5) before any installer is produced.

## Decision

1. LiteCowork Core local functionality ships without a mandatory subscription, account or licence key, and no licence-check network call exists.
2. The source licence is **Apache-2.0**, recorded in the root `LICENSE` file (with workspace dependency allowlist MIT, Apache-2.0, BSD-2/3-Clause, ISC, Unlicense, CC0).
3. Third-party notices are generated from `Cargo.lock`, `apps/litecowork-ui/src-tauri/Cargo.lock` and `pnpm-lock.yaml` and bundled as a resource; a dependency outside the reviewed licence allowlist fails the dependency audit.
4. Windows ships an NSIS per-user installer as the qualified V1 artifact plus an MSI for managed deployment; Linux ships deb; AppImage stays disabled.
5. No native agent harness, model or third-party agent binary is bundled.

## Consequences

- Release gate fails without this ADR in ACCEPTED state, a `LICENSE` and generated notices (AC-017).
- Packaging check fails when a bundle contains an `opencode` or `claude` executable.
