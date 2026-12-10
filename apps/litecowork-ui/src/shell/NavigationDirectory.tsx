import { useRef, useState } from "react";
import { MORE_HUBS, NAVIGATION_ROUTES, TRANSITIONAL_MORE_PAGES, type NavigationHubId, type Page } from "./navigation-registry";
import "./navigation.css";

export const PINNED_NAV_ITEMS_STORAGE_KEY = "litecowork.ui.pinnedNavItems";

const PINNABLE_SECONDARY_PAGES: ReadonlySet<Page> = new Set([
  ...MORE_HUBS.flatMap(hub => hub.pages),
  ...TRANSITIONAL_MORE_PAGES,
]);

const DESTINATION_DESCRIPTIONS: Readonly<Partial<Record<Page, string>>> = {
  Automations: "Scheduled triggers & flows",
  Routines: "Recurring checklists & runs",
  Coworkers: "Roles & worker profiles",
  Discover: "Connections, tools & skills",
  Library: "Files & workspace docs",
  Dashboard: "Live workspace overview",
  Goals: "Tracked team objectives",
  Ideas: "Saved prompts & sparks",
  Work: "Active tasks & runs",
};

export function loadPinnedNavItems(storage?: Pick<Storage, "getItem"> | null): Page[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(PINNED_NAV_ITEMS_STORAGE_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const unique: Page[] = [];
    for (const item of parsed) {
      if (typeof item === "string" && PINNABLE_SECONDARY_PAGES.has(item as Page) && !unique.includes(item as Page)) {
        unique.push(item as Page);
      }
    }
    return unique;
  } catch {
    return [];
  }
}

export function savePinnedNavItems(items: readonly Page[], storage?: Pick<Storage, "setItem"> | null): boolean {
  if (!storage) return false;
  try {
    storage.setItem(PINNED_NAV_ITEMS_STORAGE_KEY, JSON.stringify(items));
    return true;
  } catch {
    return false;
  }
}

export function togglePinnedNavItem(current: readonly Page[], page: Page): Page[] {
  if (!PINNABLE_SECONDARY_PAGES.has(page)) return [...current];
  return current.includes(page)
    ? current.filter(item => item !== page)
    : [...current, page];
}

function MoreDestinationIcon({ page }: { page: Page | "AgentSettings" }) {
  switch (page) {
    case "Automations":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="9" />
          <polyline points="12 7 12 12 15.5 14" />
        </svg>
      );
    case "Routines":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <polyline points="23 4 23 10 17 10" />
          <polyline points="1 20 1 14 7 14" />
          <path d="M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15" />
        </svg>
      );
    case "Coworkers":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2" />
          <circle cx="9" cy="7" r="4" />
          <path d="M23 21v-2a4 4 0 0 0-3-3.87" />
          <path d="M16 3.13a4 4 0 0 1 0 7.75" />
        </svg>
      );
    case "Discover":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2" />
        </svg>
      );
    case "Library":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" />
          <path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z" />
        </svg>
      );
    case "Dashboard":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <rect x="3" y="3" width="7" height="9" rx="1" />
          <rect x="14" y="3" width="7" height="5" rx="1" />
          <rect x="14" y="12" width="7" height="9" rx="1" />
          <rect x="3" y="16" width="7" height="5" rx="1" />
        </svg>
      );
    case "Goals":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="9" />
          <circle cx="12" cy="12" r="5" />
          <circle cx="12" cy="12" r="1.5" />
        </svg>
      );
    case "Ideas":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <path d="M9 18h6" />
          <path d="M10 22h4" />
          <path d="M15.09 14c.18-.98.65-1.74 1.41-2.5A4.65 4.65 0 0 0 18 8 6 6 0 0 0 6 8c0 1 .23 2.23 1.5 3.5A4.61 4.61 0 0 1 8.91 14" />
        </svg>
      );
    case "Work":
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <polyline points="9 11 12 14 22 4" />
          <path d="M21 12v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11" />
        </svg>
      );
    case "AgentSettings":
    default:
      return (
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
        </svg>
      );
  }
}

