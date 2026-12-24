/**
 * Pure Work execution view mapping for Feature 005-T13.
 *
 * Maps owner Attempt/Effect/Verification records to UI labels. Never invents a
 * running worker from a READY Task snapshot. NOT_APPLIED is an outcome label,
 * never an Effect state. AMBIGUOUS never renders as success or Retry.
 */

export type EffectStateView =
  | "PROPOSED"
  | "STARTED"
  | "ACKNOWLEDGED"
  | "RECONCILING"
  | "OBSERVED"
  | "VERIFIED"
  | "FAILED"
  | "AMBIGUOUS"
  | "UNKNOWN";

export type AttemptStateView =
  | "NONE"
  | "STARTING"
  | "RUNNING"
  | "FAILED"
  | "CANCELLED"
  | "COMPLETED"
  | "UNKNOWN";

export type VerificationRunView =
  | "PASSED"
  | "FAILED"
  | "INCONCLUSIVE"
  | "RUNNING"
  | "UNKNOWN";

export type ExecutionActionAvailability = {
  acceptPlan: { allowed: boolean; reason: string };
  prepareIsolation: { allowed: boolean; reason: string };
  startAttempt: { allowed: boolean; reason: string };
  cancel: { allowed: boolean; reason: string };
  recover: { allowed: boolean; reason: string };
};

export type PlanProposal = {
  taskSpecRevision: number;
  agentSessionId: string;
  proposalDigest: string;
  steps: ProposedPlanStep[];
};

export type PlanProposalLookupResult =
  | { kind: "present"; proposal: PlanProposal }
  | { kind: "absent" }
  | { kind: "expired" }
  | { kind: "unavailable"; message: string }
  | { kind: "read_failed"; message: string };

export function decodePlanProposal(value: unknown): PlanProposal | null {
  const invalid = (): never => { throw new Error("Invalid planning session proposal."); };
  if (!value || typeof value !== "object" || Array.isArray(value)) return invalid();
  const {
    items,
    task_spec_revision: revision,
    agent_session_id: session,
    proposal_digest: digest,
  } = value as Record<string, unknown>;
  if (!Array.isArray(items) || items.length > 100) return invalid();
  if (!items.length && revision === null && session === null && digest === null) return null;
  if (!items.length || typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1
    || typeof session !== "string" || !session.trim()
    || typeof digest !== "string" || !/^sha256:[a-f0-9]{64}$/.test(digest)) return invalid();
  const steps = items.map((item: unknown) => {
    if (!item || typeof item !== "object" || Array.isArray(item)) return invalid();
    const { title, objective, logical_key: logicalKey, dependencies } = item as Record<string, unknown>;
    if (typeof title !== "string" || !title.trim() || typeof objective !== "string" || !objective.trim()
      || Array.from(title).length > 512 || Array.from(objective).length > 16384
      || (logicalKey != null && (typeof logicalKey !== "string" || Array.from(logicalKey).length > 128))
      || !Array.isArray(dependencies) || dependencies.some(id => typeof id !== "string" || !id.trim() || Array.from(id).length > 128)) return invalid();
    const { required_capabilities: capabilities, acceptance_criteria: criteria } = item as Record<string, unknown>;
    if (!Array.isArray(capabilities) || capabilities.length > 32 || capabilities.some(cap =>
      !cap || typeof cap.semantic_requirement !== "string" || !cap.semantic_requirement.trim()
      || !Array.isArray(cap.operation_ids) || cap.operation_ids.some((id: unknown) => typeof id !== "string"))
      || !Array.isArray(criteria) || criteria.length > 32 || criteria.some(rule =>
        !rule || typeof rule.criterion_id !== "string" || !rule.criterion_id.trim()
        || typeof rule.description !== "string" || !rule.description.trim()
        || typeof rule.mandatory !== "boolean"
        || !["REPORTED", "OBSERVED", "VERIFIED"].includes(rule.required_evidence))) return invalid();
    return { title, objective, logicalKey: logicalKey ?? null, dependencies,
      requiredCapabilities: capabilities, acceptanceCriteria: criteria };
  });
  return { taskSpecRevision: revision, agentSessionId: session, proposalDigest: digest, steps };
}

