import assert from "node:assert/strict";
import test from "node:test";
import {
  HARD_BOUNDARY_ARM_MS,
  STANDARD_ARM_MS,
  isApprovalButtonArmed,
  requiredApprovalArmMs,
  resolveWorkbenchFocusTarget,
  shouldPlayChime,
} from "../src/shell/wave5-ux.ts";

test("shouldPlayChime respects mute, quiet mode, and window focus", () => {
  assert.equal(
    shouldPlayChime({
      event: "task_completed",
      muted: false,
      windowFocused: true,
      reducedMotionOrQuiet: false,
    }),
    false,
  );
  assert.equal(
    shouldPlayChime({
      event: "task_completed",
      muted: false,
      windowFocused: false,
      reducedMotionOrQuiet: false,
    }),
    true,
  );
  assert.equal(
    shouldPlayChime({
      event: "needs_you_urgent",
      muted: false,
      windowFocused: true,
      reducedMotionOrQuiet: false,
    }),
    true,
  );
  assert.equal(
    shouldPlayChime({
      event: "needs_you_urgent",
      muted: true,
      windowFocused: false,
      reducedMotionOrQuiet: false,
    }),
    false,
  );
});

test("HardBoundary arming enforces 400ms Standard and 1500ms HardBoundary delays", () => {
  assert.equal(requiredApprovalArmMs("Standard"), STANDARD_ARM_MS);
  assert.equal(requiredApprovalArmMs("HardBoundary"), HARD_BOUNDARY_ARM_MS);
  assert.equal(isApprovalButtonArmed("Standard", 1_000, 1_399), false);
  assert.equal(isApprovalButtonArmed("Standard", 1_000, 1_400), true);
  assert.equal(isApprovalButtonArmed("HardBoundary", 1_000, 2_499), false);
  assert.equal(isApprovalButtonArmed("HardBoundary", 1_000, 2_500), true);
});

test("resolveWorkbenchFocusTarget validates known panes and rejects unknown targets", () => {
  assert.deepEqual(resolveWorkbenchFocusTarget("review", "src/App.tsx"), {
    pane: "review",
    filePath: "src/App.tsx",
  });
  assert.deepEqual(resolveWorkbenchFocusTarget("activity"), { pane: "activity" });
  assert.equal(resolveWorkbenchFocusTarget("unknown-pane"), null);
});
