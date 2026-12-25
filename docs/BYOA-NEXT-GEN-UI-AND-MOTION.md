# BYOA Next-Gen UI Surfaces & Motion Specification

> **Status:** `ACCEPTED / V1 RELEASE SCOPE` (Owner-Adopted 2026-12-25) companion to [MOTION.md](MOTION.md) and [DESIGN-SYSTEM.md](DESIGN-SYSTEM.md)  
> **Updated:** 2026-12-25  
> **Normative Motion Constraint:** All transitions strictly obey `MOTION.md` tokens (`duration.instant = 80ms`, `duration.fast = 120ms`, `duration.normal = 180ms`, `duration.slow = 280ms`, `ease.standard = cubic-bezier(0.2,0,0,1)`). **Zero** looping spinners, **zero** spring overshoot, **zero** parallax, and **instant state swaps** under `prefers-reduced-motion: reduce`.  
> **Clean-Room Note:** Direct external reference pointers live exclusively in [REFERENCE-IMPLEMENTATIONS.md](REFERENCE-IMPLEMENTATIONS.md).

---

## 1. Cross-Surface Visual Invariants

- **10-Color Non-Red Coworker Accent Palette (`NG-P2-B4`):** Deterministic FNV-1a preferred slot with live collision avoidance (`KEEP = 64`). **Red is reserved strictly for errors/failures.** Applied as `--coworker-accent` across sidebar tabs, lent browser tab borders, canvas cards, and touch-ripple markers.
- **Focus Guard (`NG-P2-B4`):** All background pane-open / preview-refresh operations run inside `preserveUserFocus(fn)` — restores `document.activeElement` synchronously and after a `400ms` late-steal timer so `<iframe>` autofocus cannot hijack keystrokes.
- **Privacy / Demo Mask Mode & Windows Privacy Curtain (`NG-P2-D5`):** Global toggle (`Ctrl/Cmd+Shift+P`) wrapping usernames, home dirs, workspace paths, emails, and project names in `<PrivacyMask>` deterministic neutral aliases (`~/workspace-a`, `client-project-1`), paired on Windows with native `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on sensitive windows and overlays.
- **Single Right Workbench Law (`DESKTOP-SHELL-LLD.md`):** Never stack competing right drawers. Every contextual surface (`Change Tour`, `Semantic Diff`, `Live DevTools Inspector`, `A2A Review Desk`, `MCP App View`, `/btw` Side Thread) mounts as a tab/mode inside the single Right Workbench (or as a transient selection popover for quick `/btw`).
- **Persistent-Mount 3-Column Tab Layout (`display: contents` / `none`):** Switching active conversation/workbench tabs toggles CSS visibility (`display: contents` vs `display: none`) rather than unmounting React subtrees, preserving xterm.js scrollback, Monaco/CodeMirror undo stacks, and embedded preview webview state with zero flicker.
- **Container-vs-View Purity Contract:** Presentational view components (`*View.tsx`) must remain pure (no direct IPC/store/network imports); container components bind Zustand/TanStack Query state and pass typed props, enforced by an automated lint/test contract.
- **Unified Human-Language Durability Plane (`NG-P4-28`):** Single `{ severity, sentence, remedies }` model driving both status dot and accessible `aria-label` — **zero** plumbing jargon ("cloud"/"local").

---

## 2. New UI Surfaces & Components

| Surface / Component | Feature ID | Placement & Key Controls | Empty / Loading / Error State |
|---|---|---|---|
| **Ambient Island & Running-Agents Orb** | `NG-P1-04`, `NG-P3-F3` | Frameless always-on-top Tauri v2 window (`skip_taskbar: true`). Active count, `Needs You` badge, 1-click approve/open. | Hidden when disabled or zero active tasks if auto-hide is on. |
| **Computer-Use Share Pill & Ghost Cursor** | `NG-P1-05`, `NG-P2-B2`, `NG-P3-F4`, `NG-P4-17` | Click-through (`set_ignore_cursor_events(true)`), `set_content_protected(true)` overlay per display + pinned Take-Control strip. | Auto-hides after `5s` idle (`30s` watchdog on crash); never steals focus. |
| **In-Page Voice Waveform HUD** | `NG-P2-E2` | Root portal, `pointer-events: none`, bottom-center 16-bar Gaussian amplitude meter (`66ms` throttle). | Static muted label on mic permission denial; zero spinner. |
| **Context Window X-Ray & Limits Card** | `NG-P1-07`, `NG-P2-D1` | Composer header popover: stacked token-bucket bar, expandable per-MCP/file drill-downs, manual Compact, plan reset countdown. | Deferred buckets show `"—"` (not `0`); unsupported provider fields hide cleanly. |
| **Usage & Spend Dashboard + 7-Seg Quota Meters** | `NG-P1-08`, `NG-P4-26` | Settings/Dashboard view: 5-channel `tabular-nums` daily rollup, client-side facet filter, drag-to-reorder failover accounts. | Missing pricing displays token count + `"Price unavailable"`. |
| **Pre-Action Consequences Block** | `NG-P4-08` | Directly under composer: auto-expands once per `(env, isolation, wording_version)`, collapses to single persistent cost/scope line. | Always shows `Details` disclosure; never blocks keyboard submit. |
| **Live Micro-Panels & Decision Cards** | `NG-P3-F1` | Workbench/rail strip supporting `tracker`, `file`, `markdown`, `image`, `code`, `view`, `html`, `decision` (data only, zero agent CSS). | Invalid payload falls back to plain semantic text card. |
| **Selection-Anchored Inline `/btw` Popover** | `NG-P1-13`, `NG-P3-F6` | Floating popover beside selected lines/text (`Ctrl+Shift+K`); local model picker + **Promote to Conversation** action. | Parent context stays untouched on error/cancel. |
| **Next-Prompt Predictor Chips** | `NG-P2-D2` | 2–3 dismissible chips above composer (**Click to fill, never auto-send**). | Hidden if `helper_agent_profile` unset (1-click setup link in tooltip). |
| **Semantic Diff View** | `NG-P2-C1` | Visual/Raw toggle for `.md`, CSP-sandboxed `.html`, flattened JSON-path 3-col table, sanitized `.svg`/images. | Falls back to raw text diff on parse error. |
| **Line-Anchored Diff Comments** | `NG-P2-C2` | Gutter click opens markdown composer; per-file `Viewed` toggle; **Send N Comments to Coworker** batch button. | Sticky file jumper auto-switches to unified below `768px`. |
| **Guided Change Tour Deck** | `NG-P4-01`, `NG-P3-F12` | Workbench stepper deck (`j`/`k` keys), deep-links to diff hunks, inline **Ask about this stop** context-replayed input. | Oversized/corrupt tour falls back to summary card. |
| **Dawn Morning Triage Deck** | `NG-P4-03` | `Needs You` deck: `Accept & Apply`, `Send Back with Note`, `Defer`; ends with 3-metric recap (`applied / sent back / waiting`). | Calm empty state with `Queue tonight's work` CTA. |
| **Multi-Pane Focus Board** | `NG-P4-27` | Toggle up to 3 side-by-side `Conversation` panes (`>= 1440px`); shares the single Right Workbench (mutually exclusive tab activation). | Collapses to single-pane tabs on narrow viewports. |
| **Built-in Screenshot + Mosaic Editor** | `NG-P4-31a` | Global hotkey (`Ctrl+Shift+S` / `Cmd+Shift+4`) overlay: `select`, `rect`, `ellipse`, `arrow`, `pen`, `text`, **mosaic PII redaction**. | Undo/redo stack; Esc cancels cleanly with zero disk write. |
| **Monthly Planned-vs-Actual Gantt** | `NG-P4-31b` | Toggle inside `Tasks` / `Routines`: greedy lane packing, dashed bars for recurring Routines, today/weekend markers. | Empty timeline links to create task/routine. |
| **Knowledge Graph, Bases & Readiness Scorer** | `NG-P4-05`, `NG-P4-30` | Library graph + table lenses; Workspace overview radial readiness gauge + Top 3 Quick Wins + **Fix in New Task**. | Read-only fallback when repo exceeds node cap. |
| **A2A Review Desk & Trust Gate Modal** | `NG-P4-25`, `NG-P4-11` | Right Workbench Review Desk tab (pending inter-agent queue) + Trust Gate modal with static dry-run MCP/hook preview. | Zero subprocess execution until explicit trust click. |
| **Live DevTools Session Inspector** | `NG-P2-D3` | Opt-in Right Workbench Inspector tab: `session-log` vs `rendered-blocks` toggle + bidirectional crosshair click-to-reveal. | Lazy subscription (inactive mode consumes zero events). |
| **4-Level Autonomy Dial & `Brief-on-Return` Banner** | `Autonomy Dial`, `Brief-on-Return` | Workspace header segmented dial (`Observe`, `Supervised`, `Managed Auto-Safe`, `Bounded Autopilot`); dismissible zero-LLM recap strip on focus return. | Hidden when zero background events occurred while away. |
| **Needs You `Ctrl+Tab` Triage & `WatchTask` Strip** | `OSC 7501`, `WatchTask` | Keyboard-first `Ctrl+Tab` switcher ordered `plan_review > permission > choice > question` with focus-aware suppression; subtle WatchTask status pill in sidebar. | Shows All Clear when queue empty; pauses watch badge on circuit-break. |
| **Compact Always-On-Top Approval Bubble** | `NG-P1-04` | Frameless `332x292` transparent Tauri v2 overlay anchored near tray/island for 1-click Needs You approve/deny without window-switching (suppresses "Allow in session" on `HardBoundary`). | Auto-dismisses cleanly when resolved in main window or on expiry. |
| **Sleep-Mid-Turn Interruption Banner** | `NG-P1-35` | Inline turn notice rendered *before* any post-wake transport error (`"Your computer slept for X while this turn was running"`) with **Retry** / **Continue** buttons. | Hidden on normal turns; never blames turns started after wake. |
| **Built-In Office & Diagram Previewers** | `NG-P2-C1` | Zero-external-app inline previews in Right Workbench for `.docx`, `.pptx`, `.xlsx`, Mermaid, WaveDrom, and side-by-side semantic diffs. | Falls back to raw download/text preview on malformed document. |
| **Adaptive Streaming Veil** | `NG-P4-32d` | Opt-in calm EMA opacity fade on newly arrived `turn.delta` spans (`120–280ms`). | Immediately disabled under `prefers-reduced-motion`. |

