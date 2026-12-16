import assert from "node:assert/strict";
import { test } from "node:test";
import {
  clampWorkbenchWidth,
  getWorkbenchDesktopVisibility,
  getWorkbenchDefaultWidth,
  getWorkbenchResizeTarget,
  getWorkbenchWidthBounds,
  hasCompanionWorkbenchContext,
  readPreferredWorkbenchWidth,
  parseStoredWorkbenchLayout,
  readStoredWorkbenchLayout,
  WORKBENCH_LAYOUT_STORAGE_KEY,
  resolveWorkbenchWidth,
  WORKBENCH_WIDTH_STORAGE_KEY,
} from "../src/workbench/workbench-layout.ts";

test("the right workspace accompanies selected work but stays closed for blank New Chat", () => {
  const activeConversation = hasCompanionWorkbenchContext({ page: "Conversations", selectedConversationId: "conversation-a" });
  const activeTask = hasCompanionWorkbenchContext({ page: "Work", selectedWorkspaceId: "workspace-a", openedTask: { workspaceId: "workspace-a" } });
  const blankNewChat = hasCompanionWorkbenchContext({ page: "Conversations", selectedConversationId: null });
  const mismatchedTask = hasCompanionWorkbenchContext({ page: "Work", selectedWorkspaceId: "workspace-b", openedTask: { workspaceId: "workspace-a" } });
  const activeObject = hasCompanionWorkbenchContext({ page: "Settings", selectedConversationId: null, hasActiveWorkbenchObject: true });

  assert.equal(activeConversation, true, "an existing Conversation opens its companion workspace");
  assert.equal(activeTask, true, "an owner-validated Task detail opens its companion workspace");
  assert.equal(blankNewChat, false, "blank New Chat stays full width by default");
  assert.equal(mismatchedTask, false, "a Task from another Workspace cannot open a stale companion pane");
  assert.equal(activeObject, true, "an exact active Workbench object may open its companion view");
  assert.equal(getWorkbenchDesktopVisibility(undefined, activeConversation), true, "selected work opens the default workspace");
  assert.equal(getWorkbenchDesktopVisibility(false, activeConversation), false, "an explicit Workspace hide choice wins over selected work");
  assert.equal(getWorkbenchDesktopVisibility(true, blankNewChat), true, "an explicit Workspace show choice opens the start surface");
});

test("desktop workspace width leaves a readable conversation column and scales for large screens", () => {
  assert.deepEqual(getWorkbenchWidthBounds(1656), { min: 420, max: 1230 });
  assert.equal(getWorkbenchDefaultWidth(1656), 1027);
  assert.equal(getWorkbenchDefaultWidth(1176), 729);
  assert.equal(getWorkbenchDefaultWidth(1016), 590);
  assert.equal(getWorkbenchDefaultWidth(951), 525);
});

test("preferred width clamps to measured main-content bounds without creating a narrow desktop pane", () => {
  assert.equal(clampWorkbenchWidth(280, 1656), 420);
  assert.equal(clampWorkbenchWidth(2000, 1656), 1230);
  assert.equal(clampWorkbenchWidth(1200, 1016), 590);
});

test("an untouched workspace width follows its current container while a user width remains preferred", () => {
  assert.equal(resolveWorkbenchWidth(undefined, 1190), 738, "the default follows the current split container after a viewport resize");
  assert.equal(resolveWorkbenchWidth(729, 1190), 729, "a user-selected width remains stable until it reaches a current bound");
  assert.equal(resolveWorkbenchWidth(900, 1016), 590, "a saved width clamps to the current readable-column limit");
});

test("keyboard resizing shares pointer bounds and uses Home/End for exact limits", () => {
  assert.equal(getWorkbenchResizeTarget("ArrowLeft", 900, 1656), 916);
  assert.equal(getWorkbenchResizeTarget("ArrowRight", 900, 1656), 884);
  assert.equal(getWorkbenchResizeTarget("ArrowLeft", 900, 1656, true), 964);
  assert.equal(getWorkbenchResizeTarget("Home", 900, 1656), 420);
  assert.equal(getWorkbenchResizeTarget("End", 900, 1656), 1230);
  assert.equal(getWorkbenchResizeTarget("Enter", 900, 1656), null);
});

test("width preference is versioned, bounded and fail-safe when local storage is unavailable or malformed", () => {
  const calls = [];
  const storage = { getItem(key) { calls.push(key); return "900"; } };
  assert.equal(readPreferredWorkbenchWidth(storage, 1176), 750);
  assert.deepEqual(calls, [WORKBENCH_WIDTH_STORAGE_KEY]);
  assert.equal(readPreferredWorkbenchWidth({ getItem: () => "broken" }, 1176), getWorkbenchDefaultWidth(1176));
  assert.equal(readPreferredWorkbenchWidth({ getItem: () => { throw new Error("denied"); } }, 1176), getWorkbenchDefaultWidth(1176));
});

test("saved companion visibility overrides context defaults and recovers from malformed storage", () => {
  assert.deepEqual(parseStoredWorkbenchLayout(JSON.stringify({ "ws-a": false, "ws-b": true })), { "ws-a": false, "ws-b": true });
  assert.deepEqual(parseStoredWorkbenchLayout(null), {});
  assert.deepEqual(parseStoredWorkbenchLayout(""), {});
  assert.deepEqual(parseStoredWorkbenchLayout("not-json"), {});
  assert.deepEqual(parseStoredWorkbenchLayout("[1,2]"), {});
  assert.deepEqual(parseStoredWorkbenchLayout('"text"'), {});
  assert.deepEqual(parseStoredWorkbenchLayout(JSON.stringify({ "ws-a": "yes", "ws-b": 1, "ws-c": false })), { "ws-c": false });
  const storage = { getItem(key) { assert.equal(key, WORKBENCH_LAYOUT_STORAGE_KEY); return JSON.stringify({ "ws-a": true }); } };
  assert.deepEqual(readStoredWorkbenchLayout(storage), { "ws-a": true });
  assert.deepEqual(readStoredWorkbenchLayout({ getItem: () => { throw new Error("denied"); } }), {});
  assert.deepEqual(readStoredWorkbenchLayout(null), {});
  assert.deepEqual(readStoredWorkbenchLayout(undefined), {});
  const saved = parseStoredWorkbenchLayout(JSON.stringify({ "ws-a": false }));
  assert.equal(getWorkbenchDesktopVisibility(saved["ws-a"], true), false);
  assert.equal(getWorkbenchDesktopVisibility(saved["ws-missing"], true), true);
  assert.equal(getWorkbenchDesktopVisibility(saved["ws-missing"], false), false);
});
