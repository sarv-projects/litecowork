/**
 * Wave 5 Quick Wins:
 * 1. `NG-P2-C1` Semantic Diff Classifier: groups unified diff hunks into semantic categories
 *    so trivial formatting/import edits are visually separated from logic/schema changes.
 * 2. `NG-P2-B4` 10-Color Accessible Workspace Palette + Focus Guard preventing background
 *    streaming updates from stealing keyboard focus from active modals or composers.
 */

export type SemanticDiffCategory =
  | "import_only"
  | "comment_or_whitespace"
  | "config_or_schema"
  | "logic_change"
  | "deletion";

export interface SemanticDiffSummary {
  filePath: string;
  category: SemanticDiffCategory;
  addedLines: number;
  removedLines: number;
}

const CONFIG_EXTENSIONS = [
  ".json",
  ".toml",
  ".yaml",
  ".yml",
  ".sql",
  ".env",
  ".lock",
];

function isImportLine(line: string): boolean {
  const trimmed = line.trim();
  return (
    trimmed.startsWith("import ") ||
    trimmed.startsWith("from ") ||
    trimmed.startsWith("use ") ||
    trimmed.startsWith("export {") ||
    trimmed.startsWith("export type {")
  );
}

function isCommentOrBlank(line: string): boolean {
  const trimmed = line.trim();
  return (
    trimmed.length === 0 ||
    trimmed.startsWith("//") ||
    trimmed.startsWith("#") ||
    trimmed.startsWith("/*") ||
    trimmed.startsWith("*") ||
    trimmed.startsWith("*/")
  );
}

/**
 * Classify a single file's unified diff text into a semantic review bucket.
 */
export function classifyUnifiedDiff(filePath: string, diffText: string): SemanticDiffSummary {
  const added: string[] = [];
  const removed: string[] = [];

  for (const line of diffText.split(/\r?\n/)) {
    if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("@@")) {
      continue;
    }
    if (line.startsWith("+")) {
      added.push(line.slice(1));
    } else if (line.startsWith("-")) {
      removed.push(line.slice(1));
    }
  }

  const lowerPath = filePath.toLowerCase();
  const isConfig = CONFIG_EXTENSIONS.some((ext) => lowerPath.endsWith(ext));
  const allChanged = [...added, ...removed];

  let category: SemanticDiffCategory;
  if (isConfig) {
    category = "config_or_schema";
  } else if (added.length === 0 && removed.length > 0) {
    category = "deletion";
  } else if (allChanged.length > 0 && allChanged.every(isCommentOrBlank)) {
    category = "comment_or_whitespace";
  } else if (
    allChanged.length > 0 &&
    allChanged.every((line) => isImportLine(line) || isCommentOrBlank(line))
  ) {
    category = "import_only";
  } else {
    category = "logic_change";
  }

  return {
    filePath,
    category,
    addedLines: added.length,
    removedLines: removed.length,
  };
}

/**
 * `NG-P2-B4` 10-color deterministic workspace accent palette.
 */
export const WORKSPACE_ACCENT_PALETTE = [
  "#2563EB", // Cobalt
  "#0D9488", // Teal
  "#7C3AED", // Violet
  "#D97706", // Amber
  "#DC2626", // Crimson
  "#059669", // Emerald
  "#DB2777", // Rose
  "#4F46E5", // Indigo
  "#0284C7", // Sky
  "#EA580C", // Tangerine
] as const;

export function workspaceAccentColor(workspaceId: string): string {
  let hash = 0;
  for (let i = 0; i < workspaceId.length; i += 1) {
    hash = (hash * 31 + workspaceId.charCodeAt(i)) >>> 0;
  }
  return WORKSPACE_ACCENT_PALETTE[hash % WORKSPACE_ACCENT_PALETTE.length];
}

export interface FocusGuardContext {
  hasOpenModal: boolean;
  activeElementTag: string | null;
  activeElementIsContentEditable: boolean;
}

/**
 * Returns `true` when background panes (streaming logs, terminal output, toast cards)
 * MUST NOT steal keyboard focus from the user's current context.
 */
export function shouldBlockBackgroundFocusSteal(ctx: FocusGuardContext): boolean {
  if (ctx.hasOpenModal) return true;
  if (ctx.activeElementIsContentEditable) return true;
  const tag = (ctx.activeElementTag ?? "").toUpperCase();
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}
