import test from "node:test";
import assert from "node:assert/strict";
import {
  WORKBENCH_OBJECT_REGISTRY,
  createWorkbenchViewTab,
} from "../src/workbench/workbench-object-registry.ts";
import {
  wave8BrainGet,
  wave8BrainPut,
  wave8CdpDiscover,
  wave8CuaTakeover,
  wave8GetStatus,
} from "../src/workbench/wave8-live-api.ts";
import { buildApprovalBubbleSpec } from "../src/workbench/wave8-streaming-ui.ts";

test("Wave 8 Workbench registry exposes Terminal, Desktop, Browser, and Knowledge Brain as openable", () => {
  const byId = Object.fromEntries(WORKBENCH_OBJECT_REGISTRY.map((o) => [o.id, o]));
  assert.equal(byId.terminal?.openable, true);
  assert.equal(byId.terminal?.surfaceOpenable, true);
  assert.equal(byId.computer?.openable, true);
  assert.equal(byId.computer?.surfaceOpenable, true);
  assert.equal(byId.brain?.openable, true);
  assert.equal(byId.brain?.surfaceOpenable, true);
  assert.equal(byId.browser?.openable, true);

  assert.equal(createWorkbenchViewTab("terminal")?.view, "terminal");
  assert.equal(createWorkbenchViewTab("computer")?.view, "computer");
  assert.equal(createWorkbenchViewTab("brain")?.view, "brain");
});

test("Wave 8 live API preview fallbacks expose B-35, BYOA providers, CDP, Brain, and Takeover", async () => {
  const status = await wave8GetStatus();
  assert.equal(status.b35_windows_isolation.b35_enforced, true);
  assert.ok(status.production_providers.includes("OPENCODE"));
  assert.ok(status.production_providers.includes("CLAUDE_ACP"));
  assert.ok(status.production_providers.includes("CODEX_ACP"));

  const takeover = await wave8CuaTakeover("UserTakeover");
  assert.equal(takeover.live_view_mode, "UserTakeover");
  assert.equal(takeover.non_capturable_active, true);

  const cdp = await wave8CdpDiscover(9222, "https://example.com");
  assert.equal(cdp.url_safe, true);

  const brain = await wave8BrainGet();
  assert.equal(brain.files.length, 4);
  const put = await wave8BrainPut("SOUL.md", "# SOUL\nUpdated");
  assert.equal(put.saved, true);

  const bubble = buildApprovalBubbleSpec("apr_1");
  assert.equal(bubble.width, 332);
  assert.equal(bubble.height, 292);
  assert.equal(bubble.visible, true);
});
