import { buildPlanSubmission, type AcceptPlanStepInput } from "./plan-submission.ts";
import {
  decodePlanProposalLookup,
  type PlanProposal,
  type PlanProposalLookupResult,
} from "./task-execution-state.ts";
import { invoke } from "@tauri-apps/api/core";
import { type OperatorBridgeResponse, operatorBridgeResponse } from "../api/operator-bridge.ts";

const MAX_EXECUTION_RESPONSE_BASE64 = 2 * 1024 * 1024;

export type TaskAttemptListItem = {
  attemptId: string;
  stepId: string;
  status: string;
  planRevision: number | null;
};

export type TaskEffectListItem = {
  effectId: string;
  status: string;
  stepId: string | null;
};

export type TaskVerificationRunListItem = {
  verificationRunId: string;
  status: string;
  criterionId: string;
  verifierKind: string;
};

export type { AcceptPlanStepInput } from "./plan-submission.ts";

export type TaskExecutionApi = {
  listAttempts(signal?: AbortSignal): Promise<TaskAttemptListItem[]>;
  listEffects(signal?: AbortSignal): Promise<TaskEffectListItem[]>;
  listVerificationRuns(signal?: AbortSignal): Promise<TaskVerificationRunListItem[]>;
  /** Pending planning-session proposal. Distinguishes present, absent, expired, unavailable (503), and read failure (500). */
  getProposedPlan(signal?: AbortSignal): Promise<PlanProposalLookupResult | PlanProposal | null>;
  acceptPlan(
    expectedTaskVersion: number,
    taskSpecRevision: number,
    proposalDigest: string,
    steps: AcceptPlanStepInput[],
    requestId: string,
    signal?: AbortSignal,
  ): Promise<Response>;
  startPlanning(
    expectedTaskVersion: number,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<Response>;
  prepareIsolation(requestId: string, signal?: AbortSignal): Promise<Response>;
  startAttempt(
    expectedTaskVersion: number,
    planRevision: number,
    stepId: string,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<Response>;
  cancel(expectedTaskVersion: number, requestId: string, signal?: AbortSignal): Promise<Response>;
  pause(expectedTaskVersion: number, requestId: string, signal?: AbortSignal): Promise<Response>;
  resume(expectedTaskVersion: number, requestId: string, signal?: AbortSignal): Promise<Response>;
  steer(
    expectedTaskVersion: number,
    classification: string,
    message: string,
    expectedTaskSpecRevision: number | null,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<Response>;
  recover(
    stepId: string,
    expectedTaskVersion: number,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<Response>;
};

function decodeBridge(bridge: OperatorBridgeResponse, signal?: AbortSignal): Response {
  return operatorBridgeResponse(bridge, {
    signal,
    maxEncodedLength: MAX_EXECUTION_RESPONSE_BASE64,
  });
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function parseAttempts(value: unknown): TaskAttemptListItem[] {
  const root = asRecord(value);
  const items = root && Array.isArray(root.items) ? root.items : Array.isArray(value) ? value : null;
  if (!items) return [];
  const out: TaskAttemptListItem[] = [];
  for (const entry of items) {
    const row = asRecord(entry);
    if (!row) continue;
    const attemptId = typeof row.attempt_id === "string" ? row.attempt_id
      : typeof row.attemptId === "string" ? row.attemptId : null;
    const stepId = typeof row.step_id === "string" ? row.step_id
      : typeof row.stepId === "string" ? row.stepId : null;
    const status = typeof row.status === "string" ? row.status : null;
    if (!attemptId || !stepId || !status) continue;
    const planRevision = typeof row.plan_revision === "number" ? row.plan_revision
      : typeof row.planRevision === "number" ? row.planRevision : null;
    out.push({ attemptId, stepId, status, planRevision });
  }
  return out;
}

function parseEffects(value: unknown): TaskEffectListItem[] {
  const root = asRecord(value);
  const items = root && Array.isArray(root.items) ? root.items : Array.isArray(value) ? value : null;
  if (!items) return [];
  const out: TaskEffectListItem[] = [];
  for (const entry of items) {
    const row = asRecord(entry);
    if (!row) continue;
    const effectId = typeof row.effect_id === "string" ? row.effect_id
      : typeof row.effectId === "string" ? row.effectId : null;
    const status = typeof row.status === "string" ? row.status : null;
    if (!effectId || !status) continue;
    const stepId = typeof row.step_id === "string" ? row.step_id
      : typeof row.stepId === "string" ? row.stepId : null;
    out.push({ effectId, status, stepId });
  }
  return out;
}

function parseVerificationRuns(value: unknown): TaskVerificationRunListItem[] {
  const root = asRecord(value);
  const items = root && Array.isArray(root.items) ? root.items : Array.isArray(value) ? value : null;
  if (!items) return [];
  const out: TaskVerificationRunListItem[] = [];
  for (const entry of items) {
    const row = asRecord(entry);
    if (!row) continue;
    const verificationRunId = typeof row.verification_run_id === "string" ? row.verification_run_id
      : typeof row.verificationRunId === "string" ? row.verificationRunId : null;
    const status = typeof row.status === "string" ? row.status : null;
    const criterionId = typeof row.criterion_id === "string" ? row.criterion_id
      : typeof row.criterionId === "string" ? row.criterionId : null;
    const verifierKind = typeof row.verifier_kind === "string" ? row.verifier_kind
      : typeof row.verifierKind === "string" ? row.verifierKind : null;
    if (!verificationRunId || !status || !criterionId || !verifierKind) continue;
    out.push({ verificationRunId, status, criterionId, verifierKind });
  }
  return out;
}

export function desktopTaskExecutionApi(workspaceId: string, taskId: string): TaskExecutionApi {
  return {
    async listAttempts(signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("list_task_attempts", { workspaceId, taskId });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) throw new Error("Attempts could not be listed from the local Runtime.");
      return parseAttempts(await response.json());
    },

    async listEffects(signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("list_task_effects", { workspaceId, taskId });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) throw new Error("Effects could not be listed from the local Runtime.");
      return parseEffects(await response.json());
    },

    async listVerificationRuns(signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("list_task_verification_runs", {
        workspaceId,
        taskId,
      });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) throw new Error("VerificationRuns could not be listed from the local Runtime.");
      return parseVerificationRuns(await response.json());
    },

    async getProposedPlan(signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("get_task_proposed_plan", {
        workspaceId,
        taskId,
      });
      const response = decodeBridge(bridge, signal);
      if (response.status === 503) {
        return {
          kind: "unavailable",
          message: "Proposed plan storage is unavailable on the local Runtime (503).",
        };
      }
      if (!response.ok) {
        return {
          kind: "read_failed",
          message: `Proposed plan could not be read from the local Runtime (${response.status}).`,
        };
      }
      try {
        const body = asRecord(await response.json());
        return decodePlanProposalLookup(body);
      } catch {
        return {
          kind: "read_failed",
          message: "Proposed plan payload from the local Runtime could not be decoded.",
        };
      }
    },

    async acceptPlan(expectedTaskVersion, taskSpecRevision, proposalDigest, steps, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const planBody = buildPlanSubmission(taskSpecRevision, proposalDigest, steps);
      const bridge = await invoke<OperatorBridgeResponse>("accept_task_plan", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
        planBody,
      });
      return decodeBridge(bridge, signal);
    },

    async startPlanning(expectedTaskVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("start_task_planning", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
      });
      return decodeBridge(bridge, signal);
    },

    async prepareIsolation(requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("prepare_task_attempt_isolation", {
        workspaceId,
        taskId,
        requestId,
      });
      return decodeBridge(bridge, signal);
    },

    async startAttempt(expectedTaskVersion, planRevision, stepId, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("start_task_attempt", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
        planRevision,
        stepId,
      });
      return decodeBridge(bridge, signal);
    },

    async cancel(expectedTaskVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("cancel_task", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
      });
      return decodeBridge(bridge, signal);
    },

    async pause(expectedTaskVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("pause_task", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
      });
      return decodeBridge(bridge, signal);
    },

    async resume(expectedTaskVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("resume_task", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
      });
      return decodeBridge(bridge, signal);
    },

    async steer(expectedTaskVersion, classification, message, expectedTaskSpecRevision, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("steer_task", {
        workspaceId,
        taskId,
        expectedTaskVersion,
        requestId,
        classification,
        message,
        expectedTaskSpecRevision: expectedTaskSpecRevision ?? null,
      });
      return decodeBridge(bridge, signal);
    },

    async recover(stepId, expectedTaskVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("recover_task_step", {
        workspaceId,
        taskId,
        stepId,
        expectedTaskVersion,
        requestId,
      });
      return decodeBridge(bridge, signal);
    },
  };
}
