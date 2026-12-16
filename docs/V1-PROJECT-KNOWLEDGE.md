# Project knowledge and delegated work

See the [local implementation queue](IMPLEMENTATION-QUEUE.md) and [delivery checks](DELIVERY-CONTRACT.md) for outstanding work and separate holds.

Design proposal for 003, 001, 007, 008, 010, 016 and 023. Existing product scope and owner decisions govern. A Project opens a Workspace. A notebook is a saved source selection inside it. Neither creates another identity or permission system.

## What works and what breaks

The authenticated [retrieval handler](../apps/litecoworkd/src/rag_retrieval_operator.rs) and [scope](../crates/domain-rag/src/scope.rs) support pinned lexical retrieval. The current text index admits selected UTF-8 types up to 1 MiB. Successful upload alone says nothing about searchability. Local model inventory proves no embeddings. [Projects](../apps/litecowork-ui/src/projects/WorkspaceProjectsPage.tsx) opens Workspaces. [Decoder](../apps/litecowork-ui/src/resources/retrieval-grounding.ts) has no demonstrated send integration. [v39](schemas/sqlite-v39.sql) stores receipts and attachments. Its composite receipt reference checks Workspace but permits another turn in that Workspace. Reproduced using minimal parent tables and real v39 DDL. [Guard](schemas/drafts/byoa-v1/receipt-turn.sql) is a tested draft. Review later migrations and preflight mismatches before allocating a migration. Keep old migrations immutable. Independently validate cited revision membership and digest in the owning transaction. The guard alone accepts empty citation lists.

## User journey

Projects > open or create > Sources | Chats | Notes | Work | Outputs. Retain existing Library, Tasks and Artifact identities. Show project instructions with revision, scoped history switch, selected count, indexing failures and last refresh. Default to project-only history. Never combine unrelated project memory. Sharing requires separate membership, role and revocation support. No shared access by default.

On wide screens use a source rail, chat and optional evidence inspector. On narrow screens use a focus-trapped source sheet with focus return. Show Selected sources, Project search or Web + sources before send. Distinguish external evidence in answers. A source chip opens the exact revision and highlights the cited range. Warn if superseded. Missing access hides the excerpt. Save an answer as a linked note, then optionally generate a study guide, quiz, flashcards, timeline, comparison, chart or narrated overview. Generated notes enter future retrieval only by explicit selection with lineage. Use short opacity transitions, preserve scroll anchors, disable movement for reduced motion and announce final state once.

## Grounded send contract

1. Save a versioned selection with workspace, selection id, revision, label, pinned resource/revision/digest triples, history policy and instruction revision. Resolve active Resources on send. Prompt content cannot expand scope. Never omit scope for an empty selection since omission searches the whole active Workspace.
2. Preview via existing POST /v1/resources/retrieval. Example shape with placeholders follows. Use GET /v1/resources/{resource_id}/index-state to explain skipped sources.

```json
{"query":"Which expenses changed?","scope":[{"resourceId":"RESOURCE","resourceRevisionId":"REVISION","contentDigest":"sha256:REPLACE_WITH_64_HEX"}],"maxResults":8,"requestId":"review-001"}
```

3. Extend existing typed send with selection id, expected selection revision, mode and instruction revision. Derive actor, Workspace and route from authenticated state. Server resolves again, intersects source grants, Coworker policy, placement and token budget. Do retrieval outside the write lock. Recheck all versions inside admission. On change require review. Atomically commit Turn, receipt, exact attachments and outbox. Same idempotency key and same request returns original admission. Changed input conflicts. Keep previews read-only.
4. Dispatch only after latest authorization check. Serialize bounded untrusted evidence blocks with citation IDs via supported native input. For iterative search expose only a scoped, read-only Capability Fabric operation bound to the same selection. No generic shell or unrestricted file access in sources-only mode. If native agent tools cannot be constrained, withhold strict mode. Never install packages from document instructions. On agent switch rebuild evidence for the destination and obtain any required disclosure grant.
5. Attribute each material claim to returned IDs. Validate IDs, byte boundaries, exact quote, content digest and access. Separate computed results and interpretation. A valid locator alone cannot prove entailment. With insufficient evidence ask for sources, with provider failure offer retry. Never silently switch to general or web answers. Keep a Context Used view separating retrieved, actually disclosed and cited passages.
6. Proposed projection events for owner review are selection changed, index state changed, evidence admitted, citation verified or rejected, source revoked. Map to existing envelopes before adding names. Include event identity, Workspace, aggregate revision, turn where applicable and opaque references. Avoid raw queries and source text in logs. Invalidate derived caches on revocation. On restart reconcile outbox and recheck access before replay.

