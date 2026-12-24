import { useCallback, useEffect, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { desktopArtifactApi } from "../artifacts/desktop-artifact-api";
import type { desktopGoalApi } from "../goals/desktop-goal-api";
import { parseConversationListPage } from "../conversations/conversation-view";
import type { RecentItem } from "../recents/recents-model";
import type { RecentSourceKey } from "../recents/use-recents";
import type { PendingLibraryNavigation } from "../resources/library-navigation";
import type { TaskDetailView } from "../tasks/task-view-types";
import type { ConversationNavigationIntent, RuntimeStatus } from "../app-view-types";
import type { Page } from "./navigation-registry";

export interface OpenedArtifactTarget {
  workspaceId: string;
  artifactId: string;
  libraryStatus: NonNullable<RecentItem["libraryStatus"]>;
  token: number;
}

export interface UseRecentItemOpenerParams {
  page: Page;
  runtime: RuntimeStatus | null;
  selectedWorkspaceIdRef: MutableRefObject<string>;
  pendingLibraryNavigation: PendingLibraryNavigation<Page> | null;
  pendingConversationNavigationIntent: ConversationNavigationIntent | null;
  setPendingConversationNavigationIntent: Dispatch<SetStateAction<ConversationNavigationIntent | null>>;
  applyConversationNavigationIntent: (intent: ConversationNavigationIntent) => void;
  requestConversationNavigation: (intent: ConversationNavigationIntent, returnFocusTo?: HTMLElement | null) => boolean;
  requestPageNavigation: (target: Page, returnFocusTo?: HTMLElement | null) => boolean;
  composerFocusRequestId: number;
  setOpenedTask: Dispatch<SetStateAction<{ workspaceId: string; taskId: string } | null>>;
  openedGoalId: string | null;
  setOpenedGoalId: Dispatch<SetStateAction<string | null>>;
  openedArtifact: OpenedArtifactTarget | null;
  setOpenedArtifact: Dispatch<SetStateAction<OpenedArtifactTarget | null>>;
  openedArtifactToken: MutableRefObject<number>;
  pendingRecentNavigation: { item: RecentItem; destination: Page } | null;
  setPendingRecentNavigation: Dispatch<SetStateAction<{ item: RecentItem; destination: Page } | null>>;
  openingRecentRef: MutableRefObject<string | null>;
  setOpeningRecentKey: Dispatch<SetStateAction<string | null>>;
  setRecentOpenMessage: Dispatch<SetStateAction<string | null>>;
  goalApi: ReturnType<typeof desktopGoalApi>;
  artifactApi: ReturnType<typeof desktopArtifactApi>;
  recents: { refresh: (key: RecentSourceKey) => void };
  navigationOpen: boolean;
  closeNavigation: (restoreFocus?: boolean) => void;
  navigationGuardFocusTarget: () => HTMLElement | null;
  setSidebarMoreOpen: Dispatch<SetStateAction<boolean>>;
}

export function useRecentItemOpener(params: UseRecentItemOpenerParams) {
  const {
    page,
    runtime,
    selectedWorkspaceIdRef,
    pendingLibraryNavigation,
    pendingConversationNavigationIntent,
    setPendingConversationNavigationIntent,
    applyConversationNavigationIntent,
    requestConversationNavigation,
    requestPageNavigation,
    composerFocusRequestId,
    setOpenedTask,
    openedGoalId,
    setOpenedGoalId,
    openedArtifact,
    setOpenedArtifact,
    openedArtifactToken,
    pendingRecentNavigation,
    setPendingRecentNavigation,
    openingRecentRef,
    setOpeningRecentKey,
    setRecentOpenMessage,
    goalApi,
    artifactApi,
    recents,
    navigationOpen,
    closeNavigation,
    navigationGuardFocusTarget,
    setSidebarMoreOpen,
  } = params;

  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
    let disposed = false;
    let unlistenNewChat: (() => void) | null = null;
    let unlistenQuit: (() => void) | null = null;
    void Promise.resolve()
      .then(() => listen("litecowork://tray-new-chat", () => {
        if (!disposed) requestConversationNavigation({ kind: "NEW_CHAT" });
      }))
      .then(stop => {
        if (disposed) stop();
        else unlistenNewChat = stop;
      })
      .catch(() => {
        // Ignore when running outside the Tauri event bridge (e.g. browser test harness).
      });
    void Promise.resolve()
      .then(() => listen("litecowork://quit-requested", () => {
        if (!disposed) {
          void invoke("acknowledge_renderer_quit").catch(() => {
            // Host watchdog will force-exit after 5s if IPC is unavailable.
          });
        }
      }))
      .then(stop => {
        if (disposed) stop();
        else unlistenQuit = stop;
      })
      .catch(() => {
        // Ignore when running outside the Tauri event bridge.
      });
    return () => {
      disposed = true;
      if (unlistenNewChat) unlistenNewChat();
      if (unlistenQuit) unlistenQuit();
    };
  }, [requestConversationNavigation]);

  useEffect(() => {
    if (!pendingConversationNavigationIntent) return;
    if (page === "Conversations") {
      applyConversationNavigationIntent(pendingConversationNavigationIntent);
      setPendingConversationNavigationIntent(null);
    } else if (page === "Library" && pendingLibraryNavigation === null) {
      // The user chose to stay in Library; discard the deferred selection intent with the route.
      setPendingConversationNavigationIntent(null);
    }
  }, [applyConversationNavigationIntent, page, pendingConversationNavigationIntent, pendingLibraryNavigation, setPendingConversationNavigationIntent]);

  useEffect(() => {
    if (page !== "Conversations" || composerFocusRequestId === 0) return;
    const frame = window.requestAnimationFrame(() => {
      const composer = document.querySelector<HTMLTextAreaElement>(".composer-textarea");
      if (composer && !composer.disabled) composer.focus();
    });
    return () => window.cancelAnimationFrame(frame);
  }, [composerFocusRequestId, page]);

  const applyRecentDestination = useCallback((item: RecentItem) => {
    if (item.kind === "TASK") {
      setOpenedTask({ workspaceId: item.workspaceId, taskId: item.id });
    } else if (item.kind === "GOAL") {
      setOpenedGoalId(item.id);
    } else if (item.kind === "ARTIFACT") {
      openedArtifactToken.current += 1;
      setOpenedArtifact({
        workspaceId: item.workspaceId,
        artifactId: item.id,
        libraryStatus: item.libraryStatus ?? "SAVED",
        token: openedArtifactToken.current,
      });
    }
    setRecentOpenMessage(null);
  }, [openedArtifactToken, setOpenedArtifact, setOpenedGoalId, setOpenedTask, setRecentOpenMessage]);

  useEffect(() => {
    if (!pendingRecentNavigation) return;
    if (page === pendingRecentNavigation.destination) {
      applyRecentDestination(pendingRecentNavigation.item);
      setPendingRecentNavigation(null);
    } else if (page === "Library" && pendingLibraryNavigation === null) {
      // The user chose to stay with the current Resource draft; discard this deferred deep link.
      setPendingRecentNavigation(null);
    }
  }, [applyRecentDestination, page, pendingLibraryNavigation, pendingRecentNavigation, setPendingRecentNavigation]);

  useEffect(() => {
    if (page !== "Goals" && openedGoalId !== null) setOpenedGoalId(null);
    if (page !== "Library" && openedArtifact !== null) setOpenedArtifact(null);
  }, [page, openedArtifact, openedGoalId, setOpenedArtifact, setOpenedGoalId]);

  const openRecentItem = useCallback(async (item: RecentItem) => {
    const key = `${item.kind}:${item.id}`;
    if (openingRecentRef.current || openingRecentRef.current === key) return;
    openingRecentRef.current = key;
    setOpeningRecentKey(key);
    setRecentOpenMessage(null);
    const requestWorkspace = item.workspaceId;
    const sourceForItem: RecentSourceKey = item.kind === "CHAT" ? "chats"
      : item.kind === "TASK" ? "tasks"
        : item.kind === "GOAL" ? "goals"
          : item.artifactSource ?? "artifacts";
    try {
      if (!requestWorkspace || requestWorkspace !== selectedWorkspaceIdRef.current) {
        throw new Error("This item belongs to a Workspace that is no longer selected. Refresh Recents before opening it.");
      }
      if (runtime?.operatorReady !== true) throw new Error("Start the local Runtime before opening this item.");
      try {
        if (item.kind === "CHAT") {
          const raw = await invoke<unknown>("get_conversation", { workspaceId: requestWorkspace, conversationId: item.id });
          const detail = parseConversationListPage({ items: [raw], next_cursor: null }, requestWorkspace).items[0];
          if (detail.conversation_id !== item.id) throw new Error("The current Conversation did not match this Recents row.");
          if (item.ownerVersion !== undefined && item.ownerVersion !== detail.version) {
            throw new Error("This Conversation changed since Recents loaded it; the list was refreshed, so select it again.");
          }
        } else if (item.kind === "TASK") {
          const detail = await invoke<TaskDetailView>("get_task", { workspaceId: requestWorkspace, taskId: item.id });
          if (detail.workspaceId !== requestWorkspace || detail.taskId !== item.id
            || !Number.isSafeInteger(detail.taskVersion) || detail.taskVersion < 1) {
            throw new Error("The current Task did not match this Recents row.");
          }
        } else if (item.kind === "GOAL") {
          const detail = await goalApi.get(item.id);
          if (detail.workspace_id !== requestWorkspace || detail.goal_id !== item.id) throw new Error("The current Goal did not match this Recents row.");
          if (item.ownerVersion !== undefined && item.ownerVersion !== detail.version) {
            throw new Error("This Goal changed since Recents loaded it; the list was refreshed, so select it again.");
          }
        } else {
          const detail = await artifactApi.get(item.id);
          if (detail.workspace_id !== requestWorkspace || detail.artifact_id !== item.id) throw new Error("The current Artifact did not match this Recents row.");
          if ((item.ownerVersion !== undefined && item.ownerVersion !== detail.current_version)
            || (item.libraryStatus !== undefined && item.libraryStatus !== detail.library_status)) {
            throw new Error("This Artifact changed since Recents loaded it; the list was refreshed, so select it again.");
          }
        }
      } catch (error) {
        // A row is only a hint. If its owner detail is gone, stale, or temporarily
        // unreadable, re-read that same owner source so the UI can repair the row.
        recents.refresh(sourceForItem);
        throw error;
      }
      if (selectedWorkspaceIdRef.current !== requestWorkspace) throw new Error("The selected Workspace changed while this item was being checked. Nothing was opened.");
      if (item.kind === "CHAT") {
        const navigated = requestConversationNavigation({ kind: "OPEN_CONVERSATION", conversationId: item.id }, navigationGuardFocusTarget());
        if (navigationOpen) closeNavigation(navigated);
      } else {
        const destination: Page = item.kind === "TASK" ? "Work" : item.kind === "GOAL" ? "Goals" : "Library";
        const navigated = requestPageNavigation(destination, navigationGuardFocusTarget());
        if (navigated) {
          applyRecentDestination(item);
          if (destination === "Work" || destination === "Goals" || destination === "Library") setSidebarMoreOpen(true);
        } else {
          setPendingRecentNavigation({ item, destination });
        }
        if (navigationOpen) closeNavigation(navigated);
      }
    } catch (error) {
      setRecentOpenMessage(error instanceof Error ? error.message : "This item could not be opened. Refresh Recents and try again.");
    } finally {
      openingRecentRef.current = null;
      setOpeningRecentKey(null);
    }
  }, [applyRecentDestination, artifactApi, closeNavigation, goalApi, navigationGuardFocusTarget, navigationOpen, openingRecentRef, recents, requestConversationNavigation, requestPageNavigation, runtime?.operatorReady, selectedWorkspaceIdRef, setOpeningRecentKey, setPendingRecentNavigation, setRecentOpenMessage, setSidebarMoreOpen]);

  return { openRecentItem };
}
