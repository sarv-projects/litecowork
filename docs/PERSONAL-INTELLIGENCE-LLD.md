# Recommendations and memory review

Draft extension of [Learning](LEARNING.md), [Context](CONTEXT.md) and [Automation](AUTOMATION.md). Features 003, 009, 010, 011 and 020. Research leads S005–S022, S086–S093, S124–S126, S154–S161. PI01–PI16 and K01–K16.

## Inputs and ownership

Subscribe only to allowed goal revisions, incomplete Tasks, verified outcomes, file changes, connection events and Routine occurrences. Use the existing suggestion projection. Store a rebuildable candidate keyed by Workspace, audience, objective, rule version and source revision set. Keep evidence references, reason, confidence, due time, expiry, last shown time, dismissal and decision revision. Keep private Coworker and Goal notes in distinct owner scopes. Never send hidden context to the selected agent just to populate Home.

## Evaluation and interaction

1. Drop revoked, expired, inaccessible and temporary sources before retrieval. Combine lexical and metadata matches with optional semantic ranking inside the permitted scope. Show actual supplied excerpts, exclusions, token cost and pinned revisions in Context Debugger.
2. Compare outstanding goals to finished work, changed dependencies, approaching deadlines and stale outputs. A detected opportunity needs a source and an actionable reason. Collapse duplicates by objective and source. Rank deadline urgency, evidence freshness and explicit relevance ahead of novelty. Enforce cooldown and quiet hours. Optional synthesis requires scope and budget.
3. Home and Project pulse show why now, source, last change, dismiss, snooze and review. Needs You contains pending decisions. A briefing uses existing scheduling. Open a draft on selection. Confirming Create Task rechecks evidence, scope and version and consumes the decision once. Concurrent clicks return the same result. Stale evidence prompts refresh.
4. A correction supersedes a fact with a validity window and provenance. Preserve contradictions for review. Consolidation proposes a bounded diff with lost facts highlighted, supports pause and rejection, and journals approved changes. Revocation invalidates embeddings, cached summaries, relationship edges, pending cards and future retrieval. Explain external copies beyond local control.

## Tests

Race pause against an enabled Routine and concurrent proactive trigger, restart and repeat. No admission after the pause commit. Existing work retains its own stop control. Replay duplicate events, change a deadline, revoke one of two sources and switch agents. Measure false positives, stale retrieval, cross-scope leakage, dismissals and time saved after review. No scheduled inference for unchanged inputs.

## Candidate interface and recovery

DRAFT / TARGET under 003 / 009 / 011 / 020 - PI01-PI16. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - getSuggestionRank

**Records** - SuggestionRank

### Interaction and ownership

Home loads existing listSuggestions data first. Join ranking by suggestion_id and suggestion_version. Discard a rank if the source revision, audience or expiry changes. Missing rank leaves ordinary suggestions usable.

### Transaction and recovery

Context filters authorized evidence before scoring. Persist only a rebuildable ranking cache per Workspace, audience, rule version and evidence revision. On invalidation drop it and re-read the source. Use existing resolve, snooze and accept-task commands. Never give a ranking worker Task creation rights.

### Acceptance case

Revoke a source between render and click. Refresh removes the card and the acceptance check rejects stale evidence without creating a Task.