## Index evolution

Keep source identity, authorization, provenance and deletion in Core. Use qualified providers for PDF text and OCR with page coordinates, Office sections, sheets and cells, slide elements, HTML snapshots and timestamped transcripts. Record extractor version, language, errors and coverage per segment. Bound decompression, page count and bytes. Disable macros and external links. Index revision-addressed chunks preserving headings and tables. Compare lexical baseline with authorized semantic candidates, reciprocal rank fusion and optional reranking. Filter permissions before scoring. Deduplicate overlapping spans and diversify sources. Change index generation atomically. Revoke immediately across lexical, vector, summaries, previews and caches. Offline mode never uploads documents for embedding.

## Workload qualification

| Journey | Required implementation and proof |
|---|---|
| Study and research | Ask across conflicting editions and scanned pages. Replay pinned citations after refresh. Abstain on missing evidence. Measure recall at k, quote accuracy, claim support, abstention, cost and p95 over a versioned multilingual set. |
| Data and finance | Import CSV/XLSX with explicit types, locale, currency, timezone and null policy. Execute pinned SQL or isolated analysis on a snapshot. Use decimal arithmetic, reconcile totals and duplicate transactions, save formulas, query, source hashes and charts. Demonstrate a corrected statement invalidates the prior report. No trading or funds movement. |
| Persistent trackers | Store a versioned dataset Artifact with typed columns, row IDs, units and source keys. Manual edits check revision. Automation upserts by source key and observation window. Retry without duplicates, preserve edits on conflict, show last successful refresh and suppress unchanged notifications. |
| Documents | Generate editable report, slide deck and spreadsheet from verified data. Reopen, recalculate, render and compare with source values before completion. |
| Daily assistance | Extract meeting actions with citations, preview recipients, dates and timezone. Saving a draft, scheduling and sending require distinct capabilities. |
| Travel | Search authorized inventory, normalize fare, fees, baggage, cancellation, timezone and availability. Hold only with explicit authority. Bind final approval to itinerary, passenger references, supplier, currency, total and expiry. Requote on change. Hand off payment and authentication to the user. Record supplier confirmation and receipt. Unknown outcome requires lookup before retry. If unavailable offer a booking link and mark unconfirmed. |
| Engineering | Pin repository commit and changed-file digests. Retrieve symbols, references, tests and docs. Isolate patches, run independent checks and show diff, commands and residual failures. Require separate publication authority. |

## Implementation order

- [ ] 003 and 001 wire scoped text preview, atomic admission, disclosure receipt and citation inspector. Test cross-project denial, stale selection, zero scope, embedded instructions, crash and revoked replay.
- [ ] 003 and 023 qualify document extraction and hybrid search against the lexical baseline. Require zero unauthorized disclosures and exact source resolution for every displayed citation.
- [ ] 016 and 007 prove one native agent can return a cited table, accessible chart and editable export. Repeat for every claimed route with a text fallback.
- [ ] 010 and 005 qualify refresh, intervention and duplicate prevention. 008 and 006 qualify booking with simulated price change and lost confirmation before any live purchase flow.
- [ ] 019 record packaged evidence per OS, route, profile and workload. Keep unsupported actions visibly unavailable.

Design references include [Gemini Notebook citations](https://support.google.com/gemininotebook/answer/16179559) and [ChatGPT Projects](https://help.openai.com/en/articles/10169521).

## Personal work review (2026-12-12)

Surface the active sources, waiting reason, next check and verified outputs. Preserve focus on review and expose sensitive payloads only inside authenticated views. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
