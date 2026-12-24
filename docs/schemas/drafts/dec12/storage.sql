-- Unallocated candidate only. Caller owns the transaction and schema version.
CREATE TABLE draft_program (
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
 invocation_id TEXT NOT NULL REFERENCES capability_invocations(invocation_id),
 program_digest TEXT NOT NULL CHECK(length(program_digest)=64 AND program_digest NOT GLOB '*[^0-9a-f]*'),
 engine_revision TEXT NOT NULL, journal_seq INTEGER NOT NULL CHECK(journal_seq>=0),
 PRIMARY KEY(workspace_id,invocation_id)
) STRICT;
CREATE TABLE draft_checkpoint (
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
 checkpoint_id TEXT NOT NULL, layer TEXT NOT NULL CHECK(layer IN ('CONVERSATION','TASK','PROGRAM')),
 owner_ref TEXT NOT NULL, generation INTEGER NOT NULL CHECK(generation>=0),
 snapshot_digest TEXT NOT NULL CHECK(length(snapshot_digest)=64 AND snapshot_digest NOT GLOB '*[^0-9a-f]*'),
 posture_digest TEXT NOT NULL CHECK(length(posture_digest)=64 AND posture_digest NOT GLOB '*[^0-9a-f]*'),
 quarantined INTEGER NOT NULL DEFAULT 0 CHECK(quarantined IN (0,1)),
 PRIMARY KEY(workspace_id,checkpoint_id), UNIQUE(workspace_id,layer,owner_ref,generation,snapshot_digest)
) STRICT;
CREATE TABLE draft_corpus (
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id), corpus_id TEXT NOT NULL,
 task_id TEXT NOT NULL REFERENCES tasks(task_id), revision INTEGER NOT NULL CHECK(revision>0),
 required_count INTEGER NOT NULL CHECK(required_count>0), manifest_ref TEXT NOT NULL,
 PRIMARY KEY(workspace_id,corpus_id,revision)
) STRICT;
CREATE TABLE draft_inspection (
 workspace_id TEXT NOT NULL, corpus_id TEXT NOT NULL, revision INTEGER NOT NULL,
 cluster_id TEXT NOT NULL, unit_revision TEXT NOT NULL, span_ref TEXT, analysis_ref TEXT,
 state TEXT NOT NULL CHECK(state IN ('DISCOVERED','SCREENED','PARTIAL','BLOCKED','INSPECTED')),
 CHECK(state!='INSPECTED' OR (coalesce(length(span_ref),0)>0 AND coalesce(length(analysis_ref),0)>0)),
 PRIMARY KEY(workspace_id,corpus_id,revision,cluster_id),
 FOREIGN KEY(workspace_id,corpus_id,revision) REFERENCES draft_corpus
) STRICT;
CREATE TABLE draft_import (
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id), import_id TEXT NOT NULL,
 manifest_digest TEXT NOT NULL CHECK(length(manifest_digest)=64 AND manifest_digest NOT GLOB '*[^0-9a-f]*'),
 version INTEGER NOT NULL CHECK(version>0), cursor INTEGER NOT NULL CHECK(cursor>=0),
 phase TEXT NOT NULL CHECK(phase IN ('PREVIEW','STAGING','PAUSED','PUBLISHED','CANCELLED','FAILED')),
 PRIMARY KEY(workspace_id,import_id)
) STRICT;
CREATE TABLE draft_import_item (
 workspace_id TEXT NOT NULL, import_id TEXT NOT NULL, source_key TEXT NOT NULL,
 outcome TEXT NOT NULL CHECK(outcome IN ('IMPORTED','REUSED','EXCLUDED','UNSUPPORTED','FAILED','UNRESOLVED')),
 local_ref TEXT, PRIMARY KEY(workspace_id,import_id,source_key),
 FOREIGN KEY(workspace_id,import_id) REFERENCES draft_import,
 CHECK(outcome NOT IN ('IMPORTED','REUSED') OR coalesce(length(local_ref),0)>0)
) STRICT;
CREATE TABLE draft_format_report (
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id), artifact_id TEXT NOT NULL,
 artifact_version INTEGER NOT NULL CHECK(artifact_version>0), engine_revision TEXT NOT NULL,
 profile_revision TEXT NOT NULL, report_ref TEXT NOT NULL,
 PRIMARY KEY(workspace_id,artifact_id,artifact_version,engine_revision,profile_revision)
) STRICT;
CREATE TABLE draft_allowance_hold (
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id), request_id TEXT NOT NULL,
 constraint_id TEXT NOT NULL, window_id TEXT NOT NULL, unit TEXT NOT NULL,
 amount INTEGER NOT NULL CHECK(amount>0), state TEXT NOT NULL CHECK(state IN ('HELD','SETTLED','RELEASED','AMBIGUOUS')),
 PRIMARY KEY(workspace_id,request_id,constraint_id,window_id)
) STRICT;
CREATE INDEX draft_hold_window ON draft_allowance_hold(constraint_id,window_id,unit,state);
CREATE TRIGGER draft_import_transition BEFORE UPDATE ON draft_import
WHEN NEW.version!=OLD.version+1 OR NEW.cursor<OLD.cursor OR NEW.manifest_digest!=OLD.manifest_digest
 OR NEW.workspace_id!=OLD.workspace_id OR NEW.import_id!=OLD.import_id
 OR NOT ((OLD.phase='PREVIEW' AND NEW.phase IN ('STAGING','CANCELLED','FAILED'))
 OR (OLD.phase='STAGING' AND NEW.phase IN ('STAGING','PAUSED','PUBLISHED','CANCELLED','FAILED'))
 OR (OLD.phase='PAUSED' AND NEW.phase IN ('STAGING','CANCELLED','FAILED')))
BEGIN SELECT RAISE(ABORT,'invalid import transition'); END;
CREATE TRIGGER draft_item_stage BEFORE INSERT ON draft_import_item
WHEN NOT EXISTS(SELECT 1 FROM draft_import WHERE workspace_id=NEW.workspace_id AND import_id=NEW.import_id AND phase='STAGING')
BEGIN SELECT RAISE(ABORT,'import is not staging'); END;
CREATE TRIGGER draft_program_scope BEFORE INSERT ON draft_program
WHEN NOT EXISTS(SELECT 1 FROM capability_invocations WHERE workspace_id=NEW.workspace_id AND invocation_id=NEW.invocation_id)
BEGIN SELECT RAISE(ABORT,'invocation scope mismatch'); END;
CREATE TRIGGER draft_corpus_scope BEFORE INSERT ON draft_corpus
WHEN NOT EXISTS(SELECT 1 FROM tasks WHERE workspace_id=NEW.workspace_id AND task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'task scope mismatch'); END;
