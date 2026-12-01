import { useEffect, useMemo, useState } from "react";
import { aggregateRecentStatus, filterRecentItems, mergeRecentItems, type RecentFilter, type RecentItem } from "./recents-model";
import type { RecentSourceKey, RecentSources } from "./use-recents";
import "./recents.css";

const FILTERS: ReadonlyArray<{ id: RecentFilter; label: string }> = [
  { id: "ALL", label: "All" },
  { id: "CHATS", label: "Chats" },
  { id: "TASKS", label: "Tasks" },
  { id: "GOALS", label: "Goals" },
  { id: "SAVED", label: "Saved" },
];

const FILTER_SOURCES: Record<RecentFilter, readonly RecentSourceKey[]> = {
  ALL: ["chats", "tasks", "goals", "artifacts"],
  CHATS: ["chats"],
  TASKS: ["tasks"],
  GOALS: ["goals"],
  SAVED: ["savedArtifacts"],
};

const SOURCE_LABELS: Record<RecentSourceKey, string> = {
  chats: "Chats",
  tasks: "Tasks",
  goals: "Goals",
  artifacts: "Artifacts",
  savedArtifacts: "Saved Artifacts",
};

function kindLabel(kind: RecentItem["kind"]): string {
  return kind === "CHAT" ? "Chat" : kind === "TASK" ? "Task" : kind === "GOAL" ? "Goal" : "Artifact";
}

function createdLabel(value: string): string {
  return new Intl.DateTimeFormat(undefined, { dateStyle: "medium" }).format(new Date(value));
}

function stateMessage(status: ReturnType<typeof aggregateRecentStatus>, filter: RecentFilter): string | null {
  if (status === "IDLE") return filter === "SAVED" ? "Checking saved Artifacts…" : "Loading this Workspace’s recent items…";
  if (status === "LOADING") return filter === "SAVED" ? "Loading saved Artifacts…" : "Loading this Workspace’s recent items…";
  if (status === "UNAVAILABLE") return "Start the local Runtime and select a Workspace to load recent items.";
  if (status === "FAILED") return "This owner source could not be loaded. Retry it below.";
  if (status === "EMPTY") return "No items were returned by the checked sources.";
  if (status === "PARTIAL") return "Some sources are unavailable or still loading. Results may be incomplete.";
  return null;
}

export function RecentItemRow({ item, opening, onOpen }: { item: RecentItem; opening: boolean; onOpen: (item: RecentItem) => void }) {
  return <li className="recents-row">
    <button className="recents-open-row" type="button" disabled={opening} onClick={() => onOpen(item)}>
      <span className="recents-kind" aria-hidden="true">{kindLabel(item.kind)}</span>
      <span className="recents-row-copy">
        <strong title={item.label}>{item.label}</strong>
        <small>{kindLabel(item.kind)}{item.status ? ` · ${item.status.replaceAll("_", " ").toLowerCase()}` : ""}{item.libraryStatus ? ` · ${item.libraryStatus.toLowerCase()}` : ""}</small>
      </span>
      <span className="recents-row-date"><span>Created</span><time dateTime={item.createdAt}>{createdLabel(item.createdAt)}</time></span>
      {opening && <span className="recents-opening" role="status">Checking…</span>}
    </button>
  </li>;
}

export function RecentPreviewSidebar({
  workspaceId,
  selected,
  workspaceSelected,
  runtimeReady,
  sources,
  openingKey,
  openMessage,
  onOpen,
  onViewAll,
  onRetry,
}: {
  workspaceId: string;
  selected: boolean;
  workspaceSelected: boolean;
  runtimeReady: boolean;
  sources: RecentSources;
  openingKey: string | null;
  openMessage: string | null;
  onOpen: (item: RecentItem) => void;
  onViewAll: () => void;
  onRetry: (key: RecentSourceKey) => void;
}) {
  const keys: RecentSourceKey[] = ["chats", "tasks", "goals", "artifacts"];
  const states = keys.map(key => sources[key]);
  const status = aggregateRecentStatus(states);
  const items = workspaceSelected && runtimeReady
    ? mergeRecentItems(states.flatMap(state => state.status === "READY" ? state.firstPageItems : []), workspaceId).slice(0, 10)
    : [];
  const partialMessage = "Some recent-work sources are unavailable or still loading. Available items are shown below.";
  return <section className="recents-sidebar" aria-label="Recents preview">
    <div className="recents-sidebar-heading">
      <button type="button" className="sidebar-section-label recents-view-all" aria-current={selected ? "page" : undefined} onClick={onViewAll}>Recents</button>
      {items.length > 0 && <button type="button" className="recents-view-all" onClick={onViewAll}>View all</button>}
    </div>
    {openMessage && <p className="recents-sidebar-note" role="status">{openMessage}</p>}
    {!workspaceSelected ? <p className="recents-sidebar-note" role="status">Select a Workspace to view recent work.</p>
      : !runtimeReady ? <p className="recents-sidebar-note" role="status">Start the local Runtime to load recent work.</p>
      : items.length === 0 && (status === "LOADING" || status === "IDLE") ? <p className="recents-sidebar-note" role="status">Loading recent work…</p>
      : items.length === 0 && status === "EMPTY" ? <p className="recents-sidebar-note" role="status">No recent work yet.</p>
      : items.length === 0 && status === "FAILED" ? <p className="recents-sidebar-note" role="alert">Recent work could not be loaded.</p>
      : status === "PARTIAL" ? <>
        <p className="recents-sidebar-note" role="status">{partialMessage}</p>
        {items.length === 0
          ? <p className="recents-sidebar-note" role="status">No available recent items yet. Retry an unavailable source below.</p>
          : <ul className="recents-sidebar-list" aria-live="polite">{items.map(item => <li key={`${item.kind}:${item.id}`}>
            <button type="button" className="recents-sidebar-item" title={item.label} disabled={openingKey === `${item.kind}:${item.id}`} onClick={() => onOpen(item)}>
              <span className="recents-sidebar-kind" aria-hidden="true">{kindLabel(item.kind).slice(0, 1)}</span>
              <span>{item.label}</span>
            </button>
          </li>)}</ul>}
      </>
      : <ul className="recents-sidebar-list" aria-live="polite">{items.map(item => <li key={`${item.kind}:${item.id}`}>
        <button type="button" className="recents-sidebar-item" title={item.label} disabled={openingKey === `${item.kind}:${item.id}`} onClick={() => onOpen(item)}>
          <span className="recents-sidebar-kind" aria-hidden="true">{kindLabel(item.kind).slice(0, 1)}</span>
          <span>{item.label}</span>
        </button>
      </li>)}</ul>}
    {workspaceSelected && runtimeReady && keys.filter(key => sources[key].status === "FAILED").map(key => <button key={key} className="recents-source-retry" type="button" onClick={() => onRetry(key)}>Retry {SOURCE_LABELS[key]}</button>)}
  </section>;
}

