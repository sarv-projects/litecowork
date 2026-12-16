# Personal work, automation and cloud continuation

See the [local implementation queue](IMPLEMENTATION-QUEUE.md) and [delivery checks](DELIVERY-CONTRACT.md) for outstanding work and separate holds.

2026-12-12 cross-feature design review. This is a proposal and source inventory. Feature packages own acceptance. Existing release exclusions stand. No provider, account, distribution right or unattended permission follows from this document.

## Current evidence

| Surface | Checked source under apps | What can be relied on in code | Remaining proof |
|---|---|---|---|
| Profile and goals | litecoworkd/src/coworker_operator.rs, goal_operator.rs and litecowork-ui/src/coworkers/CoworkerSettings.tsx | Revisioned settings, status, primary selection, goal CRUD and partial evidence. Avatar reference preserved. Presence uses presence_unavailable. | Avatar picker, tested tone and personality consumption, live work status, persistent objective evaluation and adaptive feeds |
| Routine and Automation | litecoworkd/src/routine_operator.rs, automation_operator.rs | Revision, lifecycle, health, manual and test operations. Local trigger worker can produce READY Tasks. | Agent execution through verified settlement, authenticated external events and laptop-off hosting |
| Approval and inbox | litecoworkd/src/approval_operator.rs, notification_operator.rs | Owner resolution, list/detail, history and preferences | Actual delivery consumer, acknowledgement, escalations, exact provider payload execution and phone delivery |
| Learning | litecoworkd/src/skill_operator.rs | Demonstration start, actions, pause, resume, abort, completion and proposal review routes | Real redacted capture, semantic replay, vetted package and cross-agent slash binding |
| Knowledge | litecoworkd/src/rag_retrieval_operator.rs and litecowork-ui/src/resources/retrieval-grounding.ts | Text lookup, revisions and optional scope checks on every decoded citation | Conversation admission, OCR, Office ingestion and citation inspection |
| Work | litecoworkd/src/task_attempt_operator.rs and agents/adapter_factory.rs | Native route gates and planning admission boundary | Real isolation, approved execution, cancellation, restart and independent verification per route |

**A-22 correction.** In crates/storage-sqlite/src/lib.rs Task creation calls automation_admission::validate_task_admission. Both test and ordinary paths in automation_admission.rs call validate_coworker_provenance. For a pinned Coworker the transaction checks ACTIVE. An enabled Automation can remain configured while its Task is refused. Distinguish a paused Automation from a paused Coworker. Verify cursor handling, concurrent pause versus claim, restart, owner-created Task exceptions, unpinned origins and existing work separately. No packaged proof inferred.

## Experience and interaction

Use existing New, Projects, Recents, Needs You and More. Ask answers in the current conversation. Work previews scope, lead, data disclosure, environment, outputs, cost ceiling and stopping rule. Keep original conversation plus immutable reference when promoted. A watch requires explicit cadence or event source, end date or review date, notification threshold, budget and pause. Home shows current goals and explanations for suggestions. Unchanged results stay quiet. Show exact last check and next check, including offline, skipped, blocked and overdue states. No simulated progress.

Settings > Coworkers edits name, role, tone examples, avatar Resource, allowed sources, preferred agent, working hours, notification rules and goals. Preview the effective instructions and excluded sources. Profile revision applies to new work. Recheck revocations immediately. Personalization cannot relax Trust. Keep memories inspectable, editable, removable and scoped. Temporary mode disables durable learning, indexing, recaps and routine conversion by default. Explain any mandatory audit retention and provider retention before use. Monthly recap is opt-in and includes time saved after review, usage, breaks and quiet hours.

Work view retains a compact live timeline with waiting reason, next wake and evidence. Opening the inspector preserves the draft and scroll position. Use existing Motion tokens, reduced-motion instant changes, keyboard focus return, accessible action labels and polite announcements. Redact lock-screen previews. Approval lives in Needs You even if delivery fails. Open the exact affected object and show changes since last review. Chat remains usable while a Task waits.

## Workload contracts

Each entry is a target pending the named dependency and journey test. Absence of evidence means unqualified. Connector names are candidates. Require operation-level support on the actual account.

