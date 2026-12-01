# LiteCowork Extrapolated Platform Architecture & Competitive Amendment (2026-11-29)

**Status:** `TARGET / PROPOSED AMENDMENT` (not an assertion of `CODE`, `SERVED`, `INTEGRATED`, or `QUALIFIED` status).  
**Authority Relationship:** Extends existing canonical domain owners per [`ARCHITECTURE.md`](../ARCHITECTURE.md) and [`docs/README.md`](README.md). Zero duplicate runtimes, duplicate Task/Trust/Agent/Artifact authorities, or unratified scope claims are introduced. Existing repository contracts remain authoritative until amended, migrated, implemented, and qualified.

## 1. Product Mandate & Core Separation

LiteCowork is a **local-first, provider-independent intelligence and execution environment** that makes user-owned native AI agents (Claude Code, Codex, OpenCode, Qwen Code, Kimi Code, DeepSeek Harness, ZCode, Grok Build, Cline, and other CLI/ACP harnesses) systematically more capable than they are when used independently.

- **LiteCowork owns the work:** Workspace/Conversation/Task/Attempt identity, Trust/Approvals, EffectHost, durable event journal, verification, Resource/Artifact/Memory ownership, Intelligent UI renderer, and cross-agent coordination.
- **Native harnesses own reasoning:** Model selection, native subscriptions/credentials, private reasoning loops, native coding tools, and native subagents.
- **LiteSPM owns packages:** Catalog discovery, version/digest locking, host-specific managed-profile installation, transactional receipts, drift detection, and clean removal.

Simple native chat must never initialize the full execution stack (computer drivers, artifact engines, multi-agent schedulers). Optimization removes duplicate authority, processes, and prompt bloat without removing user capabilities.

## 2. Controlling Decision Register (`DEC-01`–`DEC-16`)

