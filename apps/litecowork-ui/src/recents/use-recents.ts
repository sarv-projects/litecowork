import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ArtifactApi } from "../artifacts/artifact-api";
import { conversationRecentItems, goalRecentItems, artifactRecentItems, taskRecentItems, mergeRecentItems, recentNextCursor, type RecentItem, type RecentLoadStatus } from "./recents-model.ts";
import type { GoalApi } from "../goals/goal-api";

export type RecentSourceKey = "chats" | "tasks" | "goals" | "artifacts" | "savedArtifacts";
export type RecentSourceState = {
  status: RecentLoadStatus;
  items: RecentItem[];
  firstPageItems: RecentItem[];
  nextCursor: string | null;
  failure: string | null;
  loadingMore: boolean;
};
export type RecentSources = Record<RecentSourceKey, RecentSourceState>;
export type RecentSourcesSnapshot = {
  workspaceId: string;
  operatorReady: boolean;
  generation: number;
  value: RecentSources;
};

const INITIAL_SOURCES: RecentSourceKey[] = ["chats", "tasks", "goals", "artifacts"];
const EMPTY_STATE: RecentSourceState = { status: "IDLE", items: [], firstPageItems: [], nextCursor: null, failure: null, loadingMore: false };

function blankSources(status: RecentLoadStatus): RecentSources {
  const savedStatus = status === "LOADING" ? "IDLE" : status;
  return {
    chats: { ...EMPTY_STATE, status },
    tasks: { ...EMPTY_STATE, status },
    goals: { ...EMPTY_STATE, status },
    artifacts: { ...EMPTY_STATE, status },
    // Saved Artifacts are lazy-loaded only when the user selects Saved. Marking
    // them LOADING here would make ensureSavedArtifacts treat the untouched
    // source as an in-flight request forever.
    savedArtifacts: { ...EMPTY_STATE, status: savedStatus },
  };
}

export function recentSourcesForScope(snapshot: RecentSourcesSnapshot, workspaceId: string, operatorReady: boolean): RecentSources {
  if (snapshot.workspaceId === workspaceId && snapshot.operatorReady === operatorReady) return snapshot.value;
  return blankSources(workspaceId && operatorReady ? "LOADING" : "UNAVAILABLE");
}

function safeFailure(error: unknown): string {
  return error instanceof Error && error.message.trim() ? error.message : "This source could not be loaded.";
}

