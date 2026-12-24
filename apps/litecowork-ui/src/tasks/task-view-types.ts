import type { components } from "../api/operator-api";

export type PinnedResourceRefView = {
  workspaceId: string;
  resourceId: string;
  revisionId: string;
};

export type TaskStatus =
  | "READY"
  | "RUNNING"
  | "WAITING_USER"
  | "BLOCKED"
  | "VERIFYING"
  | "NEEDS_USER"
  | "INCOMPLETE"
  | "PAUSE_REQUESTED"
  | "PAUSED"
  | "COMPLETED"
  | "FAILED"
  | "CANCEL_REQUESTED"
  | "CANCELLED";

export type TaskSummaryView = {
  taskId: string;
  status: TaskStatus;
  objective: string;
  createdAt: string;
  updatedAt: string;
};

export type TaskPageView = {
  items: TaskSummaryView[];
  nextCursor: string | null;
};

export type PlannedStepView = {
  stepId: string;
  logicalKey: string;
  title: string;
  objective: string;
  status: string;
};

export type DelegationPolicySnapshot = components["schemas"]["ResolvedDelegationPolicySnapshot"];

export type TaskDetailView = {
  taskId: string;
  workspaceId: string;
  conversationId: string | null;
  sourceMessageRefs: string[];
  originCoworkerId: string | null;
  originCoworkerRevision: number | null;
  currentSpecRevision: number;
  currentPlanRevision: number | null;
  status: TaskStatus;
  taskVersion: number;
  objective: string;
  inputRefs: PinnedResourceRefView[];
  delegationPolicySnapshot: DelegationPolicySnapshot | null;
  planSpecRevision: number | null;
  planIsStale: boolean;
  plannedSteps: PlannedStepView[];
  allowedCommands: string[];
  createdAt: string;
  updatedAt: string;
};

export type TaskSpecRevisionReceiptView = {
  taskId: string;
  revision: number;
  objective: string;
  delegationPolicySnapshot: DelegationPolicySnapshot | null;
};

export type HomeCoworkerSelection = {
  workspaceId: string;
  coworkerId: string | null;
  expectedVersion: number | null;
  name: string;
  status: "ACTIVE" | "PAUSED" | "ARCHIVED" | "WORKSPACE_DEFAULTS";
  source: "PRIMARY" | "USER" | "DEFAULTS";
};

export const TASK_STATUSES: TaskStatus[] = [
  "READY",
  "RUNNING",
  "WAITING_USER",
  "BLOCKED",
  "VERIFYING",
  "NEEDS_USER",
  "INCOMPLETE",
  "PAUSE_REQUESTED",
  "PAUSED",
  "COMPLETED",
  "FAILED",
  "CANCEL_REQUESTED",
  "CANCELLED",
];

export function taskStatusLabel(status: TaskStatus): string {
  const labels: Record<TaskStatus, string> = {
    READY: "Ready",
    RUNNING: "Working",
    WAITING_USER: "Waiting for you",
    BLOCKED: "Blocked",
    VERIFYING: "Checking the result",
    NEEDS_USER: "Needs your decision",
    INCOMPLETE: "Not finished",
    PAUSE_REQUESTED: "Pausing safely",
    PAUSED: "Paused",
    COMPLETED: "Completed",
    FAILED: "Failed",
    CANCEL_REQUESTED: "Stopping",
    CANCELLED: "Cancelled",
  };
  return labels[status];
}

export function resourceRefKey(resource: PinnedResourceRefView): string {
  return JSON.stringify([resource.workspaceId, resource.resourceId, resource.revisionId]);
}

export function stepStatusLabel(status: string): string {
  const labels: Record<string, string> = {
    PENDING: "Not started",
    READY: "Ready",
    RUNNING: "Working",
    WAITING_USER: "Waiting for you",
    BLOCKED: "Blocked",
    VERIFYING: "Checking result",
    COMPLETED: "Completed",
    FAILED: "Failed",
    CANCEL_REQUESTED: "Stopping",
    CANCELLED: "Cancelled",
    SUPERSEDED: "Replaced",
  };
  return labels[status] ?? "Status unavailable";
}

export function formatTaskTime(value: string): string {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "Time unavailable" : date.toLocaleString();
}