export function NewActionMenu(props: {
  selected: Page;
  disabled?: boolean;
  shortcut?: string;
  onNewChat: () => void;
  onNewTask: () => void;
}) {
  const menuRef = useRef<HTMLDetailsElement>(null);
  return (
    <div className="sidebar-new-actions" role="group" aria-label="Create or open work">
      <button
        className="sidebar-new-chat-pill"
        type="button"
        aria-label="New Chat"
        aria-current={props.selected === "Conversations" ? "page" : undefined}
        disabled={props.disabled}
        onClick={() => {
          props.onNewChat();
          if (menuRef.current) menuRef.current.open = false;
        }}
      >
        <span className="sidebar-plus-glyph" aria-hidden="true">+</span>
        <span>New Chat</span>
        {props.shortcut && <span className="sidebar-chat-shortcut">{props.shortcut}</span>}
      </button>
      <details className="sidebar-new-menu" ref={menuRef}>
        <summary aria-label="More new actions" title="More new actions">⌄</summary>
        <div className="sidebar-new-menu-items" role="group" aria-label="New actions">
          <button type="button" disabled={props.disabled} aria-current={props.selected === "Home" ? "page" : undefined} onClick={() => { props.onNewTask(); if (menuRef.current) menuRef.current.open = false; }} aria-label="New Task">
            <span aria-hidden="true">＋</span> New Task
          </button>
        </div>
      </details>
    </div>
  );
}

