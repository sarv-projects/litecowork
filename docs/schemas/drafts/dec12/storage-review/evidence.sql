-- Review only. No live database migration number.
CREATE TABLE review_activation(
 workspace_id TEXT NOT NULL, checkpoint_id TEXT NOT NULL, capability TEXT NOT NULL,
 version TEXT NOT NULL, config_digest TEXT NOT NULL, grant_ref TEXT NOT NULL,
 PRIMARY KEY(workspace_id,checkpoint_id,capability),
 FOREIGN KEY(workspace_id,checkpoint_id) REFERENCES draft_checkpoint
) STRICT;
CREATE TABLE review_claim(
 workspace_id TEXT NOT NULL, layer TEXT NOT NULL, owner_ref TEXT NOT NULL,
 generation INTEGER NOT NULL, checkpoint_id TEXT NOT NULL, request_id TEXT NOT NULL,
 PRIMARY KEY(workspace_id,layer,owner_ref,generation),
 UNIQUE(workspace_id,request_id),
 FOREIGN KEY(workspace_id,checkpoint_id) REFERENCES draft_checkpoint
) STRICT;
CREATE TABLE review_format_check(
 workspace_id TEXT NOT NULL, artifact_id TEXT NOT NULL, artifact_version INTEGER NOT NULL,
 engine_revision TEXT NOT NULL, profile_revision TEXT NOT NULL,
 check_id TEXT NOT NULL, outcome TEXT NOT NULL CHECK(outcome IN ('PASS','FAIL','UNAVAILABLE')),
 evidence_id TEXT NOT NULL,
 PRIMARY KEY(workspace_id,artifact_id,artifact_version,engine_revision,profile_revision,check_id),
 FOREIGN KEY(workspace_id,artifact_id,artifact_version,engine_revision,profile_revision) REFERENCES draft_format_report
) STRICT;
