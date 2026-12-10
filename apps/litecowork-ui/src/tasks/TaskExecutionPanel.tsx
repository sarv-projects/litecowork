import { useEffect, useMemo, useRef, useState } from "react";
import type {
  TaskExecutionApi,
  TaskAttemptListItem,
  TaskEffectListItem,
  TaskVerificationRunListItem,
} from "./desktop-task-execution-api.ts";
import {
  attemptStateView,
  effectOutcomeNote,
  effectStateView,
  executionActionAvailability,
  executionSummaryLabel,
  isolationEnforcementView,
  verificationRunView,
  type ProposedPlanStep,
} from "./task-execution-state.ts";

type Props = {
  api: TaskExecutionApi;
  operatorReady: boolean;
  taskStatus: string;
  taskVersion: number;
  taskSpecRevision: number;
  currentPlanRevision: number | null;
  plannedStepIds: string[];
  proposedPlanSteps: ProposedPlanStep[];
  windowsProviderUnavailable: boolean;
  onTaskMutated: () => void;
  onOpenNeedsYou?: () => void;
};

type LoadState =
  | { kind: "loading" }
  | {
      kind: "ready";
      attempts: TaskAttemptListItem[];
      effects: TaskEffectListItem[];
      verificationRuns: TaskVerificationRunListItem[];
      proposedPlanSteps: ProposedPlanStep[];
    }
  | { kind: "error"; message: string };