---

## 3. Semantic Motion & Animation Table (`MOTION.md`-Compliant)

| UI / Domain Trigger | Required Commit / Observation | Transition / Animation Spec | Reduced-Motion Behavior |
|---|---|---|---|
| **Floating Orb expand / collapse** | Hover intent (`160ms`) or keyboard `:focus-visible` (`180ms` close delay) | Opacity + `max-width/height`, `180ms`, `ease.enter` / `ease.exit` | Instant show/hide |
| **AI Ghost Cursor glide** | `computer_use.cursor_move` frame | Interpolated transform (`<= 2000 px/s`, capped `280ms` ease-out); 1× `180ms` click ripple | Instant jump + static ring |
| **Voice Waveform HUD** | Live `voice.level.frame` (`66ms` throttle) | Bar `scaleY` driven strictly by real mic RMS (`0` idle) | Static amplitude indicator |
| **Context X-Ray / Consequences expand** | User toggle or first-render key change | Height + opacity, `120ms`, `ease.standard` | Instant open/close |
| **Micro-Panel / Decision Card appear** | `ui.panel.updated` (`op: "open"`) | Fade in `120ms`, `ease.standard`; no slide-in | Instant render |
| **Change Tour stop switch** | Keyboard `j`/`k` or click | Crossfade `120ms`, `ease.standard` | Instant swap |
| **Dev-Server Preview Toast** | `local_port.bound` frame | Opacity `180ms`, `ease.enter` (bottom-right 300px toast) | Instant appear |
| **Adaptive Streaming Veil** | New monotonic `turn.delta` chunk | Per-span opacity `0 -> 1` (`120–280ms`, EMA-paced); zero typewriter | Append immediately opaque |
| **Dawn Triage Card advance** | Owner action committed | Fade swap `120ms`; zero bounce or confetti | Instant next card |
| **Multi-Pane right-dock swap** | User opens alternate right dock | Immediate close of prior dock + `120ms` opacity fade | Instant swap |
| **Crosshair Inspector reveal** | User clicks node in chat or inspector | One-shot `280ms` border emphasis, then static | Static border highlight |
| **Screenshot Editor overlay** | Global hotkey `Ctrl+Shift+S` | Immediate capture mask (no fade delay) | Identical |
| **Procedural Audio Chimes** | `TaskCompleted` / `NeedsYou` | Zero visual animation; WebAudio triangle ramp (`250ms`: `[660,880]` or `[880,660,880]` Hz) | Respects mute/quiet hours |

