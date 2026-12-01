import assert from "node:assert/strict";
import test from "node:test";
import {
  aggregateRecentStatus,
  artifactRecentItems,
  conversationRecentItems,
  filterRecentItems,
  goalRecentItems,
  mergeRecentItems,
  recentPreview,
  recentNextCursor,
  taskRecentItems,
  timestampLabel,
} from "../src/recents/recents-model.ts";
import { recentSourcesForScope } from "../src/recents/use-recents.ts";

const item = (kind, id, createdAt, extra = {}) => ({
  kind,
  id,
  workspaceId: "ws-current",
  label: `${kind} ${id}`,
  createdAt,
  ...extra,
});

test("Recents merges by validated creation time and gives equal times a stable order", () => {
  const merged = mergeRecentItems([
    item("CHAT", "c-1", "2026-11-20T10:00:00Z"),
    item("TASK", "t-2", "2026-11-20T11:00:00+01:00"),
    item("GOAL", "g-1", "2026-11-20T10:00:00Z"),
  ]);

  assert.deepEqual(merged.map(row => `${row.kind}:${row.id}`), ["CHAT:c-1", "TASK:t-2", "GOAL:g-1"]);
});

test("Recents rejects invalid or cross-Workspace owner rows before they can be displayed", () => {
  assert.throws(() => mergeRecentItems([item("CHAT", "bad-time", "yesterday-ish")]), /timestamp/i);
  assert.throws(() => mergeRecentItems([item("TASK", "foreign", "2026-11-20T10:00:00Z", { workspaceId: "ws-other" })], "ws-current"), /Workspace/i);
});

test("Recents filters keep owner object kinds distinct and Saved selects saved Artifacts only", () => {
  const rows = mergeRecentItems([
    item("CHAT", "c-1", "2026-11-20T10:00:00Z"),
    item("TASK", "t-1", "2026-11-20T10:00:00Z"),
    item("GOAL", "g-1", "2026-11-20T10:00:00Z"),
    item("ARTIFACT", "a-saved", "2026-11-20T10:00:00Z", { libraryStatus: "SAVED" }),
    item("ARTIFACT", "a-transient", "2026-11-20T10:00:00Z", { libraryStatus: "TRANSIENT" }),
  ]);

  assert.deepEqual(filterRecentItems(rows, "CHATS").map(row => row.kind), ["CHAT"]);
  assert.deepEqual(filterRecentItems(rows, "TASKS").map(row => row.kind), ["TASK"]);
  assert.deepEqual(filterRecentItems(rows, "GOALS").map(row => row.kind), ["GOAL"]);
  assert.deepEqual(filterRecentItems(rows, "SAVED").map(row => row.id), ["a-saved"]);
  assert.equal(filterRecentItems(rows, "ALL").length, 5);
});

test("rail preview caps the already-fetched mixed projection at ten rows", () => {
  const rows = Array.from({ length: 14 }, (_, index) => item("TASK", `t-${index}`, `2026-11-${String(20 - index).padStart(2, "0")}T10:00:00Z`));
  assert.equal(recentPreview(rows).length, 10);
  assert.equal(rows.length, 14);
});

test("Recents presents owner timestamps as creation time", () => {
  assert.equal(timestampLabel("2026-11-20T10:00:00Z"), "Created");
});

test("owner summaries preserve kind, Workspace, creation time, current version and status", () => {
  const chat = conversationRecentItems({ items: [{ conversation_id: "c-1", workspace_id: "ws-current", title: "Chat", active_agent_binding_id: null, version: 3, created_at: "2026-11-20T10:00:00Z" }], next_cursor: null }, "ws-current")[0];
  const task = taskRecentItems({ items: [{ taskId: "t-1", status: "READY", objective: "Task", createdAt: "2026-11-20T10:01:00Z", updatedAt: "2026-11-20T10:02:00Z" }] }, "ws-current")[0];
  const goal = goalRecentItems({ items: [{ goal_id: "g-1", workspace_id: "ws-current", revision: { objective: "Goal" }, version: 5, status: "ACTIVE", created_at: "2026-11-20T10:03:00Z" }] }, "ws-current")[0];
  const artifact = artifactRecentItems({ items: [{ artifact_id: "a-1", workspace_id: "ws-current", display_name: "Artifact", current_version: 2, library_status: "SAVED", created_at: "2026-11-20T10:04:00Z" }] }, "ws-current")[0];

  assert.deepEqual([chat.kind, chat.ownerVersion, chat.createdAt], ["CHAT", 3, "2026-11-20T10:00:00Z"]);
  assert.deepEqual([task.kind, task.status, task.createdAt], ["TASK", "READY", "2026-11-20T10:01:00Z"]);
  assert.deepEqual([goal.kind, goal.ownerVersion, goal.status], ["GOAL", 5, "ACTIVE"]);
  assert.deepEqual([artifact.kind, artifact.ownerVersion, artifact.libraryStatus], ["ARTIFACT", 2, "SAVED"]);
});

