-- Version forty-three adds Feature 015 task-control storage (015-T02
-- promotion of the accepted target interfaces). Pause/resume/steering
-- request records and resume packets are written by the 015-T04/T05
-- services in later tasks; no route consumes these tables yet.

CREATE TABLE task_control_requests (
  request_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  kind TEXT NOT NULL CHECK (kind IN ('PAUSE_REQUEST', 'RESUME', 'STEERING', 'CANCEL')),
  status TEXT NOT NULL CHECK (status IN ('PENDING', 'SETTLED', 'SUPERSEDED')),
  expected_task_version INTEGER NOT NULL CHECK (expected_task_version >= 1),
  requested_by_json TEXT NOT NULL,
  payload_digest TEXT NOT NULL CHECK (
    length(payload_digest) = 71
    AND substr(payload_digest, 1, 7) = 'sha256:'
    AND substr(payload_digest, 8) NOT GLOB '*[^0-9a-f]*'
  ),
  result_ref_json TEXT,
  created_at TEXT NOT NULL,
  settled_at TEXT,
  version INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX idx_task_control_requests_task
  ON task_control_requests(task_id, created_at);

CREATE TABLE task_resume_packets (
  resume_packet_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
  task_id TEXT NOT NULL REFERENCES tasks(task_id),
  prior_status TEXT NOT NULL,
  packet_digest TEXT NOT NULL CHECK (
    length(packet_digest) = 71
    AND substr(packet_digest, 1, 7) = 'sha256:'
    AND substr(packet_digest, 8) NOT GLOB '*[^0-9a-f]*'
  ),
  payload_json TEXT NOT NULL,
  created_at TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1,
  UNIQUE(task_id, packet_digest)
);

CREATE INDEX idx_task_resume_packets_task
  ON task_resume_packets(task_id, created_at);