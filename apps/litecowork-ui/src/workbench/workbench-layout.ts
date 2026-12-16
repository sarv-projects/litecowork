export const WORKBENCH_WIDTH_STORAGE_KEY = "litecowork.workbenchWidth.v2";
export const WORKBENCH_LAYOUT_STORAGE_KEY = "litecowork.workbench.layout.v1";
export const WORKBENCH_MIN_WIDTH = 420;
export const WORKBENCH_MAX_WIDTH = 1600;
export const WORKBENCH_RESIZER_WIDTH = 6;
export const WORKBENCH_CONVERSATION_MIN_WIDTH = 420;

export type WorkbenchWidthBounds = { min: number; max: number };

export type CompanionWorkbenchContext = {
  page: string;
  selectedConversationId?: string | null;
  selectedWorkspaceId?: string | null;
  openedTask?: { workspaceId: string } | null;
  hasActiveWorkbenchObject?: boolean;
};

/**
 * Existing work deserves a companion workspace. New Chat remains full-width,
 * and stale Task context from a different Workspace must never open the pane.
 */
export function hasCompanionWorkbenchContext(context: CompanionWorkbenchContext): boolean {
  if (context.hasActiveWorkbenchObject === true) return true;
  if (context.page === "Conversations" && Boolean(context.selectedConversationId)) return true;
  return context.page === "Work"
    && Boolean(context.openedTask)
    && Boolean(context.selectedWorkspaceId)
    && context.openedTask?.workspaceId === context.selectedWorkspaceId;
}

export function getWorkbenchDesktopVisibility(
  savedPreference: boolean | undefined,
  hasCompanionContext: boolean,
): boolean {
  return savedPreference ?? hasCompanionContext;
}

/**
 * Saved per-Workspace companion visibility (`Record<workspaceKey, boolean>`).
 * Malformed or unavailable storage degrades to "no saved preference" so the
 * contextual default still applies; visibility is a convenience preference,
 * never a prerequisite for the app.
 */
export function parseStoredWorkbenchLayout(raw: string | null): Record<string, boolean> {
  try {
    const saved: unknown = JSON.parse(raw ?? "{}");
    if (saved && typeof saved === "object" && !Array.isArray(saved)) {
      return Object.fromEntries(
        Object.entries(saved).filter(([, visible]) => typeof visible === "boolean"),
      ) as Record<string, boolean>;
    }
  } catch {
    // Fall through to the empty default below.
  }
  return {};
}

export function readStoredWorkbenchLayout(
  storage: Pick<Storage, "getItem"> | null | undefined,
): Record<string, boolean> {
  if (!storage) return {};
  try {
    return parseStoredWorkbenchLayout(storage.getItem(WORKBENCH_LAYOUT_STORAGE_KEY));
  } catch {
    return {};
  }
}

function safeMainContentWidth(mainContentWidth: number): number {
  return Number.isFinite(mainContentWidth) && mainContentWidth > 0 ? mainContentWidth : 1280;
}

export function getWorkbenchWidthBounds(mainContentWidth: number): WorkbenchWidthBounds {
  const availableMainWidth = safeMainContentWidth(mainContentWidth);
  const max = Math.max(
    WORKBENCH_MIN_WIDTH,
    Math.min(
      WORKBENCH_MAX_WIDTH,
      availableMainWidth - WORKBENCH_CONVERSATION_MIN_WIDTH - WORKBENCH_RESIZER_WIDTH,
    ),
  );
  return { min: WORKBENCH_MIN_WIDTH, max };
}

export function clampWorkbenchWidth(width: number, mainContentWidth: number): number {
  const bounds = getWorkbenchWidthBounds(mainContentWidth);
  const candidate = Number.isFinite(width) ? Math.round(width) : bounds.min;
  return Math.max(bounds.min, Math.min(candidate, bounds.max));
}

export function getWorkbenchDefaultWidth(mainContentWidth: number): number {
  const availableMainWidth = safeMainContentWidth(mainContentWidth);
  return clampWorkbenchWidth(Math.round(availableMainWidth * 0.62), availableMainWidth);
}

export function resolveWorkbenchWidth(
  preferredWidth: number | null | undefined,
  mainContentWidth: number,
): number {
  return preferredWidth === null || preferredWidth === undefined
    ? getWorkbenchDefaultWidth(mainContentWidth)
    : clampWorkbenchWidth(preferredWidth, mainContentWidth);
}

export function readPreferredWorkbenchWidth(
  storage: Pick<Storage, "getItem"> | null | undefined,
  mainContentWidth: number,
): number {
  return resolveWorkbenchWidth(readStoredWorkbenchWidth(storage), mainContentWidth);
}

export function readStoredWorkbenchWidth(
  storage: Pick<Storage, "getItem"> | null | undefined,
): number | null {
  if (!storage) return null;
  try {
    const stored = storage.getItem(WORKBENCH_WIDTH_STORAGE_KEY);
    if (stored === null || stored.trim() === "") return null;
    const parsed = Number(stored);
    return Number.isFinite(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

export function getWorkbenchResizeTarget(
  key: string,
  currentWidth: number,
  mainContentWidth: number,
  largerStep = false,
): number | null {
  const bounds = getWorkbenchWidthBounds(mainContentWidth);
  const step = largerStep ? 64 : 16;
  switch (key) {
    case "ArrowLeft":
      return clampWorkbenchWidth(currentWidth + step, mainContentWidth);
    case "ArrowRight":
      return clampWorkbenchWidth(currentWidth - step, mainContentWidth);
    case "Home":
      return bounds.min;
    case "End":
      return bounds.max;
    default:
      return null;
  }
}