## Streaming Reveal, Two-Tier Diffs, Sharing & CUA Overlay (PROPOSED — 2026-12-25)

1. **Opacity-Only Per-Block Streaming Markdown Reveal:**
   - Render complete DOM text from frame 1 and animate **opacity only** (zero height growth, eliminating virtual-scroll anchor jitter).
   - Skip `pre`, `svg`, and `math` blocks; fade inline `code` as a single unit; split CJK text (`Han|Hiragana|Katakana`) to Unicode codepoints via a cached `Intl.Segmenter(undefined, { granularity: "word" })`.
   - Track committed progress per block via longest-common-prefix (capped at `16` committed blocks, `8`-char tail slack), cap tail lag at `REVEAL_MAX_LAG_MS = 250 ms` (with `REVEAL_MAX_INTERVAL_MS = 40 ms`, `REVEAL_MIN_LAG_MS = 80 ms`, `REVEAL_MAX_DELTA_CHARS = 600` backfill guard), and force completed/historical messages to `"static"` mode to prevent update loops.
   - Normalize single-dollar currency (`$5-$10`, `$HOME`) and local file paths (`C:\...` → `/C:/...`) before markdown sanitization, and wrap each block in an error boundary that degrades malformed markdown to plain text.
2. **Two-Tier Diff Viewer:**
   - Inline tool-call diff cards render plain hunk text on frame 1 and asynchronously overlay Shiki syntax tokens (up to `120,000` chars) without mounting Shadow DOM diff engines.
   - Full side-by-side Shadow DOM diff viewers are reserved exclusively for the side preview pane behind a heavy-content gate, preserving the `<= 50 ms` p95 streaming input budget.
