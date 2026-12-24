# Desktop experience and performance experiments

Proposed targets for 011 and 019. S028, S055, S075, S099 and S170–S171. Keep Tauri as the baseline. Record build, OS, CPU, RAM, disk, WebView, display scale, locale, fixture hash and power mode. Use identical scenarios for any Rune comparison.

| Measure | Target and method |
|---|---|
| Warm and cold startup | Process launch to first usable composer, warm ≤1 s and cold ≤2 s. Report median and p95 over 30 trials each with cache conditions recorded. Measure native agent readiness separately. |
| Idle shell | ≤300 MB after 60 seconds quiescent. Sum private shell and WebView memory. Report daemon, external agents, optional providers and total separately. |
| Input | p95 ≤50 ms from key event to visible paint over 1,000 keystrokes under streaming load. Record lost input, stalls and layout shifts. |
| Scale | 10,000 turns and 100,000 file entries. Check search completeness, scroll anchors, selection, stream continuity and memory after closing views. |

## Screen tests

Home starts with a focused composer and optional evidence-backed suggestions. Chat keeps producer labels. Switching agent shows eligibility, preparation, handoff and outcome while retaining text and incompatible draft items for review. Sidebar combines searchable Recents, projects, pins and compact rail. Projects keep files, decisions, goals, Tasks and chats scoped. Work shows actual progress, blockers and deliverables. Needs You prioritizes actionable decisions without interrupting other chats. Coworkers distinguish waiting, running, idle and unavailable.

Library opens the matching editor from a thumbnail. Discover previews compatible packages. Connections shows authorization and health. Automations presents triggers, preview and run history. Usage shows attribution. Settings reveals advanced controls progressively. The contextual Workbench opens tabs without stealing composer focus. Devices remains future scope.

## Rendering and qualification

Virtualize history, trees, diffs and collections. Page older messages without resetting live streams. Coalesce paints without dropping semantic events. Incrementally index files. Lazy-load attachments and providers, use scoped content-addressed blobs, bounded caches and worker pools. Release idle browser, computer and Office providers after saving recoverable state. Keep live work independent of the visible tab.

Use fixture-only headless inspection for screenshots, keyboard focus, RTL, text zoom and reduced motion. Verify cached navigation revalidates access, activity expansion preserves position, auto-scroll respects selection, unknown progress has no percentage, errors offer retry and reduced motion preserves final state. Repeat on packaged native builds. Report provider CPU, peak memory, disposal and reopen cost before considering renderer changes.

## Candidate interface and recovery

DRAFT / TARGET under 011 / 019 - desktop evidence. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - Offline only

**Records** - PerformanceRun

### Interaction and ownership

The packaged test harness records hashes and host profile alongside cold and warm samples. Keep the raw trace outside user conversations. No Operator endpoint or telemetry upload is required.

### Transaction and recovery

Use nearest-rank p95 over raw input-to-paint durations and retain trace evidence. Report warm and cold medians and p95 separately. Compare proposed p95 targets of 1000 and 2000 ms, input p95 of 50000 microseconds, idle shell of 300000000 bytes and zero lost inputs. Record the external process breakdown separately.

### Acceptance case

Reject undersized samples. Preserve valid over-budget results as failing evidence. Do not discard slow runs or confuse schema validity with benchmark success.

## React 19 Streaming Optimizations & CI Ratchet (2026-12-18 — P0/P1 TARGET)

100% BYOA-compatible frontend performance and CI hygiene targets:

- **Rust 50 ms Delta Coalescer:** Coalesce `TextDelta` / `ThinkingDelta` frames in Rust on a 50 ms window before emitting to Tauri (`app.emit`).
- **React 19 Stream Batching & `useDeferredValue`:** Batch stream dispatches before React state updates (preventing React 19's 50-nested-update crash) and isolate the transcript behind `useDeferredValue` to keep composer typing `< 20 ms` under heavy streaming.
- **Measured-Height Semantic Windowing:** Virtualize long sessions (~19,000 → ~435 live DOM nodes) with preserved scroll anchors and text selection.
- **Shared `IntersectionObserver` Animation Pause & Spinner Fix:** Pause off-screen and hidden-tab transitions via a single shared `IntersectionObserver`; eliminate the two remaining infinite-spinner CSS violations (`suggestions-page.css`, `automations-page.css`) in favor of static accessible busy labels.
- **CI Complexity Ratchet & Clean-Room Gate:** Enforce merge-base-to-HEAD complexity ratchet (`ratchet.json`), a canonical **1,500-line file ceiling** for Phase 5 monolith splits (`App.tsx`, `storage-sqlite/src/lib.rs`, `operator.rs`, `supervisor.rs`), and a zero-exception clean-room keyword leak gate (`scripts/v1_clean_room_gate.py`).
