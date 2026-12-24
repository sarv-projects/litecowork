/**
 * Remaining Wave 5 Frontend Quick Wins:
 * 1. `NG-P1-03` Notification Chimes policy (respects mute, quiet hours, and user focus).
 * 2. `NG-P2-A3` HardBoundary Approval Arming Timer (`400 ms` Standard / `1,500 ms` HardBoundary,
 *    matching `apps/litecoworkd/src/shell_ast_guard.rs`).
 * 3. `NG-P3-F2` `workbench.focus` target resolution for deep-linking into Workbench panes.
 */

export type ChimeEventKind = "task_completed" | "needs_you_urgent" | "error";

export interface ChimePolicyInput {
  event: ChimeEventKind;
  muted: boolean;
  windowFocused: boolean;
  reducedMotionOrQuiet: boolean;
}

/**
 * `NG-P1-03`: Decide whether an audible chime should play for a settled event.
 */
export function shouldPlayChime(input: ChimePolicyInput): boolean {
  if (input.muted || input.reducedMotionOrQuiet) return false;
  if (input.event === "needs_you_urgent" || input.event === "error") return true;
  return !input.windowFocused;
}

export type ApprovalRiskTier = "Standard" | "HardBoundary";

export const STANDARD_ARM_MS = 400;
export const HARD_BOUNDARY_ARM_MS = 1_500;

export function requiredApprovalArmMs(tier: ApprovalRiskTier): number {
  return tier === "HardBoundary" ? HARD_BOUNDARY_ARM_MS : STANDARD_ARM_MS;
}

export function isApprovalButtonArmed(
  tier: ApprovalRiskTier,
  shownAtMs: number,
  nowMs: number,
): boolean {
  return nowMs - shownAtMs >= requiredApprovalArmMs(tier);
}

export type WorkbenchFocusTarget =
  | { pane: "files"; resourceId?: string }
  | { pane: "review"; filePath?: string }
  | { pane: "terminal"; sessionId?: string }
  | { pane: "activity" };

/**
 * `NG-P3-F2`: Parse a `workbench.focus` command payload into a validated pane target.
 */
export function resolveWorkbenchFocusTarget(
  rawPane: string,
  targetId?: string,
): WorkbenchFocusTarget | null {
  switch (rawPane.trim().toLowerCase()) {
    case "files":
      return { pane: "files", resourceId: targetId?.trim() || undefined };
    case "review":
      return { pane: "review", filePath: targetId?.trim() || undefined };
    case "terminal":
      return { pane: "terminal", sessionId: targetId?.trim() || undefined };
    case "activity":
      return { pane: "activity" };
    default:
      return null;
  }
}