| ID | Controlling Target Decision | Canonical Owner(s) to Extend | Supersedes / Clarifies |
| --- | --- | --- | --- |
| `DEC-01` | Consolidate into **7 logical execution planes** inside the existing Rust daemon (9 original fabrics are feature groupings only; zero extra daemons). | `ARCHITECTURE.md`, `SERVICES.md` | Separate runtime or daemon per fabric |
| `DEC-02` | Promote automatic [LiteSPM](LITESPM-LITECOWORK-INTEROP-LLD.md) managed-profile integration from deferred marketplace to **Wave 1 BYOA augmentation dependency** for *fully integrated* agents (native-only chat remains usable without it; installation never implies action authorization). | `specs/013-*`, `LITESPM-INTEGRATION-PLAN.md`, `B-46` | Feature 013 deferred status |
| `DEC-03` | Ship **one logical Bridge MCP** + capability-dependent skills + supported native lifecycle projection; lazy-activate standard providers; keep third-party optional; do **not** make progressive tool compression an unconditional default (`CA-003`/`CA-004`/`CA-005`). | `CAPABILITY-FABRIC.md`, `AGENT-FABRIC.md` | 40 MCP servers per agent; static 12–16 tool default |
| `DEC-04` | **5-Output Agent Capability Compiler** generating independently revisioned & qualified Tool, Guidance, Policy, Result, and Lifecycle projections pinned to `(session_id, revision, schema_digest, implementation_digest)` (`CA-010`–`CA-012`). | `CAPABILITY-FABRIC.md`, `B-47` | Tool-only compiler; blanket generic `invoke_capability` |
| `DEC-05` | Replace linear `T0`–`T4` tiers with multidimensional `AgentIntegrationManifest` + **4-Dimension Assurance Model** (`Observability`, `Mediation`, `Containment`, `Verification`) and 3 execution profiles (`Native`, `Managed`, `Contained`). | `AGENT-FABRIC.md`, `TRUST.md` | Single linear integration tier or single assurance label |
| `DEC-06` | Keep existing `Task`/`Attempt` ownership; model `WorkContract` as a portable projection; require **actual write-ownership fencing** (never prompt-only handoff; `SP04 HO-04`, `RE-03`, `CA-017`/`CA-018`). | `TASK-RUNTIME.md`, `DELEGATION.md`, `B-48` | Claiming lossless private-session teleportation |
| `DEC-07` | Separate **canonical typed tool results** from native transport delivery, UI rendering, and verification evidence; retain `EffectDisposition` independently of tool-result delivery failure (`CA-011`, `CA-015`, `CA-016`). | `CAPABILITY-FABRIC.md`, `CAPABILITY-INVOCATIONS.md` | Treating native tool delivery failure as proof of no external effect |
| `DEC-08` | Trusted approvals require session-scoped `ApprovalCorrelation`, decoupled `ApprovalDeliveryState` vs `ApprovalDecisionState`, 5 independent deadlines (`Client`, `Observer`, `Approval`, `Invocation`, `Task`), and exact affected-row CAS (`CA-001`, `CA-002`, `CA-014`, `CA-019`). | `TRUST.md`, `STORAGE.md` | Global native tool-call IDs; observer timeout cancelling approval |
| `DEC-09` | **Semantic Digital Twin** is a scoped, expiring `WorldObservation` projection over existing `Resource`s (no second DB); prefer `API -> Native Doc/DB -> DOM/CDP -> OS Accessibility -> Vision -> Coordinate` with freshness revalidation (`CA-009`). | `ENVIRONMENTS.md`, `WORLD-RESOURCES.md`, `COMPUTER-OBSERVATION-AND-CONTROL-LLD.md` | Continuous whole-desktop screenshots; separate twin DB |
| `DEC-10` | **Intelligent UI 2.0**: 4 rendering routes (`Automatic semantic`, `Declarative RichPresentation`, `MCP Apps`, `Isolated generated apps`), 7 presentation levels, bidirectional typed state (`InterfaceDocument`, `InteractionEvent`, `PresentationAction`), Reverse Tool-to-UI, `SemanticAnnotation`, and `VoiceEvent` (`CA-021`). | `PRESENTATION-RUNTIME.md`, `RICH-RESPONSE.md`, `INTERACTIVE-ARTIFACT-RUNTIME.md`, `B-48` | Output-only chat renderer; untrusted JS with desktop privileges |
| `DEC-11` | **Outcome-Aware Capability Evolution**: evaluate skills/workflows on 4 separate metrics (`Exposure`, `Selection`, `Execution`, `Effectiveness` — `CA-007`), use crash-recoverable `PackageMoveIntent` (`CA-008`), and require sandbox evaluation + human review before promotion. | `LEARNING.md`, `LITESPM-LITECOWORK-INTEROP-LLD.md` | Invocation count as effectiveness; self-rewriting trusted runtime |
| `DEC-12` | **Living Computational Artifacts** (`ArtifactDependencyEdge` with `DETERMINISTIC` / `NATIVE_AGENT` / `MANUAL` selective recomputation) & semantic `ProcedureStep` workflows reuse `Resource`, `Artifact`, `Task`, `Evidence`, and `Routine` owners. | `ARTIFACTS-EVIDENCE.md`, `ROUTINES.md`, `AUTOMATION.md` | Silent historical overwrites; duplicate schedulers |
| `DEC-13` | Resource-region concurrency scheduler (`OperationConflictSet` — `CA-013`), composed 6-type fork taxonomy (`CA-017`), `ExperimentBranch` (Parallel Reality Engine), and state-valid Cross-Harness Recovery Planner (`CA-022`). | `TASK-RUNTIME.md`, `ENVIRONMENTS.md` | Global parallel-safe flag; timeout-only recovery |
| `DEC-14` | **Continuous Objective Readiness** (`ObjectiveReadiness`) monitors accepted objectives deterministically; `IntentHypothesis` proposals require explicit confirmation unless covered by pre-existing scoped authority. | `LEARNING.md`, `RESPONSIBILITIES.md`, `specs/020-*` | Treating predicted intent as implicit authorization |
| `DEC-15` | **Adaptive Execution Portfolio**: use qualification & outcome evidence to choose per-phase combinations of native harnesses, deterministic tools, placement, and independent verifiers (explicitly allowing "no LLM needed"). | `DELEGATION.md`, `TASK-RUNTIME.md` | Single-agent static selection by model reputation |
| `DEC-16` | **Wave W0 reliability gates precede W1–W9 expansion.** Close confirmed P0 code/schema/bridge/CI defects and qualify native packaged chat before building Wave 1+ expansions. | `V1-RELEASE-BACKLOG.md`, `IMPLEMENTATION-MASTER-PLAN.md` | Building new capabilities on a broken baseline |

