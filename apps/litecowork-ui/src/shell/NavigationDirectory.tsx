import { useRef, useState } from "react";
import { MORE_HUBS, NAVIGATION_ROUTES, TRANSITIONAL_MORE_PAGES, type NavigationHubId, type Page } from "./navigation-registry";
import "./navigation.css";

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
  onOpenChange: (open: boolean) => void;
  onNavigate: (page: Page) => void;
  onAgentSettings: () => void;
  onTogglePin: (hub: NavigationHubId) => void;
}) {
  const [expandedHubIds, setExpandedHubIds] = useState<NavigationHubId[]>([]);
  const routeLabel = NAVIGATION_ROUTES.find(route => route.page === props.page)?.label ?? props.page;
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
          {hub.pages.map(page => {
            const label = NAVIGATION_ROUTES.find(route => route.page === page)?.label ?? page;
            return (
              <button key={page} type="button" className={`sidebar-nav-btn ${props.page === page ? "selected" : ""}`} aria-current={props.page === page ? "page" : undefined} onClick={() => props.onNavigate(page)}>
                <span className="sidebar-nav-icon" aria-hidden="true">•</span>
                <span className="sidebar-nav-text">{label}</span>
              </button>
            );
          })}
          {hub.id === "customize" && (
            <>
              <button type="button" className="sidebar-nav-btn" onClick={props.onAgentSettings}>
                <span className="sidebar-nav-icon" aria-hidden="true">⚙</span>
                <span className="sidebar-nav-text">Agent settings</span>
              </button>
              <p className="sidebar-unavailable-note">Connections &amp; tools are not available yet.</p>
            </>
          )}
          <button type="button" className="sidebar-pin-action" aria-label={`${props.pinned.includes(hub.id) ? "Unpin" : "Pin"} ${hub.label}`} aria-pressed={props.pinned.includes(hub.id)} disabled={!props.pinned.includes(hub.id) && props.pinned.length >= 2} title={!props.pinned.includes(hub.id) && props.pinned.length >= 2 ? "Unpin a group before pinning another" : undefined} onClick={() => props.onTogglePin(hub.id)}>
            {props.pinned.includes(hub.id) ? "Unpin from sidebar" : "Pin to sidebar"}
          </button>
        </div>
      </details>
    );
  };

  return (
    <div className="sidebar-more-directory">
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
            {TRANSITIONAL_MORE_PAGES.map(page => {
              const label = NAVIGATION_ROUTES.find(route => route.page === page)?.label ?? page;
              return <button key={page} type="button" className={`sidebar-nav-btn ${props.page === page ? "selected" : ""}`} aria-current={props.page === page ? "page" : undefined} onClick={() => props.onNavigate(page)}><span className="sidebar-nav-icon" aria-hidden="true">•</span><span className="sidebar-nav-text">{label}</span></button>;
            })}
          </div>
        </div>
      </details>
    </div>
  );
}

