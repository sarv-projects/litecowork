import assert from "node:assert/strict";
import test from "node:test";
import {
  getAutonomyPolicy,
  maskSensitiveDisplayText,
  selectNextNeedsYouTriageItem,
  sortNeedsYouForTriage,
  type NeedsYouTriageCandidate,
} from "../src/needs-you/triage-priority.ts";

test("sortNeedsYouForTriage enforces plan_review > permission > choice > question with FIFO tie-break", () => {
  const items: NeedsYouTriageCandidate[] = [
    { itemId: "q1", category: "question", createdAt: "2026-12-19T10:00:00Z" },
    { itemId: "p2", category: "permission", createdAt: "2026-12-19T10:05:00Z" },
    { itemId: "c1", category: "choice", createdAt: "2026-12-19T10:01:00Z" },
    { itemId: "pr1", category: "plan_review", createdAt: "2026-12-19T10:09:00Z" },
    { itemId: "p1", category: "permission", createdAt: "2026-12-19T10:02:00Z" },
  ];

  const ordered = sortNeedsYouForTriage(items);
  assert.deepEqual(
    ordered.map((item) => item.itemId),
    ["pr1", "p1", "p2", "c1", "q1"],
  );
});

test("selectNextNeedsYouTriageItem cycles forward and backward for Ctrl+Tab", () => {
  const items: NeedsYouTriageCandidate[] = [
    { itemId: "q1", category: "question", createdAt: "2026-12-19T10:00:00Z" },
    { itemId: "pr1", category: "plan_review", createdAt: "2026-12-19T10:01:00Z" },
    { itemId: "p1", category: "permission", createdAt: "2026-12-19T10:02:00Z" },
  ];

  assert.equal(selectNextNeedsYouTriageItem(items, null)?.itemId, "pr1");
  assert.equal(selectNextNeedsYouTriageItem(items, "pr1")?.itemId, "p1");
  assert.equal(selectNextNeedsYouTriageItem(items, "q1")?.itemId, "pr1");
  assert.equal(selectNextNeedsYouTriageItem(items, "pr1", true)?.itemId, "q1");
});

test("getAutonomyPolicy never allows auto-approving HardBoundary actions", () => {
  for (const level of ["observer", "assisted", "supervised", "autonomous"] as const) {
    assert.equal(getAutonomyPolicy(level).canAutoApproveHardBoundary, false);
  }
  assert.equal(getAutonomyPolicy("observer").canAutoApproveReads, false);
  assert.equal(getAutonomyPolicy("autonomous").canAutoApproveStandardCommands, true);
});

test("maskSensitiveDisplayText redacts API keys and emails only when enabled", () => {
  const raw = "Contact alice@example.com with sk-proj-1234567890abcdef";
  assert.equal(maskSensitiveDisplayText(raw, false), raw);
  const masked = maskSensitiveDisplayText(raw, true);
  assert.ok(!masked.includes("alice@example.com"));
  assert.ok(!masked.includes("sk-proj-"));
});
