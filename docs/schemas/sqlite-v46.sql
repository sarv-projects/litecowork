-- LiteCowork Schema Migration v46 — BYOA Next-Gen & Wave 8 V1 Release Superset (Additive)
-- Status: ACCEPTED / V1 RELEASE SCOPE (Owner-Directed 2026-12-25; additive over sqlite-v45.sql)
-- Compatibility: Purely additive over sqlite-v45.sql; zero destructive ALTERs on V1 baseline tables.
-- Clean-Room: Direct external reference pointers live exclusively in docs/REFERENCE-IMPLEMENTATIONS.md.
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

-- 24. Idempotent Orchestration Command Receipts (NG-P2-A7)
CREATE TABLE IF NOT EXISTS orchestration_command_receipts (
  command_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  command_kind TEXT NOT NULL,
  request_digest TEXT NOT NULL,
  committed_sequence INTEGER NOT NULL CHECK (committed_sequence >= 0),
  result_json TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_orch_receipts_ws_seq ON orchestration_command_receipts(workspace_id, committed_sequence DESC);

-- 25. Lazy Thread Lineage, Context Transfers & Provider Thread Coverage (NG-P4-26)
CREATE TABLE IF NOT EXISTS context_transfers (
  id TEXT PRIMARY KEY,
  relationship_kind TEXT NOT NULL CHECK (relationship_kind IN ('fork', 'provider_handoff', 'merge_back', 'subagent_spawn', 'subagent_result')),
  source_conversation_id TEXT NOT NULL,
  target_conversation_id TEXT NOT NULL,
  source_point_json TEXT NOT NULL,
  base_point_json TEXT,
  source_provider_id TEXT,
  target_provider_id TEXT,
  strategy TEXT CHECK (strategy IN ('native_fork', 'delta_since_target_last_seen', 'full_thread_summary', 'checkpoint_summary', 'manual_context')),
  capsule_blob_ref TEXT,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'resolved_native', 'resolved_portable', 'consumed', 'failed', 'superseded')),
  created_by TEXT NOT NULL CHECK (created_by IN ('user', 'agent', 'system')),
  created_at TEXT NOT NULL,
  consumed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_context_transfers_target ON context_transfers(target_conversation_id, status);

CREATE TABLE IF NOT EXISTS provider_thread_coverage (
  conversation_id TEXT NOT NULL,
  provider_id TEXT NOT NULL,
  provider_thread_ref TEXT NOT NULL,
  native_run_ordinals_json TEXT NOT NULL DEFAULT '[]',
  handoff_ids_json TEXT NOT NULL DEFAULT '[]',
  stale INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (conversation_id, provider_id, provider_thread_ref)
);

-- 26. Two-Phase Workspace Physical Target Publication (NG-P3-F14b)
CREATE TABLE IF NOT EXISTS workspace_physical_targets (
  target_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  physical_identity TEXT NOT NULL,
  write_epoch INTEGER NOT NULL DEFAULT 0 CHECK (write_epoch >= 0),
  receipt_cursor INTEGER NOT NULL DEFAULT 0 CHECK (receipt_cursor >= 0),
  state TEXT NOT NULL DEFAULT 'settled' CHECK (state IN ('settled', 'writing', 'recovery_required')),
  active_attempt_id TEXT,
  updated_at TEXT NOT NULL,
  UNIQUE (workspace_id, physical_identity)
);

