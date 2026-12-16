import test from "node:test";
import assert from "node:assert/strict";
import { parseContextUsed, contextUsedRows } from "../src/conversations/context-used.ts";

const DIGEST = `sha256:${"a".repeat(64)}`;

function view(overrides: Record<string, unknown> = {}) {
  return {
    receipt: {
      retrieval_receipt_id: "receipt-1",
      workspace_id: "workspace-1",
      conversation_id: "conversation-1",
      turn_id: "turn-1",
      query_digest: DIGEST,
      provider_id: "local-lexical",
      cited_revisions: [{ resource_id: "resource-1", resource_revision_id: "revision-1" }],
      outcome: "GROUNDED",
      created_at: "2026-12-13T00:00:00Z",
      idempotency_key: "idem-1",
    },
    attachments: [{
      context_attachment_id: "attachment-1",
      workspace_id: "workspace-1",
      conversation_id: "conversation-1",
      turn_id: "turn-1",
      resource_id: "resource-1",
      resource_revision_id: "revision-1",
      content_digest: DIGEST,
      root_id: null,
      retrieval_receipt_id: "receipt-1",
      created_at: "2026-12-13T00:00:00Z",
      idempotency_key: "idem-attachment-1",
    }],
    ...overrides,
  };
}

test("parseContextUsed accepts a grounded turn view bound to the exact turn", () => {
  const parsed = parseContextUsed(view(), "conversation-1", "turn-1");
  assert.ok(parsed);
  assert.equal(parsed.receipt?.outcome, "GROUNDED");
  assert.equal(parsed.attachments.length, 1);
  const rows = contextUsedRows(parsed);
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.resourceLabel, "resource-1");
  assert.equal(rows[0]?.revisionLabel, "revision-1");
});

test("parseContextUsed accepts an empty view (no grounded context admitted)", () => {
  const parsed = parseContextUsed({ receipt: null, attachments: [] }, "conversation-1", "turn-1");
  assert.ok(parsed);
  assert.equal(parsed.receipt, null);
  assert.deepEqual(contextUsedRows(parsed), []);
});

test("parseContextUsed rejects foreign turn, unknown outcome and malformed digest", () => {
  const foreign = view();
  (foreign.receipt as Record<string, unknown>).turn_id = "turn-other";
  assert.equal(parseContextUsed(foreign, "conversation-1", "turn-1"), null);

  const badOutcome = view();
  (badOutcome.receipt as Record<string, unknown>).outcome = "MAYBE";
  assert.equal(parseContextUsed(badOutcome, "conversation-1", "turn-1"), null);

  const badDigest = view();
  badDigest.attachments[0] = { ...badDigest.attachments[0], content_digest: "sha256:short" };
  assert.equal(parseContextUsed(badDigest, "conversation-1", "turn-1"), null);

  const foreignAttachment = view();
  foreignAttachment.attachments[0] = { ...foreignAttachment.attachments[0], conversation_id: "conversation-other" };
  assert.equal(parseContextUsed(foreignAttachment, "conversation-1", "turn-1"), null);
});
