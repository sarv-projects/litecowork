# December 12 engineering crosswalk

See the [local implementation queue](IMPLEMENTATION-QUEUE.md) and [delivery checks](DELIVERY-CONTRACT.md) for outstanding work and separate holds.

Planning index for the [upgrade blueprint](UPGRADE-BLUEPRINT-2026-12.md) and [release checks](V1-RELEASE-BACKLOG.md). Existing feature TASKS and the [release contract](V1-PRODUCT-RELEASE-CONTRACT.md) govern authorization. Tags describe requested work. Check a row only after recording an owning task, evidence and disposition. Already implemented behavior needs a regression check. A proposal still requires owner review. No change to release qualification.

## Dependency order

These review stages are separate from the master plan wave numbers. Baseline budget, authorization, accessibility and recovery checks apply at every stage.

| Stage | Work and exit |
|---|---|
| 0 | Reconcile owner, current evidence, route and scope. Resolve outstanding decisions before promotion. |
| 1 | First useful chat and real OpenCode → Claude → Codex → original relay with consent and correct attribution. |
| 2 | Plan, isolate, execute and verify. Interrupt after dispatch and recover without duplicate writes. |
| 3 | Operate managed Browser, Terminal, files and Computer. Interrupt and return control safely. |
| 4 | Preserve Chat, drafts, history and active work through navigation and auth callbacks. |
| 5 | Install, verify, update and roll back a capability. Revoke its use independently. |
| 6 | Validate native rich interactions and editable professional outputs. |
| 7 | Verify paused Coworkers, scoped memory and quiet recurring work. |
| 8 | Test pool accounting, denied metered fallback and 10,000-conversation migration. |
| 9 | Verify research coverage and separately evaluate programmable recovery and undo. |
| 10 | Review 024 and 025 amendments before typed workflows or living apps. Preserve external workflow backends. |
| 11 | Future 021/027 remote workers, laptop-off assistance, mobile, web, messaging, shared Coworkers and collaborative documents. |

## Design reviews

- [Recommendations and memory review](PERSONAL-INTELLIGENCE-LLD.md)
- [Programmable capability execution](PROGRAMMABLE-CAPABILITY-EXECUTION-LLD.md)
- [Research and audit coverage](RESEARCH-CORPUS-LLD.md)
- [Account eligibility and consumption](USAGE-ENTITLEMENT-GRAPH-LLD.md)
- [Transactional Workspace import](WORKSPACE-MIGRATION-LLD.md)
- [Professional format qualification](PROFESSIONAL-ARTIFACT-FORMATS-LLD.md)
- [Recovery, activation and handoff](PORTABLE-EXECUTION-CHECKPOINT-LLD.md)
- [Desktop experience and performance experiments](DESKTOP-PERFORMANCE-BUDGETS.md)

## Evidence and decision rules

The [source register](audit/competitor-sources-2026-12-12.md) is a dated input. S001–S004 inform account checks, S005–S048 consumer workflows, S049–S093 implementation experiments, S094–S105 benchmark questions, S106–S127 usage and continuity complaints, S128–S153 migration and runtime hypotheses, S154–S171 memory, regional onboarding and reliability tests. Screened reports cannot authorize a provider route. Treat competitor reliability, market sentiment and pricing as unverified unless independently reproduced or freshly confirmed.

At f6d39d6 plus local edits, inspect `apps/litecoworkd/src/agents/adapter_factory.rs:41` alongside `provider_conformance.rs`. Matchmaker remains advisory per `matchmaker.rs:10`. `ConversationsPage.tsx:1671` supplies empty native tokens on the inspected path. `task_attempt_operator.rs:201,1313` uses an observation placeholder and rejects plan submission. `artifact_format.rs:40` limits that export enum. `migration-importer.ts:409` exports samples. `agent_quota_observation_operator.rs:3` documents missing authoritative observations. Coworker pause is a regression question. The two settlement experiments establish reducer behavior only.

Use the local audit P0/P1 IDs in the release backlog. The repeated research summary maps its P0-01 to A04, P0-02 to T01, P0-03 to C10, P0-04 to P01 and P1-01 to A06. Treat misleading full-import claims as blocking, full migration delivery as P1. Delta IDs below disambiguate the second U series.