| Workload and owner | Inputs and execution | Output, boundary and acceptance |
|---|---|---|
| Research, weather, price watch and feeds 003/010/020 | Select sources, location, item variants, currency, cadence and freshness. Snapshot, normalize, deduplicate and compare with prior observation. | Cited briefing or threshold alert. Replay duplicate and stale observations without extra alerts. Count inspected sources separately. |
| Inbox and chief of staff 006/009/010 | Gmail, Outlook, Calendar, Slack, Teams, permitted meeting or Granola transcripts. Extract commitments, detect timezone conflicts, draft in reviewed tone and await a correlated reply. | Draft, reminder, summary or change preview. Re-read thread and calendar version before approved send or reschedule. Cancel nudge on reply. Require consent for meeting capture. |
| Social and device 006/008/011 | Probe WhatsApp, Instagram, Facebook, macOS Messages, Notes, Calendar, files, forms and dictation independently. Respect OS grants, business/account restrictions and supported APIs. | Read, draft, publish and sync have independent readiness. Unsupported accounts get export or user handoff. Test permission loss midway. |
| Shopping and travel 005/006/008 | Compare matched SKUs, coupons, delivery, groceries, ticket inventory, restaurant slots, rides and fares at common time and location. Prepare cart or itinerary. | Display supplier, passengers, terms, total, tax, currency and expiry. Requote on change. User handles payment and authentication. Require confirmation reference. Merchant protection depends on merchant terms. |
| Finance and sales 003/007/010 | Match invoices to receipts, reconcile decimals, currencies and duplicates. Group recurring charges and build budget tracker. Research leads with source-backed scoring and prepare quotes. | Editable report with unmatched rows and provenance. Detect corrections. Separate approval for sending, cancellation or financial commitments. No autonomous transfers. |
| Health and fitness 003/009/020 | Opt-in tracker scopes, user goals, sleep, calories, activity and dietary exclusions. Keep sensitive records isolated. | Editable habit, meal and workout plan with quiet check-ins. Show missing data, stop on revocation and avoid medical decisions. |
| SWE and QA 005/008/015 | Linear or GitHub issue, pinned revision, staging allowlist and synthetic fixtures. Reproduce in managed browser, collect redacted logs, test changes, inspect SEO/AEO and validate seed repair. | Diff, test evidence, changelog and PR draft. Verify environment identity, block production mutation, require separate publish and push approvals. |
| Content and video 007/013/023 | Authorized trend sources and rights-cleared media. Produce cited outline, newsletter, social copy, transcript, cut list and isolated media-engine render. | Preview clips, duration, captions and audio sync. Preserve original. Bound compute and disk. Approve publication separately. |
| Analysis and learning 003/007/016 | Isolated Python or SQL with pinned data, formulas, plots, quizzes, translation, flashcards and interactive comparisons. | Recalculate and cite exact cells or pages. Preserve keyboard-readable table fallback. No arbitrary code in presentation. |
| Creative and office 007/012/016 | Versioned source, selected region, template or licensed brand reference. Produce images, GIF, SVG, diagrams, code, DOCX, XLSX, slides and PDF via qualified engines. | Side-by-side editable revision and diff. Reopen, render and validate layout, formulas and overflow. Live voice, image editing and reference assets require explicit media routes. |
| Apps and shared space 012/016/025/027 | Candidate saved dashboards, hosted Sites, installable apps, shared pages, comments, mentions, team edits and Office add-ins. | Separate isolation, signed updates, data migration, rollback, access roles, conflict resolution and revocable sharing. Tray, notifications, connectors and local files require separate grants. Deferred. |
| Phone assistance 021/027 | Future telephony provider with explicit identity, participant consent and jurisdiction review. Limit hold duration, call charges and script. | Handoff before negotiation commitments, identity checks or payment. No impersonation. Abort on unknown terms. Deferred. |

## Native routes and service ownership

| Route | Integration evidence | Qualification decision |
|---|---|---|
| [OpenCode](https://opencode.ai/docs/skills/) | Skills and extension discovery | First pinned local route. Test direct native tools against effective isolation. |
| [Codex](https://developers.openai.com/learn/docs-mcp) | CLI MCP | Test App Server lifecycle, approval and cancellation separately. |
| [Claude Code](https://code.claude.com/docs/en/overview) | Coding and automation | Keep provider schedules distinct from local Automation. Verify account eligibility per transport. |
| [Antigravity CLI](https://antigravity.google/docs/cli/mcp/) | MCP configuration | Probe actual host, inherited servers, consent and cancellation. |
| [Cline](https://docs.cline.bot/core-workflows/task-management) | Task and command context | Verify headless CLI tools independently from editor behavior. |
| [Grok Build](https://docs.grok.com/build/agents-window/help/customization/mcp) | Product MCP documentation | Require exact CLI version and transport proof. |

Agents may plan, write code and invoke available tools. LiteCowork owns admission, durable state, credentials mediation, receipts, output verification and human control. LiteSPM supplies reviewed package lifecycle through the [service contract](V1-LITESPM-EXTENSION.md). An unrestricted native shell would bypass action policy. If effective file, network and tool restrictions cannot be enforced, offer draft-only assistance in an appropriately restricted environment or disable the route. Qualify each tuple of OS, binary, adapter, account route, profile, permission posture, capability version and workload independently.

## Cloud continuation only

Defer external LiteCowork access from [ChatGPT](https://help.openai.com/en/articles/12584461-connecting-custom-mcp-servers-in-chatgpt), [Claude](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp) and other eligible hosts to Candidates 021/027. Consider a scoped remote MCP connector. First expose sanitized status and explicitly shared outputs, then separately reviewed Task proposals. No inbound desktop port, raw terminal, credential export or remote approval by model. Verify host plans and administrative policy at launch. A disconnected host loses grants. This is a roadmap note only.

See [execution and verification details](PERSONAL-WORK-LLD.md).
