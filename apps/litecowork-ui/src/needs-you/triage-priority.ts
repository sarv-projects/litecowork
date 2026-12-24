/**
 * Wave 5 Quick Wins:
 * 1. `Ctrl+Tab` Needs You triage priority (`plan_review > permission > choice > question`).
 * 2. 4-level Autonomy Dial (`observer`, `assisted`, `supervised`, `autonomous`) with
 *    strict non-bypassable HardBoundary & untrusted-content guardrails.
 * 3. `NG-P2-D5` Privacy Mask helpers for hiding sensitive values during screen sharing.
 */

export type NeedsYouTriageCategory = "plan_review" | "permission" | "choice" | "question";

export interface NeedsYouTriageCandidate {
  itemId: string;
  category: NeedsYouTriageCategory;
  createdAt: string;
}

const TRIAGE_PRIORITY_RANK: Record<NeedsYouTriageCategory, number> = {
  plan_review: 0,
  permission: 1,
  choice: 2,
  question: 3,
};

/**
 * Sort open Needs You items by canonical triage urgency:
 * `plan_review > permission > choice > question`, with oldest-first FIFO tie-breaking.
 */
export function sortNeedsYouForTriage<T extends NeedsYouTriageCandidate>(items: readonly T[]): T[] {
  return [...items].sort((left, right) => {
    const rankDiff = TRIAGE_PRIORITY_RANK[left.category] - TRIAGE_PRIORITY_RANK[right.category];
    if (rankDiff !== 0) return rankDiff;
    const leftTime = Date.parse(left.createdAt);
    const rightTime = Date.parse(right.createdAt);
    if (Number.isFinite(leftTime) && Number.isFinite(rightTime) && leftTime !== rightTime) {
      return leftTime - rightTime;
    }
    return left.itemId.localeCompare(right.itemId);
  });
}

/**
 * Cycle to the next Needs You item on `Ctrl+Tab` (or `Ctrl+Shift+Tab` in reverse).
 */
export function selectNextNeedsYouTriageItem<T extends NeedsYouTriageCandidate>(
  items: readonly T[],
  activeItemId: string | null,
  reverse = false,
): T | null {
  const ordered = sortNeedsYouForTriage(items);
  if (ordered.length === 0) return null;
  if (!activeItemId) return reverse ? ordered[ordered.length - 1] : ordered[0];
  const currentIdx = ordered.findIndex((item) => item.itemId === activeItemId);
  if (currentIdx === -1) return ordered[0];
  const delta = reverse ? -1 : 1;
  const nextIdx = (currentIdx + delta + ordered.length) % ordered.length;
  return ordered[nextIdx];
}

export type AutonomyLevel = "observer" | "assisted" | "supervised" | "autonomous";

export interface AutonomyPolicy {
  level: AutonomyLevel;
  canAutoApproveReads: boolean;
  canAutoApproveWorkspaceEdits: boolean;
  canAutoApproveStandardCommands: boolean;
  canAutoApproveHardBoundary: false; // Never bypassable
}

export function getAutonomyPolicy(level: AutonomyLevel): AutonomyPolicy {
  switch (level) {
    case "observer":
      return {
        level,
        canAutoApproveReads: false,
        canAutoApproveWorkspaceEdits: false,
        canAutoApproveStandardCommands: false,
        canAutoApproveHardBoundary: false,
      };
    case "assisted":
      return {
        level,
        canAutoApproveReads: true,
        canAutoApproveWorkspaceEdits: false,
        canAutoApproveStandardCommands: false,
        canAutoApproveHardBoundary: false,
      };
    case "supervised":
      return {
        level,
        canAutoApproveReads: true,
        canAutoApproveWorkspaceEdits: true,
        canAutoApproveStandardCommands: false,
        canAutoApproveHardBoundary: false,
      };
    case "autonomous":
      return {
        level,
        canAutoApproveReads: true,
        canAutoApproveWorkspaceEdits: true,
        canAutoApproveStandardCommands: true,
        canAutoApproveHardBoundary: false,
      };
  }
}

/**
 * Mask sensitive UI preview text when Privacy Mask (`NG-P2-D5`) is enabled.
 */
export function maskSensitiveDisplayText(text: string, privacyMaskEnabled: boolean): string {
  if (!privacyMaskEnabled) return text;
  return text
    .replace(/\b(sk-ant-|sk-proj-|sk-|ghp_|github_pat_|AIza|AKIA)[A-Za-z0-9._-]{8,}\b/g, "••••••••")
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, "•••@•••");
}
