import { useEffect, useId, useRef, useState, type KeyboardEvent, type Ref } from "react";
import "./workbench-panel.css";
import {
  chooseWorkbenchCloseFallback,
  createWorkbenchResourceTab,
  createWorkbenchStartTab,
  createWorkbenchViewTab,
  getWorkbenchStartOptions,
  getWorkbenchChooserOptions,
  matchesWorkbenchObjectSearch,
  WORKBENCH_OBJECT_REGISTRY,
  type WorkbenchResource,
  type WorkbenchView,
  type WorkbenchOpenTab,
} from "./workbench-object-registry";

export type { WorkbenchResource } from "./workbench-object-registry";
export type WorkbenchTab = "launcher" | WorkbenchView;

export type WorkbenchPanelProps = {
  initialTab?: WorkbenchTab;
  panelRef: Ref<HTMLElement>;
  hidden?: boolean;
  modal: boolean;
  workspaceId: string;
  resources: WorkbenchResource[];
  resourceNextCursor: string | null;
  resourcePageBusy: boolean;
  resourceBusy: boolean;
  resourceListFailed: boolean;
  previewResourceId: string | null;
  previewResourceRevisionId: string | null;
  preview: string | null;
  previewError: string | null;
  isFullView?: boolean;
  onToggleFullView?: () => void;
  onActiveTabChange: (hasActiveTab: boolean) => void;
  onClose: () => void;
  onOpenLibrary: () => void;
  onOpenWork: () => void;
  onOpenSettings: () => void;
  onLoadMoreResources: () => void;
  onRefreshResources: () => void;
  onPreviewResource: (resource: WorkbenchResource) => void;
  onClosePreview: () => void;
};

function SearchIcon() {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="11" cy="11" r="8" />
      <line x1="21" y1="21" x2="16.65" y2="16.65" />
    </svg>
  );
}

function ExpandIcon() {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <path d="M15 3h6v6" />
      <path d="M9 21H3v-6" />
      <path d="M21 3l-7 7" />
      <path d="M3 21l7-7" />
    </svg>
  );
}

function SidePaneCloseIcon() {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="3" width="18" height="18" rx="2" />
      <path d="M15 3v18" />
    </svg>
  );
}

export function UnavailableNotice({
  title,
  detail,
  blockers,
  availableNow,
}: {
  title: string;
  detail: string;
  blockers: string[];
  availableNow?: string;
}) {
  const titleId = useId();
  return (
    <div className="workbench-unavailable" role="status" aria-labelledby={titleId} tabIndex={0}>
      <h3 id={titleId} className="workbench-unavailable-title">{title}</h3>
      <p className="workbench-unavailable-detail">{detail}</p>
      <p className="workbench-unavailable-label">Not available in this build:</p>
      <ul className="workbench-unavailable-list">
        {blockers.map(blocker => (
          <li key={blocker}>{blocker}</li>
        ))}
      </ul>
      {availableNow && <p className="workbench-unavailable-available">{availableNow}</p>}
    </div>
  );
}

function getFileExtension(filename: string): string {
  const parts = filename.split(".");
  return parts.length > 1 ? parts.pop()?.toLowerCase() ?? "" : "";
}

function getFileBadgeClass(ext: string): string {
  switch (ext) {
    case "ts":
    case "tsx":
    case "js":
    case "jsx":
      return "ext-blue";
    case "rs":
      return "ext-orange";
    case "json":
    case "yaml":
    case "yml":
      return "ext-amber";
    case "css":
    case "scss":
      return "ext-cyan";
    case "md":
    case "markdown":
      return "ext-purple";
    default:
      return "ext-slate";
  }
}

