import type { RefObject } from "react";
import type { ConversationNavigationIntent, RuntimeStatus, WorkspaceView } from "../app-view-types";
import { RecentPreviewSidebar } from "../recents/RecentsPage";
import type { RecentItem } from "../recents/recents-model";
import type { RecentSourceKey } from "../recents/use-recents";
import { MoreNavigation, NewActionMenu } from "./NavigationDirectory";
import type { NavigationHubId, Page } from "./navigation-registry";
import { shortcutKeys } from "./shortcut-registry.ts";

type RecentSources = Parameters<typeof RecentPreviewSidebar>[0]["sources"];

export type AppSidebarProps = {
  navigationOpen: boolean;
  sidebarCollapsed: boolean;
  navigationDrawerRef: RefObject<HTMLElement | null>;
  searchPaletteTriggerRef: RefObject<HTMLButtonElement | null>;
  navigationTriggerRef: RefObject<HTMLButtonElement | null>;
  inert: boolean;
  page: Page;
  workspaces: WorkspaceView[];
  selectedWorkspaceId: string;
  taskSaving: boolean;
  runtime: RuntimeStatus | null;
  recentSources: RecentSources;
  openingRecentKey: string | null;
  recentOpenMessage: string | null;
  needsYouOpenCount: number;
  needsYouOpenHasMore: boolean;
  sidebarMoreOpen: boolean;
  pinnedMoreGroups: NavigationHubId[];
  pinnedNavItems: Page[];
  navigationNotice: string | null;
  openSearchPalette: () => void;
  closeNavigation: (restoreFocus?: boolean) => void;
  toggleSidebarCollapsed: () => void;
  selectWorkspace: (workspaceId: string) => void;
  selectConversation: (conversationId: string | null) => void;
  requestConversationNavigation: (intent: ConversationNavigationIntent, focusTarget?: HTMLElement | null) => boolean;
  requestPageNavigation: (destination: Page, focusTarget?: HTMLElement | null) => boolean;
  navigationGuardFocusTarget: () => HTMLElement | null;
  clearOpenedTask: () => void;
  openRecentItem: (item: RecentItem) => Promise<void> | void;
  retryRecents: (source: RecentSourceKey) => void;
  setSidebarMoreOpen: (open: boolean) => void;
  openAgentSettings: () => void;
  toggleNavigationHubPin: (hub: NavigationHubId) => void;
  togglePinnedNavDestination: (destination: Page) => void;
};