3. **Host-Free Tool Renderers & Remote Snooze Safety:**
   - A pure tool-renderer registry dispatches named tools ahead of `identity.family` and renders identically in Desktop and read-only Share views with zero host or plugin runtime dependencies.
   - Remote-workspace interaction snooze hooks resolve the target workspace strictly by `workspaceIdentity` / `remoteSessionId` and never fall back to the local daemon when a remote session is disconnected.
4. **End-to-End Read-Only Conversation Sharing:**
   - Group full product turns in `O(n)` (`Map<unitIndex, item[]>`), validate share codes against a strict URL-safe regex, redact share codes as `<redacted>` in diagnostic logs, enforce schema-version compatibility (`unsupportedRowCount`), return anonymous `404` on private shares, apply `referrerPolicy="no-referrer"`, and omit `subagent`, `hookInvocation`, and `turnHeader` rows.
5. **Non-Capturable CUA Overlay & Live View Takeover Pane:**
   - Render an OS-non-capturable Tauri overlay window for CUA target previews and teaching-mode annotations, paired with a decoupled action-speed slider (`Deliberate / Balanced / Fast`) and human-input-yield hysteresis.
   - Provide an embedded Live View pane (CDP screencast / CUA preview) that stays `read-only` during autonomous execution and flips to interactive `read/write` on `Needs You` pause for CAPTCHA, 2FA, passkey, or checkout handoff.