function looksLikeHttpUrl(value: string): boolean {
  return /^[a-z][a-z0-9+.-]*:\/\//i.test(value)
    || /^(?:localhost|127\.0\.0\.1)(?::\d+)?(?:\/|$)/i.test(value)
    || /^(?:[a-z0-9-]+\.)+[a-z0-9-]{2,}(?::\d+)?(?:[/?#]|$)/i.test(value);
}

function normalizeManualPreviewUrl(value: string): string | null {
  const candidate = /^[a-z][a-z0-9+.-]*:/i.test(value) ? value : `https://${value}`;
  try {
    const url = new URL(candidate);
    return (url.protocol === "http:" || url.protocol === "https:") && url.hostname ? url.href : null;
  } catch {
    return null;
  }
}

function WorkbenchViewIcon({ view }: { view: WorkbenchView }) {
  if (view === "sideChat") {
    return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 11.5a7.5 7.5 0 0 1-7.5 7.5H6l-3 2v-6.5A7.5 7.5 0 1 1 20 11.5Z" /><path d="M8 11h8M8 14h5" /></svg>;
  }
  if (view === "diffs") {
    return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 6h16M4 12h8M4 18h5" /><path d="M17 10v4m-2-2h4" /></svg>;
  }
  if (view === "computer") {
    return <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="13" rx="1.7" /><path d="M8 21h8m-4-4v4" /></svg>;
  }
  if (view === "terminal") {
    return <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="1.7" /><path d="m7 9 3 3-3 3m6 0h4" /></svg>;
  }
  if (view === "files") {
    return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 7.5h7l2 2h9v8.8A1.7 1.7 0 0 1 19.3 20H4.7A1.7 1.7 0 0 1 3 18.3z" /><path d="M3 7.5V5.7A1.7 1.7 0 0 1 4.7 4h4.1l2 2H19a2 2 0 0 1 2 2v1.5" /></svg>;
  }
  if (view === "browser") {
    return <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2" /><path d="M3 9h18M7 6.5h.01M10 6.5h.01" /></svg>;
  }
  return <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="8.5" /><path d="M8 12h8M12 8v8" /></svg>;
}

export function TerminalPane({ platform }: { platform: string }) {
  const windows = /win/i.test(platform);
  return (
    <section className="workbench-tab-content workbench-terminal-view" aria-label="Terminal">
      <div className="terminal-header-bar">
        <div className="terminal-badges">
          <span className="terminal-shell-badge">No terminal runtime served</span>
        </div>
      </div>

      <UnavailableNotice
        title="Terminal execution is unavailable"
        detail="Nothing is executed from this pane and no process output is shown, because no shell runtime is served by this build."
        blockers={[
          "a daemon-hosted terminal session service",
          windows ? "a qualified Windows Environment provider" : "an admitted Environment for this session",
          "a live activity record that reports real progress and exit status",
        ]}
        availableNow="Open the Files view to see the resources this Workspace has actually indexed."
      />
    </section>
  );
}

export function ActivityPane() {
  return (
    <section className="workbench-tab-content workbench-activity-view" aria-label="Activity">
      <UnavailableNotice
        title="No recorded activity source is served by this build"
        detail="This build does not serve an Activity record source, so no live or historical process activity is shown."
        blockers={["a durable Activity read backed by committed records"]}
      />
    </section>
  );
}

export function ComputerStatusNotice() {
  return (
    <section className="workbench-computer-setup" aria-labelledby="workbench-computer-title">
      <div className="workbench-computer-setup-icon"><WorkbenchViewIcon view="computer" /></div>
      <h2 id="workbench-computer-title">View your computer screen</h2>
      <p>A live computer view will appear here when screen sharing is supported. Opening this tab never starts screen sharing.</p>
      <button
        className="workbench-computer-choose-screen"
        type="button"
        disabled
        aria-describedby="workbench-computer-unavailable"
      >
        Choose screen
      </button>
      <p id="workbench-computer-unavailable" className="workbench-computer-unavailable" role="status">
        Screen sharing is unavailable in this build. No screen is being captured.
      </p>
    </section>
  );
}

export function ReviewPane() {
  return (
    <section className="workbench-tab-content workbench-diffs-view" aria-label="Review">
      <div className="diff-header-bar">
        <span className="diff-title-label">Review</span>
      </div>

      <UnavailableNotice
        title="Nothing to review yet"
        detail="No change set is served by this build, so this pane shows no diff. Changes are never inferred from document text."
        blockers={[
          "a durable Task or Attempt whose outputs include changed files",
          "a diff producer that reports real added and removed lines",
          "independent verification of the change before it is presented",
        ]}
        availableNow="Open the Files view to see the exact revision you opened."
      />
    </section>
  );
}

export function WorkbenchPanel({
  initialTab = "launcher",
  panelRef,
  hidden = false,
  modal,
  workspaceId,
  resources,
  resourceNextCursor,
  resourcePageBusy,
  resourceBusy,
  resourceListFailed,
  previewResourceId,
  previewResourceRevisionId,
  preview,
  previewError,
  isFullView = false,
  onToggleFullView,
  onActiveTabChange,
  onClose,
  onOpenLibrary,
  onOpenWork: _onOpenWork,
  onOpenSettings: _onOpenSettings,
  onLoadMoreResources,
  onRefreshResources,
  onPreviewResource,
  onClosePreview,
}: WorkbenchPanelProps) {
  const initialObjectTab = initialTab === "launcher" ? null : createWorkbenchViewTab(initialTab);
  const initialTabs = [initialObjectTab ?? createWorkbenchStartTab()];
  const [openTabs, setOpenTabs] = useState<WorkbenchOpenTab[]>(initialTabs);
  const [activeTabId, setActiveTabId] = useState<string>(initialTabs[0].tabId);
  const [viewQuery, setViewQuery] = useState("");
  const [showUnavailableViews, setShowUnavailableViews] = useState(false);
  const [startLocation, setStartLocation] = useState("");
  const [startError, setStartError] = useState<string | null>(null);
  const [fileFilter, setFileFilter] = useState("");
  const [copiedPreview, setCopiedPreview] = useState(false);
  const copyPreviewTimerRef = useRef<number | null>(null);
  const viewChooserRef = useRef<HTMLDetailsElement>(null);
  const viewSearchRef = useRef<HTMLInputElement>(null);

  // Embedded page preview. This pane is the application renderer, not an isolated
  // browser runtime: it starts empty and claims no containment, because this build
  // serves no browser-control surface to back such a claim.
  const [browserUrl, setBrowserUrl] = useState("");
  const [browserInputUrl, setBrowserInputUrl] = useState("");
  const [browserDevice, setBrowserDevice] = useState<"desktop" | "tablet" | "mobile">("desktop");
  const [iframeError, setIframeError] = useState(false);
  const iframeRef = useRef<HTMLIFrameElement>(null);

  const fileHeadingRef = useRef<HTMLInputElement>(null);
  const previewHeadingRef = useRef<HTMLHeadingElement>(null);

  const filteredResources = resources.filter(resource =>
    resource.displayName.toLowerCase().includes(fileFilter.trim().toLowerCase())
  );
  const startResourceMatches = startLocation.trim() && !looksLikeHttpUrl(startLocation.trim())
    ? resources.filter(resource => resource.displayName.toLowerCase().includes(startLocation.trim().toLowerCase())).slice(0, 6)
    : [];
  const primaryChooserOptions = getWorkbenchChooserOptions("PRIMARY")
    .filter(option => matchesWorkbenchObjectSearch(option, viewQuery));
  const moreChooserOptions = getWorkbenchChooserOptions("MORE")
    .filter(option => matchesWorkbenchObjectSearch(option, viewQuery));
  const filteredViewOptions = [...primaryChooserOptions, ...moreChooserOptions];
  const hasStartTab = openTabs.some(tab => tab.kind === "START");
  const chooserQuery = viewQuery.trim();
  const hasUnsupportedScheme = /^[a-z][a-z\d+.-]*:/i.test(chooserQuery) && !looksLikeHttpUrl(chooserQuery);
  const canSearchWorkspaceFiles = Boolean(chooserQuery)
    && !looksLikeHttpUrl(chooserQuery)
    && !hasUnsupportedScheme
    && startResourceMatches.length === 0
    && filteredViewOptions.length === 0;
  const startAppOptions = getWorkbenchStartOptions();
  const activeTab = openTabs.find(tab => tab.tabId === activeTabId) ?? null;
  const activeView = activeTab?.kind === "VIEW" ? activeTab.view : null;
  const activeResource = activeTab?.kind === "RESOURCE" ? activeTab.resource : null;
  const newTabActive = activeTab?.kind === "START";
  const hasExactPreview = Boolean(activeResource
    && previewResourceId === activeResource.resourceId
    && previewResourceRevisionId === activeResource.resourceRevisionId);

  useEffect(() => {
    const target = activeResource && hasExactPreview ? previewHeadingRef.current : activeView === "files" ? fileHeadingRef.current : null;
    if (target) window.requestAnimationFrame(() => target.focus());
  }, [activeResource?.resourceId, activeResource?.resourceRevisionId, activeView, hasExactPreview]);

  useEffect(() => {
    // New tab is a start surface, not an active work object. Do not let the
    // contextual auto-open from a selected Conversation pin the pane open after
    // the user switches to a blank New Chat. Explicit visibility is persisted
    // separately by the shell; concrete object tabs keep their companion pane.
    onActiveTabChange(activeTab?.kind === "VIEW" || activeTab?.kind === "RESOURCE");
  }, [activeTab, onActiveTabChange]);

  const selectTab = (tab: WorkbenchOpenTab) => {
    setActiveTabId(tab.tabId);
    if (tab.kind === "RESOURCE" && tab.workspaceId === workspaceId) onPreviewResource(tab.resource);
  };

  const openView = (view: WorkbenchView) => {
    const tab = createWorkbenchViewTab(view);
    if (!tab) return;
    setOpenTabs(current => {
      if (current.some(existing => existing.tabId === tab.tabId)) return current;
      const startIndex = current.findIndex(existing => existing.kind === "START");
      return startIndex < 0
        ? [...current, tab]
        : [...current.slice(0, startIndex), tab, ...current.slice(startIndex)];
    });
    setActiveTabId(tab.tabId);
    setViewQuery("");
    setStartLocation("");
    setStartError(null);
    if (viewChooserRef.current) viewChooserRef.current.open = false;
  };

  const closeTab = (tabId: string) => {
    const closingTab = openTabs.find(tab => tab.tabId === tabId);
    if (!closingTab) return;
    if (closingTab.kind === "START" && openTabs.length === 1) return;
    const remainingTabs = openTabs.filter(tab => tab.tabId !== tabId);
    const nextTab = chooseWorkbenchCloseFallback(openTabs, tabId, activeTabId);
    const fallbackTab = nextTab ?? (remainingTabs.length === 0 ? createWorkbenchStartTab() : null);
    const nextTabs = fallbackTab?.kind === "START" && remainingTabs.length === 0
      ? [fallbackTab]
      : remainingTabs;
    setOpenTabs(nextTabs);
    const wasActive = activeTabId === tabId;
    if (wasActive) {
      setActiveTabId(fallbackTab?.tabId ?? nextTabs[0]?.tabId ?? "new-tab");
      if (closingTab.kind === "RESOURCE") onClosePreview();
      if (nextTab?.kind === "RESOURCE") onPreviewResource(nextTab.resource);
      if (fallbackTab?.kind === "START") setStartLocation("");
    }
    window.requestAnimationFrame(() => {
      if (fallbackTab ?? nextTabs[0]) document.getElementById(`workbench-tab-${(fallbackTab ?? nextTabs[0]).tabId}`)?.focus();
      else viewChooserRef.current?.querySelector<HTMLElement>("summary")?.focus();
    });
  };

  const openStartTab = () => {
    const startTab = openTabs.find(tab => tab.kind === "START") ?? createWorkbenchStartTab();
    setOpenTabs(current => {
      const withoutStart = current.filter(tab => tab.kind !== "START");
      return [...withoutStart, startTab];
    });
    setActiveTabId(startTab.tabId);
    setStartLocation("");
    setViewQuery("");
    setStartError(null);
    if (viewChooserRef.current) viewChooserRef.current.open = false;
  };

  const openResource = (resource: WorkbenchResource) => {
    const tab = createWorkbenchResourceTab(workspaceId, resource);
    setOpenTabs(current => {
      if (current.some(existing => existing.tabId === tab.tabId)) return current;
      const startIndex = current.findIndex(existing => existing.kind === "START");
      return startIndex < 0
        ? [...current, tab]
        : [...current.slice(0, startIndex), tab, ...current.slice(startIndex)];
    });
    setActiveTabId(tab.tabId);
    setStartLocation("");
    setViewQuery("");
    setStartError(null);
    if (viewChooserRef.current) viewChooserRef.current.open = false;
    onPreviewResource(resource);
  };

  const openStartLocationQuery = (value: string) => {
    const query = value.trim();
    if (!query) return;
    setStartError(null);

    if (/^[a-z][a-z\d+.-]*:/i.test(query) && !looksLikeHttpUrl(query)) {
      setStartError("Only HTTP or HTTPS addresses can be opened here. Other text searches Workspace files.");
      return;
    }

    const exactResource = resources.find(resource => resource.displayName.toLowerCase() === query.toLowerCase());
    if (exactResource) {
      openResource(exactResource);
      return;
    }

    const exactView = WORKBENCH_OBJECT_REGISTRY.find(option =>
      option.label.toLowerCase() === query.toLowerCase() || option.id.toLowerCase() === query.toLowerCase()
    );
    if (exactView) {
      if (exactView.surfaceOpenable) openView(exactView.id);
      else setStartError(`${exactView.label} is unavailable: ${exactView.description}`);
      return;
    }

    if (looksLikeHttpUrl(query)) {
      const url = normalizeManualPreviewUrl(query);
      if (!url) {
        setStartError("Enter a valid HTTP or HTTPS address.");
        return;
      }
      openView("browser");
      setBrowserInputUrl(url);
      setBrowserUrl(url);
      setIframeError(false);
      setStartLocation("");
      setViewQuery("");
      return;
    }

    setFileFilter(query);
    openView("files");
    setStartLocation("");
  };

  const openStartLocation = (event: React.FormEvent) => {
    event.preventDefault();
    openStartLocationQuery(startLocation);
  };

  const handleTabListKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const tabIds = openTabs.map(tab => tab.tabId);
    const activeIndex = tabIds.indexOf(activeTabId);
    if (activeIndex < 0 || tabIds.length < 2) return;
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") nextIndex = (activeIndex + 1) % tabIds.length;
    else if (event.key === "ArrowLeft") nextIndex = (activeIndex - 1 + tabIds.length) % tabIds.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = tabIds.length - 1;
    if (nextIndex === null) return;
    event.preventDefault();
    const nextTabId = tabIds[nextIndex];
    const nextTab = openTabs.find(tab => tab.tabId === nextTabId);
    if (!nextTab) return;
    selectTab(nextTab);
    window.requestAnimationFrame(() => {
      document.querySelector<HTMLButtonElement>(`[data-workbench-tab-id="${CSS.escape(nextTabId)}"]`)?.focus();
    });
  };

  useEffect(() => {
    return () => {
      if (copyPreviewTimerRef.current !== null) {
        window.clearTimeout(copyPreviewTimerRef.current);
        copyPreviewTimerRef.current = null;
      }
    };
  }, []);

  const handleCopyPreview = () => {
    if (preview) {
      navigator.clipboard.writeText(preview).then(() => {
        setCopiedPreview(true);
        if (copyPreviewTimerRef.current !== null) {
          window.clearTimeout(copyPreviewTimerRef.current);
        }
        copyPreviewTimerRef.current = window.setTimeout(() => {
          copyPreviewTimerRef.current = null;
          setCopiedPreview(false);
        }, 2000);
      });
    }
  };

  const handleNavigateBrowser = (e: React.FormEvent) => {
    e.preventDefault();
    const url = normalizeManualPreviewUrl(browserInputUrl.trim());
    if (!url) {
      setBrowserUrl("");
      setIframeError(true);
      return;
    }
    setIframeError(false);
    setBrowserInputUrl(url);
    setBrowserUrl(url);
  };

  return (
    <aside
      id="desktop-workbench"
      ref={panelRef}
      hidden={hidden}
      className={`workbench-panel modern-workbench ${modal ? "is-drawer" : ""} ${isFullView ? "is-full-view" : ""}`}
      role={modal ? "dialog" : "complementary"}
      aria-modal={modal || undefined}
      aria-label="Side panel"
      tabIndex={modal ? -1 : undefined}
    >
      {/* Work objects sit beside the selected Conversation; ordinary run activity stays central. */}
      <header className="workbench-top-header">
        <nav className="workbench-object-tabs" role="tablist" aria-label="Workspace tabs" onKeyDown={handleTabListKeyDown}>
            {openTabs.map(tab => {
              const isStartTab = tab.kind === "START";
              const isActive = activeTabId === tab.tabId;
              const canClose = !isStartTab || openTabs.length > 1;
              return (
              <div key={tab.tabId} role="presentation" className={`workbench-object-tab-group ${isStartTab ? "workbench-new-tab-group" : ""} ${isActive ? "active" : ""}`}>
                <button
                  data-workbench-tab-id={tab.tabId}
                  id={`workbench-tab-${tab.tabId}`}
                  className={`workbench-object-tab ${isStartTab ? "workbench-new-tab" : ""}`}
                  type="button"
                  role="tab"
                  aria-label={tab.label}
                  aria-controls="workbench-panel-content"
                  aria-selected={isActive}
                  tabIndex={isActive ? 0 : -1}
                  title={tab.label}
                  onClick={() => selectTab(tab)}
                >
                  {tab.label}
                </button>
                {canClose && (
                  <button
                    className="workbench-object-tab-close"
                    type="button"
                    aria-label={`Close ${tab.label}`}
                    title={`Close ${tab.label}`}
                    onClick={() => closeTab(tab.tabId)}
                  >
                    ×
                  </button>
                )}
              </div>
            );})}
        </nav>

        <div className="workbench-header-window-actions">
          <details
            className="workbench-view-chooser"
            ref={viewChooserRef}
            onToggle={() => {
              if (viewChooserRef.current?.open) window.requestAnimationFrame(() => viewSearchRef.current?.focus());
            }}
          >
          <summary
            aria-label="Open a file, URL, or app"
            title="Open a file, URL, or app"
            onKeyDown={event => {
              if (event.key !== "Enter" && event.key !== " ") return;
              event.preventDefault();
              const chooser = viewChooserRef.current;
              if (!chooser) return;
              chooser.open = !chooser.open;
              if (chooser.open) window.requestAnimationFrame(() => viewSearchRef.current?.focus());
            }}
          >+</summary>
            <div className="workbench-view-chooser-popover">
              <form className="workbench-view-search" onSubmit={openStartLocation}>
                <SearchIcon />
                <input
                  type="search"
                  placeholder="Open a file, URL, or app…"
                  aria-label="Open a Workspace file, URL, or app"
                  ref={viewSearchRef}
                  value={viewQuery}
                  onChange={event => {
                    setViewQuery(event.target.value);
                    setStartLocation(event.target.value);
                    setStartError(null);
                    if (event.target.value.trim()) setShowUnavailableViews(false);
                  }}
                />
              </form>
              <div className="workbench-view-options" aria-label="Available views">
                {startError && <p className="workbench-view-no-results" role="status">{startError}</p>}
                {startResourceMatches.length > 0 && (
                  <div className="workbench-start-results" aria-label="Matching Workspace files">
                    {startResourceMatches.map(resource => (
                      <button key={`${resource.resourceId}:${resource.resourceRevisionId}`} type="button" onClick={() => openResource(resource)}>
                        <span>{resource.displayName}</span>
                        <span>Open file</span>
                      </button>
                    ))}
                  </div>
                )}
                {looksLikeHttpUrl(startLocation.trim()) && (
                  <button className="workbench-view-option" type="button" onClick={() => openStartLocationQuery(startLocation)}>
                    <span className="workbench-view-option-topline"><span>Open website preview</span><span className="workbench-view-readiness">Manual preview</span></span>
                    <span className="workbench-view-option-description">Open this address in a manual page preview. This is not an agent-controlled Browser session.</span>
                  </button>
                )}
                {primaryChooserOptions.map(option => (
                  <button
                    key={option.id}
                    className="workbench-view-option workbench-quick-view-option"
                    type="button"
                    disabled={!option.surfaceOpenable}
                    title={!option.surfaceOpenable ? option.description : undefined}
                    aria-describedby={!option.openable ? `workbench-chooser-${option.id}-description` : undefined}
                    aria-label={option.surfaceOpenable ? `Open ${option.label}${option.openable ? "" : " setup"}` : `${option.label} unavailable`}
                    onClick={() => openView(option.id)}
                  >
                    <span className="workbench-view-option-topline">
                      <span className="workbench-quick-view-label"><WorkbenchViewIcon view={option.id} />{option.label}</span>
                      <span className={`workbench-view-readiness is-${option.readiness.toLowerCase().replaceAll(" ", "-")}`}>
                        {option.readiness}
                      </span>
                    </span>
                    {!option.openable && <span id={`workbench-chooser-${option.id}-description`} className="workbench-view-option-description sr-only">{option.description}</span>}
                  </button>
                ))}
                {canSearchWorkspaceFiles && (
                  <button className="workbench-view-option" type="button" onClick={() => openStartLocationQuery(chooserQuery)}>
                    <span className="workbench-view-option-topline"><span>Search Workspace files for “{chooserQuery}”</span><span>Files</span></span>
                    <span className="workbench-view-option-description">Open Files with this filter.</span>
                  </button>
                )}
                {moreChooserOptions.length > 0 && (
                  <details
                    className="workbench-unavailable-views"
                    open={Boolean(viewQuery.trim()) || showUnavailableViews}
                    onToggle={event => {
                      if (!viewQuery.trim()) setShowUnavailableViews(event.currentTarget.open);
                    }}
                  >
                    <summary>More views ({moreChooserOptions.length})</summary>
                    {moreChooserOptions.map(option => (
                      <button
                        key={option.id}
                        className="workbench-view-option"
                        type="button"
                        disabled={!option.surfaceOpenable}
                        aria-describedby={!option.openable ? `workbench-view-${option.id}-description` : undefined}
                        aria-label={option.surfaceOpenable ? `Open ${option.label}${option.openable ? "" : " setup"}` : `${option.label} unavailable`}
                        onClick={() => openView(option.id)}
                      >
                        <span className="workbench-view-option-topline">
                          <span>{option.label}</span>
                          <span className={`workbench-view-readiness is-${option.readiness.toLowerCase().replaceAll(" ", "-")}`}>
                            {option.readiness}
                          </span>
                        </span>
                        {(!option.openable || option.id === "browser") && (
                          <span id={`workbench-view-${option.id}-description`} className="workbench-view-option-description">
                            {option.description}
                          </span>
                        )}
                      </button>
                    ))}
                  </details>
                )}
                {!hasStartTab && (
                  <button className="workbench-view-option" type="button" aria-label="Open New tab" onClick={openStartTab}>
                    <span className="workbench-view-option-topline"><span>New</span><span>Workspace</span></span>
                    <span className="workbench-view-option-description">Open the workspace start surface.</span>
                  </button>
                )}
                {filteredViewOptions.length === 0 && startResourceMatches.length === 0 && !looksLikeHttpUrl(startLocation.trim()) && (
                  <p className="workbench-view-no-results">No matching apps or files.</p>
                )}
              </div>
            </div>
          </details>
          {onToggleFullView && (
            <button
              className="workbench-window-btn"
              type="button"
              onClick={onToggleFullView}
              title={isFullView ? "Restore side pane width" : "Expand to full view"}
            >
              <ExpandIcon />
            </button>
          )}
          <button
            className="workbench-window-btn"
            type="button"
            onClick={onClose}
            title="Close side pane"
            aria-label="Close side panel"
          >
            <SidePaneCloseIcon />
          </button>
        </div>
      </header>

      {/* Side-panel content. Empty is Start; selecting a view never starts its provider. */}
      <div
        id="workbench-panel-content"
        className="workbench-panel-content"
        role="tabpanel"
        aria-labelledby={`workbench-tab-${activeTabId}`}
      >
      {newTabActive ? (
        <section className="workbench-start-view" aria-label="New workspace surface">
          <div className="workbench-start-content">
            <form className="workbench-start-search" onSubmit={openStartLocation}>
              <SearchIcon />
              <input
                type="search"
                placeholder="Search files or enter a URL"
                aria-label="Search Workspace files or enter a URL"
                value={startLocation}
                onChange={event => {
                  setStartLocation(event.target.value);
                  setStartError(null);
                }}
              />
            </form>
            {startError && <p className="workbench-start-error" role="alert">{startError}</p>}
            {startResourceMatches.length > 0 && (
              <div className="workbench-start-results" aria-label="Matching Workspace files">
                {startResourceMatches.map(resource => (
                  <button key={`${resource.resourceId}:${resource.resourceRevisionId}`} type="button" onClick={() => openResource(resource)}>
                    <span>{resource.displayName}</span>
                    <span>Open file</span>
                  </button>
                ))}
              </div>
            )}
            {looksLikeHttpUrl(startLocation.trim()) && (
              <div className="workbench-start-results" aria-label="Website preview action">
                <button type="button" onClick={() => openStartLocationQuery(startLocation)}>
                  <span>Open website preview</span>
                  <span>Manual preview</span>
                </button>
              </div>
            )}
            <div className="workbench-start-section-heading"><span>New</span></div>
            <div className="workbench-start-grid" role="group" aria-label="New apps">
              {startAppOptions.map(option => (
                <button
                  key={option.id}
                  className="workbench-start-action"
                  type="button"
                  data-view={option.id}
                  disabled={!option.openable}
                  title={!option.openable ? option.description : undefined}
                  aria-label={option.openable ? `Open ${option.label}` : `${option.label} unavailable. ${option.startDescription ?? option.description}`}
                  onClick={() => openView(option.id)}
                >
                  <WorkbenchViewIcon view={option.id} />
                  <span className="workbench-start-action-label">{option.label}</span>
                  <span className="workbench-start-action-description">{option.startDescription ?? option.description}</span>
                  <span className={`workbench-start-action-status ${option.openable ? "is-available" : "is-unavailable"}`}>
                    {option.openable ? "Available" : "Unavailable"}
                  </span>
                </button>
              ))}
            </div>
          </div>
        </section>
      ) : activeView === "files" ? (
        <section className="workbench-tab-content workbench-files-view" aria-label="Workspace Files">
          <div className="workbench-file-tree">
            <div className="file-search-bar">
              <input
                type="search"
                placeholder="Filter Workspace files..."
                value={fileFilter}
                onChange={event => setFileFilter(event.target.value)}
                className="file-search-input"
                aria-label="Filter Workspace files"
                ref={fileHeadingRef}
              />
            </div>
            <div className="resource-list-container">
              {resourceListFailed && <div className="workbench-warning">
                <p role="status">Could not load Workspace files.</p>
                <button type="button" disabled={resourceBusy} onClick={onRefreshResources}>Retry loading files</button>
              </div>}
              {filteredResources.length === 0 ? (
                !resourceListFailed && !resourceBusy && <div className="resource-empty-state">
                  <p>{resources.length === 0 ? "No files are available in this Workspace." : "No matching files found."}</p>
                </div>
              ) : (
                <div className="resource-items-grid">
                  {filteredResources.map(resource => {
                    const ext = getFileExtension(resource.displayName);
                    return (
                      <button
                        key={`${resource.resourceId}:${resource.resourceRevisionId}`}
                        type="button"
                        className="resource-item-card"
                        onClick={() => openResource(resource)}
                        aria-label={`Open ${resource.displayName}`}
                      >
                        <span className={`file-badge ${getFileBadgeClass(ext)}`}>.{ext || "file"}</span>
                        <span className="resource-name" title={resource.displayName}>{resource.displayName}</span>
                        <span className="resource-meta-arrow" aria-hidden="true">→</span>
                      </button>
                    );
                  })}
                </div>
              )}
              {resourceNextCursor && (
                <button className="workbench-load-more-btn" type="button" disabled={resourcePageBusy || resourceBusy} onClick={onLoadMoreResources}>
                  {resourcePageBusy ? "Loading..." : "Load More"}
                </button>
              )}
            </div>
          </div>
          <p className="workbench-files-boundary">These are imported Workspace Resources, not a live filesystem browser.</p>
        </section>
      ) : activeResource ? (
        <section className="workbench-tab-content workbench-files-view" aria-label={`Resource ${activeResource.displayName}`}>
          {hasExactPreview ? (
            <div className="workbench-code-viewer">
              <div className="code-viewer-toolbar">
                <div className="code-viewer-info">
                  <span className={`file-badge ${getFileBadgeClass(getFileExtension(activeResource.displayName))}`}>
                    .{getFileExtension(activeResource.displayName) || "txt"}
                  </span>
                  <span className="code-viewer-filename" ref={previewHeadingRef} tabIndex={-1}>
                    {activeResource.displayName}
                  </span>
                </div>
                <div className="code-viewer-actions">
                  <button className="workbench-tiny-btn" type="button" disabled={preview === null || previewError !== null} onClick={handleCopyPreview}>
                    {copiedPreview ? "Copied!" : "Copy"}
                  </button>
                  <button className="workbench-tiny-btn" type="button" onClick={onOpenLibrary}>Library ↗</button>
                </div>
              </div>
              {previewError ? (
                <div className="workbench-error-state" role="alert">{previewError}</div>
              ) : preview === null ? (
                <div className="workbench-resource-loading" role="status">Opening this exact Resource revision…</div>
              ) : preview.length === 0 ? (
                <div className="workbench-resource-empty">This Resource revision is empty.</div>
              ) : (
                <div className="code-viewer-editor">
                  <div className="code-gutter" aria-hidden="true">
                    {preview.split("\n").map((_, index) => <span key={index} className="line-num">{index + 1}</span>)}
                  </div>
                  <pre className="code-pre"><code>{preview}</code></pre>
                </div>
              )}
            </div>
          ) : (
            <div className="workbench-resource-loading" role="status">Reopen this Resource to load its exact revision.</div>
          )}
        </section>
      ) : activeView === "terminal" ? (
        <TerminalPane platform={typeof navigator === "undefined" ? "unknown" : navigator.platform} />
      ) : activeView === "activity" ? (
        <ActivityPane />
      ) : activeView === "computer" ? (
        <section className="workbench-tab-content workbench-computer-view" aria-label="Computer view">
          <ComputerStatusNotice />
        </section>
      ) : activeView === "canvas" ? (
        <section className="workbench-tab-content workbench-canvas-view" aria-label="Canvas">
          <UnavailableNotice
            title="Canvas is unavailable in the side panel"
            detail="No Artifact-backed editor route is served here yet. Existing Artifact and Library paths remain under their owning screens."
            blockers={["an exact ArtifactVersion-bound editor route", "durable authoring and export receipts"]}
          />
        </section>
      ) : activeView === "browser" ? (
        <section className="workbench-tab-content workbench-browser-view" aria-label="Embedded page preview">
          <div className="browser-chrome-bar">
            <form className="browser-url-form" onSubmit={handleNavigateBrowser}>
              <span className="browser-ssl-badge" title="Embedded page preview, not an isolated browser runtime">🌐</span>
              <input
                type="text"
                className="browser-url-input"
                value={browserInputUrl}
                onChange={e => setBrowserInputUrl(e.target.value)}
                placeholder="Enter a URL to preview..."
              />
              <button className="browser-go-btn" type="submit">Go</button>
            </form>

            <div className="browser-device-toggles">
              <button
                type="button"
                className={`device-btn ${browserDevice === "desktop" ? "active" : ""}`}
                onClick={() => setBrowserDevice("desktop")}
                title="Desktop 100%"
              >
                100%
              </button>
              <button
                type="button"
                className={`device-btn ${browserDevice === "tablet" ? "active" : ""}`}
                onClick={() => setBrowserDevice("tablet")}
                title="Tablet (768px)"
              >
                768
              </button>
              <button
                type="button"
                className={`device-btn ${browserDevice === "mobile" ? "active" : ""}`}
                onClick={() => setBrowserDevice("mobile")}
                title="Mobile (375px)"
              >
                375
              </button>
            </div>
          </div>

          <div className={`browser-viewport-wrapper device-${browserDevice}`}>
            {!browserUrl ? (
              <div className="browser-intro-card">
                <h3>Embedded page preview</h3>
                <p>
                  This pane embeds a page in the application renderer. It is not an isolated
                  browser runtime, and no agent browses through it.
                </p>
                <p>Enter a URL above to preview a page. Sites that refuse embedding will not load.</p>
              </div>
            ) : iframeError ? (
              <div className="browser-error-card">
                <h3>Page could not be previewed inline</h3>
                <p>This URL rejected iframe embedding (X-Frame-Options or CSP).</p>
                <button
                  className="primary-button"
                  type="button"
                  onClick={() => window.open(browserUrl, "_blank")}
                >
                  Open in External Browser
                </button>
              </div>
            ) : (
              <iframe
                ref={iframeRef}
                src={browserUrl}
                title="Embedded page preview"
                className="browser-live-frame"
                sandbox="allow-scripts allow-forms allow-popups"
                onError={() => setIframeError(true)}
              />
            )}
          </div>
        </section>
      ) : activeView === "diffs" ? (
        <ReviewPane />
      ) : (
        <section className="workbench-tab-content" aria-label="View unavailable">
          <UnavailableNotice title="This view is unavailable" detail="This object is no longer available in the current Workspace." blockers={["reopen an authorized object from this Workspace"]} />
        </section>
      )}
      </div>
    </aside>
  );
}