export function decodePlanProposalLookup(
  value: unknown,
): { kind: "present"; proposal: PlanProposal } | { kind: "absent" } | { kind: "expired" } {
  const proposal = decodePlanProposal(value);
  const state = (value as Record<string, unknown>).proposal_state;
  if (state === undefined) {
    return proposal ? { kind: "present", proposal } : { kind: "absent" };
  }
  if (state === "PRESENT" && proposal !== null) return { kind: "present", proposal };
  if (state === "ABSENT" && proposal === null) return { kind: "absent" };
  if (state === "EXPIRED" && proposal === null) return { kind: "expired" };
  throw new Error("Invalid planning session proposal state.");
}

export function normalizePlanProposalLookup(
  value: PlanProposal | PlanProposalLookupResult | null,
): PlanProposalLookupResult {
  if (value === null) return { kind: "absent" };
  if ("kind" in value) return value;
  return { kind: "present", proposal: value };
}

export function proposedPlanStatus(
  lookup: PlanProposalLookupResult | null,
  taskSpecRevision: number,
): { currentProposal: PlanProposal | null; message: string | null; retryable: boolean } {
  if (!lookup || lookup.kind === "absent") {
    return { currentProposal: null, message: null, retryable: false };
  }
  if (lookup.kind === "expired") {
    return {
      currentProposal: null,
      message: "The staged plan proposal expired. Run Plan with agent to generate a new proposal.",
      retryable: true,
    };
  }
  if (lookup.kind === "unavailable") {
    return {
      currentProposal: null,
      message: lookup.message || "Proposed plan storage is unavailable on the local Runtime.",
      retryable: true,
    };
  }
  if (lookup.kind === "read_failed") {
    return {
      currentProposal: null,
      message: lookup.message || "The staged plan proposal could not be read from local storage.",
      retryable: true,
    };
  }
  if (lookup.proposal.taskSpecRevision !== taskSpecRevision) {
    return {
      currentProposal: null,
      message: "The proposed plan belongs to an earlier or different Task revision.",
      retryable: true,
    };
  }
  return { currentProposal: lookup.proposal, message: null, retryable: false };
}

export type ProposedPlanStep = import("./plan-submission.ts").AcceptPlanStepInput;

const EFFECT_STATES: readonly EffectStateView[] = [
  "PROPOSED",
  "STARTED",
  "ACKNOWLEDGED",
  "RECONCILING",
  "OBSERVED",
  "VERIFIED",
  "FAILED",
  "AMBIGUOUS",
];

/**
 * Map a durable Effect status. Unknown and NOT_APPLIED never become VERIFIED.
 * NOT_APPLIED is shown as RECONCILING when still unsettled, else FAILED.
 */
export function effectStateView(status: string | null | undefined): EffectStateView {
  if (status === "NOT_APPLIED") return "RECONCILING";
  if (typeof status === "string" && (EFFECT_STATES as readonly string[]).includes(status)) {
    return status as EffectStateView;
  }
  return "UNKNOWN";
}

export function effectOutcomeNote(status: string | null | undefined): string | null {
  if (status === "NOT_APPLIED") {
    return "Provider reported NOT_APPLIED. This is an outcome while reconciling, not an Effect state.";
  }
  if (status === "AMBIGUOUS") {
    return "Effect is AMBIGUOUS. Retry is unavailable until reconciliation settles; use Recover after reconcile.";
  }
  return null;
}

export function attemptStateView(status: string | null | undefined): AttemptStateView {
  switch (status) {
    case "STARTING":
    case "CREATED":
    case "PREPARING":
      // Operator AttemptState uses CREATED/PREPARING before RUNNING; treat as STARTING in the view.
      return "STARTING";
    case "RUNNING":
    case "WAITING_APPROVAL":
    case "WAITING_RESOURCE":
    case "CHECKPOINTING":
      return "RUNNING";
    case "FAILED":
    case "ABANDONED":
      return "FAILED";
    case "CANCEL_REQUESTED":
    case "CANCELLED":
      return "CANCELLED";
    case "COMPLETED":
      return "COMPLETED";
    case null:
    case undefined:
    case "":
      return "NONE";
    default:
      return "UNKNOWN";
  }
}

