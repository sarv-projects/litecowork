/**
 * Wave 8D UI (`V1-SUP-24`, `V1-SUP-25`, `E2E-21`):
 * - Host-free tool renderers (`resolveToolRenderer` dispatches named tools ahead of `identity.family`).
 * - Remote snooze safety (refuses local-service fallback when a remote workspace is disconnected).
 * - End-to-end read-only conversation sharing (`O(n)` turn grouping, strict `SHARE_CODE_PATTERN`,
 *   `<redacted>` diagnostic log scrubber, schema-version gating with `unsupportedRowCount`,
 *   anonymous `404` on private/revoked shares, `referrerPolicy = "no-referrer"`).
 * - Built-in Office (`.docx`/`.xlsx`/`.pptx`/`.pdf`), Mermaid, and WaveDrom previewer registry.
 */

export const SHARE_CODE_PATTERN = /^[A-Za-z0-9_-]{16,48}$/;
export const SUPPORTED_SHARE_SCHEMA_VERSION = 1;

// ---------------------------------------------------------------------------
// V1-SUP-24: Host-Free Tool Renderers & Remote Snooze Safety
// ---------------------------------------------------------------------------

export interface ToolIdentity {
  name: string;
  family?: string;
}

const NAMED_TOOL_RENDERERS: Record<string, string> = {
  "node-repl": "NodeReplToolRenderer",
  "edit-file": "EditInlineDiffRenderer",
  "browser-act": "DirectCdpActionRenderer",
  "cua-action": "CuaActionRenderer",
};

const FAMILY_TOOL_RENDERERS: Record<string, string> = {
  mcp: "GenericMcpToolRenderer",
  shell: "ShellCommandRenderer",
};

/** Dispatches named tools ahead of `identity.family` with zero host/plugin runtime. */
export function resolveToolRenderer(identity: ToolIdentity): string {
  if (identity.name in NAMED_TOOL_RENDERERS) {
    return NAMED_TOOL_RENDERERS[identity.name];
  }
  if (identity.family && identity.family in FAMILY_TOOL_RENDERERS) {
    return FAMILY_TOOL_RENDERERS[identity.family];
  }
  return "DefaultHostFreeToolRenderer";
}

export interface SnoozeTargetResolution {
  allowed: boolean;
  service: "remote" | "local" | "none";
  reason: string;
}

/** Refuses local-service fallback when a remote workspace is disconnected. */
export function resolveAutoResolutionSnoozeTarget(
  isRemoteWorkspace: boolean,
  remoteConnected: boolean,
): SnoozeTargetResolution {
  if (isRemoteWorkspace) {
    if (!remoteConnected) {
      return {
        allowed: false,
        service: "none",
        reason: "remote_workspace_disconnected_no_local_fallback",
      };
    }
    return { allowed: true, service: "remote", reason: "remote_connected" };
  }
  return { allowed: true, service: "local", reason: "local_workspace" };
}

// ---------------------------------------------------------------------------
// V1-SUP-24: Read-Only Conversation Sharing
// ---------------------------------------------------------------------------

export interface ShareRow {
  rowId: string;
  turnId: string;
  kind: "message" | "tool" | "subagent" | "hookInvocation" | "turnHeader";
  schemaVersion: number;
  content: string;
}

export interface SharePayload {
  shareCode: string;
  isPublic: boolean;
  revoked: boolean;
  rows: readonly ShareRow[];
}

export interface RenderedShareView {
  httpStatus: 200 | 404;
  referrerPolicy: "no-referrer";
  turns: Array<{ turnId: string; rows: ShareRow[] }>;
  unsupportedRowCount: number;
}

export function isValidShareCode(code: string): boolean {
  return SHARE_CODE_PATTERN.test(code);
}

export function redactShareCodeInLog(logLine: string, shareCode: string): string {
  if (!shareCode) return logLine;
  return logLine.split(shareCode).join("<redacted>");
}

/**
 * O(n) turn grouping for read-only conversation sharing:
 * - Anonymous `404` on invalid code, private, or revoked shares.
 * - Drops `subagent`, `hookInvocation`, and `turnHeader` rows.
 * - Counts schema-version mismatches in `unsupportedRowCount`.
 */
export function buildReadonlyShareView(payload: SharePayload): RenderedShareView {
  if (!isValidShareCode(payload.shareCode) || !payload.isPublic || payload.revoked) {
    return {
      httpStatus: 404,
      referrerPolicy: "no-referrer",
      turns: [],
      unsupportedRowCount: 0,
    };
  }

  const droppedKinds = new Set(["subagent", "hookInvocation", "turnHeader"]);
  const turnMap = new Map<string, ShareRow[]>();
  const turnOrder: string[] = [];
  let unsupportedRowCount = 0;

  for (const row of payload.rows) {
    if (droppedKinds.has(row.kind)) {
      continue;
    }
    if (row.schemaVersion > SUPPORTED_SHARE_SCHEMA_VERSION) {
      unsupportedRowCount += 1;
      continue;
    }
    let bucket = turnMap.get(row.turnId);
    if (!bucket) {
      bucket = [];
      turnMap.set(row.turnId, bucket);
      turnOrder.push(row.turnId);
    }
    bucket.push(row);
  }

  return {
    httpStatus: 200,
    referrerPolicy: "no-referrer",
    turns: turnOrder.map((turnId) => ({ turnId, rows: turnMap.get(turnId) ?? [] })),
    unsupportedRowCount,
  };
}

// ---------------------------------------------------------------------------
// V1-SUP-25: Built-In Office / Mermaid / WaveDrom Previewers
// ---------------------------------------------------------------------------

export type BuiltinPreviewerKind =
  | "office-docx"
  | "office-xlsx"
  | "office-pptx"
  | "pdf-native"
  | "diagram-mermaid"
  | "diagram-wavedrom"
  | "plain-fallback";

export function resolveBuiltinPreviewer(filenameOrMime: string): BuiltinPreviewerKind {
  const lower = filenameOrMime.trim().toLowerCase();
  if (lower.endsWith(".docx")) return "office-docx";
  if (lower.endsWith(".xlsx")) return "office-xlsx";
  if (lower.endsWith(".pptx")) return "office-pptx";
  if (lower.endsWith(".pdf")) return "pdf-native";
  if (lower.endsWith(".mmd") || lower.endsWith(".mermaid") || lower === "text/mermaid") {
    return "diagram-mermaid";
  }
  if (lower.endsWith(".wavedrom") || lower.endsWith(".wavedrom.json") || lower === "application/wavedrom+json") {
    return "diagram-wavedrom";
  }
  return "plain-fallback";
}
