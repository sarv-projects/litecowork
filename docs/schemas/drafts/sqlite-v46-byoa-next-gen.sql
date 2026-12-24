-- LiteCowork Draft Schema Migration v46 — BYOA Next-Gen Features (Additive)
-- Status: DRAFT / PROPOSED (do not promote to numbered sqlite-v46.sql until owner approval)
-- Compatibility: Purely additive over sqlite-v45.sql; zero destructive ALTERs on V1 tables.
-- Clean-Room: Direct external reference pointers live exclusively in the local gitignored reference implementation map.
-- Note: Browser tab lending (NG-P2-B1) is intentionally runtime-only (NOT persisted) so restarts auto-revoke.

-- 1. Overnight Autopilot config & paginated audit log (NG-P2-A1)
CREATE TABLE IF NOT EXISTS autopilot_config (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  enabled INTEGER NOT NULL DEFAULT 0,
  enabled_at TEXT,
  scope_mode TEXT NOT NULL DEFAULT 'sessions' CHECK (scope_mode IN ('all', 'projects', 'sessions')),
  scope_ids_json TEXT NOT NULL DEFAULT '[]',
  opted_out_ids_json TEXT NOT NULL DEFAULT '[]',
  sweep_seconds INTEGER NOT NULL DEFAULT 120 CHECK (sweep_seconds BETWEEN 60 AND 600),
  answer_after_minutes INTEGER, -- NULL = wait, else 0/5/10/15
  answer_live_pages_after_minutes INTEGER,
  use_limit_resets INTEGER NOT NULL DEFAULT 0,
  supervisor_agent_binding_id TEXT,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS autopilot_audit_log (
  id TEXT PRIMARY KEY,
  workspace_id TEXT,
  conversation_id TEXT,
  task_id TEXT,
  action_kind TEXT NOT NULL, -- nudge | interrupt | reload | failover_account | restart_terminal | auto_answer | supervisor_wake
  detail_json TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_autopilot_audit_created ON autopilot_audit_log(created_at DESC);

-- 2. Post-run 6-dimension workflow evaluator & recommendations (NG-P2-A2)
CREATE TABLE IF NOT EXISTS run_evals (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  policy_version INTEGER NOT NULL,
  overall_score REAL NOT NULL CHECK (overall_score BETWEEN 0 AND 100),
  passed INTEGER NOT NULL,
  control_score REAL NOT NULL,
  latency_score REAL NOT NULL,
  tools_score REAL NOT NULL,
  tokens_score REAL NOT NULL,
  recovery_score REAL NOT NULL,
  delivery_score REAL NOT NULL,
  facts_json TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_run_evals_task ON run_evals(task_id, created_at DESC);

CREATE TABLE IF NOT EXISTS run_eval_recommendations (
  id TEXT PRIMARY KEY,
  run_eval_id TEXT NOT NULL REFERENCES run_evals(id) ON DELETE CASCADE,
  action_type TEXT NOT NULL, -- workflow.update_node | agent.upsert_gate | agent.remove_gate | agent.append_instructions | agent.append_task_prompt
  payload_json TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'applied', 'dismissed', 'failed')),
  applied_at TEXT,
  apply_error TEXT
);

-- 3. Approval escalation tiers (NG-P2-A3, NG-P3-F20, NG-P4-07)
CREATE TABLE IF NOT EXISTS approval_escalation_meta (
  approval_id TEXT PRIMARY KEY,
  escalation_tier TEXT NOT NULL CHECK (escalation_tier IN ('soft_default', 'hard_boundary')),
  escalation_reason TEXT CHECK (escalation_reason IN ('cross_workspace', 'policy_hook', 'secret_access', 'sandbox_escape')),
  session_grant_forbidden INTEGER NOT NULL DEFAULT 0,
  classifier_decision TEXT CHECK (classifier_decision IN ('allow', 'deny', 'unsure')),
  classifier_predicates_json TEXT,
  recorded_at TEXT NOT NULL
);

-- 4. Line-anchored review annotations on plan/code diffs (NG-P2-C2)
CREATE TABLE IF NOT EXISTS review_annotations (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  task_id TEXT NOT NULL,
  file_path TEXT NOT NULL,
  line_number INTEGER NOT NULL CHECK (line_number >= 1),
  side TEXT NOT NULL DEFAULT 'new' CHECK (side IN ('old', 'new')),
  body_md TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'resolved', 'sent')),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_review_annotations_task ON review_annotations(task_id, status);

