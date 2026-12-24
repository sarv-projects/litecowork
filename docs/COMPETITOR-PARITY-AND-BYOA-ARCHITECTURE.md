# LiteCowork UI Overhaul, Competitor Absorption & BYOA Memory Architecture

## 1. Brutal UI/UX Teardown vs. Competitors

Comparing the current LiteCowork desktop UI against **Claude Cowork**, **Manus 2.0 / Cue**, and **Grok Bot**:

| Defect in Current LiteCowork | Why It Looks Like a Hobby Project | Competitor Standard to Match | Fix Status |
| :--- | :--- | :--- | :--- |
| **Double chevrons (`▾ ⌄`) on `<select>`** | Native browser arrow + custom chevron rendered side-by-side in workspace picker (`V1 Release Qualific...`) and chatbar agent picker. | Single crisp chevron, custom pill styling (Claude `Opus 4.6 ▾`, Manus `Manus 2.0 Lite ▾`). | **Fixed** (`appearance: none` in `styles.css` & `conversations-page.css`). |
| **Harsh blue WebView2 focus ring** | Default Chromium outline box around the composer `<textarea>` breaks the rounded card aesthetic. | Soft border elevation on focus, zero raw browser outline. | **Fixed** (`conversations-page.css`). |
| **Floating `↓` scroll button on empty welcome** | Overlaps the `"Get things done"` starter card when there are 0 messages. | Only render scroll-to-bottom when a conversation has scrollable messages. | **Fixed** (`ConversationStreamView.tsx`). |
| **Missing Model Picker in main chatbar** | `Cache-Control: no-store` was rejected by `crates/operator-ipc/src/lib.rs` (`HeaderKind::Request`), causing `get_agent_control_descriptor` and `refresh_agent_control_descriptor` to fail before hitting the daemon — hiding the model picker and blocking agent enable. | First-class Agent + Model + Effort pills directly in the composer (Claude Cowork & Manus 2.0). | **Fixed** (`operator-ipc` now allows `cache-control` on requests). |
| **Engineering jargon in user copy** | `"Messages go to the native agent you select, which owns its own reasoning, models and tools. Ordinary chat does not create a Task or require a Coworker."` Reads like a spec doc, not a product. | Short, confident 1-line prompts (`"Let's knock something off your list"`, `"What can I do for you?"`). | **Next UI wave** (copy & layout polish). |
| **Sidebar `"Retry Goals"` error clutter** | Exposing raw partial-load warnings and retry buttons directly in the main navigation sidebar on first launch. | Silent background retry with subtle status dot; clean nav (`New task`, `Library`, `Skills`, `Automations`, `Computers`). | **Next UI wave**. |
| **No split-pane live Workbench / Preview** | Chat is full-width centered void with no visible live terminal, artifact preview, or progress rail. | **Claude Cowork**: 3-column (`Nav | Chat | Progress + Artifacts + Context`). **Manus 2.0**: Split live Computer/Terminal/Preview with timeline scrubber + `Rollback`. **Grok Bot**: Live bot screen thumbnail + active Routines rail. | **Next UI wave** (upgrade right-hand `WorkbenchPanel` into a live split-pane Preview/Terminal/Progress/Context rail). |

---

## 2. Competitor Capability Absorption Matrix