export function useRecents(workspaceId: string, operatorReady: boolean, goalApi: GoalApi, artifactApi: ArtifactApi) {
  const [snapshot, setSnapshot] = useState<RecentSourcesSnapshot>(() => ({
    workspaceId: "",
    operatorReady: false,
    generation: 0,
    value: blankSources("UNAVAILABLE"),
  }));
  const sources = recentSourcesForScope(snapshot, workspaceId, operatorReady);
  const sourcesRef = useRef(sources);
  sourcesRef.current = sources;
  const currentWorkspace = useRef(workspaceId);
  currentWorkspace.current = workspaceId;
  const generation = useRef(0);
  const requestGeneration = useRef<Record<RecentSourceKey, number>>({ chats: 0, tasks: 0, goals: 0, artifacts: 0, savedArtifacts: 0 });
  const busy = useRef(new Set<RecentSourceKey>());

  const loadSource = useCallback(async (key: RecentSourceKey, cursor: string | null, append: boolean, scopeGeneration = generation.current) => {
    if (!workspaceId || !operatorReady || busy.current.has(key)) return;
    const requestedWorkspace = workspaceId;
    const requestId = ++requestGeneration.current[key];
    busy.current.add(key);
    setSnapshot(current => {
      if (current.workspaceId !== workspaceId || current.operatorReady !== operatorReady || current.generation !== scopeGeneration) return current;
      const previous = current.value[key];
      const next = append
        ? { ...previous, failure: null, loadingMore: true }
        : { ...EMPTY_STATE, status: "LOADING" as const, loadingMore: false };
      return { ...current, value: { ...current.value, [key]: next } };
    });

    try {
      let items: RecentItem[];
      let nextCursor: string | null;
      if (key === "chats") {
        const page = await invoke<unknown>("list_conversations", { workspaceId: requestedWorkspace, cursor, limit: 10 });
        items = conversationRecentItems(page, requestedWorkspace);
        nextCursor = recentNextCursor(page, append ? cursor : null);
      } else if (key === "tasks") {
        const page = await invoke<unknown>("list_tasks", { workspaceId: requestedWorkspace, status: null, cursor, limit: 10 });
        items = taskRecentItems(page, requestedWorkspace);
        nextCursor = recentNextCursor(page, append ? cursor : null);
      } else if (key === "goals") {
        const page = await goalApi.list(cursor ?? undefined, undefined, 10);
        items = goalRecentItems(page, requestedWorkspace);
        nextCursor = recentNextCursor(page, append ? cursor : null);
      } else {
        const page = await artifactApi.list({ savedOnly: key === "savedArtifacts", cursor: cursor ?? undefined, limit: 10 });
        items = artifactRecentItems(page, requestedWorkspace).map(item => ({ ...item, artifactSource: key }));
        nextCursor = recentNextCursor(page, append ? cursor : null);
      }
      if (scopeGeneration !== generation.current || currentWorkspace.current !== requestedWorkspace
        || requestId !== requestGeneration.current[key]) return;
      setSnapshot(current => {
        if (current.workspaceId !== requestedWorkspace || currentWorkspace.current !== requestedWorkspace
          || scopeGeneration !== generation.current || current.generation !== scopeGeneration) return current;
        const existing = current.value[key];
        const combined = append ? mergeRecentItems([...existing.items, ...items], requestedWorkspace) : mergeRecentItems(items, requestedWorkspace);
        return {
          ...current,
          value: {
            ...current.value,
            [key]: { status: "READY", items: combined, firstPageItems: append ? existing.firstPageItems : combined, nextCursor, failure: null, loadingMore: false },
          },
        };
      });
    } catch (error) {
      if (scopeGeneration !== generation.current || currentWorkspace.current !== requestedWorkspace
        || requestId !== requestGeneration.current[key]) return;
      setSnapshot(current => {
        if (current.workspaceId !== requestedWorkspace || currentWorkspace.current !== requestedWorkspace
          || scopeGeneration !== generation.current || current.generation !== scopeGeneration) return current;
        const previous = current.value[key];
        return {
          ...current,
          value: {
            ...current.value,
            [key]: append && previous.items.length > 0
              ? { ...previous, failure: safeFailure(error), loadingMore: false }
              : { ...previous, status: "FAILED", failure: safeFailure(error), loadingMore: false },
          },
        };
      });
    } finally {
      if (requestId === requestGeneration.current[key]) busy.current.delete(key);
    }
  }, [artifactApi, goalApi, operatorReady, workspaceId]);

  useEffect(() => {
    const scopeGeneration = ++generation.current;
    busy.current.clear();
    const initialStatus: RecentLoadStatus = workspaceId && operatorReady ? "LOADING" : "UNAVAILABLE";
    setSnapshot({ workspaceId, operatorReady, generation: scopeGeneration, value: blankSources(initialStatus) });
    if (!workspaceId) {
      return;
    }
    if (!operatorReady) {
      return;
    }
    for (const key of INITIAL_SOURCES) void loadSource(key, null, false, scopeGeneration);
    return () => {
      if (generation.current === scopeGeneration) generation.current += 1;
    };
  }, [loadSource, operatorReady, workspaceId]);

  const ensureSavedArtifacts = useCallback(() => {
    const state = sourcesRef.current.savedArtifacts;
    if (state.status === "IDLE" || state.status === "FAILED") void loadSource("savedArtifacts", null, false);
  }, [loadSource]);

  const retry = useCallback((key: RecentSourceKey) => {
    const current = sourcesRef.current[key];
    if (current.loadingMore) return;
    if (current.status === "READY" && current.failure && current.nextCursor) {
      void loadSource(key, current.nextCursor, true);
    } else {
      void loadSource(key, null, false);
    }
  }, [loadSource]);

  const loadMore = useCallback((key: RecentSourceKey) => {
    const current = sourcesRef.current[key];
    if (current.status !== "READY" || !current.nextCursor || current.loadingMore) return;
    void loadSource(key, current.nextCursor, true);
  }, [loadSource]);

  const refresh = useCallback((key: RecentSourceKey) => {
    void loadSource(key, null, false);
  }, [loadSource]);

  return { sources, ensureSavedArtifacts, retry, loadMore, refresh };
}
