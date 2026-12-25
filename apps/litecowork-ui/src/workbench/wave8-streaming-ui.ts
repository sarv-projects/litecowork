/**
 * Wave 8D UI (`V1-SUP-21`..`V1-SUP-23`, `E2E-21`):
 * - Opacity-only per-block streaming reveal (`REVEAL_MAX_LAG_MS = 250`, skip `pre`/`svg`/`math`,
 *   cached `Intl.Segmenter` CJK splitting, `16`-block cap, forced `"static"` mode on completion,
 *   currency `$5-$10` & Windows path normalization before `rehype-harden`).
 * - Two-tier diff viewer routing (inline plain hunks + async Shiki up to 120,000 chars;
 *   `@pierre/diffs` strictly reserved for side preview pane).
 * - Persistent-mount 3-column tab state & `332x292` always-on-top approval bubble geometry.
 */

export const REVEAL_MAX_LAG_MS = 250;
export const MAX_COMMITTED_REVEAL_BLOCKS = 16;
export const INLINE_DIFF_SHIKI_CHAR_LIMIT = 120_000;
export const APPROVAL_BUBBLE_DIMENSIONS = { width: 332, height: 292 } as const;

const SKIPPED_REVEAL_TAGS = new Set(["pre", "svg", "math"]);
let cachedGraphemeSegmenter: Intl.Segmenter | null = null;

function getSegmenter(): Intl.Segmenter {
  if (!cachedGraphemeSegmenter) {
    cachedGraphemeSegmenter = new Intl.Segmenter(undefined, { granularity: "grapheme" });
  }
  return cachedGraphemeSegmenter;
}

export interface StreamingBlockState {
  blockId: string;
  tag: string;
  text: string;
  enqueuedAtMs: number;
  revealedUnits: number;
  completed: boolean;
}

export interface StreamingBlockRenderPlan {
  blockId: string;
  mode: "streaming" | "static";
  fullDomRenderedFrame1: true;
  opacityOnly: boolean;
  revealedCount: number;
  totalUnits: number;
}

/** Splits text into reveal units (down to codepoints/graphemes for CJK). */
export function segmentRevealUnits(text: string): string[] {
  const units: string[] = [];
  for (const seg of getSegmenter().segment(text)) {
    units.push(seg.segment);
  }
  return units;
}

/**
 * Normalizes single-dollar currency ranges (`$5-$10`) and Windows paths
 * (`C:\Users\...` -> `/C:/Users/...`) before `rehype-harden`.
 */
export function normalizeMarkdownBeforeHarden(markdown: string): string {
  const currencyFixed = markdown.replace(
    /\$(\d+(?:\.\d+)?)\s*-\s*\$(\d+(?:\.\d+)?)/g,
    (_m, a: string, b: string) => `\\$${a}-\\$${b}`,
  );
  return currencyFixed.replace(/\b([A-Za-z]):\\([^\s)`"']+)/g, (_m, drive: string, rest: string) => {
    return `/${drive}:/${rest.replace(/\\/g, "/")}`;
  });
}

/**
 * Computes frame-1 full-DOM opacity-only reveal plan with bounded 250 ms tail lag
 * and forced `"static"` mode on completed messages (preventing React #185 loops).
 */
export function computeOpacityRevealPlan(
  blocks: readonly StreamingBlockState[],
  nowMs: number,
  messageCompleted: boolean,
): StreamingBlockRenderPlan[] {
  const activeSlice = blocks.slice(-MAX_COMMITTED_REVEAL_BLOCKS);
  return activeSlice.map((block) => {
    const units = segmentRevealUnits(block.text);
    const totalUnits = units.length;
    if (messageCompleted || block.completed || SKIPPED_REVEAL_TAGS.has(block.tag.toLowerCase())) {
      return {
        blockId: block.blockId,
        mode: "static",
        fullDomRenderedFrame1: true,
        opacityOnly: false,
        revealedCount: totalUnits,
        totalUnits,
      };
    }
    const elapsedMs = Math.max(0, nowMs - block.enqueuedAtMs);
    const ratio = Math.min(1, elapsedMs / REVEAL_MAX_LAG_MS);
    const revealedCount = Math.min(totalUnits, Math.max(block.revealedUnits, Math.ceil(totalUnits * ratio)));
    return {
      blockId: block.blockId,
      mode: "streaming",
      fullDomRenderedFrame1: true,
      opacityOnly: true,
      revealedCount,
      totalUnits,
    };
  });
}

// ---------------------------------------------------------------------------
// V1-SUP-22: Two-Tier Diff Viewer
// ---------------------------------------------------------------------------

export type DiffRenderTier = "inline_plain_plus_async_shiki" | "inline_plain_only" | "side_pane_pierre_diffs";

export function selectDiffViewerTier(
  surface: "inline_tool_card" | "side_preview_pane",
  charCount: number,
): DiffRenderTier {
  if (surface === "side_preview_pane") {
    return "side_pane_pierre_diffs";
  }
  return charCount <= INLINE_DIFF_SHIKI_CHAR_LIMIT
    ? "inline_plain_plus_async_shiki"
    : "inline_plain_only";
}

// ---------------------------------------------------------------------------
// V1-SUP-23: Persistent-Mount 3-Column Tabs & 332x292 Approval Bubble
// ---------------------------------------------------------------------------

export interface WorkspaceTabMountState {
  workspaceId: string;
  activeColumnTab: "chat" | "workbench" | "files";
  scrollTopByTab: Record<string, number>;
  mounted: boolean;
}

export class PersistentTabMountRegistry {
  private readonly states = new Map<string, WorkspaceTabMountState>();

  activateWorkspace(workspaceId: string): WorkspaceTabMountState {
    const existing = this.states.get(workspaceId);
    if (existing) {
      existing.mounted = true;
      return existing;
    }
    const created: WorkspaceTabMountState = {
      workspaceId,
      activeColumnTab: "chat",
      scrollTopByTab: { chat: 0, workbench: 0, files: 0 },
      mounted: true,
    };
    this.states.set(workspaceId, created);
    return created;
  }

  recordScroll(workspaceId: string, tab: string, scrollTop: number): void {
    const state = this.activateWorkspace(workspaceId);
    state.scrollTopByTab[tab] = Math.max(0, scrollTop);
  }

  getScroll(workspaceId: string, tab: string): number {
    return this.states.get(workspaceId)?.scrollTopByTab[tab] ?? 0;
  }
}

export interface ApprovalBubbleSpec {
  width: number;
  height: number;
  alwaysOnTop: boolean;
  visible: boolean;
  approvalId: string | null;
}

export function buildApprovalBubbleSpec(pendingApprovalId: string | null): ApprovalBubbleSpec {
  return {
    width: APPROVAL_BUBBLE_DIMENSIONS.width,
    height: APPROVAL_BUBBLE_DIMENSIONS.height,
    alwaysOnTop: true,
    visible: pendingApprovalId !== null,
    approvalId: pendingApprovalId,
  };
}