export function verificationRunView(status: string | null | undefined): VerificationRunView {
  switch (status) {
    case "PASSED":
    case "FAILED":
    case "INCONCLUSIVE":
    case "RUNNING":
      return status;
    default:
      return "UNKNOWN";
  }
}

/**
 * Decide which execution controls may be offered. READY Task snapshots never
 * enable Start as if a worker were already running. Windows provider unavailability
 * replaces Start/Prepare with an UNAVAILABLE reason (B-35).
 */
export function executionActionAvailability(input: {
  operatorReady: boolean;
  taskStatus: string;
  hasAcceptedPlan: boolean;
  hasProposedPlanSteps: boolean;
  windowsProviderUnavailable: boolean;
  attemptStatus: AttemptStateView;
  hasAmbiguousEffect: boolean;
  hasRecoverableStep: boolean;
}): ExecutionActionAvailability {
  if (!input.operatorReady) {
    const offline = { allowed: false, reason: "Local Runtime is offline." };
    return {
      acceptPlan: offline,
      prepareIsolation: offline,
      startAttempt: offline,
      cancel: offline,
      recover: offline,
    };
  }
  if (input.windowsProviderUnavailable) {
    const unavailable = {
      allowed: false,
      reason:
        "Task execution is not available on Windows yet: no qualified Windows Environment provider (B-35).",
    };
    return {
      acceptPlan: {
        allowed: false,
        reason: input.hasAcceptedPlan
          ? "A plan is already accepted."
          : !input.hasProposedPlanSteps
            ? "No proposed plan from a planning session is available to accept."
            : unavailable.reason,
      },
      prepareIsolation: unavailable,
      startAttempt: unavailable,
      cancel: {
        allowed: ["RUNNING", "PAUSE_REQUESTED", "PAUSED", "WAITING_USER", "NEEDS_USER", "BLOCKED", "VERIFYING"].includes(input.taskStatus),
        reason: ["RUNNING", "PAUSE_REQUESTED", "PAUSED", "WAITING_USER", "NEEDS_USER", "BLOCKED", "VERIFYING"].includes(input.taskStatus)
          ? ""
          : "Cancel is only available while the Task is active.",
      },
      recover: {
        allowed: input.hasRecoverableStep && input.hasAmbiguousEffect,
        reason: input.hasRecoverableStep && input.hasAmbiguousEffect
          ? ""
          : "Recover appears only after an AMBIGUOUS Effect needs reconciliation.",
      },
    };
  }

  const terminalTask = ["COMPLETED", "FAILED", "CANCELLED", "CANCEL_REQUESTED"].includes(input.taskStatus);
  const attemptActive = input.attemptStatus === "STARTING" || input.attemptStatus === "RUNNING";

  return {
    acceptPlan: (() => {
      if (input.hasAcceptedPlan) {
        return { allowed: false, reason: "A plan is already accepted for this Task." };
      }
      if (terminalTask) {
        return { allowed: false, reason: "This Task is terminal; plan Accept is unavailable." };
      }
      if (!input.hasProposedPlanSteps) {
        return {
          allowed: false,
          reason: "No proposed plan from a planning session is available to accept.",
        };
      }
      return { allowed: true, reason: "" };
    })(),
    prepareIsolation: {
      allowed: input.hasAcceptedPlan && !terminalTask && !attemptActive,
      reason: !input.hasAcceptedPlan
        ? "Accept a plan before preparing Attempt isolation."
        : terminalTask
          ? "This Task is terminal; isolation cannot start."
          : attemptActive
            ? "An Attempt is already active."
            : "",
    },
    startAttempt: (() => {
      const allowed = input.hasAcceptedPlan
        && !terminalTask
        && !attemptActive
        && (input.taskStatus === "READY" || input.taskStatus === "RUNNING");
      return {
        allowed,
        reason: !input.hasAcceptedPlan
          ? "Accept a plan before starting an Attempt."
          : attemptActive
            ? "An Attempt is already active; a READY snapshot is not a running worker."
            : terminalTask
              ? "This Task is terminal."
              : input.taskStatus !== "READY" && input.taskStatus !== "RUNNING"
                ? `Start is unavailable while the Task is ${input.taskStatus}.`
                : "",
      };
    })(),
    cancel: {
      allowed: !["COMPLETED", "FAILED", "CANCELLED"].includes(input.taskStatus),
      reason: ["COMPLETED", "FAILED", "CANCELLED"].includes(input.taskStatus)
        ? "This Task is already terminal."
        : "",
    },
    recover: {
      allowed: input.hasRecoverableStep && input.hasAmbiguousEffect,
      reason: input.hasAmbiguousEffect
        ? input.hasRecoverableStep
          ? ""
          : "No Step is available for Recover."
        : "Recover appears only after an AMBIGUOUS Effect needs reconciliation.",
    },
  };
}