export function TaskExecutionPanel({
  api,
  operatorReady,
  taskStatus,
  taskVersion,
  taskSpecRevision,
  currentPlanRevision,
  plannedStepIds,
  proposedPlanSteps,
  windowsProviderUnavailable,
  onTaskMutated,
  onOpenNeedsYou,
}: Props) {
  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);

  const fallbackProposedPlanStepsRef = useRef(proposedPlanSteps);
  fallbackProposedPlanStepsRef.current = proposedPlanSteps;
  const startAttemptRequestRef = useRef<{ scope: string; requestId: string } | null>(null);

  useEffect(() => {
    if (!operatorReady) {
      setLoad({ kind: "error", message: "Execution controls are unavailable while the local Runtime is offline." });
      return undefined;
    }
    const controller = new AbortController();
    setLoad({ kind: "loading" });
    void Promise.all([
      api.listAttempts(controller.signal),
      api.listEffects(controller.signal),
      api.listVerificationRuns(controller.signal),
      api.listProposedPlanSteps(controller.signal),
    ])
      .then(([attempts, effects, verificationRuns, loadedProposed]) => {
        if (!controller.signal.aborted) {
          setLoad({
            kind: "ready",
            attempts,
            effects,
            verificationRuns,
            // Prefer Runtime-local staged proposal; prop is test/fallback only and
            // never invents steps when the Operator returns empty.
            proposedPlanSteps: loadedProposed.length > 0 ? loadedProposed : fallbackProposedPlanStepsRef.current,
          });
        }
      })
      .catch(() => {
        if (!controller.signal.aborted) {
          setLoad({
            kind: "error",
            message: "Attempts, Effects, VerificationRuns, and proposed plan could not be read from the local Runtime.",
          });
        }
      });
    return () => controller.abort();
  }, [api, operatorReady, retryNonce]);

  const latestAttempt = load.kind === "ready" ? load.attempts[0] ?? null : null;
  const attemptStatus = attemptStateView(latestAttempt?.status);
  const hasAmbiguousEffect = load.kind === "ready"
    && load.effects.some(effect => effectStateView(effect.status) === "AMBIGUOUS");
  const recoverStepId = load.kind === "ready"
    ? load.effects.find(effect => effectStateView(effect.status) === "AMBIGUOUS")?.stepId
      ?? latestAttempt?.stepId
      ?? plannedStepIds[0]
      ?? null
    : plannedStepIds[0] ?? null;
  const activeProposedPlanSteps = load.kind === "ready" ? load.proposedPlanSteps : proposedPlanSteps;

  const actions = useMemo(
    () => executionActionAvailability({
      operatorReady,
      taskStatus,
      hasAcceptedPlan: currentPlanRevision !== null,
      hasProposedPlanSteps: activeProposedPlanSteps.length > 0,
      windowsProviderUnavailable,
      attemptStatus,
      hasAmbiguousEffect,
      hasRecoverableStep: recoverStepId !== null,
    }),
    [
      operatorReady,
      taskStatus,
      currentPlanRevision,
      activeProposedPlanSteps.length,
      windowsProviderUnavailable,
      attemptStatus,
      hasAmbiguousEffect,
      recoverStepId,
    ],
  );

  // IsolationAttestation stays Runtime-local; until a served projection exists, show UNKNOWN.
  const enforcement = isolationEnforcementView(null);

  async function runAction(label: string, work: () => Promise<Response>) {
    if (busy) return;
    setBusy(true);
    setNotice(null);
    try {
      const response = await work();
      if (response.status === 503) {
        setNotice(`${label} is unavailable on this Runtime (dependency missing or host gate).`);
      } else if (response.status === 409 || response.status === 412) {
        setNotice(`${label} hit a stale version. Reload the Task and retry.`);
      } else if (!response.ok) {
        setNotice(`${label} was refused (${response.status}).`);
      } else {
        setNotice(`${label} completed.`);
        if (label === "Start Attempt") startAttemptRequestRef.current = null;
        setRetryNonce(current => current + 1);
        onTaskMutated();
      }
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : `${label} failed.`);
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="task-execution-panel" aria-label="Task execution">
      <div className="task-planning-readiness-heading">
        <div>
          <h3>Execution</h3>
          <p>Attempt, Effect, and recovery controls use authenticated Operator routes. A READY Task is not a running worker.</p>
        </div>
      </div>

      <p className="task-detail-note" role="status" aria-live="polite">
        {executionSummaryLabel({
          taskStatus,
          attemptStatus,
          attemptWaitingApproval: latestAttempt?.status === "WAITING_APPROVAL",
        })}
      </p>

      <section aria-label="Environment enforcement">
        <h4>Environment enforcement</h4>
        <p className="task-detail-note">
          IsolationAttestation is Runtime-local. Dimensions stay UNKNOWN until a served projection exists; never invent ENFORCED.
        </p>
        <ul className="task-execution-list">
          <li><strong>Filesystem</strong><small>{enforcement.filesystem}</small></li>
          <li><strong>Process tree</strong><small>{enforcement.processTree}</small></li>
          <li><strong>Network</strong><small>{enforcement.network}</small></li>
          <li><strong>Resource limits</strong><small>{enforcement.resourceLimit}</small></li>
        </ul>
      </section>

      {windowsProviderUnavailable && (
        <p className="task-stale-note" role="status">
          Task execution is not available on Windows yet: no qualified Windows Environment provider (B-35). Job Objects manage process lifetime only; they are not an isolation boundary.
        </p>
      )}

      {load.kind === "loading" && (
        <p className="task-detail-note" role="status">Loading Attempts, Effects, and VerificationRuns…</p>
      )}
      {load.kind === "error" && (
        <div className="task-stale-note" role="alert">
          <p>{load.message}</p>
          <button type="button" className="text-button" disabled={!operatorReady} onClick={() => setRetryNonce(current => current + 1)}>
            Retry execution load
          </button>
        </div>
      )}

      {load.kind === "ready" && (
        <>
          <section aria-label="Attempts">
            <h4>Attempts</h4>
            {load.attempts.length === 0 ? (
              <p className="task-detail-note">No Attempts are listed for this Task.</p>
            ) : (
              <ul className="task-execution-list">
                {load.attempts.map(attempt => (
                  <li key={attempt.attemptId}>
                    <strong>{attempt.attemptId}</strong>
                    <small>Step {attempt.stepId} · {attemptStateView(attempt.status)}</small>
                  </li>
                ))}
              </ul>
            )}
          </section>
          <section aria-label="Effects">
            <h4>Effects</h4>
            {load.effects.length === 0 ? (
              <p className="task-detail-note">No Effects are listed for this Task.</p>
            ) : (
              <ul className="task-execution-list">
                {load.effects.map(effect => {
                  const state = effectStateView(effect.status);
                  const note = effectOutcomeNote(effect.status);
                  return (
                    <li key={effect.effectId}>
                      <strong>{effect.effectId}</strong>
                      <small>{state}{effect.stepId ? ` · Step ${effect.stepId}` : ""}</small>
                      {note && <p className="task-detail-note">{note}</p>}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
          <section aria-label="Verification runs">
            <h4>Verification runs</h4>
            {load.verificationRuns.length === 0 ? (
              <p className="task-detail-note">No VerificationRuns are listed for this Task.</p>
            ) : (
              <ul className="task-execution-list">
                {load.verificationRuns.map(run => (
                  <li key={run.verificationRunId}>
                    <strong>{run.verificationRunId}</strong>
                    <small>
                      {verificationRunView(run.status)} · {run.verifierKind} · criterion {run.criterionId}
                    </small>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </>
      )}

      <div className="task-execution-actions" role="group" aria-label="Execution actions">
        <button
          type="button"
          className="quiet-button"
          disabled={!actions.acceptPlan.allowed || busy}
          aria-describedby="task-exec-accept-reason"
          onClick={() => void runAction("Accept plan", () =>
            api.acceptPlan(taskVersion, taskSpecRevision, activeProposedPlanSteps, crypto.randomUUID()))}
        >
          Accept plan
        </button>
        <small id="task-exec-accept-reason">{actions.acceptPlan.reason || "Commits PlanRevision + Steps with If-Match; requires planning producer admission."}</small>

        <button
          type="button"
          className="quiet-button"
          disabled={!actions.prepareIsolation.allowed || busy}
          aria-describedby="task-exec-prepare-reason"
          onClick={() => void runAction("Prepare isolation", () => api.prepareIsolation(crypto.randomUUID()))}
        >
          Prepare isolation
        </button>
        <small id="task-exec-prepare-reason">{actions.prepareIsolation.reason || "Plans held Attempt isolation; does not admit an Attempt."}</small>

        <button
          type="button"
          className="quiet-button"
          disabled={!actions.startAttempt.allowed || busy || currentPlanRevision === null || !plannedStepIds[0]}
          aria-describedby="task-exec-start-reason"
          onClick={() => {
            const stepId = plannedStepIds[0];
            if (currentPlanRevision === null || !stepId) return;
            const scope = `${taskVersion}:${currentPlanRevision}:${stepId}`;
            if (startAttemptRequestRef.current?.scope !== scope) {
              startAttemptRequestRef.current = { scope, requestId: crypto.randomUUID() };
            }
            const requestId = startAttemptRequestRef.current.requestId;
            void runAction("Start Attempt", () =>
              api.startAttempt(taskVersion, currentPlanRevision, stepId, requestId));
          }}
        >
          Start Attempt
        </button>
        <small id="task-exec-start-reason">{actions.startAttempt.reason || "Admits an Attempt only when IsolationAttestation is present."}</small>

        <button
          type="button"
          className="quiet-button"
          disabled={!actions.cancel.allowed || busy}
          aria-describedby="task-exec-cancel-reason"
          onClick={() => void runAction("Cancel Task", () => api.cancel(taskVersion, crypto.randomUUID()))}
        >
          Cancel Task
        </button>
        <small id="task-exec-cancel-reason">{actions.cancel.reason || "Requests cancellation; settlement may continue."}</small>

        <button
          type="button"
          className="quiet-button"
          disabled={!actions.recover.allowed || busy || !recoverStepId}
          aria-describedby="task-exec-recover-reason"
          onClick={() => {
            if (!recoverStepId) return;
            void runAction("Recover step", () => api.recover(recoverStepId, taskVersion, crypto.randomUUID()));
          }}
        >
          Recover
        </button>
        <small id="task-exec-recover-reason">{actions.recover.reason || "Reconciles AMBIGUOUS Effects; never invents VERIFIED."}</small>

        {onOpenNeedsYou && (
          <>
            <button
              type="button"
              className="quiet-button"
              disabled={!operatorReady || busy}
              aria-describedby="task-exec-needs-you-reason"
              onClick={onOpenNeedsYou}
            >
              Open Needs You
            </button>
            <small id="task-exec-needs-you-reason">
              Review grant and Approval decisions in Needs You. Approve records the exact-action decision only; the Runtime resumes mediated file write. This panel never invents an Approval id or file-write POST.
            </small>
          </>
        )}
      </div>

      {notice && <p className="task-detail-note" role="status" aria-live="polite">{notice}</p>}
    </section>
  );
}