export function AppSidebar({
  navigationOpen,
  sidebarCollapsed,
  navigationDrawerRef,
  searchPaletteTriggerRef,
  navigationTriggerRef,
  inert,
  page,
  workspaces,
  selectedWorkspaceId,
  taskSaving,
  runtime,
  recentSources,
  openingRecentKey,
  recentOpenMessage,
  needsYouOpenCount,
  needsYouOpenHasMore,
  sidebarMoreOpen,
  pinnedMoreGroups,
  pinnedNavItems,
  navigationNotice,
  openSearchPalette,
  closeNavigation,
  toggleSidebarCollapsed,
  selectWorkspace,
  selectConversation,
  requestConversationNavigation,
  requestPageNavigation,
  navigationGuardFocusTarget,
  clearOpenedTask,
  openRecentItem,
  retryRecents,
  setSidebarMoreOpen,
  openAgentSettings,
  toggleNavigationHubPin,
  togglePinnedNavDestination,
}: AppSidebarProps) {
  return (
    <aside
      id="main-navigation"
      ref={navigationDrawerRef}
      className={`sidebar ${navigationOpen ? "is-open" : ""} ${sidebarCollapsed && !navigationOpen ? "is-collapsed" : ""}`}
      aria-label="Main navigation"
      role={navigationOpen ? "dialog" : undefined}
      aria-modal={navigationOpen ? true : undefined}
      inert={inert}
    >
      <div className="sidebar-top-bar">
        <div className="sidebar-brand-wrap" title="LiteCowork Workspace">
          <span className="sidebar-brand-icon" aria-hidden="true">◩</span>
          <span className="sidebar-brand-name">LiteCowork</span>
        </div>
        <div className="sidebar-top-nav-group">
          <button
            ref={searchPaletteTriggerRef}
            className="sidebar-icon-btn sidebar-search-trigger"
            type="button"
            aria-label="Quick search"
            title="Quick search (Ctrl+Shift+K)"
            onClick={openSearchPalette}
          >
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <circle cx="11" cy="11" r="8" />
              <line x1="21" y1="21" x2="16.65" y2="16.65" />
            </svg>
          </button>
          <button
            className="sidebar-icon-btn sidebar-close sidebar-collapse-toggle"
            type="button"
            aria-label={navigationOpen ? "Close navigation" : sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
            aria-expanded={navigationOpen ? true : !sidebarCollapsed}
            title={navigationOpen ? "Close navigation" : sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
            onClick={() => {
              if (navigationOpen) closeNavigation();
              else toggleSidebarCollapsed();
            }}
          >
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
              <rect x="3" y="3" width="18" height="18" rx="2" />
              <path d="M9 3v18" />
            </svg>
          </button>
        </div>
      </div>

      {/* 1. Workspace Switcher: Clear dropdown/selector for current local workspace roots */}
      <div className="sidebar-workspace-switcher">
        <span className="sidebar-workspace-folder-icon" aria-hidden="true">📂</span>
        <select
          className="sidebar-workspace-select"
          aria-label="Current Workspace Root"
          value={selectedWorkspaceId}
          disabled={taskSaving}
          onChange={(event) => {
            selectWorkspace(event.target.value);
            selectConversation(null);
          }}
        >
          {workspaces.map((ws) => (
            <option key={ws.workspaceId} value={ws.workspaceId}>
              {ws.name}
            </option>
          ))}
        </select>
        <span className="sidebar-workspace-chevron" aria-hidden="true">⌄</span>
      </div>

      {/* New Chat stays the default; Task creation remains an explicit separate action. */}
      <div className="sidebar-primary-action">
        <NewActionMenu
          selected={page}
          disabled={taskSaving}
          shortcut={shortcutKeys("new-chat")}
          onNewChat={() => {
            const focusTarget = navigationOpen && window.innerWidth <= 900 ? navigationTriggerRef.current : null;
            const navigated = requestConversationNavigation({ kind: "NEW_CHAT" }, focusTarget);
            if (navigationOpen) closeNavigation(navigated);
          }}
          onNewTask={() => {
            const navigated = requestPageNavigation("Home", navigationGuardFocusTarget());
            if (navigated) clearOpenedTask();
            if (navigationOpen) closeNavigation(navigated);
          }}
        />
      </div>

      {/* One owner-backed mixed preview replaces the duplicate chat-only sidebar list. */}
      <RecentPreviewSidebar
        workspaceId={selectedWorkspaceId}
        selected={page === "Recents"}
        workspaceSelected={Boolean(selectedWorkspaceId)}
        runtimeReady={runtime?.operatorReady === true}
        sources={recentSources}
        openingKey={openingRecentKey}
        openMessage={recentOpenMessage}
        onOpen={item => void openRecentItem(item)}
        onViewAll={() => {
          const navigated = requestPageNavigation("Recents", navigationGuardFocusTarget());
          if (navigationOpen) closeNavigation(navigated);
        }}
        onRetry={retryRecents}
      />

      {/* 4. Core Objects Nav (Clean & Uncluttered) */}
      <nav className="sidebar-nav-list" aria-label="Workspace Navigation">
        <button
          className={`sidebar-nav-btn ${page === "Projects" ? "selected" : ""}`}
          type="button"
          title="Projects"
          aria-current={page === "Projects" ? "page" : undefined}
          onClick={() => {
            const navigated = requestPageNavigation("Projects", navigationGuardFocusTarget());
            if (navigationOpen) closeNavigation(navigated);
          }}
        >
          <span className="sidebar-nav-icon" aria-hidden="true">▦</span>
          <span className="sidebar-nav-text">Projects</span>
        </button>

        {/* Needs You: pending user approvals, credential prompts, and blockers */}
        <button
          className={`sidebar-nav-btn ${page === "Needs You" || page === "Notifications" ? "selected" : ""}`}
          type="button"
          title="Needs You"
          aria-current={page === "Needs You" || page === "Notifications" ? "page" : undefined}
          onClick={() => {
            const navigated = requestPageNavigation("Needs You", navigationGuardFocusTarget());
            if (navigationOpen) closeNavigation(navigated);
          }}
        >
          <span className="sidebar-nav-icon" aria-hidden="true">◇</span>
          <span className="sidebar-nav-text">Needs You</span>
          {needsYouOpenCount > 0 && (
            <span
              className="sidebar-needs-you-badge"
              aria-label={`${needsYouOpenCount}${needsYouOpenHasMore ? " or more" : ""} open items`}
            >
              {needsYouOpenCount}{needsYouOpenHasMore ? "+" : ""}
            </span>
          )}
        </button>

        <MoreNavigation
          page={page}
          open={sidebarMoreOpen}
          pinned={pinnedMoreGroups}
          pinnedItems={pinnedNavItems}
          onOpenChange={setSidebarMoreOpen}
          onNavigate={destination => {
            const navigated = requestPageNavigation(destination, navigationGuardFocusTarget());
            if (navigated && destination === "Work") clearOpenedTask();
            if (navigated) setSidebarMoreOpen(true);
            if (navigationOpen) closeNavigation(navigated);
          }}
          onAgentSettings={openAgentSettings}
          onTogglePin={toggleNavigationHubPin}
          onTogglePinItem={togglePinnedNavDestination}
        />
      </nav>
      {navigationNotice && <p className="sidebar-navigation-notice" role="status">{navigationNotice}</p>}

      {/* 5. Settings: Local runtime, agent harnesses, diagnostics */}
      <div className="sidebar-bottom-bar">
        <button
          className={`sidebar-settings-btn ${page === "Settings" ? "selected" : ""}`}
          type="button"
          title="Settings"
          onClick={() => {
            const navigated = requestPageNavigation("Settings", navigationGuardFocusTarget());
            if (navigationOpen) closeNavigation(navigated);
          }}
        >
          <span className="sidebar-nav-icon" aria-hidden="true">⚙</span>
          <span className="sidebar-nav-text">Settings</span>
          <span
            className={`sidebar-runtime-indicator ${runtime?.state === "READY" ? "online" : runtime?.state === "DEGRADED" ? "warning" : ""}`}
            title={`Local Runtime: ${runtime?.state ?? "Checking"}`}
          />
        </button>
      </div>
    </aside>
  );
}
