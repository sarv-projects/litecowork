import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { RecentItem } from "../recents/recents-model";

export type SearchPaletteDestination =
  | "Projects"
  | "Needs You"
  | "Coworkers"
  | "Library"
  | "Automations"
  | "Discover"
  | "Settings";

export type SearchPaletteWorkspace = {
  workspaceId: string;
  name: string;
};

type SearchPaletteEntry = {
  id: string;
  group: "Conversation search" | "Recent conversation" | "Workspace" | "Destination";
  label: string;
  subtitle?: string;
  keywords: string;
  onSelect: () => void;
};

type ConversationSearchHit = {
  conversationId: string;
  workspaceId: string;
  title: string;
  snippet: string | null;
  createdAt: string;
  status: string;
};

function parseConversationSearchResponse(raw: unknown, expectedWorkspaceId: string): ConversationSearchHit[] {
  if (!raw || typeof raw !== "object") return [];
  const items = (raw as { items?: unknown }).items;
  if (!Array.isArray(items)) return [];
  const hits: ConversationSearchHit[] = [];
  for (const item of items) {
    if (!item || typeof item !== "object") continue;
    const conv = (item as { conversation?: unknown }).conversation;
    if (!conv || typeof conv !== "object") continue;
    const record = conv as Record<string, unknown>;
    const conversationId = typeof record.conversation_id === "string" ? record.conversation_id : "";
    const workspaceId = typeof record.workspace_id === "string" ? record.workspace_id : "";
    if (!conversationId || workspaceId !== expectedWorkspaceId) continue;
    const rawTitle = typeof record.title === "string" ? record.title.trim() : "";
    const snippetVal = (item as { snippet?: unknown }).snippet;
    const snippet = typeof snippetVal === "string" && snippetVal.trim().length > 0 ? snippetVal.trim() : null;
    const createdAt = typeof record.updated_at === "string"
      ? record.updated_at
      : (typeof record.created_at === "string" ? record.created_at : new Date().toISOString());
    const status = typeof record.status === "string" ? record.status : "ACTIVE";
    hits.push({
      conversationId,
      workspaceId,
      title: rawTitle || "Untitled conversation",
      snippet,
      createdAt,
      status,
    });
  }
  return hits;
}