CREATE TABLE IF NOT EXISTS workspace_publication_temporaries (
  temp_id TEXT PRIMARY KEY,
  target_id TEXT NOT NULL REFERENCES workspace_physical_targets(target_id) ON DELETE CASCADE,
  attempt_id TEXT NOT NULL,
  write_epoch INTEGER NOT NULL,
  staging_path TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'staged' CHECK (status IN ('staged', 'promoted', 'cleaned', 'orphaned')),
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pub_temps_target ON workspace_publication_temporaries(target_id, status);

-- 27. 7-Tier Source-Trust Memory Reconciliation & Code Citation Staleness (NG-P1-19b, NG-P4-04b)
CREATE TABLE IF NOT EXISTS memory_trust_reconciliation (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  memory_entry_id TEXT NOT NULL,
  source_trust TEXT NOT NULL CHECK (source_trust IN ('user_confirmed', 'user_asserted', 'system_verified', 'tool_observed', 'external_untrusted', 'model_inferred', 'legacy_unverified')),
  revision_hash TEXT NOT NULL,
  parent_revision_hash TEXT,
  cited_paths_json TEXT NOT NULL DEFAULT '[]',
  citation_stale INTEGER NOT NULL DEFAULT 0,
  verified_repo_count INTEGER NOT NULL DEFAULT 1 CHECK (verified_repo_count >= 1),
  conflict_status TEXT NOT NULL DEFAULT 'clean' CHECK (conflict_status IN ('clean', 'pending_review', 'resolved', 'dismissed')),
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mem_trust_ws ON memory_trust_reconciliation(workspace_id, conflict_status, citation_stale);

-- 28. Unified Start-Admission Holds & Resource Slots (NG-P2-A6)
CREATE TABLE IF NOT EXISTS start_admission_holds (
  id TEXT PRIMARY KEY,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('install', 'workspace', 'coworker', 'task')),
  scope_id TEXT NOT NULL,
  reason TEXT NOT NULL,
  created_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  released_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_admission_holds_active ON start_admission_holds(scope_kind, scope_id) WHERE released_at IS NULL;

CREATE TABLE IF NOT EXISTS start_admission_slots (
  slot_key TEXT PRIMARY KEY,
  capacity INTEGER NOT NULL CHECK (capacity >= 1),
  active_holders_json TEXT NOT NULL DEFAULT '[]',
  paused_waiters_json TEXT NOT NULL DEFAULT '[]',
  updated_at TEXT NOT NULL
);

-- 29. Inbound Webhook / Scheduled Trigger Deduplication (NG-P2-A8)
CREATE TABLE IF NOT EXISTS webhook_dedupe_receipts (
  source_id TEXT NOT NULL,
  delivery_id TEXT NOT NULL,
  payload_digest TEXT NOT NULL,
  received_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  PRIMARY KEY (source_id, delivery_id)
);
CREATE INDEX IF NOT EXISTS idx_webhook_dedupe_exp ON webhook_dedupe_receipts(expires_at);

-- 30. 6-Layer Redaction Disclosure Tallies (NG-P1-11)
CREATE TABLE IF NOT EXISTS redaction_audit_tallies (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('turn', 'checkpoint', 'export', 'handoff', 'memory')),
  scope_id TEXT NOT NULL,
  entropy_count INTEGER NOT NULL DEFAULT 0,
  vendor_rule_count INTEGER NOT NULL DEFAULT 0,
  provider_token_count INTEGER NOT NULL DEFAULT 0,
  credentialed_uri_count INTEGER NOT NULL DEFAULT 0,
  connection_string_count INTEGER NOT NULL DEFAULT 0,
  credential_value_count INTEGER NOT NULL DEFAULT 0,
  recorded_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_redaction_tallies_scope ON redaction_audit_tallies(workspace_id, scope_kind, scope_id);

-- 31. Multi-Root Attached Project Access Grants (NG-P3-F26b)
CREATE TABLE IF NOT EXISTS attached_project_roots (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  root_path TEXT NOT NULL,
  access_mode TEXT NOT NULL CHECK (access_mode IN ('read_only', 'read_write')),
  granted_by TEXT NOT NULL,
  granted_at TEXT NOT NULL,
  revoked_at TEXT,
  UNIQUE (workspace_id, root_path)
);

-- 32. AIMD Workflow Concurrency Governor (V1-SUP-06)
CREATE TABLE IF NOT EXISTS workflow_concurrency_state (
  scope_key TEXT PRIMARY KEY,
  current_limit INTEGER NOT NULL CHECK (current_limit >= 1),
  min_limit INTEGER NOT NULL DEFAULT 1 CHECK (min_limit >= 1),
  max_limit INTEGER NOT NULL CHECK (max_limit >= min_limit),
  additive_step INTEGER NOT NULL DEFAULT 1 CHECK (additive_step >= 1),
  backoff_factor REAL NOT NULL DEFAULT 0.5 CHECK (backoff_factor > 0.0 AND backoff_factor < 1.0),
  last_rate_limit_at TEXT,
  updated_at TEXT NOT NULL
);

-- 33. CUA Per-App Permission Tiers & Action Receipts (V1-SUP-17, ADR 0030)
CREATE TABLE IF NOT EXISTS cua_app_permissions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  app_identity TEXT NOT NULL, -- OS bundle ID / executable path digest
  display_label TEXT NOT NULL,
  permission_tier TEXT NOT NULL CHECK (permission_tier IN ('view', 'click', 'full')),
  grant_epoch INTEGER NOT NULL DEFAULT 1 CHECK (grant_epoch >= 1),
  granted_by TEXT NOT NULL,
  granted_at TEXT NOT NULL,
  revoked_at TEXT,
  UNIQUE (workspace_id, app_identity)
);

CREATE TABLE IF NOT EXISTS cua_action_receipts (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  batch_id TEXT NOT NULL,
  batch_index INTEGER NOT NULL CHECK (batch_index >= 0),
  tool_name TEXT NOT NULL,
  observation_seq INTEGER NOT NULL,
  geometry_revision INTEGER NOT NULL,
  outcome TEXT NOT NULL CHECK (outcome IN ('applied', 'possibly_sent', 'halted_earlier_error', 'rejected', 'fenced')),
  retry_guidance TEXT CHECK (retry_guidance IN ('reobserve', 'none', 'manual_reconcile')),
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cua_receipts_session ON cua_action_receipts(session_id, batch_id, batch_index);

-- 34. Direct-CDP Browser Local Action Cache Metadata (V1-SUP-18, ADR 0030)
CREATE TABLE IF NOT EXISTS browser_action_cache (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  origin_host TEXT NOT NULL,
  intent_digest TEXT NOT NULL,
  cache_mode TEXT NOT NULL DEFAULT 'read_write' CHECK (cache_mode IN ('read_only', 'write_only', 'read_write')),
  selector_payload_json TEXT NOT NULL,
  credential_no_cache INTEGER NOT NULL DEFAULT 0 CHECK (credential_no_cache = 0), -- credential actions never cached
  self_heal_count INTEGER NOT NULL DEFAULT 0 CHECK (self_heal_count >= 0),
  last_verified_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (workspace_id, origin_host, intent_digest)
);

-- 35. End-to-End Read-Only Conversation Shares (V1-SUP-24, ADR 0030)
CREATE TABLE IF NOT EXISTS conversation_shares (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  conversation_id TEXT NOT NULL,
  share_code_hash TEXT NOT NULL UNIQUE,
  schema_version INTEGER NOT NULL DEFAULT 1 CHECK (schema_version >= 1),
  visibility TEXT NOT NULL DEFAULT 'private' CHECK (visibility IN ('private', 'unlisted_link')),
  redacted_payload_blob_ref TEXT NOT NULL,
  unsupported_row_count INTEGER NOT NULL DEFAULT 0 CHECK (unsupported_row_count >= 0),
  created_by TEXT NOT NULL,
  created_at TEXT NOT NULL,
  revoked_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_conv_shares_conv ON conversation_shares(conversation_id, revoked_at);

-- 36. CLAUDE.md <-> AGENTS.md Instruction Sync Ledger (V1-SUP-20)
CREATE TABLE IF NOT EXISTS instruction_file_sync (
  workspace_id TEXT PRIMARY KEY,
  primary_path TEXT NOT NULL,
  mirror_path TEXT NOT NULL,
  base_digest TEXT NOT NULL,
  primary_digest TEXT NOT NULL,
  mirror_digest TEXT NOT NULL,
  sync_state TEXT NOT NULL CHECK (sync_state IN ('in_sync', 'conflict_detected', 'disabled')),
  updated_at TEXT NOT NULL
);

-- 37. Proactive Heartbeat Schedules, Cost Caps & Skill Distillation (V1-SUP-27)
CREATE TABLE IF NOT EXISTS heartbeat_schedules (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  coworker_id TEXT,
  cadence_cron TEXT NOT NULL,
  daily_usd_cap REAL CHECK (daily_usd_cap IS NULL OR daily_usd_cap >= 0.0),
  monthly_usd_cap REAL CHECK (monthly_usd_cap IS NULL OR monthly_usd_cap >= 0.0),
  skill_distill_turn_threshold INTEGER NOT NULL DEFAULT 10 CHECK (skill_distill_turn_threshold >= 3),
  enabled INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS heartbeat_runs (
  id TEXT PRIMARY KEY,
  schedule_id TEXT NOT NULL REFERENCES heartbeat_schedules(id) ON DELETE CASCADE,
  status TEXT NOT NULL CHECK (status IN ('completed', 'skipped_cap', 'skipped_paused', 'failed')),
  spent_usd REAL NOT NULL DEFAULT 0.0,
  summary_blob_ref TEXT,
  started_at TEXT NOT NULL,
  finished_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_heartbeat_runs_sched ON heartbeat_runs(schedule_id, started_at DESC);

-- 38. Dot Links Inter-Agent Firewall Policies (V1-SUP-28)
CREATE TABLE IF NOT EXISTS dot_link_policies (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  source_coworker_id TEXT NOT NULL,
  target_coworker_id TEXT NOT NULL,
  allowed_scopes_json TEXT NOT NULL DEFAULT '[]',
  max_hop_depth INTEGER NOT NULL DEFAULT 2 CHECK (max_hop_depth BETWEEN 1 AND 5),
  rate_limit_per_hour INTEGER NOT NULL DEFAULT 20 CHECK (rate_limit_per_hour >= 1),
  require_owner_review INTEGER NOT NULL DEFAULT 1,
  enabled INTEGER NOT NULL DEFAULT 1,
  updated_at TEXT NOT NULL,
  UNIQUE (workspace_id, source_coworker_id, target_coworker_id)
);

-- 39. Multi-Channel IM Gateway Pairings & Dead-Letter Queue (V1-SUP-28)
CREATE TABLE IF NOT EXISTS im_gateway_pairings (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  channel_kind TEXT NOT NULL,
  pairing_code_hash TEXT NOT NULL UNIQUE,
  external_sender_ref TEXT,
  status TEXT NOT NULL CHECK (status IN ('pending', 'paired', 'expired', 'revoked')),
  expires_at TEXT NOT NULL,
  paired_at TEXT
);

CREATE TABLE IF NOT EXISTS im_gateway_dead_letters (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  channel_binding_id TEXT NOT NULL,
  deterministic_command_id TEXT NOT NULL,
  direction TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound')),
  error_code TEXT NOT NULL,
  redacted_payload_blob_ref TEXT NOT NULL,
  retry_count INTEGER NOT NULL DEFAULT 0 CHECK (retry_count >= 0),
  created_at TEXT NOT NULL,
  replayed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_im_dlq_ws ON im_gateway_dead_letters(workspace_id, replayed_at, created_at DESC);
