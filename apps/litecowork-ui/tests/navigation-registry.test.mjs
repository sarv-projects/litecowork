import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import {
  MORE_HUBS,
  NAVIGATION_ROUTES,
  TRANSITIONAL_MORE_PAGES,
  getMoreHubForPage,
  isMorePage,
  togglePinnedHub,
} from "../src/shell/navigation-registry.ts";

test("every internal Page has exactly one deliberate shell placement", () => {
  const routes = new Map(NAVIGATION_ROUTES.map(route => [route.page, route.placement]));
  assert.equal(routes.size, 16, "the registry covers all current Page identifiers exactly once");
  for (const page of ["Home", "Conversations", "Recents", "Projects", "Work", "Library", "Discover", "Needs You", "Ideas", "Coworkers", "Goals", "Notifications", "Routines", "Automations", "Dashboard", "Settings"]) {
    assert.ok(routes.has(page), `${page} remains reachable`);
  }
  assert.equal(routes.get("Home"), "NEW_TASK_ACTION");
  assert.equal(routes.get("Conversations"), "CONVERSATION_HOME");
  assert.equal(routes.get("Recents"), "PRIMARY");
  assert.equal(routes.get("Work"), "MORE_INTERIM");
  assert.equal(routes.get("Notifications"), "INTERNAL_ALIAS");
  assert.equal(routes.get("Settings"), "FOOTER");
});

test("More exposes the contracted hubs while delivery history stays inside Needs You", () => {
  assert.deepEqual(MORE_HUBS.map(hub => hub.id), ["automations", "customize", "library", "overview"]);
  assert.deepEqual(MORE_HUBS.map(hub => hub.pages), [
    ["Automations", "Routines"],
    ["Coworkers", "Discover"],
    ["Library"],
    ["Dashboard", "Goals", "Ideas"],
  ]);
  assert.deepEqual(TRANSITIONAL_MORE_PAGES, ["Work"]);
  assert.equal(getMoreHubForPage("Routines")?.id, "automations");
  assert.equal(getMoreHubForPage("Notifications"), null);
  assert.equal(isMorePage("Notifications"), false);
  assert.equal(isMorePage("Work"), true);
  assert.equal(isMorePage("Settings"), false);
});

test("local More hub pins are bounded, reversible, and cannot alter routes or authority", async () => {
  const first = togglePinnedHub([], "automations");
  const second = togglePinnedHub(first.pinned, "customize");
  assert.deepEqual(second.pinned, ["automations", "customize"]);
  const refused = togglePinnedHub(second.pinned, "library");
  assert.equal(refused.changed, false);
  assert.equal(refused.reason, "MAX_PINNED");
  assert.deepEqual(refused.pinned, ["automations", "customize"]);
  assert.deepEqual(togglePinnedHub(refused.pinned, "automations").pinned, ["customize"]);

  const source = await readFile(new URL("../src/shell/navigation-registry.ts", import.meta.url), "utf8");
  assert.doesNotMatch(source, /fetch\(|invoke\(|Idempotency-Key|If-Match|grant|credential|permission/i);
});

test("shell offers explicit New Task without moving Task creation into Conversation", async () => {
  const source = await readFile(new URL("../src/shell/NavigationDirectory.tsx", import.meta.url), "utf8");
  assert.match(source, /New Chat/);
  assert.match(source, /New Task/);
  assert.match(source, /onNewTask/);
  assert.doesNotMatch(source, /create_task|submit_task|operator/i);
});
