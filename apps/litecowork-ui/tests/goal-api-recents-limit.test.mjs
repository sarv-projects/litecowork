import assert from "node:assert/strict";
import test from "node:test";
import { createGoalApi } from "../src/goals/goal-api.ts";

test("Goal Recents can request a bounded existing owner page", async () => {
  let requestedPath = "";
  const api = createGoalApi("ws-current", async path => {
    requestedPath = path;
    return new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200 });
  });

  await api.list(undefined, undefined, 10);
  assert.equal(requestedPath, "/v1/goals?limit=10");
});

test("Goal owner page limits remain within the existing 1–100 API bound", async () => {
  const api = createGoalApi("ws-current", async () => new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200 }));
  await assert.rejects(api.list(undefined, undefined, 0), /limit/i);
  await assert.rejects(api.list(undefined, undefined, 101), /limit/i);
});
