/**
 * Pure Task lifecycle control mapping for Feature 015-T12.
 *
 * Enablement comes only from the server-provided allowed_commands list on
 * the Task detail projection. When the Runtime does not provide that list,
 * every control stays disabled (fail-closed) instead of the UI computing
 * transitions itself from the status string.
 */

export type TaskControlCommand = "PAUSE" | "RESUME" | "STEER" | "CANCEL";

export type ControlAvailability = {
  allowed: boolean;
  reason: string;
  label: string;
};

export const TASK_CHANGED_ANNOUNCEMENT =
  "This Task changed; showing the latest state.";

const LABELS: Record<TaskControlCommand, string> = {
  PAUSE: "Pause",
  RESUME: "Resume",
  STEER: "Steer",
  CANCEL: "Cancel",
};

const PENDING_LABELS: Record<TaskControlCommand, string> = {
  PAUSE: "Pausing",
  RESUME: "Resuming",
  STEER: "Steering",
  CANCEL: "Cancelling",
};

const UNAVAILABLE_REASONS: Record<TaskControlCommand, string> = {
  PAUSE: "Pause is not available for this Task in its current state.",
  RESUME: "Resume is available only while the Task is paused.",
  STEER: "Steering is not available for this Task in its current state.",
  CANCEL: "Cancel is not available for this Task in its current state.",
};

export function taskControlAvailability(input: {
  operatorReady: boolean;
  allowedCommands: readonly string[] | undefined;
  pending: TaskControlCommand | null;
}): Record<TaskControlCommand, ControlAvailability> {
  const commands: TaskControlCommand[] = ["PAUSE", "RESUME", "STEER", "CANCEL"];
  const build = (
    allowed: boolean,
    reason: string,
  ): Record<TaskControlCommand, ControlAvailability> => {
    const out = {} as Record<TaskControlCommand, ControlAvailability>;
    for (const command of commands) {
      out[command] = {
        allowed: allowed && input.pending === null,
        reason: allowed ? reason : reason,
        label: input.pending === command ? PENDING_LABELS[command] : LABELS[command],
      };
    }
    return out;
  };
  if (!input.operatorReady) {
    return build(false, "Local Runtime is offline.");
  }
  if (!input.allowedCommands) {
    return build(
      false,
      "The local Runtime did not provide allowed commands for this Task.",
    );
  }
  const out = {} as Record<TaskControlCommand, ControlAvailability>;
  for (const command of commands) {
    const allowed = input.allowedCommands.includes(command);
    out[command] = {
      allowed: allowed && input.pending === null,
      reason: allowed ? "" : UNAVAILABLE_REASONS[command],
      label: input.pending === command ? PENDING_LABELS[command] : LABELS[command],
    };
  }
  return out;
}

export type SteerClassification =
  | "CHAT_ONLY"
  | "TASK_SPEC_CHANGE"
  | "PLAN_HINT"
  | "URGENT_INTERRUPT"
  | "CANCEL";

export const STEER_CLASSIFICATIONS: readonly SteerClassification[] = [
  "CHAT_ONLY",
  "TASK_SPEC_CHANGE",
  "PLAN_HINT",
  "URGENT_INTERRUPT",
  "CANCEL",
];

export function validateSteer(input: {
  message: string;
  classification: string;
  expectedTaskSpecRevision: number | null;
}): string | null {
  if (!input.message.trim()) {
    return "Write a steering message before sending.";
  }
  if (Array.from(input.message).length > 16000) {
    return "Steering messages are limited to 16,000 characters.";
  }
  if (
    input.classification === "TASK_SPEC_CHANGE" &&
    (input.expectedTaskSpecRevision === null || input.expectedTaskSpecRevision < 1)
  ) {
    return "Spec-change steering needs the current spec revision.";
  }
  return null;
}

export function buildSteerBody(input: {
  message: string;
  classification: SteerClassification;
  expectedTaskSpecRevision: number | null;
}): {
  message: string;
  classification: SteerClassification;
  expected_task_spec_revision?: number;
} {
  const body: {
    message: string;
    classification: SteerClassification;
    expected_task_spec_revision?: number;
  } = { message: input.message, classification: input.classification };
  if (
    input.classification === "TASK_SPEC_CHANGE" &&
    input.expectedTaskSpecRevision !== null
  ) {
    body.expected_task_spec_revision = input.expectedTaskSpecRevision;
  }
  return body;
}

export function controlOutcomeNote(
  command: TaskControlCommand,
  classification?: string,
): string {
  if (command === "STEER" && classification === "CHAT_ONLY") {
    return "Note sent to lead.";
  }
  if (command === "STEER" && classification === "TASK_SPEC_CHANGE") {
    return "New spec revision created; the Task now shows the latest revision.";
  }
  if (command === "PAUSE") return "Pause requested.";
  if (command === "RESUME") return "Resume requested.";
  if (command === "CANCEL") return "Cancellation requested.";
  return "Request accepted.";
}
