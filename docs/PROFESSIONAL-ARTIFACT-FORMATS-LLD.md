# Professional format qualification

Draft under 007 and [Artifacts](ARTIFACTS-EVIDENCE.md). AR01–AR14. S024, S052–S054, S055 and S085. Existing Markdown export remains available. Negotiate import, preview, create, edit, calculate, export and lossless round-trip separately by engine version, OS and media type.

| Format | Required fixture and proof |
|---|---|
| Markdown | Edit tables, links and fenced code. Reparse the export and compare document structure. |
| DOCX | Edit headings, styles and merged tables. Reopen and compare fonts, section breaks and unchanged embedded content. |
| XLSX | Change a referenced cell, recalculate in a compatible engine and check formulas, values, sheets and chart ranges against expected results. Flag stale cached values. |
| PPTX | Preserve editable text, shapes, themes and masters. Render every slide and detect clipping, overflow and substitutions. |
| PDF | Generate, annotate and convert where supported. Render every page and verify fonts, layout, links and page count. |
| CSV and JSON | Preserve encoding, quoting, types and numeric precision through transformations. Prevent unintended formula execution. |
| Images and SVG | Verify dimensions, provenance and safe vector rendering. Gate editing and generation independently. |
| Audio and video | Verify playback, clipped duration, transcript timing and supported codecs. |
| Saved Views and apps | Reopen state against pinned revisions. Executable publishing requires Candidate 025 review and separate isolation. |

## Publication

Library opens a lazy preview with explicit capabilities and accessible fallback. Resolve templates and generation engines through qualified libraries or approved LiteSPM bundles. Stage a new revision with source hashes, engine build, theme and intended edit. Compare against the expected head and original. Run independent checks and publish the validation report with the revision. A failed conversion keeps the source and exposes a draft plus diagnostics. Require confirmation for lossy export. Restore by creating a new revision. Bound thumbnails by bytes and invalidate on permission or digest change. Dashboard refresh requires an authorized Routine and a fresh source check.

## Candidate interface and recovery

DRAFT / TARGET under 007 - AR01-AR14. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - getArtifactValidation

**Records** - FormatReport, FormatCheck

### Interaction and ownership

Library reads the immutable artifact version alongside its current capability matrix. A missing report means unverified. An unsupported engine disables only dependent operations. Show each failed or unavailable check with authorized evidence.

### Transaction and recovery

Key the report by version, content digest, engine and profile revisions. Resolve required check IDs from the profile. Reject duplicate, missing or unexpected checks. PASS requires every mandatory check to pass and the digest to match. Late reports cannot certify a newer head. Retain the original on failure.

### Acceptance case

Drop a slide check while every remaining row passes. Refuse PASS. Repeat after editing a spreadsheet between calculation and publication.
