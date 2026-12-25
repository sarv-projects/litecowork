export type WorkbenchView = "files" | "diffs" | "browser" | "computer" | "terminal" | "activity" | "canvas" | "sideChat" | "subagents" | "brain";

export type WorkbenchResource = {
  resourceId: string;
  resourceRevisionId: string;
  displayName: string;
  mediaType: string;
};

export type WorkbenchOpenTab =
  | { tabId: "new-tab"; kind: "START"; label: "New tab" }
  | { tabId: string; kind: "VIEW"; view: WorkbenchView; label: string }
  | { tabId: string; kind: "RESOURCE"; workspaceId: string; resource: WorkbenchResource; label: string };

export type WorkbenchObjectOption = {
  id: WorkbenchView;
  label: string;
  description: string;
  readiness: "Available" | "Preview only" | "Setup only" | "Unavailable";
  /** The view can show a safe explanatory/setup surface in the pane. */
  surfaceOpenable: boolean;
  /** The underlying provider-backed action is currently usable. */
  openable: boolean;
  group: "available" | "unavailable";
  startGroup?: "APPS";
  startOrder?: number;
  startDescription?: string;
  chooserGroup: "PRIMARY" | "MORE";
  chooserOrder: number;
  searchTerms?: readonly string[];
};

/**
 * UI-only object metadata. This registry controls naming, discoverability and
 * local tab identity; current owner projections still decide whether an object
 * exists and whether its exact Workspace reference can be opened.
 */
export const WORKBENCH_OBJECT_REGISTRY: readonly WorkbenchObjectOption[] = [
  {
    id: "terminal",
    label: "Terminal",
    description: "Daemon-hosted isolated terminal (Windows B-35 AppContainer/Job Object) with 6-layer output redaction.",
    readiness: "Available",
    surfaceOpenable: true,
    openable: true,
    group: "available",
    startGroup: "APPS",
    startOrder: 0,
    startDescription: "Run commands in the daemon-hosted B-35 isolated terminal.",
    chooserGroup: "PRIMARY",
    chooserOrder: 1,
  },
  {
    id: "diffs",
    label: "Changes",
    description: "Requires a verified Task change set; none is served by this build.",
    readiness: "Unavailable",
    surfaceOpenable: false,
    openable: false,
    group: "unavailable",
    startGroup: "APPS",
    startOrder: 1,
    startDescription: "Requires verified file changes from a Task.",
    chooserGroup: "PRIMARY",
    chooserOrder: 2,
  },
  {
    id: "sideChat",
    label: "Side chat",
    description: "Unavailable: requires a host-owned side Conversation in LiteCowork with an explicit context snapshot; native /btw support is not assumed.",
    readiness: "Unavailable",
    surfaceOpenable: false,
    openable: false,
    group: "unavailable",
    startGroup: "APPS",
    startOrder: 2,
    startDescription: "Requires a host-owned side Conversation with an explicit context snapshot.",
    chooserGroup: "PRIMARY",
    chooserOrder: 4,
  },
  {
    id: "files",
    label: "Files",
    description: "Workspace resources and exact-revision previews.",
    readiness: "Available",
    surfaceOpenable: true,
    openable: true,
    group: "available",
    startGroup: "APPS",
    startOrder: 3,
    startDescription: "Browse files in this Workspace.",
    chooserGroup: "PRIMARY",
    chooserOrder: 0,
  },
  {
    id: "computer",
    label: "Desktop",
    description: "Live Desktop UIA accessibility tree observation and non-capturable Live View takeover.",
    readiness: "Available",
    surfaceOpenable: true,
    openable: true,
    group: "available",
    chooserGroup: "PRIMARY",
    chooserOrder: 5,
    searchTerms: ["Computer", "computer use", "screen", "display", "UIA", "Live View"],
  },
  {
    id: "brain",
    label: "Knowledge Brain",
    description: "Git-backed Markdown memory editor (SOUL.md, USER.md, MEMORY.md, HEARTBEAT.md) with 6-layer redaction.",
    readiness: "Available",
    surfaceOpenable: true,
    openable: true,
    group: "available",
    chooserGroup: "PRIMARY",
    chooserOrder: 6,
    searchTerms: ["brain", "memory", "SOUL.md", "USER.md", "MEMORY.md", "HEARTBEAT.md"],
  },
  {
    id: "subagents",
    label: "Subagents",
    description: "Unavailable: this provider does not expose a correlated public subagent projection; ACP alone does not define one.",
    readiness: "Unavailable",
    surfaceOpenable: false,
    openable: false,
    group: "unavailable",
    chooserGroup: "MORE",
    chooserOrder: 3,
    searchTerms: ["agents", "delegation"],
  },
  {
    id: "browser",
    label: "Browser preview",
    description: "Manual page preview only; an agent-controlled Browser session is not served.",
    readiness: "Preview only",
    surfaceOpenable: true,
    openable: true,
    group: "available",
    chooserGroup: "MORE",
    chooserOrder: 2,
  },
  {
    id: "activity",
    label: "Activity",
    description: "Requires a committed Activity record source; none is served by this build.",
    readiness: "Unavailable",
    // Status-only empty surface may open; no live Activity provider is claimed.
    surfaceOpenable: true,
    openable: false,
    group: "unavailable",
    chooserGroup: "MORE",
    chooserOrder: 1,
  },
  {
    id: "canvas",
    label: "Canvas",
    description: "Requires an Artifact-backed editor route; none is available in this side panel yet.",
    readiness: "Unavailable",
    surfaceOpenable: false,
    openable: false,
    group: "unavailable",
    chooserGroup: "PRIMARY",
    chooserOrder: 3,
  },
];

