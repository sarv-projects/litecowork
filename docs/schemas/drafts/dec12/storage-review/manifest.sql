CREATE TABLE review_manifest (
 workspace_id TEXT NOT NULL, import_id TEXT NOT NULL,
 ordinal INTEGER NOT NULL CHECK(ordinal>=0), source_key TEXT NOT NULL,
 PRIMARY KEY(workspace_id,import_id,ordinal),
 UNIQUE(workspace_id,import_id,source_key),
 FOREIGN KEY(workspace_id,import_id) REFERENCES draft_import
) STRICT;
CREATE TRIGGER manifest_stage BEFORE INSERT ON review_manifest
WHEN NOT EXISTS(SELECT 1 FROM draft_import WHERE workspace_id=NEW.workspace_id AND import_id=NEW.import_id AND phase='PREVIEW')
BEGIN SELECT RAISE(ABORT,'manifest closed'); END;
CREATE TRIGGER manifest_immutable BEFORE UPDATE ON review_manifest
BEGIN SELECT RAISE(ABORT,'immutable manifest'); END;
CREATE TRIGGER manifest_cleanup BEFORE DELETE ON review_manifest
WHEN NOT EXISTS(SELECT 1 FROM draft_import WHERE workspace_id=OLD.workspace_id AND import_id=OLD.import_id AND phase IN ('CANCELLED','FAILED'))
BEGIN SELECT RAISE(ABORT,'manifest still required'); END;
