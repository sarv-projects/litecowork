# Transactional Workspace import

Draft under 014 and 017 with 003, 009 and 010. P01–P14. S092, S114, S123 and S144. The preview exporter in `apps/litecowork-ui/src/settings/migration-importer.ts` serializes samples. Retain its explicit sample label.

## Import transaction

1. Settings → Import inspects an owner-selected archive locally. Preview source identity, supported formats, estimated size, excluded data and privacy. Never send the archive to an agent. Use bounded parsing with path, expansion, nesting and file limits. Unsupported encrypted data produces an actionable reason.
2. On explicit confirmation reopen the full source through the owning service. Bind the import to Workspace, source namespace, archive digest, parser version and selection revision. Stream batches into private staging. Map source IDs to local IDs, preserve original timestamps, authors and branch parents. Resolve attachments by verified digest. Never reuse a foreign ID as authority.
3. Commit each batch with its cursor and deduplication keys. Same source ID and digest reuses a row. Changed content requires a version or conflict decision. Reject cycles and disclose missing parents. Resume only against a matching manifest. Cancellation discards unpublished staging without removing previously committed work.
4. Verify totals before atomic visibility. Rebuild scoped history search from committed IDs. Retry failed indexing independently. Show imported, reused, excluded, unsupported, failed and unresolved records by unit and reason. Keep partial results explicit. Instructions and project knowledge require separate selection. Imported Coworkers receive new local identities, no credentials or grants and disabled Routines. Reauthorize before first use.

## Acceptance

Use 10,000 conversations with Unicode, branches, duplicate IDs, missing blobs, unsupported nodes and changed archives. Stop mid-batch and after the final commit, resume, repeat, search and export. Reconcile each input exactly once. Changing the preview sample limit cannot change imported totals. Test backup restoration separately in an isolated destination with the original Workspace preserved.

## Candidate interface and recovery

DRAFT / TARGET under 017 / 014 - P01-P14. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - createImportPreview, getImportProgress, controlImport

**Records** - ImportPreview, ImportControl, ImportView

### Interaction and ownership

Settings selects a local Resource revision and a reviewed selection. Resolve selection_digest within the current principal and Workspace. Preview creates only an import record. Confirm pins the full manifest digest and import version. No archive path or public URL crosses the boundary.

### Transaction and recovery

Batch writes advance the staging cursor with source-key mappings. Counts refer to mutually exclusive conversation outcomes. Track missing attachment references in a separate report. PUBLISHED requires exact reconciliation and an atomic visibility change. CANCEL cannot erase published history. Resume checks parser, digest, selection and current authorization.

### Acceptance case

Crash immediately before and after publication. Repeat the 10,000-record fixture and verify one visible import, correct omissions, searchable branches and no active imported schedule.