-- 5. Content-defined per-turn diff snapshots & external-edit safety (NG-P2-C4, NG-P3-F14)
CREATE TABLE IF NOT EXISTS turn_snapshots (
  conversation_id TEXT NOT NULL,
  turn_seq INTEGER NOT NULL,
  file_path TEXT NOT NULL,
  pre_blake3 TEXT,
  post_blake3 TEXT,
  blob_ref TEXT,
  additions INTEGER NOT NULL DEFAULT 0,
  deletions INTEGER NOT NULL DEFAULT 0,
  hidden_git_ref TEXT,
  created_at TEXT NOT NULL,
  PRIMARY KEY (conversation_id, turn_seq, file_path)
);

-- 6. Scheduled & condition-gated session inputs (NG-P1-15)
CREATE TABLE IF NOT EXISTS conversation_scheduled_inputs (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL,
  schedule_kind TEXT NOT NULL CHECK (schedule_kind IN ('at_time', 'idle_since', 'depends_on')),
  run_at TEXT,
  idle_seconds INTEGER,
  depends_on_id TEXT,
  prompt_text TEXT NOT NULL,
  attachments_json TEXT NOT NULL DEFAULT '[]',
  blocking_reasons_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'scheduled' CHECK (status IN ('scheduled', 'sent', 'canceled')),
  created_at TEXT NOT NULL,
  sent_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_scheduled_inputs_status ON conversation_scheduled_inputs(status, run_at);

-- 7. 5-channel turn usage ledger & token speed metrics (NG-P1-07, NG-P1-08, NG-P3-F23)
CREATE TABLE IF NOT EXISTS turn_usage_ledger (
  turn_id TEXT NOT NULL,
  attempt_id TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  conversation_id TEXT,
  task_id TEXT,
  agent_binding_id TEXT NOT NULL,
  model_id TEXT NOT NULL,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  cache_write_tokens INTEGER NOT NULL DEFAULT 0,
  cache_read_tokens INTEGER NOT NULL DEFAULT 0,
  reasoning_tokens INTEGER NOT NULL DEFAULT 0, -- informational; rides inside output_tokens
  estimated_usd REAL,
  cumulative_segment_id INTEGER NOT NULL DEFAULT 0,
  estimated INTEGER NOT NULL DEFAULT 0,
  recorded_at TEXT NOT NULL,
  PRIMARY KEY (turn_id, attempt_id, model_id)
);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_ws_day ON turn_usage_ledger(workspace_id, recorded_at);

CREATE TABLE IF NOT EXISTS turn_generation_metrics (
  session_id TEXT NOT NULL,
  run_id TEXT NOT NULL,
  sample_id TEXT NOT NULL,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  first_token_ms INTEGER,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  cached_input_tokens INTEGER NOT NULL DEFAULT 0,
  estimated INTEGER NOT NULL DEFAULT 0,
  recorded_at TEXT NOT NULL,
  PRIMARY KEY (session_id, run_id, sample_id)
);

-- 8. Budget policies & pre-run cost prediction accuracy (NG-P1-09, NG-P4-19)
CREATE TABLE IF NOT EXISTS budget_policies (
  id TEXT PRIMARY KEY,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('workspace', 'coworker', 'task')),
  scope_id TEXT NOT NULL,
  max_usd REAL,
  max_tokens INTEGER,
  on_exceeded TEXT NOT NULL DEFAULT 'warn' CHECK (on_exceeded IN ('warn', 'pause_task', 'stop_attempt')),
  updated_at TEXT NOT NULL,
  UNIQUE (scope_kind, scope_id)
);

CREATE TABLE IF NOT EXISTS cost_predictions (
  task_id TEXT PRIMARY KEY,
  agent_binding_id TEXT NOT NULL,
  low_usd REAL,
  median_usd REAL,
  high_usd REAL,
  actual_usd REAL,
  created_at TEXT NOT NULL,
  settled_at TEXT
);

-- 9. Workspace intent (Next-Prompt Predictor) & readiness cache (NG-P2-D2, NG-P4-30)
CREATE TABLE IF NOT EXISTS workspace_intent (
  workspace_id TEXT PRIMARY KEY,
  intent_md TEXT NOT NULL DEFAULT '',
  rejected_suggestions_json TEXT NOT NULL DEFAULT '[]',
  updated_at TEXT NOT NULL
);

-- 10. Memory proposals, Dream consolidation runs & Error-Learning KB (NG-P1-19, NG-P4-04, NG-P4-21)
CREATE TABLE IF NOT EXISTS memory_proposals (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  coworker_id TEXT,
  source_kind TEXT NOT NULL CHECK (source_kind IN ('user_quiet_window', 'post_delegation_feedback')),
  candidate_text TEXT NOT NULL,
  evidence_turn_ids_json TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'edited', 'dismissed')),
  created_at TEXT NOT NULL,
  resolved_at TEXT
);

