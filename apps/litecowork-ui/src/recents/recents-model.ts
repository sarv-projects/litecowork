import { parseConversationListPage } from "../conversations/conversation-view.ts";
import type { Artifact } from "../artifacts/artifact-api";
import type { Goal } from "../goals/goal-api";

export type RecentKind = "CHAT" | "TASK" | "GOAL" | "ARTIFACT";
export type RecentFilter = "ALL" | "CHATS" | "TASKS" | "GOALS" | "SAVED";
export type RecentLoadStatus = "IDLE" | "LOADING" | "READY" | "FAILED" | "UNAVAILABLE";
export type RecentAggregateStatus = RecentLoadStatus | "PARTIAL" | "EMPTY";
export type RecentItem = {
  kind: RecentKind;
  id: string;
  workspaceId: string;
  label: string;
  createdAt: string;
  ownerVersion?: number;
  status?: string;
  libraryStatus?: "TRANSIENT" | "SAVED" | "ARCHIVED";
  artifactSource?: "artifacts" | "savedArtifacts";
};

const TASK_STATUSES = new Set(["READY", "RUNNING", "WAITING_USER", "BLOCKED", "VERIFYING", "NEEDS_USER", "INCOMPLETE", "PAUSE_REQUESTED", "PAUSED", "COMPLETED", "FAILED", "CANCEL_REQUESTED", "CANCELLED"]);

function boundedText(value: unknown, maximum = 512): value is string {
  return typeof value === "string" && value.trim().length > 0 && value.length <= maximum;
}

function validCreatedAt(value: unknown): value is string {
  return typeof value === "string" && value.length <= 64 && Number.isFinite(Date.parse(value));
}

function pageItems(value: unknown): unknown[] {
  if (!value || typeof value !== "object" || !Array.isArray((value as { items?: unknown }).items)) {
    throw new Error("Recents owner returned an invalid page.");
  }
  const items = (value as { items: unknown[] }).items;
  if (items.length > 10) throw new Error("Recents owner exceeded the requested page limit.");
  return items;
}

export function recentNextCursor(value: unknown, previousCursor: string | null = null): string | null {
  if (!value || typeof value !== "object") throw new Error("Owner page is invalid.");
  const page = value as { next_cursor?: unknown; nextCursor?: unknown };
  if (Object.hasOwn(page, "next_cursor") && Object.hasOwn(page, "nextCursor")
    && page.next_cursor !== page.nextCursor) throw new Error("Owner page has conflicting cursors.");
  const cursor = Object.hasOwn(page, "nextCursor") ? page.nextCursor : page.next_cursor;
  if (cursor === null || cursor === undefined) return null;
  if (typeof cursor !== "string" || !cursor.trim() || cursor.length > 4096 || cursor === previousCursor) {
    throw new Error("Owner page cursor is invalid or did not advance.");
  }
  return cursor;
}

export function conversationRecentItems(value: unknown, workspaceId: string): RecentItem[] {
  const page = parseConversationListPage(value, workspaceId);
  if (page.items.length > 10) throw new Error("Conversation owner exceeded the requested page limit.");
  return page.items.map(item => ({
    kind: "CHAT",
    id: item.conversation_id,
    workspaceId,
    label: item.title?.trim() || "Untitled chat",
    createdAt: item.created_at,
    ownerVersion: item.version,
  }));
}

export function taskRecentItems(value: unknown, workspaceId: string): RecentItem[] {
  return pageItems(value).map(item => {
    if (!item || typeof item !== "object") throw new Error("Task page contains an invalid row.");
    const row = item as Record<string, unknown>;
    if (!boundedText(row.taskId) || !boundedText(row.objective, 32768)
      || new TextEncoder().encode(row.objective).length > 32768 || !validCreatedAt(row.createdAt)
      || !validCreatedAt(row.updatedAt) || typeof row.status !== "string" || !TASK_STATUSES.has(row.status)) {
      throw new Error("Task page contains an invalid Task summary.");
    }
    return { kind: "TASK", id: row.taskId, workspaceId, label: objectiveLabel(row.objective), createdAt: row.createdAt, status: row.status };
  });
}

export function goalRecentItems(value: unknown, workspaceId: string): RecentItem[] {
  return pageItems(value).map(item => {
    const goal = item as Goal;
    if (!goal || typeof goal !== "object" || !boundedText(goal.goal_id) || goal.workspace_id !== workspaceId
      || !boundedText(goal.revision?.objective, 8000) || Array.from(goal.revision.objective).length > 4000
      || !Number.isSafeInteger(goal.version) || goal.version < 1
      || !validCreatedAt(goal.created_at) || !["ACTIVE", "PAUSED", "COMPLETED", "ARCHIVED"].includes(goal.status)) {
      throw new Error("Goal page contains an invalid or out-of-Workspace Goal.");
    }
    return { kind: "GOAL", id: goal.goal_id, workspaceId, label: objectiveLabel(goal.revision.objective), createdAt: goal.created_at, ownerVersion: goal.version, status: goal.status };
  });
}