/**
 * The New tab is a reference-matched launcher. Its core cards stay visible
 * even when a service is unavailable; openability is independently enforced
 * when a card is activated. The + chooser remains the full object catalog.
 */
export function getWorkbenchStartOptions() {
  return WORKBENCH_OBJECT_REGISTRY
    .filter(option => option.startGroup === "APPS")
    .slice()
    .sort((left, right) => (left.startOrder ?? 0) - (right.startOrder ?? 0));
}

export function getWorkbenchChooserOptions(group: "PRIMARY" | "MORE") {
  return WORKBENCH_OBJECT_REGISTRY
    .filter(option => option.chooserGroup === group)
    .slice()
    .sort((left, right) => left.chooserOrder - right.chooserOrder);
}

export function matchesWorkbenchObjectSearch(option: WorkbenchObjectOption, query: string): boolean {
  const normalizedQuery = query.trim().toLowerCase();
  if (!normalizedQuery) return true;
  return [option.label, option.description, option.readiness, ...(option.searchTerms ?? [])]
    .some(value => value.toLowerCase().includes(normalizedQuery));
}

export function createWorkbenchViewTab(view: WorkbenchView): WorkbenchOpenTab | null {
  const option = WORKBENCH_OBJECT_REGISTRY.find(candidate => candidate.id === view);
  if (!option?.surfaceOpenable) return null;
  return {
    tabId: `view:${view}`,
    kind: "VIEW",
    view,
    label: option.label,
  };
}

export function createWorkbenchStartTab(): WorkbenchOpenTab {
  return { tabId: "new-tab", kind: "START", label: "New tab" };
}

export function createWorkbenchResourceTab(workspaceId: string, resource: WorkbenchResource): WorkbenchOpenTab {
  return {
    tabId: `resource:${encodeURIComponent(workspaceId)}:${encodeURIComponent(resource.resourceId)}:${encodeURIComponent(resource.resourceRevisionId)}`,
    kind: "RESOURCE",
    workspaceId,
    resource,
    label: resource.displayName,
  };
}

/**
 * Chooses which remaining object receives focus after a tab closes. Active
 * close prefers the nearest tab to the left, then the first remaining tab;
 * closing an inactive tab retains the current active tab if it still exists.
 */
export function chooseWorkbenchCloseFallback<T extends { tabId: string }>(
  tabs: readonly T[],
  closingTabId: string,
  activeTabId: string | null,
): T | null {
  const closingIndex = tabs.findIndex(tab => tab.tabId === closingTabId);
  if (closingIndex < 0) return tabs.find(tab => tab.tabId === activeTabId) ?? null;

  const remaining = tabs.filter(tab => tab.tabId !== closingTabId);
  if (activeTabId !== closingTabId) return remaining.find(tab => tab.tabId === activeTabId) ?? null;

  return remaining[closingIndex - 1] ?? remaining[0] ?? null;
}