export function RecentsPage({
  workspaceId,
  runtimeReady,
  sources,
  openingKey,
  openMessage,
  onOpen,
  onRetry,
  onLoadMore,
  onEnsureSaved,
}: {
  workspaceId: string;
  runtimeReady: boolean;
  sources: RecentSources;
  openingKey: string | null;
  openMessage: string | null;
  onOpen: (item: RecentItem) => void;
  onRetry: (key: RecentSourceKey) => void;
  onLoadMore: (key: RecentSourceKey) => void;
  onEnsureSaved: () => void;
}) {
  const [filter, setFilter] = useState<RecentFilter>("ALL");
  useEffect(() => {
    if (filter === "SAVED" && workspaceId && runtimeReady) onEnsureSaved();
  }, [filter, onEnsureSaved, runtimeReady, workspaceId]);
  const activeKeys = FILTER_SOURCES[filter];
  const activeStates = activeKeys.map(key => sources[key]);
  const status = aggregateRecentStatus(activeStates);
  const items = useMemo(() => {
    const sourceRows = activeStates.filter(source => source.status === "READY").flatMap(source => source.items);
    return filterRecentItems(mergeRecentItems(sourceRows, workspaceId), filter);
  }, [activeStates, filter, workspaceId]);
  const message = stateMessage(status, filter);

  return <section className="page-content recents-page" aria-labelledby="recents-title">
    <header className="recents-page-header">
      <div className="eyebrow">WORKSPACE HISTORY</div>
      <h1 id="recents-title">Recents</h1>
      <p>Chats, Tasks, Goals and Artifacts from the selected Workspace.</p>
    </header>
    <div className="recents-filters" role="group" aria-label="Filter recent work">
      {FILTERS.map(option => <button key={option.id} type="button" aria-pressed={filter === option.id} className={filter === option.id ? "is-selected" : ""} onClick={() => setFilter(option.id)}>{option.label}</button>)}
    </div>
    {openMessage && <p className="recents-state" role="status">{openMessage}</p>}
    {filter === "SAVED" && <p className="recents-saved-note">Saved includes committed SAVED Artifacts. Saved Views are not available yet.</p>}
    {!workspaceId && <p className="recents-state" role="status">Select a Workspace to view recent work.</p>}
    {workspaceId && !runtimeReady && <p className="recents-state" role="status">Start the local Runtime to load recent work.</p>}
    {workspaceId && runtimeReady && message && status !== "PARTIAL" && status !== "EMPTY" && status !== "FAILED" && <p className="recents-state" role="status">{message}</p>}
    {workspaceId && runtimeReady && status === "EMPTY" && <p className="recents-state" role="status">{filter === "SAVED" ? "No saved Artifacts in this Workspace." : "No items in this filter."}</p>}
    {status === "PARTIAL" && <p className="recents-state" role="status">Some recent-work sources are unavailable or still loading. Available items are shown below.</p>}
    {status === "FAILED" && <p className="recents-state" role="alert">This source could not be loaded. Retry is available below.</p>}
    {status === "READY" && items.length === 0 && <p className="recents-state" role="status">No items in this filter.</p>}
    {items.length > 0 && <ul className="recents-list">{items.map(item => <RecentItemRow key={`${item.kind}:${item.id}`} item={item} opening={openingKey === `${item.kind}:${item.id}`} onOpen={onOpen} />)}</ul>}
    {workspaceId && runtimeReady && activeKeys.map(key => {
      const source = sources[key];
      const canRetry = source.status === "FAILED" || source.failure !== null;
      const canLoadMore = source.status === "READY" && source.nextCursor !== null;
      return <section className="recents-source-state" key={key} aria-label={`${SOURCE_LABELS[key]} source`}>
        {source.failure && <p className="recents-source-error" role="status">{SOURCE_LABELS[key]}: {source.failure}</p>}
        {canRetry && <button type="button" className="quiet-button" disabled={source.loadingMore || source.status === "LOADING"} onClick={() => onRetry(key)}>Retry {SOURCE_LABELS[key]}</button>}
        {canLoadMore && <button type="button" className="quiet-button" disabled={source.loadingMore} onClick={() => onLoadMore(key)}>{source.loadingMore ? `Loading ${SOURCE_LABELS[key]}…` : `Load more ${SOURCE_LABELS[key].toLowerCase()}`}</button>}
      </section>;
    })}
  </section>;
}