| Capability | Grok Bot | Meta Muse | Claude Cowork | Manus 2.0 / Cue | Perplexity Computer / Vellum | LiteCowork Current State | What LiteCowork Must Build / Absorb |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Full Knowledge Work** (research, writing, PDF/DOCX/XLSX/PPTX, charts, web apps, media, code) | Cloud VM + browser + tools | Secure VM + skills | Local folder + artifacts + code | Cloud sandbox + Library + Websites/Slides/Video | Multi-model routing + background research | BYOA agents (OpenCode, Codex, Claude, Antigravity) + `ArtifactWorkbench` + `RichPresentation` | Ship curated **built-in Skill Packs** (Docs/PDF/Sheets/Slides/WebApp/Data-Chart) installable via LiteSPM so any BYOA agent produces rich deliverables out of the box. |
| **Isolation & Safety** | Firecracker microVM per user + Network Controls | Muse Secure VM + **Sentinel** (separate permission authority outside agent) + independent prompt-injection classifiers | Local VM / folder scoping | Cloud Linux/macOS/Windows sandbox | Sandboxed cloud runtime | **Windows B-35 zero-capability AppContainer + Job Object** (43/43 passing) + Linux cgroups + `domain-rag` `detect_embedded_instructions` | Add **Sentinel-style Egress & Action Policy Engine** in `litecoworkd` with plain-language `"Ask first"` / `"Allow automatically"` rules (pause before email, spend, delete, publish) + scoped grants (one-time / session / task / time-bounded). |
| **Passwords & Payments** | **Vault -> 1Password -> Secure Form** fallback (never paste secrets in chat) | **Surrogate Credentials** (agent only sees fake token; Sentinel swaps real secret at network boundary) + Stripe Link virtual cards | Local OS / connector auth | Browser session takeover | Connected OAuth | `agent_credentials_routes.rs` (OS keyring / DPAPI) | Implement **Credential Broker + Surrogate Token Proxy + Secure Form Popup**: when a BYOA agent or browser hits a login/payment wall, LiteCowork checks OS Vault -> 1Password CLI -> pops a **native Secure Form modal** (never touching chat history) and injects surrogate tokens at the operator/MCP boundary. |
| **Multi-Agent / Specialist Chains** | Bots message each other, group chats, pass artifacts down pipeline | Single-agent + sub-skills | Chat / Cowork / Code modes | Parallel tasks + sub-agents | Multi-model specialist routing | `Coworkers`, `DelegationProfiles`, `Task` -> `PlanRevision` -> `Steps` | Add **Specialist Pipelines & Shared Team Threads**: let Coworkers hand off pinned `ArtifactVersion` outputs to the next Coworker in a chain and surface one unified review in `Needs You`. |
| **Live Virtual Screen & Persistent Computer** | Parallel bots on separate virtual screens you can watch live | Live VM view | Live command output + Artifacts | Split-pane live Terminal/Browser + **Timeline Scrubber (`Live`)** + **`Rollback`** | Background cloud computer | Per-Task isolated environment + `TaskPresentationPanel` | Add **Live Execution Pane** in `WorkbenchPanel` showing real-time terminal/browser frames, step progress stepper, artifact live preview, and git/snapshot `Rollback`. |
| **Memory & Work Logs** | Shared `About you` + per-Bot `Rules` + dated `Work log`; ask `"What do you remember?"` | Scoped memory | Local project context | Project instructions + Library | Vellum: `MEMORY.md` + `USER.md` + SQLite FTS + procedural skills | `WorkspaceInstructions` + `domain-rag` (pinned revision citations, lexical index, `WorkspaceReplicationPolicy`) | Build **3-Tier BYOA Memory System** (details in Section 3 below) exposed to every BYOA agent via a local **LiteCowork Memory MCP Server**. |
| **Connected Apps, Schedules & Teach-by-Example** | Gmail, Drive, Calendar, Slack, Notion, Granola + schedules + triggers + walk-through-once -> Skill | Connector permissions via Sentinel | Folder + MCP connectors + plugins | `Plugins & Skills` marketplace + `Automations` (Schedule / Trigger / Advanced NL) | Connected research tools | `Automations`, `Routines`, `DiscoverPage` (LiteSPM + MCP), `SkillProposal` (`DEMONSTRATION`, `LEARNING_CANDIDATE`) | Wire **3-card Automation Wizard** (Schedule / Event Trigger / Natural-Language Rule), **Teach-by-Example recorder** -> `SkillProposal`, and 1-click OAuth/MCP connectors (Gmail, Drive, Calendar, Slack, Notion, GitHub). |

---

## 3. LiteCowork BYOA Memory & Proactivity Architecture