export function MoreNavigation(props: {
  page: Page;
  open: boolean;
  pinned: readonly NavigationHubId[];
  pinnedItems?: readonly Page[];
  onOpenChange: (open: boolean) => void;
  onNavigate: (page: Page) => void;
  onAgentSettings: () => void;
  onTogglePin: (hub: NavigationHubId) => void;
  onTogglePinItem?: (page: Page) => void;
}) {
  const [expandedHubIds, setExpandedHubIds] = useState<NavigationHubId[]>([]);
  const pinnedItems = props.pinnedItems ?? [];
  const routeLabel = NAVIGATION_ROUTES.find(route => route.page === props.page)?.label ?? props.page;

  const renderDestinationCard = (page: Page) => {
    const label = NAVIGATION_ROUTES.find(route => route.page === page)?.label ?? page;
    const description = DESTINATION_DESCRIPTIONS[page] ?? "Workspace destination";
    const isActive = props.page === page;
    const isItemPinned = pinnedItems.includes(page);
    return (
      <div key={page} className={`more-nav-card${isActive ? " is-active" : ""}`}>
        <button
          type="button"
          className={`sidebar-nav-btn more-nav-card-trigger ${props.page === page ? "selected" : ""}`}
          aria-current={props.page === page ? "page" : undefined}
          onClick={() => props.onNavigate(page)}
        >
          <span className="more-nav-card-icon" aria-hidden="true">
            <MoreDestinationIcon page={page} />
          </span>
          <span className="more-nav-card-body">
            <span className="more-nav-card-title-row">
              <span className="sidebar-nav-text more-nav-card-title">{label}</span>
              {isActive && <span className="more-nav-active-badge">Active</span>}
            </span>
            <span className="more-nav-card-desc">{description}</span>
          </span>
        </button>
        {props.onTogglePinItem && (
          <button
            type="button"
            className={`more-nav-pin-btn${isItemPinned ? " is-pinned" : ""}`}
            aria-pressed={isItemPinned}
            aria-label={`${isItemPinned ? "Unpin" : "Pin"} ${label} destination`}
            onClick={() => props.onTogglePinItem?.(page)}
          >
            {isItemPinned ? "Pinned" : "Pin"}
          </button>
        )}
      </div>
    );
  };

  const renderHub = (hubId: NavigationHubId, pinnedShortcut = false) => {
    const hub = MORE_HUBS.find(item => item.id === hubId);
    if (!hub) return null;
    const active = hub.pages.includes(props.page);
    return (
      <details
        className="sidebar-more-hub"
        key={`${pinnedShortcut ? "pinned-" : ""}${hub.id}`}
        open={active || expandedHubIds.includes(hub.id)}
        onToggle={event => setExpandedHubIds(current => event.currentTarget.open
          ? current.includes(hub.id) ? current : [...current, hub.id]
          : current.filter(id => id !== hub.id))}
      >
        <summary aria-label={`${hub.label}${active ? `, current: ${routeLabel}` : ""}`}>
          <span>{hub.label}</span>
          {pinnedShortcut && <span className="sidebar-pin-indicator" aria-hidden="true">Pinned</span>}
        </summary>
        <div className="sidebar-more-hub-pages" role="group" aria-label={`${hub.label} destinations`}>
          <div className="more-nav-grid">
            {hub.pages.map(page => renderDestinationCard(page))}
            {hub.id === "customize" && (
              <div className="more-nav-card">
                <button
                  type="button"
                  className="sidebar-nav-btn more-nav-card-trigger"
                  onClick={props.onAgentSettings}
                >
                  <span className="more-nav-card-icon" aria-hidden="true">
                    <MoreDestinationIcon page="AgentSettings" />
                  </span>
                  <span className="more-nav-card-body">
                    <span className="more-nav-card-title-row">
                      <span className="sidebar-nav-text more-nav-card-title">Agent settings</span>
                    </span>
                    <span className="more-nav-card-desc">Harnesses, models &amp; defaults</span>
                  </span>
                </button>
              </div>
            )}
          </div>
          {hub.id === "customize" && (
            <p className="sidebar-live-note">
              Explore Discover for connections, tools, and skills, or open Agent settings to configure harnesses.
            </p>
          )}
          <button
            type="button"
            className="sidebar-pin-action"
            aria-label={`${props.pinned.includes(hub.id) ? "Unpin" : "Pin"} ${hub.label}`}
            aria-pressed={props.pinned.includes(hub.id)}
            disabled={!props.pinned.includes(hub.id) && props.pinned.length >= 2}
            title={!props.pinned.includes(hub.id) && props.pinned.length >= 2 ? "Unpin a group before pinning another" : undefined}
            onClick={() => props.onTogglePin(hub.id)}
          >
            {props.pinned.includes(hub.id) ? "Unpin from sidebar" : "Pin to sidebar"}
          </button>
        </div>
      </details>
    );
  };

  return (
    <div className="sidebar-more-directory">
      {pinnedItems.length > 0 && (
        <div className="sidebar-pinned-items" role="group" aria-label="Pinned destinations">
          <div className="sidebar-directory-caption">Pinned shortcuts</div>
          {pinnedItems.map(page => {
            const label = NAVIGATION_ROUTES.find(route => route.page === page)?.label ?? page;
            return (
              <div key={page} className="sidebar-pinned-item-row">
                <button
                  type="button"
                  className={`sidebar-nav-btn ${props.page === page ? "selected" : ""}`}
                  aria-current={props.page === page ? "page" : undefined}
                  onClick={() => props.onNavigate(page)}
                >
                  <span className="sidebar-nav-icon" aria-hidden="true">
                    <MoreDestinationIcon page={page} />
                  </span>
                  <span className="sidebar-nav-text">{label}</span>
                </button>
                {props.onTogglePinItem && (
                  <button
                    type="button"
                    className="sidebar-pinned-item-unpin"
                    aria-label={`Unpin ${label} destination`}
                    title={`Unpin ${label}`}
                    onClick={() => props.onTogglePinItem?.(page)}
                  >
                    ×
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
      {props.pinned.length > 0 && (
        <div className="sidebar-pinned-groups" role="group" aria-label="Pinned groups">
          <div className="sidebar-directory-caption">Pinned</div>
          {props.pinned.map(hub => renderHub(hub, true))}
        </div>
      )}
      <details className="sidebar-more" open={props.open} onToggle={event => props.onOpenChange(event.currentTarget.open)}>
        <summary className="sidebar-more-summary">
          More{props.page === "Work" || MORE_HUBS.some(hub => hub.pages.includes(props.page)) ? ` · ${routeLabel}` : ""}
        </summary>
        <div className="sidebar-more-groups">
          {MORE_HUBS.map(hub => renderHub(hub.id))}
          <div className="sidebar-transitional-pages" aria-label="Other destinations">
            <div className="sidebar-directory-caption">Other destinations</div>
            <div className="more-nav-grid">
              {TRANSITIONAL_MORE_PAGES.map(page => renderDestinationCard(page))}
            </div>
          </div>
        </div>
      </details>
    </div>
  );
}
