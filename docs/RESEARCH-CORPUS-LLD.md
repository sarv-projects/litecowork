# Research and audit coverage

Draft specialization of [Task](TASK-RUNTIME.md), [Evidence and Artifacts](ARTIFACTS-EVIDENCE.md) and [Context](CONTEXT.md). R01–R20. S041–S048, S094, S127, S144 and S165 illustrate coverage questions.

## Request and ledger

Freeze a versioned request with unit (article, repository file, webpage state or document page), target, required strata, languages, time bounds, full-inspection rubric, sources to include or exclude, collection permissions and resource limits. Distinguish a fixed manifest from a numeric sample. Changing the denominator creates a new request revision.

Record original locator, canonical locator, content hash, alias cluster, source class, language, publication and retrieval dates, revision, access result, inspected spans and reviewer evidence. Remove tracking parameters without removing content selectors. Cluster mirrors and translations with reviewable overrides. Preserve distinct versions for refresh. Keep errors, blocked pages and exclusions visible. Never treat a search excerpt as inspected content.

## Collection and completion

Bound concurrency per provider and budget. Workers claim leased units, save ranges and citations atomically and resume missing spans after lease expiry. A complete unit requires the full requested content plus analysis evidence, such as claim extraction or an explicit no-relevant-claim finding. Mark truncated, inaccessible, screened, opened and partial separately. Count each eligible cluster once. Require the target and every mandatory stratum, or every required manifest unit for exhaustive work. For 499 complete plus one inaccessible, publish a partial report and name the gap. Never silently lower the target.

Show distinct counts and denominators, current failures and remaining work. A claim references source revision, exact locator, supporting or contradicting span, language, translation and evidence class. Separate marketing, observed implementation, tests and anecdotes. Export CSV/JSON ledgers with a cited report and unresolved claims. Pin intermediate versions. Pause or switch agents by handing off only authorized state. On refresh invalidate changed claims and retain earlier citations.

## Regression fixture

The [supplied register](audit/competitor-sources-2026-12-12.md) contains 171 public records with 25 OPEN and 146 SCREEN, plus 19 REPO references. No row certifies whole-body review. S094 is secondary research. S127 cannot substitute for individual X posts. Instagram coverage is absent. Test a 500-unit request with duplicates, one missing range, a translation, a paywall and a late exclusion. Verify totals after restart and export. For code, line scanning alone cannot meet a semantic review requirement.

## Candidate interface and recovery

DRAFT / TARGET under 005 / 007 - R01-R20. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - createResearchCorpus, getResearchCoverage

**Records** - CorpusRequest, Inspection, Claim, CoverageGoal, Coverage

### Interaction and ownership

Work submits a frozen source selection under the current Task version. Resolve scope_manifest_id to immutable filters, strata and inclusion rules. A MANIFEST must contain at least one eligible unit. The server derives required from the distinct eligible manifest, or the requested COUNT.

### Transaction and recovery

Commit the request revision and work queue together. Key inspections by corpus, revision, cluster and content digest. Derive ledger_digest from a stable ordered snapshot. Only validated spans plus analysis count. For MANIFEST compare set membership as well as totals. Compute missing strata and verdict server-side. Use existing Task pause and Artifact export paths.

### Acceptance case

With 500 required and 499 inspected, block completion. With 500 inspected but one excluded substitution, also block. A changed source invalidates dependent claims before selective refresh.