| Delta | Existing work or additional check |
|---|---|
| Delta01 | A01–A04 |
| Delta02 | T01 |
| Delta03 | C10 |
| Delta04 | P01–P12 |
| Delta05 | U03–U06 |
| Delta06 | A06 and U15 |
| Delta07 | Programmable execution experiment |
| Delta08 | Checkpoint quarantine |
| Delta09 | M09 |
| Delta10 | B11 |
| Delta11 | CH21 |
| Delta12 | OAuth callbacks and MCP refresh must preserve unrelated active sessions |
| Delta13 | AR05–AR08 |
| Delta14 | PI01–PI16 |
| Delta15 | K09 |
| Delta16 | R01–R20 |
| Delta17 | C14 and P13 |
| Delta18 | AU01 and AU10 |
| Delta19 | AU08 |
| Delta20 | Regional LiteSPM connectors, languages and bundles |
| Delta21 | CH18 |
| Delta22 | Signed distribution manifest |
| Delta23 | B09 |
| Delta24 | 021 and 027 remote steering |
| Delta25 | Headless visual inspection |
| Delta26 | CH20 |
| Delta27 | Eligible free routes and hardware-aware local onboarding under 026 |
| Delta28 | Revalidate context and effective posture at resume |

## Delivery checklist

Each row inherits the linked feature's acceptance and the stage exit. For changes, record screen and control → typed command → authenticated bridge → current grant → Rust owner → transaction or invocation → event and receipt → projection → recovery and verified outcome. Promote data models, contracts, OpenAPI, events, migration, UI ledger, WIRING, tests and coverage together when applicable. Record TARGET, CODE, SERVED, INTEGRATED and QUALIFIED separately with native build, OS, provider and auth route. A checkbox cannot confer qualification.