function objectiveLabel(objective: string): string {
  const label = objective.trim();
  return label.length <= 512 ? label : Array.from(label).slice(0, 255).join("") + "…";
}

export function artifactRecentItems(value: unknown, workspaceId: string): RecentItem[] {
  return pageItems(value).map(item => {
    const artifact = item as Artifact;
    if (!artifact || typeof artifact !== "object" || !boundedText(artifact.artifact_id) || artifact.workspace_id !== workspaceId
      || !boundedText(artifact.display_name) || !Number.isSafeInteger(artifact.current_version) || artifact.current_version < 1
      || !validCreatedAt(artifact.created_at) || !["TRANSIENT", "SAVED", "ARCHIVED"].includes(artifact.library_status)) {
      throw new Error("Artifact page contains an invalid or out-of-Workspace Artifact.");
    }
    return { kind: "ARTIFACT", id: artifact.artifact_id, workspaceId, label: artifact.display_name, createdAt: artifact.created_at, ownerVersion: artifact.current_version, libraryStatus: artifact.library_status };
  });
}

export function aggregateRecentStatus(sources: readonly { status: RecentLoadStatus; items: readonly RecentItem[] }[]): RecentAggregateStatus {
  if (sources.length === 0) return "IDLE";
  if (sources.every(source => source.status === "IDLE")) return "IDLE";
  if (sources.some(source => source.status === "LOADING")) return "LOADING";
  if (sources.every(source => source.status === "UNAVAILABLE")) return "UNAVAILABLE";
  if (sources.every(source => source.status === "FAILED")) return "FAILED";
  if (sources.every(source => source.status === "READY") && sources.every(source => source.items.length === 0)) return "EMPTY";
  if (sources.some(source => source.status === "FAILED" || source.status === "UNAVAILABLE" || source.status === "IDLE")) return "PARTIAL";
  return sources.some(source => source.items.length > 0) ? "READY" : "PARTIAL";
}

const KIND_ORDER: Record<RecentKind, number> = { CHAT: 0, TASK: 1, GOAL: 2, ARTIFACT: 3 };

function assertRecentItem(item: RecentItem, workspaceId: string): void {
  if (!item || typeof item !== "object" || !Object.hasOwn(KIND_ORDER, item.kind)
    || typeof item.id !== "string" || item.id.trim().length === 0
    || item.workspaceId !== workspaceId
    || typeof item.label !== "string" || item.label.trim().length === 0
    || typeof item.createdAt !== "string" || !Number.isFinite(Date.parse(item.createdAt))) {
    throw new Error("Recents contains an invalid item, Workspace identity, or creation timestamp.");
  }
  if (item.ownerVersion !== undefined && (!Number.isSafeInteger(item.ownerVersion) || item.ownerVersion < 1)) {
    throw new Error("Recents contains an invalid owner version.");
  }
  if (item.kind === "ARTIFACT" && item.libraryStatus !== undefined
    && !["TRANSIENT", "SAVED", "ARCHIVED"].includes(item.libraryStatus)) {
    throw new Error("Recents contains an invalid Artifact Library status.");
  }
}

/**
 * Combines only already-authorized owner list responses. Creation timestamps are
 * comparable across the current owner contracts; this order says nothing about
 * last activity. Owner pages and cursors remain separate.
 */
export function mergeRecentItems(items: readonly RecentItem[], workspaceId = items[0]?.workspaceId ?? ""): RecentItem[] {
  if (!workspaceId) {
    if (items.length === 0) return [];
    throw new Error("Recents requires a selected Workspace.");
  }
  for (const item of items) assertRecentItem(item, workspaceId);
  const unique = new Map<string, RecentItem>();
  for (const item of items) unique.set(`${item.kind}\u0000${item.id}`, item);
  return [...unique.values()].sort((left, right) => {
    const byCreated = Date.parse(right.createdAt) - Date.parse(left.createdAt);
    if (byCreated !== 0) return byCreated;
    const byKind = KIND_ORDER[left.kind] - KIND_ORDER[right.kind];
    return byKind || left.id.localeCompare(right.id);
  });
}

export function filterRecentItems(items: readonly RecentItem[], filter: RecentFilter): RecentItem[] {
  switch (filter) {
    case "ALL": return [...items];
    case "CHATS": return items.filter(item => item.kind === "CHAT");
    case "TASKS": return items.filter(item => item.kind === "TASK");
    case "GOALS": return items.filter(item => item.kind === "GOAL");
    case "SAVED": return items.filter(item => item.kind === "ARTIFACT" && item.libraryStatus === "SAVED");
  }
}

export function recentPreview(items: readonly RecentItem[], limit = 10): RecentItem[] {
  if (!Number.isSafeInteger(limit) || limit < 0 || limit > 10) throw new Error("Recents preview limit must be between zero and ten.");
  return items.slice(0, limit);
}

export function timestampLabel(_createdAt: string): "Created" {
  return "Created";
}
