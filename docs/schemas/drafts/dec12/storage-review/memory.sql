-- Private metadata only. The Context owner retains document bytes.
CREATE TABLE review_memory(
 workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
 coworker_id TEXT NOT NULL, memory_id TEXT NOT NULL, candidate_id TEXT NOT NULL,
 policy_ref TEXT NOT NULL, document_id TEXT NOT NULL, document_revision INTEGER NOT NULL CHECK(document_revision>0),
 source_digest TEXT NOT NULL CHECK(length(source_digest)=64 AND source_digest NOT GLOB '*[^0-9a-f]*'),
 memory_class TEXT NOT NULL CHECK(memory_class IN ('FACT','PREFERENCE','WORKING_STYLE','PROJECT_CONTEXT')),
 certainty TEXT NOT NULL CHECK(certainty IN ('CONFIRMED','INFERRED')),
 valid_from INTEGER NOT NULL, expires INTEGER NOT NULL CHECK(expires>valid_from),
 status TEXT NOT NULL CHECK(status IN ('ACTIVE','SUPERSEDED','REVOKED','PURGE_PENDING')),
 version INTEGER NOT NULL CHECK(version>0), successor TEXT,
 PRIMARY KEY(workspace_id,coworker_id,memory_id),
 UNIQUE(workspace_id,coworker_id,candidate_id),
 FOREIGN KEY(workspace_id,coworker_id,successor) REFERENCES review_memory(workspace_id,coworker_id,memory_id),
 CHECK(successor IS NULL OR successor<>memory_id),
 CHECK(status!='SUPERSEDED' OR successor IS NOT NULL)
) STRICT;
CREATE INDEX review_memory_scope ON review_memory(workspace_id,coworker_id,status,expires);
CREATE TABLE review_memory_change(
 workspace_id TEXT NOT NULL, coworker_id TEXT NOT NULL, memory_id TEXT NOT NULL,
 version INTEGER NOT NULL, status TEXT NOT NULL,
 PRIMARY KEY(workspace_id,coworker_id,memory_id,version),
 FOREIGN KEY(workspace_id,coworker_id,memory_id) REFERENCES review_memory
) STRICT;
CREATE TRIGGER review_memory_start BEFORE INSERT ON review_memory
WHEN NEW.status!='ACTIVE' OR NEW.version!=1 OR NEW.successor IS NOT NULL
BEGIN SELECT RAISE(ABORT,'invalid initial record'); END;
CREATE TRIGGER review_memory_update BEFORE UPDATE ON review_memory
WHEN NEW.workspace_id!=OLD.workspace_id OR NEW.coworker_id!=OLD.coworker_id
 OR NEW.memory_id!=OLD.memory_id OR NEW.candidate_id!=OLD.candidate_id
 OR NEW.policy_ref!=OLD.policy_ref OR NEW.document_id!=OLD.document_id
 OR NEW.document_revision!=OLD.document_revision OR NEW.source_digest!=OLD.source_digest
 OR NEW.memory_class!=OLD.memory_class OR NEW.certainty!=OLD.certainty
 OR NEW.valid_from!=OLD.valid_from OR NEW.expires!=OLD.expires
 OR NEW.version!=OLD.version+1
 OR (NEW.status!='SUPERSEDED' AND NEW.successor IS NOT OLD.successor)
 OR NOT ((OLD.status='ACTIVE' AND NEW.status IN ('SUPERSEDED','REVOKED'))
 OR (OLD.status='SUPERSEDED' AND NEW.status='REVOKED')
 OR (OLD.status='REVOKED' AND NEW.status='PURGE_PENDING'))
BEGIN SELECT RAISE(ABORT,'invalid memory change'); END;
CREATE TRIGGER review_memory_created AFTER INSERT ON review_memory
BEGIN INSERT INTO review_memory_change VALUES(NEW.workspace_id,NEW.coworker_id,NEW.memory_id,NEW.version,NEW.status); END;
CREATE TRIGGER review_memory_changed AFTER UPDATE ON review_memory
BEGIN INSERT INTO review_memory_change VALUES(NEW.workspace_id,NEW.coworker_id,NEW.memory_id,NEW.version,NEW.status); END;