CREATE TABLE IF NOT EXISTS memory_dream_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  scope_anchor TEXT NOT NULL,
  summarised_until_turn_id TEXT,
  backup_blob_ref TEXT,
  phase_reached TEXT NOT NULL CHECK (phase_reached IN ('orient', 'signal', 'consolidate', 'prune_index', 'completed', 'failed')),
  started_at TEXT NOT NULL,
  finished_at TEXT
);

CREATE TABLE IF NOT EXISTS failure_learnings (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  category TEXT NOT NULL CHECK (category IN ('runtime','api','validation','timeout','permission','resource','model','git','build','test','configuration','unknown')),
  severity TEXT NOT NULL CHECK (severity IN ('low','medium','high','critical')),
  summary TEXT NOT NULL,
  root_cause TEXT NOT NULL,
  options_considered_json TEXT NOT NULL DEFAULT '[]',
  chosen_fix TEXT NOT NULL,
  prevention_steps_json TEXT NOT NULL DEFAULT '[]',
  tags_json TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_failure_learnings_ws_cat ON failure_learnings(workspace_id, category);

-- 11. Workspace knowledge graph & code graph index (NG-P2-C5, NG-P4-05)
CREATE TABLE IF NOT EXISTS workspace_graph_nodes (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('file', 'symbol', 'doc', 'memory', 'task', 'artifact')),
  label TEXT NOT NULL,
  path_or_ref TEXT NOT NULL,
  front_matter_json TEXT,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_graph_nodes_ws_kind ON workspace_graph_nodes(workspace_id, kind);

CREATE TABLE IF NOT EXISTS workspace_graph_edges (
  workspace_id TEXT NOT NULL,
  src_node_id TEXT NOT NULL REFERENCES workspace_graph_nodes(id) ON DELETE CASCADE,
  dst_node_id TEXT NOT NULL REFERENCES workspace_graph_nodes(id) ON DELETE CASCADE,
  edge_kind TEXT NOT NULL, -- calls | imports | links_to | derived_from | verifies
  PRIMARY KEY (workspace_id, src_node_id, dst_node_id, edge_kind)
);

-- 12. Planner decision ledger (NG-P3-F16)
CREATE TABLE IF NOT EXISTS plan_decisions (
  id TEXT PRIMARY KEY,
  plan_revision_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  statement TEXT NOT NULL,
  rationale TEXT NOT NULL,
  superseded_by_id TEXT,
  created_at TEXT NOT NULL
);

-- 13. Project trust gate (NG-P4-11)
CREATE TABLE IF NOT EXISTS workspace_trust_records (
  workspace_root_id TEXT PRIMARY KEY,
  trust_state TEXT NOT NULL CHECK (trust_state IN ('untrusted', 'trusted_read_only', 'trusted_full')),
  declared_manifest_digest TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- 14. Flake ratchet & quarantine (NG-P4-23)
CREATE TABLE IF NOT EXISTS flaky_verifications (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  test_identifier TEXT NOT NULL,
  tree_digest TEXT NOT NULL,
  red_run_id TEXT NOT NULL,
  green_run_id TEXT NOT NULL,
  quarantined INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  UNIQUE (workspace_id, test_identifier, tree_digest)
);

-- 15. Artifact delivery journal & filebox (NG-P2-F3)
CREATE TABLE IF NOT EXISTS artifact_deliveries (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  conversation_id TEXT,
  direction TEXT NOT NULL CHECK (direction IN ('inbox', 'outbox')),
  filename TEXT NOT NULL,
  content_type TEXT NOT NULL,
  inline_allowed INTEGER NOT NULL DEFAULT 0,
  blob_ref TEXT NOT NULL,
  sha256_digest TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'ready' CHECK (state IN ('ready', 'delivered', 'archived')),
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_artifact_deliveries_ws ON artifact_deliveries(workspace_id, direction, state);

-- 16. A2A inter-agent bus & review desk (NG-P4-25)
CREATE TABLE IF NOT EXISTS a2a_messages (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  from_coworker_id TEXT NOT NULL,
  to_coworker_id TEXT NOT NULL,
  hop_depth INTEGER NOT NULL CHECK (hop_depth >= 0),
  max_hop_depth INTEGER NOT NULL,
  prompt_text TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending_review' CHECK (status IN ('pending_review', 'approved', 'rejected', 'dispatched', 'failed')),
  created_at TEXT NOT NULL,
  resolved_at TEXT
);

-- 17. Multi-account QuotaPool, failover priority & Model-Ladder bindings (NG-P4-26)
CREATE TABLE IF NOT EXISTS quota_pool_bindings (
  id TEXT PRIMARY KEY,
  provider_id TEXT NOT NULL,
  agent_binding_id TEXT NOT NULL,
  account_label TEXT NOT NULL,
  priority_index INTEGER NOT NULL CHECK (priority_index >= 0),
  ladder_tier TEXT NOT NULL CHECK (ladder_tier IN ('cheap', 'balanced', 'best')),
  quota_used_pct REAL NOT NULL DEFAULT 0.0 CHECK (quota_used_pct BETWEEN 0.0 AND 100.0),
  rotate_threshold_pct REAL NOT NULL DEFAULT 90.0 CHECK (rotate_threshold_pct BETWEEN 50.0 AND 100.0),
  cooldown_until TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL,
  UNIQUE (provider_id, agent_binding_id)
);
CREATE INDEX IF NOT EXISTS idx_quota_pool_provider ON quota_pool_bindings(provider_id, ladder_tier, enabled, priority_index);

-- 18. Drift baselines & alerts (NG-P4-20)
CREATE TABLE IF NOT EXISTS agent_drift_baselines (
  agent_binding_id TEXT NOT NULL,
  metric_name TEXT NOT NULL, -- tokens_per_step | verification_pass_rate | denial_rate | retry_count
  baseline_value REAL NOT NULL,
  sample_count INTEGER NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (agent_binding_id, metric_name)
);

CREATE TABLE IF NOT EXISTS agent_drift_alerts (
  id TEXT PRIMARY KEY,
  agent_binding_id TEXT NOT NULL,
  metric_name TEXT NOT NULL,
  observed_value REAL NOT NULL,
  baseline_value REAL NOT NULL,
  acknowledged INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

-- 19. Cross-session bang shell history (NG-P4-29)
CREATE TABLE IF NOT EXISTS bang_command_history (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  conversation_id TEXT,
  command_text TEXT NOT NULL,
  cwd TEXT NOT NULL,
  exit_code INTEGER,
  duration_ms INTEGER,
  output_blob_ref TEXT,
  executed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bang_history_ws ON bang_command_history(workspace_id, executed_at DESC);

-- 20. Session replay cassette metadata (NG-P4-24)
CREATE TABLE IF NOT EXISTS replay_cassettes (
  id TEXT PRIMARY KEY,
  schema_version INTEGER NOT NULL DEFAULT 7,
  workspace_id TEXT NOT NULL,
  conversation_id TEXT,
  task_id TEXT,
  bundle_blob_ref TEXT NOT NULL,
  total_bytes INTEGER NOT NULL,
  created_at TEXT NOT NULL
);

-- 21. Reactive zero-token WatchTask schedules
CREATE TABLE IF NOT EXISTS watch_tasks (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  name TEXT NOT NULL,
  probe_kind TEXT NOT NULL CHECK (probe_kind IN ('http', 'command', 'file')),
  probe_spec_json TEXT NOT NULL,
  interval_sec INTEGER NOT NULL CHECK (interval_sec >= 10),
  last_digest TEXT,
  last_checked_at TEXT,
  last_triggered_at TEXT,
  consecutive_errors INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_errors >= 0),
  next_run_at TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  target_conversation_id TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_watch_tasks_due ON watch_tasks(enabled, next_run_at);

-- 22. Cross-provider RelayHandoffCapsule & Parked resume records
CREATE TABLE IF NOT EXISTS relay_handoff_capsules (
  id TEXT PRIMARY KEY,
  source_conversation_id TEXT NOT NULL,
  target_conversation_id TEXT,
  from_provider_id TEXT NOT NULL,
  to_provider_id TEXT NOT NULL,
  reason TEXT NOT NULL,
  budget_pct INTEGER NOT NULL DEFAULT 25 CHECK (budget_pct BETWEEN 5 AND 50),
  redacted_capsule_blob_ref TEXT NOT NULL,
  parked_not_before TEXT,
  status TEXT NOT NULL CHECK (status IN ('pending_confirm', 'parked', 'resumed', 'cancelled')),
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_relay_capsules_status ON relay_handoff_capsules(status, parked_not_before);

-- 23. 4-Level Autonomy Dial policies (canonical enum matching TRUST.md)
CREATE TABLE IF NOT EXISTS autonomy_dial_policies (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL UNIQUE,
  autonomy_level TEXT NOT NULL CHECK (autonomy_level IN ('observe', 'supervised', 'managed_auto_safe', 'bounded_autopilot')),
  worker_ceiling TEXT NOT NULL DEFAULT 'allow_once' CHECK (worker_ceiling IN ('allow_once', 'deny_all')),
  updated_by TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
