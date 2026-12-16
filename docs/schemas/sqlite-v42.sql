-- Version forty-two replaces the v9 blanket Verified-Evidence admission block.
-- The v9 trigger (evidence_assurance_admission_unavailable) rejected every
-- OBSERVED/VERIFIED Evidence insert, which also blocked the authenticated
-- VerificationRun settle path that inserts VERIFIED Evidence in the same
-- transaction that flips the run to PASSED. The replacement admits VERIFIED
-- Evidence only when it is bound to a RUNNING VerificationRun on the same
-- Task whose verifier_kind matches the Evidence producer service_id.
-- OBSERVED remains blocked: no authenticated observer credential path exists yet
-- (Runtime callers may still append REPORTED Evidence only).

DROP TRIGGER IF EXISTS evidence_assurance_admission_unavailable;

CREATE TRIGGER evidence_assurance_admission_guard
BEFORE INSERT ON evidence
WHEN NEW.level IN ('OBSERVED', 'VERIFIED')
  AND NOT EXISTS (
    SELECT 1 FROM verification_runs run
    WHERE run.verification_run_id = NEW.verification_run_id
      AND run.task_id = NEW.task_id
      AND run.status = 'RUNNING'
      AND NEW.level = 'VERIFIED'
      AND run.verifier_kind = json_extract(NEW.producer_json, '$.service_id')
  )
BEGIN
  SELECT RAISE(ABORT, 'EVIDENCE_ASSURANCE_ADMISSION_UNAVAILABLE');
END;

DROP TRIGGER IF EXISTS verification_run_transition_guard;

CREATE TRIGGER verification_run_transition_guard
BEFORE UPDATE ON verification_runs
WHEN NEW.verification_run_id IS NOT OLD.verification_run_id
  OR NEW.task_id IS NOT OLD.task_id
  OR NEW.criterion_id IS NOT OLD.criterion_id
  OR NEW.task_spec_revision IS NOT OLD.task_spec_revision
  OR NEW.criterion_digest IS NOT OLD.criterion_digest
  OR NEW.verifier_kind IS NOT OLD.verifier_kind
  OR NEW.verifier_version IS NOT OLD.verifier_version
  OR NEW.subject_refs_json IS NOT OLD.subject_refs_json
  OR NEW.inputs_json IS NOT OLD.inputs_json
  OR NOT (
    (
      OLD.status = 'PENDING'
      AND NEW.status = 'RUNNING'
      AND NEW.version = OLD.version + 1
      AND OLD.started_at IS NULL
      AND NEW.started_at IS NOT NULL
      AND NEW.completed_at IS NULL
      AND NEW.evidence_refs_json = '[]'
      AND NEW.failure_code IS NULL
    )
    OR
    (
      OLD.status = 'RUNNING'
      AND NEW.status IN ('FAILED', 'INCONCLUSIVE')
      AND NEW.version = OLD.version + 1
      AND NEW.started_at IS OLD.started_at
      AND NEW.completed_at IS NOT NULL
      AND NEW.failure_code IS NOT NULL
      AND NEW.failure_code IN (
        'TIMEOUT',
        'INTEGRITY_FAILURE',
        'VERIFIER_UNAVAILABLE',
        'UNSUPPORTED_CRITERION',
        'INPUT_UNAVAILABLE',
        'TASK_CANCELLED'
      )
    )
    OR
    (
      OLD.status = 'RUNNING'
      AND NEW.status = 'PASSED'
      AND NEW.version = OLD.version + 1
      AND NEW.started_at IS OLD.started_at
      AND NEW.completed_at IS NOT NULL
      AND NEW.failure_code IS NULL
      AND json_array_length(NEW.evidence_refs_json) > 0
    )
  )
BEGIN
  SELECT RAISE(ABORT, 'INVALID_VERIFICATION_RUN_TRANSITION');
END;