test("owner summaries reject cross-Workspace, malformed or unsupported source rows", () => {
  assert.throws(() => conversationRecentItems({ items: [{ conversation_id: "c-1", workspace_id: "ws-other", title: null, active_agent_binding_id: null, version: 1, created_at: "2026-11-20T10:00:00Z" }], next_cursor: null }, "ws-current"), /Workspace/i);
  assert.throws(() => taskRecentItems({ items: [{ taskId: "t-1", status: "MAGIC", objective: "Task", createdAt: "2026-11-20T10:00:00Z", updatedAt: "2026-11-20T10:01:00Z" }] }, "ws-current"), /Task/i);
  assert.throws(() => goalRecentItems({ items: [{ goal_id: "g-1", workspace_id: "ws-current", revision: { objective: " " }, version: 1, status: "ACTIVE", created_at: "2026-11-20T10:00:00Z" }] }, "ws-current"), /Goal/i);
  assert.throws(() => artifactRecentItems({ items: [{ artifact_id: "a-1", workspace_id: "ws-current", display_name: "Artifact", current_version: 1, library_status: "SAVED", created_at: "invalid" }] }, "ws-current"), /Artifact/i);
});

test("bounded owner pages reject excess rows and repeated or malformed cursors", () => {
  const manyTasks = Array.from({ length: 11 }, (_, index) => ({
    taskId: `t-${index}`,
    status: "READY",
    objective: `Task ${index}`,
    createdAt: "2026-11-20T10:00:00Z",
    updatedAt: "2026-11-20T10:00:00Z",
  }));
  assert.throws(() => taskRecentItems({ items: manyTasks }, "ws-current"), /page limit/i);
  assert.equal(recentNextCursor({ next_cursor: "cursor-2" }, "cursor-1"), "cursor-2");
  assert.equal(recentNextCursor({ nextCursor: "native-task-page-2" }), "native-task-page-2");
  assert.throws(() => recentNextCursor({ nextCursor: "a", next_cursor: "b" }), /conflicting/i);
  assert.equal(recentNextCursor({ next_cursor: null }, "cursor-1"), null);
  assert.throws(() => recentNextCursor({ next_cursor: "cursor-1" }, "cursor-1"), /advance/i);
  assert.throws(() => recentNextCursor({ next_cursor: "  " }), /cursor/i);
  assert.throws(() => recentNextCursor({ next_cursor: "x".repeat(4097) }), /cursor/i);
});

test("long valid Task and Goal objectives produce bounded Recents labels", () => {
  const date = "2026-11-20T10:00:00Z";
  const task = taskRecentItems({ items: [{ taskId: "t", objective: "T".repeat(32768), status: "READY", createdAt: date, updatedAt: date }] }, "ws-current")[0];
  const goal = goalRecentItems({ items: [{ goal_id: "g", workspace_id: "ws-current", revision: { objective: "G".repeat(4000) }, version: 1, status: "ACTIVE", created_at: date }] }, "ws-current")[0];
  assert.equal(task.label, "T".repeat(255) + "…");
  assert.equal(goal.label, "G".repeat(255) + "…");
});

test("Recents does not claim empty when an included owner source failed or is unavailable", () => {
  const emptyReady = { status: "READY", items: [] };
  const idle = { status: "IDLE", items: [] };
  assert.equal(aggregateRecentStatus([idle]), "IDLE");
  assert.equal(aggregateRecentStatus([emptyReady, emptyReady]), "EMPTY");
  assert.equal(aggregateRecentStatus([emptyReady, { status: "FAILED", items: [] }]), "PARTIAL");
  assert.equal(aggregateRecentStatus([{ status: "FAILED", items: [] }, { status: "FAILED", items: [] }]), "FAILED");
  assert.equal(aggregateRecentStatus([{ status: "UNAVAILABLE", items: [] }, { status: "UNAVAILABLE", items: [] }]), "UNAVAILABLE");
  assert.equal(aggregateRecentStatus([{ status: "LOADING", items: [] }, emptyReady]), "LOADING");
});

test("a Workspace or Runtime transition hides the previous Recents snapshot before effects run", () => {
  const stale = {
    workspaceId: "ws-a",
    operatorReady: true,
    generation: 4,
    value: {
      chats: { status: "READY", items: [item("CHAT", "private-a", "2026-11-20T10:00:00Z")], nextCursor: null, failure: null, loadingMore: false },
      tasks: { status: "READY", items: [], nextCursor: null, failure: null, loadingMore: false },
      goals: { status: "READY", items: [], nextCursor: null, failure: null, loadingMore: false },
      artifacts: { status: "READY", items: [], nextCursor: null, failure: null, loadingMore: false },
      savedArtifacts: { status: "IDLE", items: [], nextCursor: null, failure: null, loadingMore: false },
    },
  };

  const switchingWorkspace = recentSourcesForScope(stale, "ws-b", true);
  assert.equal(switchingWorkspace.chats.status, "LOADING");
  assert.deepEqual(switchingWorkspace.chats.items, [], "Workspace A rows are never projected into Workspace B");

  const runtimeStopped = recentSourcesForScope(stale, "ws-a", false);
  assert.equal(runtimeStopped.chats.status, "UNAVAILABLE");
  assert.deepEqual(runtimeStopped.chats.items, []);

  const sameScope = recentSourcesForScope(stale, "ws-a", true);
  assert.deepEqual(sameScope.chats.items.map(row => row.id), ["private-a"]);
});
