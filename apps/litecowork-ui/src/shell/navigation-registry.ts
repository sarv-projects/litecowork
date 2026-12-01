export type Page =
  | "Home"
  | "Conversations"
  | "Recents"
  | "Projects"
  | "Work"
  | "Library"
  | "Discover"
  | "Needs You"
  | "Ideas"
  | "Coworkers"
  | "Goals"
  | "Notifications"
  | "Routines"
  | "Automations"
  | "Dashboard"
  | "Settings";

export type NavigationHubId = "automations" | "customize" | "library" | "overview";
export type NavigationPlacement = "NEW_TASK_ACTION" | "CONVERSATION_HOME" | "PRIMARY" | "MORE_HUB" | "MORE_INTERIM" | "INTERNAL_ALIAS" | "FOOTER";

export const NAVIGATION_ROUTES: ReadonlyArray<{ page: Page; label: string; placement: NavigationPlacement }> = [
  { page: "Conversations", label: "Recent Chats", placement: "CONVERSATION_HOME" },
  { page: "Recents", label: "Recents", placement: "PRIMARY" },
  { page: "Projects", label: "Projects", placement: "PRIMARY" },
  { page: "Needs You", label: "Needs You", placement: "PRIMARY" },
  { page: "Home", label: "New Task", placement: "NEW_TASK_ACTION" },
  { page: "Work", label: "Tasks & Work", placement: "MORE_INTERIM" },
  { page: "Library", label: "Library", placement: "MORE_HUB" },
  { page: "Coworkers", label: "Coworkers", placement: "MORE_HUB" },
  { page: "Discover", label: "Discover", placement: "MORE_HUB" },
  { page: "Automations", label: "Automations", placement: "MORE_HUB" },
  { page: "Routines", label: "Routines", placement: "MORE_HUB" },
  { page: "Goals", label: "Goals", placement: "MORE_HUB" },
  { page: "Notifications", label: "Delivery & updates", placement: "INTERNAL_ALIAS" },
  { page: "Ideas", label: "Ideas", placement: "MORE_HUB" },
  { page: "Dashboard", label: "Dashboard", placement: "MORE_HUB" },
  { page: "Settings", label: "Settings", placement: "FOOTER" },
];

export const MORE_HUBS: ReadonlyArray<{ id: NavigationHubId; label: string; pages: readonly Page[] }> = [
  { id: "automations", label: "Automations", pages: ["Automations", "Routines"] },
  { id: "customize", label: "Customize", pages: ["Coworkers", "Discover"] },
  { id: "library", label: "Library", pages: ["Library"] },
  { id: "overview", label: "Overview", pages: ["Dashboard", "Goals", "Ideas"] },
];

export const TRANSITIONAL_MORE_PAGES: readonly Page[] = ["Work"];

export function getMoreHubForPage(page: Page): (typeof MORE_HUBS)[number] | null {
  return MORE_HUBS.find(hub => hub.pages.includes(page)) ?? null;
}

export function isMorePage(page: Page): boolean {
  return TRANSITIONAL_MORE_PAGES.includes(page) || getMoreHubForPage(page) !== null;
}

export function togglePinnedHub(
  current: readonly NavigationHubId[],
  selected: NavigationHubId,
): { pinned: NavigationHubId[]; changed: boolean; reason?: "MAX_PINNED" } {
  if (current.includes(selected)) return { pinned: current.filter(id => id !== selected), changed: true };
  if (current.length >= 2) return { pinned: [...current], changed: false, reason: "MAX_PINNED" };
  return { pinned: [...current, selected], changed: true };
}

