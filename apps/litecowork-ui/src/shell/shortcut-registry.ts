/**
 * One registry for app-wide shortcuts (011-T11). The sidebar label and the key matcher both
 * derive from these definitions, and App must provide a handler for every id (the handler
 * map is typed `Record<ShortcutId, ...>`), so a label cannot exist without a handler.
 *
 * Ctrl + W is deliberately not registered: WebViews and operating systems reserve it for
 * closing the window or tab, so the Workbench toggle stays a button until an alternative
 * is documented.
 */
type ShortcutDefinition = {
  readonly id: string;
  readonly key: string;
  readonly label: string;
  readonly shift?: boolean;
};

export const SHORTCUTS = [
  { id: "new-chat", key: "n", label: "New Chat", shift: false },
  { id: "open-library", key: "k", label: "Library and search", shift: false },
  { id: "quick-search", key: "k", label: "Quick search", shift: true },
] as const satisfies readonly ShortcutDefinition[];

export type ShortcutId = (typeof SHORTCUTS)[number]["id"];

export type ShortcutEventLike = {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  defaultPrevented?: boolean;
  isComposing?: boolean;
  keyCode?: number;
  repeat?: boolean;
  getModifierState?: (keyArg: string) => boolean;
};

export function shortcutKeys(id: ShortcutId): string {
  const definition = SHORTCUTS.find(item => item.id === id);
  if (!definition) return "";
  return definition.shift
    ? `Ctrl Shift ${definition.key.toUpperCase()}`
    : `Ctrl ${definition.key.toUpperCase()}`;
}

export function matchShortcut(event: ShortcutEventLike): ShortcutId | null {
  if (
    event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.repeat ||
    event.key === "Dead" || event.altKey || event.getModifierState?.("AltGraph")
  ) return null;
  if (!(event.ctrlKey || event.metaKey)) return null;
  const key = event.key.toLowerCase();
  return SHORTCUTS.find(item => item.key === key && Boolean(item.shift) === Boolean(event.shiftKey))?.id ?? null;
}