export type EnforcementDimensionView = "ENFORCED" | "NOT_ENFORCED" | "UNKNOWN";

export type IsolationEnforcementView = {
  filesystem: EnforcementDimensionView;
  processTree: EnforcementDimensionView;
  network: EnforcementDimensionView;
  resourceLimit: EnforcementDimensionView;
};

export type IsolationAttestationProjection = {
  filesystem_enforcement?: string | null;
  process_tree_enforcement?: string | null;
  network_enforcement?: string | null;
  resource_limit_enforcement?: string | null;
};

/**
 * Decode enforcement dimensions from a Runtime-local prepare-isolation response.
 * Returns null if no enforcement fields are present; never invents ENFORCED.
 */
export function decodeIsolationAttestation(
  value: unknown,
): IsolationAttestationProjection | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const keys = [
    "filesystem_enforcement",
    "process_tree_enforcement",
    "network_enforcement",
    "resource_limit_enforcement",
  ] as const;
  let hasAny = false;
  const projection: IsolationAttestationProjection = {};
  for (const key of keys) {
    const raw = record[key];
    if (typeof raw === "string") {
      projection[key] = raw;
      hasAny = true;
    } else if (raw === null) {
      projection[key] = null;
      hasAny = true;
    }
  }
  return hasAny ? projection : null;
}

/**
 * Map Runtime-local IsolationAttestation enforcement fields. Absent attestation
 * never invents ENFORCED; unknown/missing values stay UNKNOWN.
 */
export function isolationEnforcementView(
  attestation: IsolationAttestationProjection | null | undefined,
): IsolationEnforcementView {
  const map = (value: string | null | undefined): EnforcementDimensionView => {
    if (value === "ENFORCED" || value === "NOT_ENFORCED") return value;
    return "UNKNOWN";
  };
  if (!attestation) {
    return {
      filesystem: "UNKNOWN",
      processTree: "UNKNOWN",
      network: "UNKNOWN",
      resourceLimit: "UNKNOWN",
    };
  }
  return {
    filesystem: map(attestation.filesystem_enforcement),
    processTree: map(attestation.process_tree_enforcement),
    network: map(attestation.network_enforcement),
    resourceLimit: map(attestation.resource_limit_enforcement),
  };
}

/** READY Task never renders as a running worker in the execution summary. */
export function executionSummaryLabel(input: {
  taskStatus: string;
  attemptStatus: AttemptStateView;
  /** Raw Attempt status when WAITING_APPROVAL (collapsed to RUNNING in attemptStateView). */
  attemptWaitingApproval?: boolean;
}): string {
  if (input.taskStatus === "READY" && (input.attemptStatus === "NONE" || input.attemptStatus === "UNKNOWN")) {
    return "Ready — no Attempt is running.";
  }
  if (input.attemptWaitingApproval) {
    return "Attempt waiting for Needs You Approval. Approving records the exact-action decision only; the Runtime resumes any mediated file write.";
  }
  if (input.attemptStatus === "RUNNING" || input.attemptStatus === "STARTING") {
    return `Attempt ${input.attemptStatus.toLowerCase()}.`;
  }
  if (input.attemptStatus === "NONE") {
    return `Task ${input.taskStatus}; no Attempt listed.`;
  }
  return `Task ${input.taskStatus}; Attempt ${input.attemptStatus}.`;
}