## 3. Seven Logical Execution Planes & 30-Feature Consolidation

All 30 user-requested capabilities are preserved and extrapolated without spawning 30 independent subsystems:

| Logical Plane | Existing Canonical Owners | Consolidated Features (from 30-Item List) |
| --- | --- | --- |
| 1. **Work & Objective Plane** | `TASK-RUNTIME.md`, `DELEGATION.md`, `ROUTINES.md`, `AUTOMATION.md`, `RESPONSIBILITIES.md` | `#1` Autonomous Task Assistant, `#2` Multi-Agent AI System, `#22` Intelligent Workflow Automation, `#25` Real-Time Task Tracking, `#30` Autonomous Multi-Step Execution |
| 2. **Agent & Capability Plane** | `AGENT-FABRIC.md`, `AGENT-CONTROL.md`, `CAPABILITY-FABRIC.md`, `CAPABILITY-INVOCATIONS.md`, `LITESPM-*` | `#15` AI Coding Agent, Capability Compiler, LiteSPM Augmentation, Capability Composition |
| 3. **Digital World & Perception Plane** | `WORLD-RESOURCES.md`, `ENVIRONMENTS.md`, `CHROME-BROWSER-LLD.md`, `COMPUTER-OBSERVATION-AND-CONTROL-LLD.md` | `#4` Digital Twin, `#6` Computer Vision, `#7` 3D Spatial Mapping, `#16` Browser Automation, `#20` Smart PC Automation, `#21` Real-Time System Monitoring, `#29` Natural Language Computer Control |
| 4. **Knowledge, Memory & Artifacts Plane** | `CONTEXT.md`, `ARTIFACTS-EVIDENCE.md`, `STORAGE.md` | `#10` Infinite Context Memory, `#14` AI Research Agent, `#17` PDF/Word/PPT/XLSX Generation, `#26` Personal Knowledge Management |
| 5. **Adaptive Intelligence & Experimentation Plane** | `LEARNING.md`, `TASK-RUNTIME.md` (`ExperimentBranch`) | `#3` Predictive Intelligence, `#5` Self-Evolving Intelligence, `#8` Parallel Scenario Simulation, `#11` Intent Prediction, `#12` Self-Repair, `#23` Decision Support, `#24` Adaptive Learning |
| 6. **Intelligent Interaction Plane** | `PRESENTATION-RUNTIME.md`, `RICH-RESPONSE.md`, `DESKTOP-SHELL-LLD.md`, `INTERACTIVE-ARTIFACT-RUNTIME.md` | `#13` Mission Control Dashboard, `#18` Multilingual Voice Assistant, `#19` 3D Holographic Interface (optional projection with accessible 2D equivalent) |
| 7. **Distributed Placement & Cross-Cutting Assurance Plane** | `TRUST.md`, `SECURITY.md`, `NETWORK-SECURITY.md`, `RUNTIME-LIFECYCLE.md`, `RUNTIME-MESH.md` | `#9` Cross-Device Intelligence, `#27` Advanced Security & Permissions, `#28` Mobile-Laptop Sync, 4-Dimension Assurance |

## 4. Competitive Source-Level Refinements (`CA-001`–`CA-022`)

Grounded in pinned source inspections across DuskBot (`f9fc4ea`), ModelStudio OpenWork (`27d65b7`), ZCode (`a4b4445`), DeepSeek Harness (`841f76d`), Qwen Code (`62df22e`), Codex (`8b2a4a4`), Kimi CLI (`9ab1286`), OpenCode (`7e1e029`), and Qwen Live Harness (`b2d17b8`):