- [ ] **A01** FIX · 002 · stage 1 · Claude route conformance
- [ ] **A02** FIX · 002 · stage 1 · Codex ACP conformance
- [ ] **A03** WIRE · 002 · stage 1 · Codex App Server separately
- [ ] **A04** FIX · 002 · stage 1 · Match factory and matrix
- [ ] **A05** WIRE · 002 · stage 1 · Detect install sign in and probe
- [ ] **A06** WIRE · 002 · stage 1 · Expose Matchmaker advice
- [ ] **A07** FIX · 002 · stage 1 · Gate composer by eligibility
- [ ] **A08** WIRE · 002 · stage 1 · Native slash commands and mentions
- [ ] **A09** UPGRADE · 002 · stage 1 · Discover model effort mode and permissions
- [ ] **A10** WIRE · 002 · stage 1 · Restart resume fork cancel reconnect
- [ ] **A11** UPGRADE · 019 · stage 1 · Probe updates and roll back adapters
- [ ] **A12** ADD · 002 · stage 1 · Interactive headless scheduled remote profiles
- [ ] **T01** FIX · 005 · stage 2 · Admit and submit plan
- [ ] **T02** WIRE · 005 · stage 2 · Windows B-35 daemon path
- [ ] **T03** FIX · 005 · stage 2 · Linux admitted workload
- [ ] **T04** WIRE · 005 · stage 2 · Durable Effect start and settlement
- [ ] **T05** WIRE · 005 · stage 2 · Persist and restore checkpoint
- [ ] **T06** WIRE · 015 · stage 2 · Transfer lead with execution fence
- [ ] **T07** FIX · 005 · stage 2 · Cancel owned process tree
- [ ] **T08** WIRE · 005 · stage 2 · Independent postcondition checks
- [ ] **T09** UPGRADE · 005 · stage 2 · Publish verified partial outputs
- [ ] **T10** UPGRADE · 015 · stage 2 · Detect concurrent write conflicts
- [ ] **T11** UPGRADE · 018 · stage 2 · Bound repeated failed attempts
- [ ] **T12** WIRE · 005 · stage 2 · Reconcile interrupted external writes
- [ ] **T13** UPGRADE · 015 · stage 2 · Work detail with attempts evidence and blockers
- [ ] **B01** WIRE · 008 · stage 3 · Browser consent lifecycle
- [ ] **B02** WIRE · 008 · stage 3 · Managed browser control
- [ ] **B03** WIRE · 008 · stage 3 · Desktop observation and input
- [ ] **B04** WIRE · 008 · stage 3 · Environment PTY and ConPTY
- [ ] **B05** WIRE · 008 · stage 3 · Live files and diffs
- [ ] **B06** WIRE · 008 · stage 3 · Frame stream
- [ ] **B07** WIRE · 008 · stage 3 · Human takeover and return
- [ ] **B08** FIX · 008 · stage 3 · Separate Pause Interrupt Stop Take over
- [ ] **B09** ADD · 008 · stage 3 · Three browser profiles
- [ ] **B10** UPGRADE · 008 · stage 3 · Prefer qualified structured actions
- [ ] **B11** UPGRADE · 008 · stage 3 · Lazy providers
- [ ] **B12** ADD · 008 · stage 3 · Before and after evidence
- [ ] **B13** UPGRADE · 008 · stage 3 · Evaluate WebMCP
- [ ] **C01** WIRE · 009 · stage 7 · Immutable Coworker revision on chat
- [ ] **C02** FIX · 009 · stage 7 · Quick Create opens associated chat
- [ ] **C03** WIRE · 009 · stage 7 · Presence from Task Attempt and Runtime
- [ ] **C04** FIX · 009 · stage 7 · Enforce retrieval scope
- [ ] **C05** WIRE · 009 · stage 7 · Private memory
- [ ] **C06** WIRE · 009 · stage 7 · Owner-scoped notes
- [ ] **C07** WIRE · 015 · stage 7 · Apply delegation policy
- [ ] **C08** WIRE · 015 · stage 7 · Qualified lead failover
- [ ] **C09** WIRE · 015 · stage 7 · Worker allowlist and budget
- [ ] **C10** FIX · 010 · stage 7 · Pause admission fence
- [ ] **C11** WIRE · 010 · stage 7 · Notification preferences
- [ ] **C12** WIRE · 009 · stage 7 · Learning Inbox and memory review
- [ ] **C13** UPGRADE · 009 · stage 7 · Responsibilities outcomes and upcoming work
- [ ] **C14** ADD · 017 · stage 7 · Portable profiles with disabled routines
- [ ] **M01** WIRE · 013 · stage 5 · Resolve A-77 and pin bridge
- [ ] **M02** WIRE · 023 · stage 5 · MCP Connection discovery and use
- [ ] **M03** WIRE · 023 · stage 5 · Qualify additional IPC tools
- [ ] **M04** WIRE · 023 · stage 5 · Mediate mutations via Effects
- [ ] **M05** WIRE · 023 · stage 5 · Progressive activation
- [ ] **M06** WIRE · 023 · stage 5 · Isolate MCP Apps
- [ ] **M07** UPGRADE · 013 · stage 5 · Agent-specific approved installation
- [ ] **M08** UPGRADE · 013 · stage 5 · Health compatibility rollback
- [ ] **M09** ADD · 023 · stage 5 · Restore activation on resume and fork
- [ ] **M10** ADD · 023 · stage 5 · Stable native tool names
- [ ] **M11** ADD · 023 · stage 5 · Durable async invocation
- [ ] **M12** UPGRADE · 013 · stage 5 · Recommend workload bundles
- [ ] **CH01** UPGRADE · 001 · stage 4 · Streaming Markdown
- [ ] **CH02** UPGRADE · 001 · stage 4 · Coalesce paint updates
- [ ] **CH03** WIRE · 014 · stage 4 · Content search and deletion
- [ ] **CH04** WIRE · 012 · stage 4 · Native or disclosed fallback branch
- [ ] **CH05** UPGRADE · 012 · stage 4 · Edit and regenerate alternatives
- [ ] **CH06** UPGRADE · 014 · stage 4 · Folders projects pins and history
- [ ] **CH07** WIRE · 014 · stage 4 · Enforced temporary retention
- [ ] **CH08** WIRE · 003 · stage 4 · Drop files folders screenshots and clipboard images
- [ ] **CH09** WIRE · 002 · stage 4 · Route-specific multimodal input
- [ ] **CH10** ADD · 012 · stage 4 · Selection follow-up and side chat
- [ ] **CH11** UPGRADE · 004 · stage 4 · Continue with another agent
- [ ] **CH12** UPGRADE · 001 · stage 4 · Promote with reviewed context
- [ ] **CH13** ADD · 004 · stage 4 · Compare eligible agents
- [ ] **CH14** ADD · 001 · stage 4 · Templates and writing preferences
- [ ] **CH15** UPGRADE · 016 · stage 4 · Inspect citations and previews
- [ ] **CH16** WIRE · 016 · stage 4 · Math code diagrams and tables
- [ ] **CH17** WIRE · 007 · stage 4 · Editable writing blocks
- [ ] **CH18** ADD · 001 · stage 4 · Dictation read-aloud and local transcription
- [ ] **CH19** ADD · 002 · stage 4 · Native live voice and media
- [ ] **CH20** UPGRADE · 011 · stage 4 · Revision-safe drafts
- [ ] **CH21** ADD · 001 · stage 4 · Independent background work
- [ ] **CH22** ADD · 001 · stage 4 · Contextual continuation suggestions
- [ ] **CH23** UPGRADE · 011 · stage 4 · Keyboard selection and screen readers
- [ ] **CH24** ADD · 014 · stage 4 · Export with references and attachments
- [ ] **UI01** WIRE · 016 · stage 6 · Publish native rich responses
- [ ] **UI02** WIRE · 016 · stage 6 · Reconcile A2UI and A-85 sequence
- [ ] **UI03** WIRE · 023 · stage 6 · MCP Apps via 023
- [ ] **UI04** ADD · 016 · stage 6 · Evaluate AG-UI adapter
- [ ] **UI05** UPGRADE · 016 · stage 6 · Component registry
- [ ] **UI06** UPGRADE · 016 · stage 6 · Reactive deterministic bindings
- [ ] **UI07** UPGRADE · 016 · stage 6 · Edit datasets charts and tables
- [ ] **UI08** ADD · 016 · stage 6 · Progressive layout previews
- [ ] **UI09** ADD · 016 · stage 6 · Restore supported state
- [ ] **UI10** WIRE · 016 · stage 6 · Saved Views
- [ ] **UI11** ADD · 016 · stage 10 · Reusable mini-apps 025
- [ ] **UI12** ADD · 016 · stage 6 · Typed action broker
- [ ] **UI13** UPGRADE · 016 · stage 6 · Validate layouts bindings and actions
- [ ] **UI14** ADD · 016 · stage 6 · Responsive accessible fallback
- [ ] **UI15** ADD · 016 · stage 6 · Versioned migrations
- [ ] **UI16** ADD · 016 · stage 6 · Widget isolation and network tests
- [ ] **UI17** UPGRADE · 019 · stage 6 · Visual conformance suite
- [ ] **UI18** ADD · 016 · stage 6 · Selection-based refinement
- [ ] **AR01** WIRE · 007 · stage 6 · Extend format adapters
- [ ] **AR02** ADD · 007 · stage 6 · Negotiate format features
- [ ] **AR03** ADD · 007 · stage 6 · Document bundles
- [ ] **AR04** UPGRADE · 007 · stage 6 · Compare and restore revisions
- [ ] **AR05** ADD · 007 · stage 6 · Recalculate formulas
- [ ] **AR06** ADD · 007 · stage 6 · Render slides and check overflow
- [ ] **AR07** ADD · 007 · stage 6 · Verify every PDF page
- [ ] **AR08** ADD · 007 · stage 6 · Office round trips
- [ ] **AR09** UPGRADE · 007 · stage 6 · Unified editor and preview
- [ ] **AR10** ADD · 007 · stage 6 · Templates and themes
- [ ] **AR11** ADD · 007 · stage 6 · Validation reports and provenance
- [ ] **AR12** ADD · 007 · stage 6 · Refreshable dashboards
- [ ] **AR13** ADD · 007 · stage 10 · Controlled publishing 025
- [ ] **AR14** UPGRADE · 007 · stage 6 · Bounded lazy thumbnails
- [ ] **U01** WIRE · 018 · stage 8 · Authoritative quota observations
- [ ] **U02** WIRE · 018 · stage 8 · Usage and cost events
- [ ] **U03** ADD · 018 · stage 8 · Account entitlement edges
- [ ] **U04** ADD · 018 · stage 8 · Shared pools
- [ ] **U05** ADD · 018 · stage 8 · App caps
- [ ] **U06** ADD · 018 · stage 8 · Policy version and eligibility
- [ ] **U07** UPGRADE · 018 · stage 8 · Subscription API free and local attribution
- [ ] **U08** UPGRADE · 018 · stage 8 · Cost per verified outcome
- [ ] **U09** WIRE · 018 · stage 8 · Task Coworker Routine budgets
- [ ] **U10** ADD · 018 · stage 8 · Reserve observable capacity
- [ ] **U11** ADD · 010 · stage 8 · Optional scheduling
- [ ] **U12** ADD · 018 · stage 8 · Metered fallback consent
- [ ] **U13** UPGRADE · 018 · stage 8 · Compact handoff
- [ ] **U14** ADD · 018 · stage 8 · Failure circuit breaker
- [ ] **U15** UPGRADE · 002 · stage 8 · Outcome-aware Matchmaker
- [ ] **U16** ADD · 018 · stage 8 · Quality economy speed preferences
- [ ] **U17** ADD · 018 · stage 8 · Protect premium background usage
- [ ] **U18** ADD · 018 · stage 8 · Confirmed estimated unknown labels
- [ ] **K01** WIRE · 020 · stage 7 · Durable learning candidates
- [ ] **K02** WIRE · 009 · stage 7 · Private records
- [ ] **K03** WIRE · 020 · stage 7 · Quiet review
- [ ] **K04** WIRE · 009 · stage 7 · Scoped knowledge
- [ ] **K05** UPGRADE · 003 · stage 7 · Lexical semantic metadata retrieval
- [ ] **K06** ADD · 020 · stage 7 · Fact validity windows
- [ ] **K07** ADD · 020 · stage 7 · Periodic consolidation
- [ ] **K08** UPGRADE · 020 · stage 7 · Contradictions and supersession
- [ ] **K09** ADD · 020 · stage 7 · Consolidation previews
- [ ] **K10** ADD · 003 · stage 7 · Project relationships
- [ ] **K11** ADD · 017 · stage 7 · Context Capsules
- [ ] **K12** UPGRADE · 003 · stage 7 · Context Debugger
- [ ] **K13** UPGRADE · 003 · stage 7 · Relevance token budgets and pins
- [ ] **K14** ADD · 003 · stage 7 · Invalidate stale project facts
- [ ] **K15** UPGRADE · 020 · stage 7 · Revoke and delete across stores
- [ ] **K16** ADD · 020 · stage 7 · Retrieval quality suite
- [ ] **PI01** ADD · 020 · stage 7 · Scoped event input
- [ ] **PI02** ADD · 020 · stage 7 · Active goals
- [ ] **PI03** ADD · 020 · stage 7 · Unfinished work
- [ ] **PI04** ADD · 020 · stage 7 · Project changes
- [ ] **PI05** ADD · 020 · stage 7 · Deadlines
- [ ] **PI06** ADD · 020 · stage 7 · Resolved dependencies
- [ ] **PI07** ADD · 020 · stage 7 · Stale reports
- [ ] **PI08** ADD · 020 · stage 7 · Opportunities and risks
- [ ] **PI09** ADD · 020 · stage 7 · Validate evidence
- [ ] **PI10** ADD · 020 · stage 7 · Rank candidates
- [ ] **PI11** ADD · 020 · stage 7 · Dedupe expire cool down
- [ ] **PI12** ADD · 011 · stage 7 · Home cards
- [ ] **PI13** ADD · 011 · stage 7 · Daily briefing and project pulse
- [ ] **PI14** ADD · 020 · stage 7 · Dismiss and feedback
- [ ] **PI15** ADD · 020 · stage 7 · Explicit Task conversion
- [ ] **PI16** ADD · 020 · stage 7 · Per-source controls
- [ ] **R01** ADD · 005 · stage 9 · Coverage requirements
- [ ] **R02** ADD · 005 · stage 9 · Authorized provider discovery
- [ ] **R03** ADD · 005 · stage 9 · URL and content deduplication
- [ ] **R04** ADD · 005 · stage 9 · Inspection ledger
- [ ] **R05** ADD · 005 · stage 9 · Bounded workers
- [ ] **R06** ADD · 005 · stage 9 · Publication and retrieval dates
- [ ] **R07** ADD · 005 · stage 9 · Source classes
- [ ] **R08** ADD · 005 · stage 9 · Structured claims
- [ ] **R09** ADD · 005 · stage 9 · Contradictions
- [ ] **R10** ADD · 005 · stage 9 · Implementation versus marketing
- [ ] **R11** ADD · 005 · stage 9 · Access failures
- [ ] **R12** ADD · 005 · stage 9 · Multilingual synthesis
- [ ] **R13** ADD · 005 · stage 9 · Live coverage
- [ ] **R14** ADD · 005 · stage 9 · Partial exports
- [ ] **R15** ADD · 005 · stage 9 · Pause resume switch
- [ ] **R16** ADD · 005 · stage 9 · Completion gate
- [ ] **R17** ADD · 005 · stage 9 · Citation mappings
- [ ] **R18** ADD · 005 · stage 9 · Structured corpus export
- [ ] **R19** ADD · 005 · stage 9 · Selective refresh
- [ ] **R20** ADD · 005 · stage 9 · Include and exclude rules
- [ ] **AU01** WIRE · 010 · stage 7 · Scheduled Tasks
- [ ] **AU02** WIRE · 010 · stage 7 · Event triggers
- [ ] **AU03** WIRE · 010 · stage 7 · Verify occurrences
- [ ] **AU04** WIRE · 010 · stage 7 · Responsibility fences
- [ ] **AU05** UPGRADE · 010 · stage 7 · Deterministic prechecks
- [ ] **AU06** ADD · 010 · stage 7 · Batch and suppress no change
- [ ] **AU07** ADD · 010 · stage 10 · Optional compiler 024
- [ ] **AU08** ADD · 010 · stage 10 · Semantic demonstration capture
- [ ] **AU09** ADD · 010 · stage 10 · Typed conditional steps
- [ ] **AU10** ADD · 010 · stage 10 · Deterministic replay
- [ ] **AU11** ADD · 010 · stage 10 · Bounded assisted recovery
- [ ] **AU12** UPGRADE · 010 · stage 7 · Dry run
- [ ] **AU13** UPGRADE · 010 · stage 7 · Budget timeout retries
- [ ] **AU14** ADD · 010 · stage 10 · Distribute templates
- [ ] **AU15** ADD · 010 · stage 7 · Disabled imports
- [ ] **AU16** ADD · 010 · stage 11 · Future remote trigger host
- [ ] **AU17** ADD · 010 · stage 7 · Contention control
- [ ] **AU18** UPGRADE · 010 · stage 7 · Prioritized notifications
- [ ] **AU19** ADD · 010 · stage 7 · Authorized failure suspension
- [ ] **AU20** ADD · 010 · stage 7 · Net time saved
- [ ] **P01** UPGRADE · 017 · stage 8 · Separate preview and ingestion
- [ ] **P02** UPGRADE · 017 · stage 8 · Stream imports
- [ ] **P03** WIRE · 017 · stage 8 · All supported messages
- [ ] **P04** UPGRADE · 017 · stage 8 · Preserve branches
- [ ] **P05** UPGRADE · 017 · stage 8 · Preserve identities and timestamps
- [ ] **P06** UPGRADE · 017 · stage 8 · Resolve attachments
- [ ] **P07** UPGRADE · 017 · stage 8 · Idempotent repeats
- [ ] **P08** ADD · 017 · stage 8 · Resume imports
- [ ] **P09** ADD · 017 · stage 8 · Opt-in knowledge and instructions
- [ ] **P10** WIRE · 017 · stage 8 · Index imported chats
- [ ] **P11** ADD · 017 · stage 8 · Preview disclosures
- [ ] **P12** UPGRADE · 017 · stage 8 · Exact omissions
- [ ] **P13** ADD · 017 · stage 8 · Coworker and Routine portability
- [ ] **P14** WIRE · 017 · stage 8 · Backup restore UI
- [ ] **RV01** WIRE · 005 · stage 9 · Classify operations
- [ ] **RV02** UPGRADE · 005 · stage 9 · Capture eligible preimages
- [ ] **RV03** WIRE · 005 · stage 9 · Bind receipts
- [ ] **RV04** UPGRADE · 005 · stage 9 · Detect post-write conflicts
- [ ] **RV05** ADD · 005 · stage 9 · Authorize undo
- [ ] **RV06** ADD · 005 · stage 9 · Compensating actions
- [ ] **RV07** ADD · 005 · stage 9 · Recover interrupted undo
- [ ] **RV08** UPGRADE · 005 · stage 9 · Show precise availability
- [ ] **RV09** ADD · 005 · stage 9 · Shadow preview
- [ ] **RV10** ADD · 005 · stage 9 · Unified flight recorder

## Contract review

[Architecture, draft schemas, proposed Operator operations and acceptance cases](DESIGN-REVIEW-HLD.md) cover the eight design reviews. Implementation and promotion remain open.
