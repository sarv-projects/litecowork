import { useEffect, useMemo, useRef, useState } from "react";
import type {
  TaskExecutionApi,
  TaskAttemptListItem,
  TaskEffectListItem,
  TaskVerificationRunListItem,
} from "./desktop-task-execution-api.ts";
import {
  attemptStateView,
  decodeIsolationAttestation,
  effectOutcomeNote,
  effectStateView,
  executionActionAvailability,
  executionSummaryLabel,
  isolationEnforcementView,
  normalizePlanProposalLookup,
  proposedPlanStatus,
  verificationRunView,
  type IsolationAttestationProjection,
  type PlanProposalLookupResult,
} from "./task-execution-state.ts";

import { ProposedPlanReview } from "./ProposedPlanReview.tsx";
import { TaskControls } from "./TaskControls.tsx";

type Props = {
  api: TaskExecutionApi;
  operatorReady: boolean;
  taskStatus: string;
  taskVersion: number;
  taskSpecRevision: number;
  currentPlanRevision: number | null;
  plannedStepIds: string[];
  windowsProviderUnavailable: boolean;
  allowedCommands?: readonly string[];
  onTaskMutated: () => void;
  onOpenNeedsYou?: () => void;
};

type LoadState =
  | { kind: "loading" }
  | {
      kind: "ready";
      source: TaskExecutionApi;
      taskVersion: number;
      taskSpecRevision: number;
      retryNonce: number;
      attempts: TaskAttemptListItem[];
      effects: TaskEffectListItem[];
      verificationRuns: TaskVerificationRunListItem[];
      proposal: PlanProposalLookupResult;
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
  windowsProviderUnavailable,
  allowedCommands,
  onTaskMutated,
  onOpenNeedsYou,
}: Props) {
  const [snapshot, setLoad] = useState<LoadState>({ kind: "loading" });
  const [isolationAttestation, setIsolationAttestation] = useState<{
    source: TaskExecutionApi;
    taskVersion: number;
    attestation: IsolationAttestationProjection;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);

  // Suppress the previous Task immediately, before the next effect starts.
  const load: LoadState = snapshot.kind === "ready" && (
    !operatorReady || snapshot.source !== api || snapshot.taskVersion !== taskVersion ||
    snapshot.taskSpecRevision !== taskSpecRevision || snapshot.retryNonce !== retryNonce
  ) ? { kind: "loading" } : snapshot;

  const pendingActionRequestRef = useRef<Record<string, { scope: string; requestId: string }>>({});
  function requestIdFor(action: string, scope: string): string {
    const existing = pendingActionRequestRef.current[action];
    if (existing && existing.scope === scope) return existing.requestId;
    const requestId = crypto.randomUUID();
    pendingActionRequestRef.current[action] = { scope, requestId };
    return requestId;
  }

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
      api.getProposedPlan(controller.signal).then(
        normalizePlanProposalLookup,
        (error: unknown): PlanProposalLookupResult => {
          if (error instanceof DOMException && error.name === "AbortError") {
            throw error;
          }
          const detail = error instanceof Error && error.message.trim() ? error.message.trim() : "";
          if (/\b503\b|unavailable|offline/i.test(detail)) {
            return {
              kind: "unavailable",
              message: detail || "Proposed plan storage is unavailable on the local Runtime.",
            };
          }
          return {
            kind: "read_failed",
            message: detail || "The staged plan proposal could not be read from local storage.",
          };
        },
      ),
    ])
      .then(([attempts, effects, verificationRuns, loadedProposed]) => {
        if (!controller.signal.aborted) {
          setLoad({
            kind: "ready",
            source: api,
            taskVersion,
            taskSpecRevision,
            retryNonce,
            attempts,
            effects,
            verificationRuns,
            proposal: loadedProposed,
          });
        }
      })
      .catch(() => {
        if (!controller.signal.aborted) {
          setLoad({
            kind: "error",
            message: "Attempts, Effects, and VerificationRuns could not be read from the local Runtime.",
          });
        }
      });
    return () => controller.abort();
  }, [api, operatorReady, retryNonce, taskSpecRevision, taskVersion]);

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
  const proposalLookup = load.kind === "ready" ? load.proposal : null;
  const {
    currentProposal,
    message: proposalError,
    retryable: proposalRetryable,
  } = proposedPlanStatus(proposalLookup, taskSpecRevision);

  const actions = useMemo(
    () => executionActionAvailability({
      operatorReady,
      taskStatus,
      hasAcceptedPlan: currentPlanRevision !== null,
      hasProposedPlanSteps: currentProposal !== null,
      windowsProviderUnavailable,
      attemptStatus,
      hasAmbiguousEffect,
      hasRecoverableStep: recoverStepId !== null,
    }),
    [
      operatorReady,
      taskStatus,
      currentPlanRevision,
      currentProposal,
      windowsProviderUnavailable,
      attemptStatus,
      hasAmbiguousEffect,
      recoverStepId,
    ],
  );

  const activeAttestation =
    operatorReady &&
    isolationAttestation?.source === api &&
    isolationAttestation.taskVersion === taskVersion
      ? isolationAttestation.attestation
      : null;
  const enforcement = isolationEnforcementView(activeAttestation);

  async function runAction(
    label: string,
    work: () => Promise<Response>,
    onSuccess?: (response: Response) => Promise<void> | void,
  ) {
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
        if (onSuccess) await onSuccess(response);
        setNotice(`${label} completed.`);
        delete pendingActionRequestRef.current[label];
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
          IsolationAttestation is Runtime-local. Dimensions stay UNKNOWN until Prepare isolation returns a verified attestation; never invent ENFORCED.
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
          <TaskControls
            api={api}
            operatorReady={operatorReady}
            taskVersion={taskVersion}
            taskSpecRevision={taskSpecRevision}
            allowedCommands={allowedCommands}
            activeWorkerLabels={load.attempts.filter(attempt => attempt.status === "STARTING" || attempt.status === "RUNNING").map(attempt => attempt.attemptId)}
            onTaskMutated={() => { setRetryNonce(current => current + 1); onTaskMutated(); }}
          />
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

      {currentProposal && (
        <ProposedPlanReview key={currentProposal.agentSessionId} proposal={currentProposal} />
      )}

      <div className="task-execution-actions" role="group" aria-label="Execution actions">
        <button
          type="button"
          className="quiet-button"
          disabled={busy || !operatorReady || !!currentProposal || currentPlanRevision !== null || windowsProviderUnavailable}
          aria-describedby="task-exec-plan-reason"
          onClick={() => void runAction("Start planning", () =>
            api.startPlanning(taskVersion, requestIdFor("Start planning", `${taskVersion}:${taskSpecRevision}`)))}
        >
          Plan with agent
        </button>
        <small id="task-exec-plan-reason" className="visually-hidden">
          {windowsProviderUnavailable
            ? "Windows Environment provider is unavailable."
            : !operatorReady
              ? "Local Runtime is offline."
              : currentPlanRevision !== null
                ? "A plan is already accepted."
                : currentProposal
                  ? "Review or accept the current proposed plan first."
                  : "Starts a bounded planning session for this Task."}
        </small>
        <button
          type="button"
          className="quiet-button"
          disabled={!currentProposal || !actions.acceptPlan.allowed || busy}
          aria-describedby="task-exec-accept-reason"
          onClick={() => currentProposal && void runAction("Accept plan", () =>
            api.acceptPlan(taskVersion, currentProposal.taskSpecRevision, currentProposal.proposalDigest, currentProposal.steps, requestIdFor("Accept plan", `${taskVersion}:${currentProposal.proposalDigest}`)))}
        >
          Accept plan
        </button>
        <small id="task-exec-accept-reason">{proposalError ?? actions.acceptPlan.reason}</small>
        {proposalRetryable && (
          <button type="button" disabled={busy || !operatorReady} onClick={() => setRetryNonce(current => current + 1)}>
            Retry plan lookup
          </button>
        )}

        <button
          type="button"
          className="quiet-button"
          disabled={!actions.prepareIsolation.allowed || busy}
          aria-describedby="task-exec-prepare-reason"
          onClick={() =>
            void runAction(
              "Prepare isolation",
              () => api.prepareIsolation(requestIdFor("Prepare isolation", `${taskVersion}:${currentPlanRevision ?? "none"}`)),
              async (response) => {
                try {
                  const decoded = decodeIsolationAttestation(await response.clone().json());
                  if (decoded) {
                    setIsolationAttestation({ source: api, taskVersion, attestation: decoded });
                  }
                } catch {
                  // Malformed or non-JSON payload leaves enforcement dimensions UNKNOWN.
                }
              },
            )}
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
            const requestId = requestIdFor("Start Attempt", `${taskVersion}:${currentPlanRevision}:${stepId}`);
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
          disabled={!actions.recover.allowed || busy || !recoverStepId}
          aria-describedby="task-exec-recover-reason"
          onClick={() => {
            if (!recoverStepId) return;
            void runAction("Recover step", () => api.recover(recoverStepId, taskVersion, requestIdFor("Recover step", `${taskVersion}:${recoverStepId}`)));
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
