-- Apply after storage.sql in the same unallocated review migration.
CREATE TRIGGER draft_import_item_fixed BEFORE UPDATE ON draft_import_item
BEGIN SELECT RAISE(ABORT,'append only import outcomes'); END;
CREATE TRIGGER draft_import_cleanup BEFORE DELETE ON draft_import_item
WHEN NOT EXISTS (SELECT 1 FROM draft_import WHERE workspace_id=OLD.workspace_id
 AND import_id=OLD.import_id AND phase IN ('CANCELLED','FAILED'))
BEGIN SELECT RAISE(ABORT,'cleanup requires cancelled or failed import'); END;

CREATE TRIGGER draft_hold_transition BEFORE UPDATE ON draft_allowance_hold
WHEN NEW.workspace_id!=OLD.workspace_id OR NEW.request_id!=OLD.request_id
 OR NEW.constraint_id!=OLD.constraint_id OR NEW.window_id!=OLD.window_id
 OR NEW.unit!=OLD.unit OR NEW.amount!=OLD.amount
 OR NOT ((OLD.state='HELD' AND NEW.state IN ('AMBIGUOUS','SETTLED','RELEASED'))
 OR (OLD.state='AMBIGUOUS' AND NEW.state IN ('SETTLED','RELEASED')))
BEGIN SELECT RAISE(ABORT,'invalid allowance transition'); END;
CREATE TRIGGER draft_hold_cleanup BEFORE DELETE ON draft_allowance_hold
WHEN OLD.state IN ('HELD','AMBIGUOUS')
BEGIN SELECT RAISE(ABORT,'unresolved allowance hold'); END;

CREATE TRIGGER draft_checkpoint_scope BEFORE INSERT ON draft_checkpoint
WHEN NOT (
 (NEW.layer='CONVERSATION' AND EXISTS(SELECT 1 FROM conversations
  WHERE conversation_id=NEW.owner_ref AND workspace_id=NEW.workspace_id))
 OR (NEW.layer='TASK' AND EXISTS(SELECT 1 FROM tasks
  WHERE task_id=NEW.owner_ref AND workspace_id=NEW.workspace_id))
 OR (NEW.layer='PROGRAM' AND EXISTS(SELECT 1 FROM draft_program
  WHERE invocation_id=NEW.owner_ref AND workspace_id=NEW.workspace_id)))
BEGIN SELECT RAISE(ABORT,'checkpoint owner mismatch'); END;
CREATE TRIGGER draft_checkpoint_fixed BEFORE UPDATE ON draft_checkpoint
WHEN NEW.workspace_id!=OLD.workspace_id OR NEW.checkpoint_id!=OLD.checkpoint_id
 OR NEW.layer!=OLD.layer OR NEW.owner_ref!=OLD.owner_ref OR NEW.generation!=OLD.generation
 OR NEW.snapshot_digest!=OLD.snapshot_digest OR NEW.posture_digest!=OLD.posture_digest
 OR OLD.quarantined!=0 OR NEW.quarantined!=1
BEGIN SELECT RAISE(ABORT,'only quarantine may change'); END;

CREATE TRIGGER draft_report_scope BEFORE INSERT ON draft_format_report
WHEN NOT EXISTS(SELECT 1 FROM artifacts a JOIN artifact_versions v ON v.artifact_id=a.artifact_id
 WHERE a.workspace_id=NEW.workspace_id AND a.artifact_id=NEW.artifact_id
 AND v.version=NEW.artifact_version)
BEGIN SELECT RAISE(ABORT,'artifact version mismatch'); END;
CREATE TRIGGER draft_report_fixed BEFORE UPDATE ON draft_format_report
BEGIN SELECT RAISE(ABORT,'immutable report'); END;
CREATE TRIGGER draft_program_cursor BEFORE UPDATE ON draft_program
WHEN NEW.workspace_id!=OLD.workspace_id OR NEW.invocation_id!=OLD.invocation_id
 OR NEW.program_digest!=OLD.program_digest OR NEW.engine_revision!=OLD.engine_revision
 OR NEW.journal_seq<=OLD.journal_seq
BEGIN SELECT RAISE(ABORT,'invalid program cursor'); END;
CREATE TRIGGER draft_corpus_fixed BEFORE UPDATE ON draft_corpus
BEGIN SELECT RAISE(ABORT,'new corpus revision required'); END;
CREATE TRIGGER draft_inspection_scope BEFORE UPDATE ON draft_inspection
WHEN NEW.workspace_id!=OLD.workspace_id OR NEW.corpus_id!=OLD.corpus_id
 OR NEW.revision!=OLD.revision OR NEW.cluster_id!=OLD.cluster_id
BEGIN SELECT RAISE(ABORT,'inspection ownership changed'); END;
