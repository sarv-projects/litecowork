import test from "node:test";
import assert from "node:assert/strict";
import {
  APPROVAL_BUBBLE_DIMENSIONS,
  INLINE_DIFF_SHIKI_CHAR_LIMIT,
  MAX_COMMITTED_REVEAL_BLOCKS,
  PersistentTabMountRegistry,
  REVEAL_MAX_LAG_MS,
  buildApprovalBubbleSpec,
  computeOpacityRevealPlan,
  normalizeMarkdownBeforeHarden,
  segmentRevealUnits,
  selectDiffViewerTier,
} from "../src/workbench/wave8-streaming-ui.ts";
import {
  buildReadonlyShareView,
  isValidShareCode,
  redactShareCodeInLog,
  resolveAutoResolutionSnoozeTarget,
  resolveBuiltinPreviewer,
  resolveToolRenderer,
} from "../src/workbench/wave8-sharing-preview.ts";

test("V1-SUP-21 opacity-only reveal bounds lag to 250ms, skips pre/svg/math, splits CJK, forces static on completion", () => {
  assert.equal(REVEAL_MAX_LAG_MS, 250);
  assert.equal(segmentRevealUnits("你好世界").length, 4);
  assert.equal(
    normalizeMarkdownBeforeHarden("Cost $5-$10 in C:\\Users\\dev\\app.ts"),
    "Cost \\$5-\\$10 in /C:/Users/dev/app.ts",
  );

  const blocks = Array.from({ length: 20 }, (_, i) => ({
    blockId: `b-${i}`,
    tag: i === 19 ? "pre" : "p",
    text: "hello",
    enqueuedAtMs: 1000,
    revealedUnits: 0,
    completed: false,
  }));
  const streaming = computeOpacityRevealPlan(blocks, 1125, false);
  assert.equal(streaming.length, MAX_COMMITTED_REVEAL_BLOCKS);
  assert.equal(streaming[0].opacityOnly, true);
  assert.equal(streaming[0].revealedCount, 3);
  assert.equal(streaming[streaming.length - 1].mode, "static"); // pre skipped

  const settled = computeOpacityRevealPlan(blocks, 1125, true);
  assert.ok(settled.every((b) => b.mode === "static" && b.revealedCount === b.totalUnits));
});

test("V1-SUP-22 & V1-SUP-23 two-tier diff viewer, persistent tab mounts, and 332x292 approval bubble", () => {
  assert.equal(selectDiffViewerTier("inline_tool_card", INLINE_DIFF_SHIKI_CHAR_LIMIT), "inline_plain_plus_async_shiki");
  assert.equal(selectDiffViewerTier("inline_tool_card", INLINE_DIFF_SHIKI_CHAR_LIMIT + 1), "inline_plain_only");
  assert.equal(selectDiffViewerTier("side_preview_pane", 500_000), "side_pane_pierre_diffs");

  const tabs = new PersistentTabMountRegistry();
  tabs.recordScroll("ws-a", "chat", 420);
  tabs.activateWorkspace("ws-b");
  assert.equal(tabs.getScroll("ws-a", "chat"), 420);

  const bubble = buildApprovalBubbleSpec("apr-7");
  assert.deepEqual({ width: bubble.width, height: bubble.height }, APPROVAL_BUBBLE_DIMENSIONS);
  assert.equal(bubble.visible, true);
  assert.equal(bubble.alwaysOnTop, true);
});

test("V1-SUP-24 & V1-SUP-25 host-free renderers, remote snooze safety, sharing, and previewers", () => {
  assert.equal(resolveToolRenderer({ name: "node-repl", family: "mcp" }), "NodeReplToolRenderer");
  assert.equal(resolveToolRenderer({ name: "custom-mcp", family: "mcp" }), "GenericMcpToolRenderer");

  const blocked = resolveAutoResolutionSnoozeTarget(true, false);
  assert.equal(blocked.allowed, false);
  assert.equal(blocked.service, "none");

  const validCode = "AbCdEfGh1234567890";
  assert.equal(isValidShareCode(validCode), true);
  assert.equal(redactShareCodeInLog(`GET /s/${validCode}`, validCode), "GET /s/<redacted>");

  const rendered = buildReadonlyShareView({
    shareCode: validCode,
    isPublic: true,
    revoked: false,
    rows: [
      { rowId: "1", turnId: "t1", kind: "turnHeader", schemaVersion: 1, content: "hdr" },
      { rowId: "2", turnId: "t1", kind: "message", schemaVersion: 1, content: "hi" },
      { rowId: "3", turnId: "t1", kind: "subagent", schemaVersion: 1, content: "sub" },
      { rowId: "4", turnId: "t1", kind: "tool", schemaVersion: 99, content: "future" },
    ],
  });
  assert.equal(rendered.httpStatus, 200);
  assert.equal(rendered.referrerPolicy, "no-referrer");
  assert.equal(rendered.turns.length, 1);
  assert.equal(rendered.turns[0].rows.length, 1);
  assert.equal(rendered.unsupportedRowCount, 1);

  const privateShare = buildReadonlyShareView({
    shareCode: validCode,
    isPublic: false,
    revoked: false,
    rows: [],
  });
  assert.equal(privateShare.httpStatus, 404);

  assert.equal(resolveBuiltinPreviewer("report.docx"), "office-docx");
  assert.equal(resolveBuiltinPreviewer("budget.xlsx"), "office-xlsx");
  assert.equal(resolveBuiltinPreviewer("deck.pptx"), "office-pptx");
  assert.equal(resolveBuiltinPreviewer("spec.pdf"), "pdf-native");
  assert.equal(resolveBuiltinPreviewer("flow.mmd"), "diagram-mermaid");
  assert.equal(resolveBuiltinPreviewer("timing.wavedrom"), "diagram-wavedrom");
});