export function SearchPalette({
  recentChats,
  workspaces,
  selectedWorkspaceId,
  needsYouOpenCount,
  needsYouOpenHasMore,
  onClose,
  onOpenRecentChat,
  onSelectWorkspace,
  onNavigatePage,
}: {
  recentChats: readonly RecentItem[];
  workspaces: readonly SearchPaletteWorkspace[];
  selectedWorkspaceId: string;
  needsYouOpenCount: number;
  needsYouOpenHasMore: boolean;
  onClose: (restoreFocus?: boolean) => void;
  onOpenRecentChat: (item: RecentItem) => void;
  onSelectWorkspace: (workspaceId: string) => void;
  onNavigatePage: (destination: SearchPaletteDestination) => void;
}) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [remoteHits, setRemoteHits] = useState<ConversationSearchHit[]>([]);
  const [searchingRemote, setSearchingRemote] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    const trimmed = query.trim();
    if (trimmed.length < 2 || !selectedWorkspaceId) {
      setRemoteHits([]);
      setSearchingRemote(false);
      return;
    }
    let cancelled = false;
    setSearchingRemote(true);
    const timer = window.setTimeout(() => {
      void invoke<unknown>("search_conversations", {
        workspaceId: selectedWorkspaceId,
        q: trimmed,
        limit: 10,
      })
        .then(raw => {
          if (cancelled) return;
          setRemoteHits(parseConversationSearchResponse(raw, selectedWorkspaceId));
        })
        .catch(() => {
          if (!cancelled) setRemoteHits([]);
        })
        .finally(() => {
          if (!cancelled) setSearchingRemote(false);
        });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [query, selectedWorkspaceId]);

  const entries = useMemo<SearchPaletteEntry[]>(() => {
    const destinations: SearchPaletteEntry[] = [
      { id: "dest:Projects", group: "Destination", label: "Projects", subtitle: "Browse Workspaces on this device", keywords: "projects workspaces", onSelect: () => onNavigatePage("Projects") },
      {
        id: "dest:Needs You",
        group: "Destination",
        label: "Needs You",
        subtitle: needsYouOpenCount > 0 ? `${needsYouOpenCount}${needsYouOpenHasMore ? "+" : ""} open items` : "Approvals and decisions inbox",
        keywords: "needs you approvals decisions inbox notifications",
        onSelect: () => onNavigatePage("Needs You"),
      },
      { id: "dest:Coworkers", group: "Destination", label: "Coworkers", subtitle: "Workspace assistants and settings", keywords: "coworkers assistants agents", onSelect: () => onNavigatePage("Coworkers") },
      { id: "dest:Library", group: "Destination", label: "Library", subtitle: "Saved files and committed Artifacts", keywords: "library files resources artifacts documents", onSelect: () => onNavigatePage("Library") },
      { id: "dest:Automations", group: "Destination", label: "Automations", subtitle: "Saved trigger definitions", keywords: "automations triggers schedules workflows", onSelect: () => onNavigatePage("Automations") },
      { id: "dest:Discover", group: "Destination", label: "Discover", subtitle: "Local skills and capability hosts", keywords: "discover skills capabilities connections", onSelect: () => onNavigatePage("Discover") },
      { id: "dest:Settings", group: "Destination", label: "Settings", subtitle: "Local Runtime, agents, and preferences", keywords: "settings runtime agents preferences", onSelect: () => onNavigatePage("Settings") },
    ];
    const chatEntries: SearchPaletteEntry[] = recentChats.map(item => ({
      id: `chat:${item.id}`,
      group: "Recent conversation",
      label: item.label,
      subtitle: "Open conversation",
      keywords: `recent conversation chat ${item.label}`,
      onSelect: () => onOpenRecentChat(item),
    }));
    const workspaceEntries: SearchPaletteEntry[] = workspaces.map(ws => ({
      id: `workspace:${ws.workspaceId}`,
      group: "Workspace",
      label: ws.name,
      subtitle: ws.workspaceId === selectedWorkspaceId ? "Current Workspace" : "Switch Workspace",
      keywords: `workspace project ${ws.name}`,
      onSelect: () => onSelectWorkspace(ws.workspaceId),
    }));
    return [...chatEntries, ...workspaceEntries, ...destinations];
  }, [needsYouOpenCount, needsYouOpenHasMore, onNavigatePage, onOpenRecentChat, onSelectWorkspace, recentChats, selectedWorkspaceId, workspaces]);

  const filtered = useMemo(() => {
    const normalized = query.trim().toLowerCase();
    if (!normalized) return entries;
    const tokens = normalized.split(/\s+/).filter(Boolean);
    const localMatches = entries.filter(entry => {
      const haystack = `${entry.label} ${entry.group} ${entry.subtitle ?? ""} ${entry.keywords}`.toLowerCase();
      return tokens.every(token => haystack.includes(token));
    });
    if (remoteHits.length === 0) return localMatches;
    const seenChatIds = new Set(
      localMatches
        .filter(entry => entry.id.startsWith("chat:"))
        .map(entry => entry.id.slice("chat:".length)),
    );
    const remoteEntries: SearchPaletteEntry[] = remoteHits
      .filter(hit => !seenChatIds.has(hit.conversationId))
      .map(hit => ({
        id: `search-chat:${hit.conversationId}`,
        group: "Conversation search",
        label: hit.title,
        subtitle: hit.snippet ?? "Matched in conversation messages",
        keywords: `${hit.title} ${hit.snippet ?? ""}`,
        onSelect: () =>
          onOpenRecentChat({
            kind: "CHAT",
            id: hit.conversationId,
            workspaceId: hit.workspaceId,
            label: hit.title,
            createdAt: hit.createdAt,
            status: hit.status,
          }),
      }));
    return [...remoteEntries, ...localMatches];
  }, [entries, onOpenRecentChat, query, remoteHits]);

  const clampedIndex = filtered.length === 0 ? -1 : Math.min(activeIndex, filtered.length - 1);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  useEffect(() => {
    if (clampedIndex >= 0) {
      itemRefs.current[clampedIndex]?.scrollIntoView?.({ block: "nearest" });
    }
  }, [clampedIndex]);

  const handleKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose(true);
      return;
    }
    if (event.key === "Tab") {
      event.preventDefault();
      inputRef.current?.focus();
      return;
    }
    if (filtered.length === 0) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex(current => (current + 1) % filtered.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex(current => (current - 1 + filtered.length) % filtered.length);
    } else if (event.key === "Home") {
      event.preventDefault();
      setActiveIndex(0);
    } else if (event.key === "End") {
      event.preventDefault();
      setActiveIndex(filtered.length - 1);
    } else if (event.key === "Enter" && clampedIndex >= 0) {
      event.preventDefault();
      filtered[clampedIndex]?.onSelect();
    }
  };

  return (
    <div
      className="search-palette-backdrop"
      onMouseDown={event => {
        if (event.target === event.currentTarget) onClose(true);
      }}
    >
      <div
        className="search-palette-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Quick search"
        onKeyDown={handleKeyDown}
      >
        <div className="search-palette-header">
          <span className="search-palette-icon" aria-hidden="true">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="11" cy="11" r="8" />
              <line x1="21" y1="21" x2="16.65" y2="16.65" />
            </svg>
          </span>
          <input
            ref={inputRef}
            type="search"
            className="search-palette-input"
            role="combobox"
            aria-label="Filter conversations, workspaces, and destinations"
            aria-expanded={filtered.length > 0}
            aria-controls={filtered.length > 0 ? "search-palette-list" : undefined}
            aria-activedescendant={clampedIndex >= 0 ? `search-palette-option-${clampedIndex}` : undefined}
            placeholder="Search conversations, Workspaces, or destinations…"
            value={query}
            onChange={event => setQuery(event.target.value)}
          />
          <kbd className="search-palette-kbd">Esc</kbd>
        </div>
        {filtered.length === 0 ? (
          <div className="search-palette-empty" role="status">
            {searchingRemote ? "Searching conversations…" : "No matching conversations, Workspaces, or destinations."}
          </div>
        ) : (
          <ul id="search-palette-list" className="search-palette-list" role="listbox" aria-label="Quick search results">
            {filtered.map((entry, index) => {
              const active = index === clampedIndex;
              return (
                <li key={entry.id} role="presentation">
                  <button
                    ref={element => { itemRefs.current[index] = element; }}
                    id={`search-palette-option-${index}`}
                    type="button"
                    role="option"
                    tabIndex={-1}
                    aria-selected={active}
                    className={`search-palette-item${active ? " is-active" : ""}`}
                    onMouseEnter={() => setActiveIndex(index)}
                    onClick={() => entry.onSelect()}
                  >
                    <span className="search-palette-item-main">
                      <span className="search-palette-item-label">{entry.label}</span>
                      {entry.subtitle && <span className="search-palette-item-subtitle">{entry.subtitle}</span>}
                    </span>
                    <span className="search-palette-item-group">{entry.group}</span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
        <div className="search-palette-footer">
          <span>↑↓ Navigate · Enter Open · Esc Close</span>
          <span>Ctrl+Shift+K</span>
        </div>
      </div>
    </div>
  );
}
