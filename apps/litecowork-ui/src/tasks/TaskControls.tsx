import { useState } from "react";
import type { TaskExecutionApi } from "./desktop-task-execution-api.ts";
import {
  STEER_CLASSIFICATIONS,
  TASK_CHANGED_ANNOUNCEMENT,
  buildSteerBody,
  controlOutcomeNote,
  taskControlAvailability,
  validateSteer,
  type SteerClassification,
  type TaskControlCommand,
} from "./task-control-state.ts";

/**
 * Feature 015-T12 lifecycle toolbar: Pause, Resume, Steer, Cancel.
 * Enablement comes only from the server-provided allowed_commands list
 * (see task-control-state.ts). No optimistic state change: every outcome
 * reloads the Task from the Runtime.
 */
type Props = {
  api: TaskExecutionApi;
  operatorReady: boolean;
  taskVersion: number;
  taskSpecRevision: number;
  allowedCommands: readonly string[] | undefined;
  activeWorkerLabels: string[];
  onTaskMutated: () => void;
};

export function TaskControls({
  api,
  operatorReady,
  taskVersion,
  taskSpecRevision,
  allowedCommands,
  activeWorkerLabels,
  onTaskMutated,
}: Props) {
  const [pending, setPending] = useState<TaskControlCommand | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [steerOpen, setSteerOpen] = useState(false);
  const [steerClass, setSteerClass] = useState<SteerClassification>("CHAT_ONLY");
  const [steerText, setSteerText] = useState("");
  const [steerError, setSteerError] = useState<string | null>(null);
  const [cancelConfirmOpen, setCancelConfirmOpen] = useState(false);

  const availability = taskControlAvailability({ operatorReady, allowedCommands, pending });

  async function run(
    command: TaskControlCommand,
    work: () => Promise<Response>,
    successNote: string,
  ): Promise<boolean> {
    if (pending !== null) return false;
    setPending(command);
    setNotice(null);
    try {
      const response = await work();
      if (response.status === 409 || response.status === 412) {
        setNotice(TASK_CHANGED_ANNOUNCEMENT);
        onTaskMutated();
        return false;
      }
      if (!response.ok) {
        setNotice("The Runtime refused this request (" + response.status + ").");
        return false;
      }
      setNotice(successNote);
      onTaskMutated();
      return true;
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : "The request failed.");
      return false;
    } finally {
      setPending(null);
    }
  }

  async function sendSteer() {
    const expectedSpecRevision =
      steerClass === "TASK_SPEC_CHANGE" ? taskSpecRevision : null;
    const error = validateSteer({
      message: steerText,
      classification: steerClass,
      expectedTaskSpecRevision: expectedSpecRevision,
    });
    if (error) {
      setSteerError(error);
      return;
    }
    setSteerError(null);
    const body = buildSteerBody({
      message: steerText,
      classification: steerClass,
      expectedTaskSpecRevision: expectedSpecRevision,
    });
    const sent = await run(
      "STEER",
      () =>
        api.steer(
          taskVersion,
          body.classification,
          body.message,
          body.expected_task_spec_revision ?? null,
          crypto.randomUUID(),
        ),
      controlOutcomeNote("STEER", body.classification),
    );
    if (sent) {
      setSteerText("");
      setSteerOpen(false);
    }
  }

  return (
    <section aria-label="Task controls">
      <h4>Task controls</h4>
      <div className="task-execution-actions">
        <button
          type="button"
          className="quiet-button"
          disabled={!availability.PAUSE.allowed}
          aria-describedby="task-control-pause-reason"
          onClick={() =>
            void run(
              "PAUSE",
              () => api.pause(taskVersion, crypto.randomUUID()),
              controlOutcomeNote("PAUSE"),
            )
          }
        >
          {availability.PAUSE.label}
        </button>
        <small id="task-control-pause-reason">
          {availability.PAUSE.reason || "Pause stops new work at the next safe boundary."}
        </small>

        <button
          type="button"
          className="quiet-button"
          disabled={!availability.RESUME.allowed}
          aria-describedby="task-control-resume-reason"
          onClick={() =>
            void run(
              "RESUME",
              () => api.resume(taskVersion, crypto.randomUUID()),
              controlOutcomeNote("RESUME"),
            )
          }
        >
          {availability.RESUME.label}
        </button>
        <small id="task-control-resume-reason">
          {availability.RESUME.reason || "Resume a paused Task."}
        </small>

        <button
          type="button"
          className="quiet-button"
          disabled={!availability.STEER.allowed}
          aria-describedby="task-control-steer-reason"
          aria-expanded={steerOpen}
          onClick={() => setSteerOpen(current => !current)}
        >
          {availability.STEER.label}
        </button>
        <small id="task-control-steer-reason">
          {availability.STEER.reason || "Send a typed steering note to the lead."}
        </small>

        <button
          type="button"
          className="quiet-button"
          disabled={!availability.CANCEL.allowed}
          aria-describedby="task-control-cancel-reason"
          aria-expanded={cancelConfirmOpen}
          onClick={() => setCancelConfirmOpen(current => !current)}
        >
          {availability.CANCEL.label}
        </button>
        <small id="task-control-cancel-reason">
          {availability.CANCEL.reason || "Cancel settles only after Attempts, leases, and Effects quiesce."}
        </small>
      </div>

      {steerOpen && (
        <div>
          <fieldset>
            <legend>Steering kind</legend>
            {STEER_CLASSIFICATIONS.map(classification => (
              <label key={classification}>
                <input
                  type="radio"
                  name="task-steer-class"
                  value={classification}
                  checked={steerClass === classification}
                  onChange={() => setSteerClass(classification)}
                />{" "}
                {classification}
              </label>
            ))}
          </fieldset>
          <label>
            Steering message{" "}
            <textarea
              value={steerText}
              onChange={event => setSteerText(event.target.value)}
              aria-label="Steering message"
            />
          </label>
          {steerError && (
            <p role="alert">{steerError}</p>
          )}
          <button
            type="button"
            className="quiet-button"
            disabled={!availability.STEER.allowed}
            onClick={() => void sendSteer()}
          >
            Send steering
          </button>
        </div>
      )}

      {cancelConfirmOpen && (
        <div role="group" aria-label="Confirm cancel">
          <p>
            Cancel this Task?
            {activeWorkerLabels.length > 0
              ? " Active workers: " + activeWorkerLabels.join(", ") + "."
              : " No active workers are listed."}{" "}
            Cancellation settles only after Attempts, leases, and Effects quiesce.
          </p>
          <button
            type="button"
            className="quiet-button"
            disabled={!availability.CANCEL.allowed}
            onClick={() =>
              void run(
                "CANCEL",
                () => api.cancel(taskVersion, crypto.randomUUID()),
                controlOutcomeNote("CANCEL"),
              ).then(sent => {
                if (sent) setCancelConfirmOpen(false);
              })
            }
          >
            Confirm cancel
          </button>{" "}
          <button
            type="button"
            className="text-button"
            onClick={() => setCancelConfirmOpen(false)}
          >
            Keep Task
          </button>
        </div>
      )}

      <p className="task-detail-note" role="status" aria-live="polite">
        {notice}
      </p>
    </section>
  );
}
