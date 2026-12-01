-- Version thirty-eight: connector READ Invocations may DISPATCH without an Effect
-- or consumed ApprovalUse when the scope is Conversation or Task planning
-- (effect_id remains NULL). Attempt-execution DISPATCH still requires a bound
-- Effect and a consumed ApprovalUse for that Effect in the same admission
-- transaction.

DROP TRIGGER IF EXISTS capability_invocation_dispatch_requires_consumed_approval;

CREATE TRIGGER capability_invocation_dispatch_requires_consumed_approval
BEFORE UPDATE OF status, effect_id ON capability_invocations
WHEN OLD.status = 'CREATED' AND NEW.status = 'DISPATCHED'
  AND (
    (
      NEW.effect_id IS NOT NULL
      AND NOT EXISTS (
        SELECT 1
        FROM approval_uses u
        JOIN approvals a ON a.approval_id = u.approval_id
        WHERE u.effect_id = NEW.effect_id
          AND a.status = 'APPROVED'
          AND a.task_id = NEW.task_id
      )
    )
    OR (
      NEW.effect_id IS NULL
      AND NEW.scope_kind = 'ATTEMPT_EXECUTION'
    )
  )
BEGIN
  SELECT RAISE(ABORT, 'INVOCATION_DISPATCH_REQUIRES_CONSUMED_APPROVAL');
END;