Because LiteCowork is **Bring-Your-Own-Agent (BYOA)** (OpenCode, Codex, Claude Code, Antigravity), memory and proactivity **cannot** live inside any single vendor's proprietary backend. LiteCowork's local daemon (`litecoworkd`) must own memory, rules, and triggers — and project them cleanly into any ACP/MCP agent.

### 3.1 Three-Tier Local Memory Store (Owned by `litecoworkd` + SQLite)
1. **Tier 1 — User Profile Memory (`About You`, cross-workspace):**
   - Name, timezone, role, formatting/style preferences, explicit `"always/never"` rules.
   - Strictly excludes credentials, payment cards, and raw secrets (those stay in OS Vault / Credential Broker).
2. **Tier 2 — Workspace & Coworker Memory (`Rules` + `Work Log`):**
   - `WorkspaceInstructions` (already in `storage-sqlite`) for durable workspace rules.
   - Dated **Work Log** entries automatically summarized after every settled `Task` or `Conversation` (storing `summary`, `decisions`, `artifact_refs`, `source_conversation_id`, `created_at`).
   - Users can inspect, edit, or delete any entry in UI or ask in chat: *"What do you remember about me / this workspace?"*
3. **Tier 3 — Grounded Knowledge Base (`domain-rag`):**
   - Workspace `Resources` & committed `ArtifactVersions` indexed via `LocalLexicalRetrievalProvider` (and pluggable local/cloud embedding `RetrievalProvider`).
   - Every chunk carries `resource_revision_id`, `content_digest`, `TextSpan`, and passes `detect_embedded_instructions()` so poisoned documents are tagged `EmbeddedInstructionDetected` and **never** promoted to agent instructions.

### 3.2 How BYOA Agents Fetch Memory (Dual-Path Protocol)
1. **Path A — Deterministic Pre-Turn Context Pack (Zero-Tool Baseline):**
   - Before dispatching any ACP `session/prompt`, `litecoworkd` assembles a bounded, token-budgeted **Context Pack** (e.g., <= 2 KB of Tier-1 `About You` + Tier-2 active `Rules` + last 3 relevant `Work Log` items + top pinned `domain-rag` citations) and injects it as structured untrusted-data vs. trusted-rules sections.
   - Works identically across OpenCode, Codex, Claude, and Antigravity even if the agent makes zero tool calls.
2. **Path B — Local `litecowork-memory` MCP Server (On-Demand Deep Recall):**
   - `litecoworkd` exposes an authenticated local stdio/IPC MCP server automatically attached to every BYOA ACP session with 5 narrow tools:
     - `memory_search(query, scope="workspace|user|work_log", limit)` -> returns grounded snippets + citations (`domain-rag`).
     - `memory_save(kind="rule|fact|work_log", content, requires_approval)` -> writes to SQLite (or queues a proposal in `Needs You` if policy requires confirmation).
     - `workspace_read_resource(resource_id, revision_id)` -> reads pinned `Resource` bytes within `CapabilityGrantResourceScope`.
     - `vault_request_credential(service, purpose)` -> returns an opaque **surrogate token** (or triggers the native **Secure Form** popup on the user's desktop) — never raw secrets.
     - `coworker_handoff(target_coworker_id, artifact_refs, instruction)` -> passes committed artifacts to a specialist Coworker in a pipeline.

### 3.3 Proactivity & Auto-Review Engine (BYOA-Agnostic)
- **Trigger Host (`domain-responsibility` + `Automations`):** `litecoworkd` runs schedules (cron/interval), file/folder watchers, and connector event triggers locally — waking the configured BYOA lead agent only when a trigger fires.
- **Auto-Review Gate (Meta Muse Sentinel + Grok Bot Auto-Review):**
  - Every unattended or high-stakes action (`email.send`, `payment.execute`, `file.delete`, `git.push`, `publish`) is intercepted at the operator/MCP boundary against user-defined plain-language rules.
  - Low-risk reads/drafts run autonomously; high-stakes actions pause as a **Draft / Pending Approval** in `Needs You` with a desktop notification, never silently executing.