| Audit ID | Source Pattern | Required LiteCowork Contract | Priority | Target Owner |
| --- | --- | --- | --- | --- |
| `CA-001` | ZCode `broker.ts` sync throw leaks pending approval | Separate `ApprovalDeliveryState` & `ApprovalDecisionState`; durable approval persistence | `P0` | `TRUST.md` |
| `CA-002` | ZCode alias scan on tool-call ID | Session/incarnation-scoped `ApprovalCorrelation` (`approval_id`, `agent_session_id`, `native_request_id`, `intent_digest`) | `P0` | `TRUST.md` |
| `CA-003` | DuskBot 6-req eval ($0.58 compressed vs $0.56 full) | Adaptive exposure strategy (full, task-scoped, progressive, native search); never unconditional compression | `P0` | `CAPABILITY-FABRIC.md` |
| `CA-004` | DuskBot generic dispatch breaks recovery & native perms | Canonical `EffectIdentity` independent of presentation name; preserve native tool names where required | `P0` | `CAPABILITY-FABRIC.md` |
| `CA-005` | DuskBot omits OS/org/plugin/frontmatter policy sources | `PolicySourceObservation` coverage manifest; refuse permission-altering optimizations on `Opaque` sources | `P0` | `AGENT-FABRIC.md` |
| `CA-006` | DuskBot truncated args lose tool attribution | Persist `InvocationAttribution` independently of display/redacted args | `P0` | `CAPABILITY-FABRIC.md` |
| `CA-007` | OpenWork skill curator tracks invocations, not outcomes | `SkillEvaluation` separating Exposure, Selection, Execution, and Verified Effectiveness | `P1` | `LEARNING.md` |
| `CA-008` | OpenWork dir move lacks crash-recovery intent | Durable `PackageMoveIntent` reconciling `(Present/Absent)` matrix on restart | `P1` | `LITESPM-LITECOWORK-INTEROP-LLD.md` |
| `CA-009` | OpenWork MCP timeout leaves OS child running | Nested deadline hierarchy + `CancellationOutcome` (`NotDispatched`, `Quiescent`, `CancellationRequested`, `StillExecuting`, `ExternalOutcomeUnknown`) | `P0` | `TRUST.md`, `ENVIRONMENTS.md` |
| `CA-010` | DeepSeek `ToolStep` pins exact tool definitions | `CapabilityProjection` pinned to `(session_id, revision, schema_digest, implementation_digest)` | `P0` | `CAPABILITY-FABRIC.md` |
| `CA-011` | DeepSeek separates canonical result from UI/model view | Typed canonical result shared by bounded agent summary, UI chart, and verifier | `P1` | `CAPABILITY-FABRIC.md`, `PRESENTATION-RUNTIME.md` |
| `CA-012` | DeepSeek couples procedural guidance to active scope | `GuidanceBinding` deriving active skills strictly from available scoped capabilities | `P1` | `CAPABILITY-FABRIC.md` |
| `CA-013` | DeepSeek bounded parallel tools with ordered settlement | Cross-agent `OperationConflictSet` (`reads`, `writes`, `exclusive_resources`, `external_effect_domains`) | `P1` | `TASK-RUNTIME.md` |
| `CA-014` | Qwen repeatable-read approval race | Exact affected-row (`== 1`) CAS + atomic receipt/event commit across SQLite & future distributed stores | `P0` | `TRUST.md`, `STORAGE.md` |
| `CA-015` | Codex dynamic tool transport error masks external commit | `DynamicToolSettlement` separating `delivery_status` from `effect_disposition` | `P0` | `CAPABILITY-FABRIC.md` |
| `CA-016` | Codex media URL restrictions | `MediaResult` honoring native support, byte budgets, and `disclosure_policy_ref` (never auto-uploading private screenshots) | `P1` | `CAPABILITY-FABRIC.md` |
| `CA-017` | Kimi session fork skips workspace/git/effect state | Composed 6-type fork taxonomy (`Conversation`, `Context`, `Workspace`, `Task`, `Simulation`, `Application`) | `P1` | `TASK-RUNTIME.md` |
| `CA-018` | Kimi best-effort JSONL skip hides transcript loss | `ContinuationSnapshot` with explicit `SnapshotIntegrity` (`Exact`, `RecoveredWithOmissions`, `Incomplete`, `Corrupt`) | `P1` | `TASK-RUNTIME.md` |
| `CA-019` | Kimi observer timeout cancels shared approval | 5 independent deadlines (`Client`, `Observer`, `Approval`, `Invocation`, `Task`) | `P0` | `TRUST.md` |
| `CA-020` | OpenCode concurrent MCP toggles risk partial apply | Transactional `SessionPreparationPlan` (`READY`, `PARTIALLY_APPLIED`, `CONFLICT`, `ROLLED_BACK`, `OUTCOME_UNKNOWN`) | `P0` | `AGENT-FABRIC.md` |
| `CA-021` | Qwen Live classifies safe voice announcements | `VoiceEvent` consuming trusted semantic events only (never raw tool output; never authoritative approval) | `P1` | `PRESENTATION-RUNTIME.md` |
| `CA-022` | ZCode preserves failed attempts with typed recovery actions | Cross-Harness Recovery Planner exposing only state-valid actions (no ordinary retry on unknown external effects) | `P1` | `TASK-RUNTIME.md` |

