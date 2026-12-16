/**
 * Context Used projection (003-T12): committed ContextAttachments + retrieval
 * receipt for one turn, read back through the Operator. The decoder binds
 * every record to the exact conversation/turn and rejects malformed digests
 * or unknown outcomes instead of guessing — a failed parse renders nothing.
 */

export type ContextUsedAttachment = {
  contextAttachmentId: string;
  resourceId: string;
  resourceRevisionId: string;
  contentDigest: string;
  rootId: string | null;
  retrievalReceiptId: string | null;
  createdAt: string;
};

export type ContextUsedReceipt = {
  retrievalReceiptId: string;
  providerId: string;
  outcome: "GROUNDED" | "INSUFFICIENT_EVIDENCE" | "PROVIDER_UNAVAILABLE";
  citedRevisions: { resourceId: string; resourceRevisionId: string }[];
  createdAt: string;
};

export type ContextUsedView = {
  receipt: ContextUsedReceipt | null;
  attachments: ContextUsedAttachment[];
};

export type ContextUsedRow = {
  key: string;
  resourceLabel: string;
  revisionLabel: string;
  digestLabel: string;
};

const MAX_ATTACHMENTS = 100;
const MAX_CITED_REVISIONS = 200;
const SHA256_DIGEST = /^sha256:[0-9a-f]{64}$/;
const OUTCOMES = new Set(["GROUNDED", "INSUFFICIENT_EVIDENCE", "PROVIDER_UNAVAILABLE"]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function nonEmptyString(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0 ? value : null;
}

export function parseContextUsed(
  value: unknown,
  conversationId: string,
  turnId: string,
): ContextUsedView | null {
  if (!isRecord(value) || !Array.isArray(value.attachments) || value.attachments.length > MAX_ATTACHMENTS) {
    return null;
  }
  let receipt: ContextUsedReceipt | null = null;
  if (value.receipt !== null && value.receipt !== undefined) {
    if (!isRecord(value.receipt)) return null;
    const raw = value.receipt;
    if (raw.conversation_id !== conversationId || raw.turn_id !== turnId) return null;
    const receiptId = nonEmptyString(raw.retrieval_receipt_id);
    const providerId = nonEmptyString(raw.provider_id);
    const outcome = nonEmptyString(raw.outcome);
    const createdAt = nonEmptyString(raw.created_at);
    if (!receiptId || !providerId || !outcome || !OUTCOMES.has(outcome) || !createdAt) return null;
    if (!Array.isArray(raw.cited_revisions) || raw.cited_revisions.length > MAX_CITED_REVISIONS) return null;
    const citedRevisions: ContextUsedReceipt["citedRevisions"] = [];
    for (const cited of raw.cited_revisions) {
      if (!isRecord(cited)) return null;
      const resourceId = nonEmptyString(cited.resource_id);
      const resourceRevisionId = nonEmptyString(cited.resource_revision_id);
      if (!resourceId || !resourceRevisionId) return null;
      citedRevisions.push({ resourceId, resourceRevisionId });
    }
    receipt = { retrievalReceiptId: receiptId, providerId, outcome: outcome as ContextUsedReceipt["outcome"], citedRevisions, createdAt };
  }
  const attachments: ContextUsedAttachment[] = [];
  for (const item of value.attachments) {
    if (!isRecord(item)) return null;
    if (item.conversation_id !== conversationId || item.turn_id !== turnId) return null;
    const attachmentId = nonEmptyString(item.context_attachment_id);
    const resourceId = nonEmptyString(item.resource_id);
    const resourceRevisionId = nonEmptyString(item.resource_revision_id);
    const contentDigest = nonEmptyString(item.content_digest);
    const createdAt = nonEmptyString(item.created_at);
    if (!attachmentId || !resourceId || !resourceRevisionId || !createdAt) return null;
    if (!contentDigest || !SHA256_DIGEST.test(contentDigest)) return null;
    if (item.root_id !== null && item.root_id !== undefined && nonEmptyString(item.root_id) === null) return null;
    if (item.retrieval_receipt_id !== null && item.retrieval_receipt_id !== undefined && nonEmptyString(item.retrieval_receipt_id) === null) return null;
    attachments.push({
      contextAttachmentId: attachmentId,
      resourceId,
      resourceRevisionId,
      contentDigest,
      rootId: typeof item.root_id === "string" ? item.root_id : null,
      retrievalReceiptId: typeof item.retrieval_receipt_id === "string" ? item.retrieval_receipt_id : null,
      createdAt,
    });
  }
  return { receipt, attachments };
}

export function contextUsedRows(view: ContextUsedView): ContextUsedRow[] {
  return view.attachments.map((attachment) => ({
    key: attachment.contextAttachmentId,
    resourceLabel: attachment.resourceId,
    revisionLabel: attachment.resourceRevisionId,
    digestLabel: `${attachment.contentDigest.slice(0, 19)}…`,
  }));
}

export function contextUsedReceiptLabel(view: ContextUsedView): string | null {
  if (!view.receipt) return null;
  const cited = view.receipt.citedRevisions.length;
  return `Retrieval ${view.receipt.outcome.toLowerCase().replaceAll("_", " ")} via ${view.receipt.providerId} · ${cited} cited revision${cited === 1 ? "" : "s"}`;
}