## 5. Sequenced Delivery Waves (`W0`–`W9`) & Qualification Gates

- **Wave W0 (Mandatory Prerequisite):** Close all confirmed P0/P1 code, schema, Tauri bridge, and CI-validator defects (see [`V1-RELEASE-BACKLOG.md`](V1-RELEASE-BACKLOG.md)) and qualify packaged native Windows/Linux chat (`E2E-01`).
- **Wave W1:** Amend Feature `013` (`B-46`), pin LiteSPM managed-profile compiler & `PackageMoveIntent` (`CA-008`), deliver inspect/compile/prepare/apply/qualify/remove lifecycle (`DEC-02`, `CA-005`, `CA-020`).
- **Wave W2:** 5-Output Capability Compiler (`B-47`), pinned `CapabilityProjection`, `GuidanceBinding`, `InvocationAttribution`, `DynamicToolSettlement`, `MediaResult`, and behavioral qualification probes (`CA-003`/`004`/`006`/`010`/`011`/`012`/`015`/`016`).
- **Wave W3:** Trusted approval correlation/delivery/deadlines, `CancellationOutcome`, Intelligent UI 2.0 structured ingress & bidirectional actions, and `VoiceEvent` (`CA-001`/`002`/`009`/`014`/`019`/`021`).
- **Wave W4:** End-to-end research, coding, Office (`PDF`/`DOCX`/`PPTX`/`XLSX`), managed Browser, and Semantic Computer workflows behind `InteractionCapability` (`DEC-09`).
- **Wave W5:** Portable `WorkContract` handoff with write-ownership fencing, `OperationConflictSet` concurrency scheduler, 6-type forks, `ContinuationSnapshot`, and Recovery Planner (`CA-013`/`017`/`018`/`022`).
- **Wave W6:** Shared organizational knowledge with provenance/invalidation and Living Computational Artifacts (`ArtifactDependencyEdge`, `EvidenceChallenge` — `DEC-12`).
- **Wave W7:** Semantic `ProcedureStep` compilation from demonstrations, outcome-aware `SkillEvaluation`, `CapabilityEvolutionCandidate`, and agent-created capability packages (`CA-007`, `DEC-11`).
- **Wave W8:** Continuous `ObjectiveReadiness`, Adaptive Execution Portfolio (`DEC-14`, `DEC-15`), and Personal Operations Center.
- **Wave W9:** Cross-device `DeviceCapabilityManifest` federation, Parallel Reality Engine (`ExperimentBranch`), Personal Application Marketplace, and optional 3D spatial projection.

All waves are verified against **22 cross-harness regression tests (`COMP-001`–`COMP-022`)**, **25 fault-injection tests (`FI-01`–`FI-25`)**, and **A–H controlled ablation configurations** defined in [`TESTING.md`](TESTING.md) and [`ACCEPTANCE-AND-E2E-PLAN.md`](ACCEPTANCE-AND-E2E-PLAN.md).
