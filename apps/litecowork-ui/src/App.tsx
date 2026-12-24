import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  clampWorkbenchWidth,
  getWorkbenchDefaultWidth,
  getWorkbenchDesktopVisibility,
  getWorkbenchWidthBounds,
  hasCompanionWorkbenchContext,
  readStoredWorkbenchWidth,
  readStoredWorkbenchLayout,
  WORKBENCH_LAYOUT_STORAGE_KEY,
  resolveWorkbenchWidth,
  WORKBENCH_CONVERSATION_MIN_WIDTH,
  WORKBENCH_MIN_WIDTH,
  WORKBENCH_RESIZER_WIDTH,
  WORKBENCH_WIDTH_STORAGE_KEY,
} from "./workbench/workbench-layout.ts";
import { invoke } from "@tauri-apps/api/core";
import { desktopArtifactApi } from "./artifacts/desktop-artifact-api";
import type { CoworkerLeadBindingOption } from "./coworkers/CoworkerSettings";
import { desktopCoworkerApi } from "./coworkers/desktop-coworker-api";
import type { WorkspaceListState } from "./workspaces/WorkspaceFirstRun";
import { desktopDelegationProfileCatalogApi } from "./coworkers/desktop-delegation-profile-api";
import type { DelegationProfileCatalogItem } from "./coworkers/delegation-profile-api";
import type { WorkspacePrimaryReceipt } from "./coworkers/coworker-api";
import { desktopGoalApi } from "./goals/desktop-goal-api";
import { maybeDesktopNotificationApi } from "./notifications/desktop-notification-api";
import { HomePage, PlaceholderPage } from "./shell/HomePage";
import {
  TASK_STATUSES,
  resourceRefKey,
  taskStatusLabel,
  type HomeCoworkerSelection,
  type TaskPageView,
} from "./tasks/task-view-types";
import { desktopAutomationApi } from "./automations/desktop-automation-api";
import type { AutomationStarterId, AutomationTemplateFlow } from "./automations/automation-starters";
import { desktopRoutineApi } from "./routines/desktop-routine-api";
import {
  AgentBindingRefreshFence,
  agentActionFeedbackForWorkspace,
  updateAgentActionFeedback as applyAgentActionFeedback,
  type AgentActionFeedbackByWorkspace,
  type AgentActionFeedback,
  type PendingAgentBindingMutation,
} from "./agents/agent-binding-mutation.ts";
import { OperatorUnavailablePanel } from "./shell/OperatorUnavailablePanel";
import { RouteErrorBoundary } from "./shell/RouteErrorBoundary";
import { AppSidebar } from "./shell/AppSidebar";
import { useRecents } from "./recents/use-recents";
import type { RecentItem } from "./recents/recents-model";
import type { WidgetSource } from "./dashboard/WorkspaceDashboard";
import { summarizeByStatus, summarizeTotal } from "./dashboard/dashboard-state.ts";
import { libraryNavigationMainIsInert, useLibraryNavigation } from "./resources/library-navigation";
import type { SourceHighlightResult } from "./resources/source-span-highlights";
import type { NeedsYouWorkspaceTab } from "./needs-you/NeedsYouWorkspace";
import { maybeDesktopSuggestionApi } from "./suggestions/desktop-suggestion-api";
import { isRuntimeExecutionReady } from "./runtime/runtime-health";
import type { RuntimeStopState, StopPreviewState } from "./runtime/runtime-stop-state.ts";
import { RuntimeInventoryStreamController, type RuntimeInventoryStreamStatus } from "./runtime/runtime-inventory-stream.ts";
import { desktopRuntimeInventoryStreamDriver } from "./runtime/desktop-runtime-inventory-stream.ts";
import { ConversationsPage } from "./conversations/ConversationsPage";
import { desktopConnectionsApi } from "./discover/desktop-connections-api";
import { desktopDiscoverApi } from "./discover/desktop-discover-api";
import {
  WorkspaceInstructionDraftCache,
  canApplyWorkspaceInstructionResponse,
  type PendingWorkspaceInstructionSave,
} from "./workspaces/workspace-instructions.ts";
import type { PendingWorkspacePolicyUpdate } from "./workspaces/workspace-policy.ts";
import {
  canRestoreInitialWorkspaceSelection,
  WorkspaceListRequestFence,
  WorkspaceCreateGuard,
  type PendingWorkspaceCreate,
} from "./workspaces/workspace-onboarding.ts";
import {
  applyLocalPreferences,
  browserPreferenceStorage,
  loadLocalPreferences,
  saveLocalPreferences,
  type LocalPreferences,
} from "./settings/local-preferences.ts";
import { matchShortcut, type ShortcutId } from "./shell/shortcut-registry.ts";
import { loadPinnedNavItems, savePinnedNavItems, togglePinnedNavItem } from "./shell/NavigationDirectory";
import { isMorePage, togglePinnedHub, type NavigationHubId, type Page } from "./shell/navigation-registry";
import type { PendingRename } from "./settings/workspace-rename.ts";
import type {
  AgentBindingView,
  AgentInstallationView,
  AgentProfileView,
  ConversationNavigationIntent,
  PendingTaskSave,
  ResourcePageView,
  ResourceUploadResumeForget,
  ResourceView,
  RuntimeLifecycleView,
  RuntimeStatus,
  RuntimeWorkspaceBindingView,
  TaskInputSelection,
  WorkspaceInstructionView,
  WorkspaceView,
} from "./app-view-types";
export type {
  AgentBindingView,
  AgentInstallationView,
  AgentProfileView,
  ContextDocumentCreateMetadata,
  PreviewSearchPin,
  ResourceContentScanView,
  ResourceSearchPageView,
  ResourceSearchResultView,
  ResourceTextIndexRebuildView,
  ResourceUploadResumeForget,
  ResourceView,
  RuntimeLifecycleView,
  RuntimeStatus,
  RuntimeWorkspaceBindingView,
  TaskInputSelection,
  WorkspaceInstructionView,
  WorkspaceRootPageView,
  WorkspaceRootScanFeedback,
  WorkspaceRootView,
  WorkspaceView,
} from "./app-view-types";
export { SidebarNavIcon } from "./shell/SidebarNavIcon";
import { getWorkbenchContainerWidth } from "./shell/upload-resume-helpers";
import { useRuntimeAndAgentActions } from "./shell/useRuntimeAndAgentActions";
import { useWorkspaceMutations } from "./shell/useWorkspaceMutations";
import { useResourceImporter } from "./shell/useResourceImporter";
import { AppOverlays, AppWorkbenchColumn } from "./shell/AppWorkbenchAndOverlays";
import { useRecentItemOpener } from "./shell/useRecentItemOpener";

const LibraryPage = lazy(() => import("./library/LibraryPage").then(m => ({ default: m.LibraryPage })));
const GoalsPage = lazy(() => import("./goals/GoalsPage").then(m => ({ default: m.GoalsPage })));
const SuggestionsPage = lazy(() => import("./suggestions/SuggestionsPage").then(m => ({ default: m.SuggestionsPage })));
const RoutinesPage = lazy(() => import("./routines/RoutinesPage").then(m => ({ default: m.RoutinesPage })));
const DiscoverPage = lazy(() => import("./discover/DiscoverPage").then(m => ({ default: m.DiscoverPage })));
const AutomationsPage = lazy(() => import("./automations/AutomationsPage").then(m => ({ default: m.AutomationsPage })));
const SettingsView = lazy(() => import("./settings/SettingsView").then(m => ({ default: m.SettingsView })));
const WorkPage = lazy(() => import("./tasks/WorkPage").then(m => ({ default: m.WorkPage })));
const RecentsPage = lazy(() => import("./recents/RecentsPage").then(m => ({ default: m.RecentsPage })));
const WorkspaceProjectsPage = lazy(() => import("./projects/WorkspaceProjectsPage").then(m => ({ default: m.WorkspaceProjectsPage })));
const WorkspaceDashboard = lazy(() => import("./dashboard/WorkspaceDashboard").then(m => ({ default: m.WorkspaceDashboard })));
const CoworkerSettings = lazy(() => import("./coworkers/CoworkerSettings").then(m => ({ default: m.CoworkerSettings })));
const NeedsYouWorkspace = lazy(() => import("./needs-you/NeedsYouWorkspace").then(m => ({ default: m.NeedsYouWorkspace })));
const TaskAttentionPage = lazy(() => import("./needs-you/TaskAttentionPage").then(m => ({ default: m.TaskAttentionPage })));
const NeedsYouDeliveryPanel = lazy(() => import("./needs-you/NeedsYouDeliveryPanel").then(m => ({ default: m.NeedsYouDeliveryPanel })));

function App() {
  const libraryNavigation = useLibraryNavigation<Page>("Conversations");
  const {
    page,
    pendingNavigation: pendingLibraryNavigation,
    requestNavigation: requestPageNavigation,
    stayInLibrary,
    saveLibraryDraftBeforeNavigation,
    discardLibraryDraftAndNavigate,
    draftSaveFailed: onLibraryDraftSaveFailed,
    draftCommitted: onLibraryDraftCommitted,
  } = libraryNavigation;
  const [navigationOpen, setNavigationOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [sidebarMoreOpen, setSidebarMoreOpen] = useState(false);
  const [searchPaletteOpen, setSearchPaletteOpen] = useState(false);
  const searchPaletteTriggerRef = useRef<HTMLButtonElement>(null);
  const searchPaletteReturnFocusRef = useRef<HTMLElement | null>(null);
  const navigationTriggerRef = useRef<HTMLButtonElement>(null);
  const navigationDrawerRef = useRef<HTMLElement>(null);
  const workbenchTriggerRef = useRef<HTMLButtonElement>(null);
  const workbenchPanelRef = useRef<HTMLElement>(null);
  const [workbenchOpen, setWorkbenchOpen] = useState(false);
  const [workbenchHasActiveTab, setWorkbenchHasActiveTab] = useState(false);
  const [workbenchContainerWidth, setWorkbenchContainerWidth] = useState(getWorkbenchContainerWidth);
  const workbenchNarrow = workbenchContainerWidth < WORKBENCH_MIN_WIDTH + WORKBENCH_CONVERSATION_MIN_WIDTH + WORKBENCH_RESIZER_WIDTH;
  const [workbenchLayoutByWorkspace, setWorkbenchLayoutByWorkspace] = useState<Record<string, boolean>>(() => {
    try {
      return readStoredWorkbenchLayout(window.localStorage);
    } catch {
      // The default layout remains available when WebView storage is disabled.
      return {};
    }
  });
  const [workbenchWidth, setWorkbenchWidth] = useState<number>(() => {
    try {
      return readStoredWorkbenchWidth(window.localStorage) ?? getWorkbenchDefaultWidth(getWorkbenchContainerWidth());
    } catch {
      return getWorkbenchDefaultWidth(getWorkbenchContainerWidth());
    }
  });
  const [hasPreferredWorkbenchWidth, setHasPreferredWorkbenchWidth] = useState(() => {
    try {
      const stored = window.localStorage.getItem(WORKBENCH_WIDTH_STORAGE_KEY);
      return stored !== null && stored.trim() !== "" && Number.isFinite(Number(stored));
    } catch {
      return false;
    }
  });
  const latestWorkbenchWidthRef = useRef(workbenchWidth);
  const workbenchWidthBounds = getWorkbenchWidthBounds(workbenchContainerWidth);
  const effectiveWorkbenchWidth = resolveWorkbenchWidth(
    hasPreferredWorkbenchWidth ? workbenchWidth : null,
    workbenchContainerWidth,
  );
  const [workbenchFullView, setWorkbenchFullView] = useState(false);
  const [localPreferences, setLocalPreferences] = useState<LocalPreferences>(() => loadLocalPreferences(browserPreferenceStorage()));
  const [navigationNotice, setNavigationNotice] = useState<string | null>(null);
  const [settingsCategoryRequest, setSettingsCategoryRequest] = useState<{ category: "agents"; nonce: number } | null>(null);
  const settingsCategoryRequestNonce = useRef(0);
  useEffect(() => {
    applyLocalPreferences(document.documentElement, localPreferences);
  }, [localPreferences]);
  const changeLocalPreferences = useCallback((next: LocalPreferences) => {
    setLocalPreferences(next);
    return saveLocalPreferences(browserPreferenceStorage(), next);
  }, []);
  const toggleNavigationHubPin = useCallback((hub: NavigationHubId) => {
    const result = togglePinnedHub(localPreferences.pinnedMoreGroups, hub);
    if (!result.changed) {
      setNavigationNotice("You can pin up to two groups. Unpin one to add another.");
      return;
    }
    const persisted = changeLocalPreferences({ ...localPreferences, pinnedMoreGroups: result.pinned });
    setNavigationNotice(persisted ? null : "This group is pinned for this session only because local preferences could not be saved.");
  }, [changeLocalPreferences, localPreferences]);
  const [pinnedNavItems, setPinnedNavItems] = useState<Page[]>(() => loadPinnedNavItems(browserPreferenceStorage()));
  const togglePinnedNavDestination = useCallback((destination: Page) => {
    setPinnedNavItems(current => {
      const next = togglePinnedNavItem(current, destination);
      const persisted = savePinnedNavItems(next, browserPreferenceStorage());
      if (!persisted) {
        setNavigationNotice("Pinned shortcut is active for this session only because local storage could not be saved.");
      }
      return next;
    });
  }, []);
  const consumeSettingsCategoryRequest = useCallback((nonce: number) => {
    setSettingsCategoryRequest(current => current?.nonce === nonce ? null : current);
  }, []);
  const [isDraggingWorkbench, setIsDraggingWorkbench] = useState(false);

  useEffect(() => {
    if (!isDraggingWorkbench) return;
    const handleMouseMove = (e: MouseEvent) => {
      const contentRight = document.querySelector<HTMLElement>(".workspace-shell")?.getBoundingClientRect().right
        ?? document.getElementById("main-content")?.getBoundingClientRect().right
        ?? window.innerWidth;
      const newWidth = clampWorkbenchWidth(contentRight - e.clientX, workbenchContainerWidth);
      latestWorkbenchWidthRef.current = newWidth;
      setHasPreferredWorkbenchWidth(true);
      setWorkbenchWidth(newWidth);
    };
    const handleMouseUp = () => {
      setIsDraggingWorkbench(false);
      setHasPreferredWorkbenchWidth(true);
      try {
        window.localStorage.setItem(WORKBENCH_WIDTH_STORAGE_KEY, String(latestWorkbenchWidthRef.current));
      } catch {}
    };
    window.addEventListener("mousemove", handleMouseMove);
    window.addEventListener("mouseup", handleMouseUp);
    return () => {
      window.removeEventListener("mousemove", handleMouseMove);
      window.removeEventListener("mouseup", handleMouseUp);
    };
  }, [isDraggingWorkbench, workbenchContainerWidth, workbenchWidth]);
  useEffect(() => {
    try {
      window.localStorage.setItem(WORKBENCH_LAYOUT_STORAGE_KEY, JSON.stringify(workbenchLayoutByWorkspace));
    } catch {
      // Panel visibility is a convenience preference, not a prerequisite for the app.
    }
  }, [workbenchLayoutByWorkspace]);
  useEffect(() => {
    const mainContent = document.getElementById("main-content");
    const workspaceShell = document.querySelector<HTMLElement>(".workspace-shell");
    const updateWidth = () => setWorkbenchContainerWidth(getWorkbenchContainerWidth());
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(updateWidth);
      if (workspaceShell) observer.observe(workspaceShell);
      else if (mainContent) observer.observe(mainContent);
    }
    window.addEventListener("resize", updateWidth);
    updateWidth();
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", updateWidth);
    };
  }, []);
  const closeNavigation = useCallback((restoreFocus = true) => {
    setNavigationOpen(false);
    if (restoreFocus) window.requestAnimationFrame(() => {
      if (window.innerWidth <= 900) navigationTriggerRef.current?.focus();
    });
  }, []);
  const closeWorkbench = useCallback((restoreFocus = true) => {
    setWorkbenchOpen(false);
    if (restoreFocus) window.requestAnimationFrame(() => workbenchTriggerRef.current?.focus());
  }, []);
  const navigationGuardFocusTarget = () =>
    navigationOpen && window.innerWidth <= 900 ? navigationTriggerRef.current : null;
  const openAgentSettings = useCallback(() => {
    const focusTarget = navigationOpen && window.innerWidth <= 900 ? navigationTriggerRef.current : null;
    const navigated = requestPageNavigation("Settings", focusTarget);
    if (navigated) {
      settingsCategoryRequestNonce.current += 1;
      setSettingsCategoryRequest({ category: "agents", nonce: settingsCategoryRequestNonce.current });
      if (navigationOpen) closeNavigation(true);
    }
  }, [closeNavigation, navigationOpen, requestPageNavigation]);
  useEffect(() => {
    if (!navigationOpen) return;
    const focusableElements = () => Array.from(
      navigationDrawerRef.current?.querySelectorAll<HTMLElement>(
        'a[href], button:not(:disabled), select:not(:disabled), [tabindex]:not([tabindex="-1"])',
      ) ?? [],
    );
    let focusFrame = 0;
    let focusWaitFrames = 0;
    const focusDrawerCloseWhenVisible = () => {
      const close = navigationDrawerRef.current?.querySelector<HTMLElement>(".sidebar-close");
      if (!close) return;
      if (getComputedStyle(close).visibility !== "visible" || close.getClientRects().length === 0) {
        if (focusWaitFrames++ < 30) focusFrame = window.requestAnimationFrame(focusDrawerCloseWhenVisible);
        return;
      }
      close.focus();
    };
    focusFrame = window.requestAnimationFrame(focusDrawerCloseWhenVisible);
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        closeNavigation();
        return;
      }
      if (event.key !== "Tab") return;
      const elements = focusableElements();
      const first = elements[0];
      const last = elements.at(-1);
      if (!first || !last) return;
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    };
    const closeOnDesktopResize = () => {
      if (window.innerWidth > 900) {
        setNavigationOpen(false);
        window.requestAnimationFrame(() => {
          const activeNavigationItem = navigationDrawerRef.current?.querySelector<HTMLElement>('[aria-current="page"]');
          (activeNavigationItem ?? navigationDrawerRef.current?.querySelector<HTMLElement>(".brand"))?.focus();
        });
      }
    };
    document.addEventListener("keydown", handleKeyDown);
    window.addEventListener("resize", closeOnDesktopResize);
    return () => {
      window.cancelAnimationFrame(focusFrame);
      document.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("resize", closeOnDesktopResize);
    };
  }, [navigationOpen, closeNavigation]);
  useEffect(() => {
    if (isMorePage(page)) setSidebarMoreOpen(true);
  }, [page]);
  useEffect(() => {
    if (!workbenchNarrow || !workbenchOpen) return;
    const focusableElements = () => Array.from(
      workbenchPanelRef.current?.querySelectorAll<HTMLElement>(
        'button:not(:disabled), a[href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), summary, [tabindex]:not([tabindex="-1"]), [contenteditable="true"]',
      ) ?? [],
    ).filter(element => element.getClientRects().length > 0 && !element.closest("[hidden], [inert]"));
    workbenchPanelRef.current?.querySelector<HTMLElement>('[aria-label="Close side panel"]')?.focus();
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        closeWorkbench();
        return;
      }
      if (event.key !== "Tab") return;
      const elements = focusableElements();
      const first = elements[0];
      const last = elements.at(-1);
      if (!first || !last) return;
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    };
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [workbenchNarrow, workbenchOpen, closeWorkbench]);
  const [draft, setDraft] = useState("");
  const [taskSaving, setTaskSaving] = useState(false);
  const taskSavingRef = useRef(false);
  const [taskSaveError, setTaskSaveError] = useState<string | null>(null);
  const [pendingTaskSave, setPendingTaskSave] = useState<PendingTaskSave | null>(null);
  const [homeCoworkerSelections, setHomeCoworkerSelections] = useState<Record<string, HomeCoworkerSelection>>({});
  const [taskInputSelections, setTaskInputSelections] = useState<Record<string, TaskInputSelection[]>>({});
  const [resourceNameCache, setResourceNameCache] = useState<Record<string, string>>({});
  const [runtime, setRuntime] = useState<RuntimeStatus | null>(null);
  const [runtimeLifecycle, setRuntimeLifecycle] = useState<{ identity: string; view: RuntimeLifecycleView } | null>(null);
  const [runtimeLifecycleLoading, setRuntimeLifecycleLoading] = useState(false);
  const [runtimeLifecycleError, setRuntimeLifecycleError] = useState<string | null>(null);
  const [stopPreview, setStopPreview] = useState<StopPreviewState>({ status: "IDLE" });
  const [runtimeStop, setRuntimeStop] = useState<RuntimeStopState>({ status: "IDLE" });
  const runtimeRefreshGeneration = useRef(0);
  const [runtimeBusy, setRuntimeBusy] = useState(false);
  const [runtimeError, setRuntimeError] = useState<string | null>(null);
  const [workspaces, setWorkspaces] = useState<WorkspaceView[]>([]);
  const [selectedConversationId, setSelectedConversationId] = useState<string | null>(null);
  const selectConversation = useCallback((conversationId: string | null) => {
    setSelectedConversationId(conversationId);
  }, []);
  const [newChatRequestId, setNewChatRequestId] = useState(0);
  const [composerFocusRequestId, setComposerFocusRequestId] = useState(0);
  const workspacesRef = useRef<WorkspaceView[]>([]);
  const updateWorkspaceProjection = (update: WorkspaceView[] | ((current: WorkspaceView[]) => WorkspaceView[])) => {
    const next = typeof update === "function" ? update(workspacesRef.current) : update;
    workspacesRef.current = next;
    setWorkspaces(next);
    return next;
  };
  const [workspaceListState, setWorkspaceListState] = useState<WorkspaceListState>("LOADING");
  const workspaceListGeneration = useRef(new WorkspaceListRequestFence());
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const pendingWorkspacePolicyRequests = useRef(new Map<string, PendingWorkspacePolicyUpdate>());
  const [workspacePolicyRequests, setWorkspacePolicyRequests] = useState<PendingWorkspacePolicyUpdate[]>([]);
  const [agentInstallations, setAgentInstallations] = useState<AgentInstallationView[]>([]);
  const [agentInstallationError, setAgentInstallationError] = useState<string | null>(null);
  const [agentProfiles, setAgentProfiles] = useState<AgentProfileView[]>([]);
  const [agentProfileError, setAgentProfileError] = useState<string | null>(null);
  const [runtimeInventoryStreamStatus, setRuntimeInventoryStreamStatus] = useState<RuntimeInventoryStreamStatus | "UNAVAILABLE">("UNAVAILABLE");
  const agentProfilesGeneration = useRef(new AgentBindingRefreshFence());
  const agentBindingsGeneration = useRef(new AgentBindingRefreshFence());
  const pendingAgentBindingMutations = useRef(new Map<string, PendingAgentBindingMutation>());
  const [agentBindings, setAgentBindings] = useState<AgentBindingView[]>([]);
  const [agentBindingError, setAgentBindingError] = useState<string | null>(null);
  const [delegationProfiles, setDelegationProfiles] = useState<DelegationProfileCatalogItem[]>([]);
  const [delegationProfileError, setDelegationProfileError] = useState<string | null>(null);
  const [delegationProfilesReady, setDelegationProfilesReady] = useState(false);
  const [runtimeBindings, setRuntimeBindings] = useState<RuntimeWorkspaceBindingView[]>([]);
  const [runtimeBindingError, setRuntimeBindingError] = useState<string | null>(null);
  const [runtimeBindingsLoading, setRuntimeBindingsLoading] = useState(false);
  const [runtimeEnrollmentBusy, setRuntimeEnrollmentBusy] = useState(false);
  const [runtimeEnrollmentMessage, setRuntimeEnrollmentMessage] = useState<string | null>(null);
  const [runtimeEnrollmentError, setRuntimeEnrollmentError] = useState<string | null>(null);
  const [agentActionFeedback, setAgentActionFeedback] = useState<AgentActionFeedbackByWorkspace>({});
  const updateAgentActionFeedback = (workspaceId: string, update: Partial<AgentActionFeedback>) => {
    setAgentActionFeedback(current => applyAgentActionFeedback(current, workspaceId, update));
  };
  const [workspaceName, setWorkspaceName] = useState("");
  const [workspaceCreateBusy, setWorkspaceCreateBusy] = useState(false);
  const [workspacePolicyBusy, setWorkspacePolicyBusy] = useState(false);
  const workspacePolicyBusyRef = useRef(false);
  const [workspaceArchiveBusy, setWorkspaceArchiveBusy] = useState(false);
  const [workspaceRenameBusy, setWorkspaceRenameBusy] = useState(false);
  const [workspaceRenameError, setWorkspaceRenameError] = useState<string | null>(null);
  const pendingWorkspaceRename = useRef<PendingRename | null>(null);
  const pendingWorkspaceArchive = useRef<{ workspaceId: string; version: number; requestId: string } | null>(null);
  const [workspaceDefaultAgentBusy, setWorkspaceDefaultAgentBusy] = useState(false);
  const [workspaceInstructions, setWorkspaceInstructions] = useState<WorkspaceInstructionView[]>([]);
  const [instructionText, setInstructionText] = useState("");
  const instructionDrafts = useRef(new WorkspaceInstructionDraftCache());
  const [instructionBusy, setInstructionBusy] = useState(false);
  const [instructionMessage, setInstructionMessage] = useState<string | null>(null);
  const [latestInstructionsAfterConflict, setLatestInstructionsAfterConflict] = useState<string | null>(null);
  // Keep ambiguous save identities per Workspace. A failed A request must retain
  // its original Resource and revision request IDs while the user saves B.
  const pendingInstructions = useRef(new Map<string, PendingWorkspaceInstructionSave>());
  const instructionGeneration = useRef(0);
  const [pendingWorkspaceRequest, setPendingWorkspaceRequest] = useState<PendingWorkspaceCreate | null>(null);
  const pendingWorkspaceRequestRef = useRef<PendingWorkspaceCreate | null>(null);
  const workspaceCreateGuard = useRef(new WorkspaceCreateGuard());
  const [resources, setResources] = useState<ResourceView[]>([]);
  const [resourceCatalogRefreshNonce, setResourceCatalogRefreshNonce] = useState(0);
  const [resourceNextCursor, setResourceNextCursor] = useState<string | null>(null);
  const [resourcePageBusy, setResourcePageBusy] = useState(false);
  const [resourceBusy, setResourceBusy] = useState(false);
  const resourcePauseRequested = useRef(false);
  const [resourcePausePending, setResourcePausePending] = useState(false);
  const [resourceMessage, setResourceMessage] = useState<string | null>(null);
  const [resourceListFailed, setResourceListFailed] = useState(false);
  const [resourceUploadResumeForget, setResourceUploadResumeForget] = useState<ResourceUploadResumeForget | null>(null);
  const [previewResourceId, setPreviewResourceId] = useState<string | null>(null);
  const [previewResourceRevisionId, setPreviewResourceRevisionId] = useState<string | null>(null);
  const [previewResourceName, setPreviewResourceName] = useState<string | null>(null);
  const [resourcePreview, setResourcePreview] = useState<string | null>(null);
  const [resourcePreviewHighlights, setResourcePreviewHighlights] = useState<SourceHighlightResult | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const previewGeneration = useRef(0);
  const resourceListGeneration = useRef(0);
  const resourceIndexRequestKeys = useRef(new Map<string, string>());
  const delegationProfileGeneration = useRef(0);
  const [openedTask, setOpenedTask] = useState<{ workspaceId: string; taskId: string } | null>(null);
  const [openedGoalId, setOpenedGoalId] = useState<string | null>(null);
  const [openedArtifact, setOpenedArtifact] = useState<{ workspaceId: string; artifactId: string; libraryStatus: "TRANSIENT" | "SAVED" | "ARCHIVED"; token: number } | null>(null);
  const openedArtifactToken = useRef(0);
  const [pendingRecentNavigation, setPendingRecentNavigation] = useState<{ item: RecentItem; destination: Page } | null>(null);
  const [recentOpenMessage, setRecentOpenMessage] = useState<string | null>(null);
  const [openingRecentKey, setOpeningRecentKey] = useState<string | null>(null);
  const openingRecentRef = useRef<string | null>(null);
  const [selectedWorkspaceId, setSelectedWorkspaceId] = useState(() => {
    try { return localStorage.getItem("litecowork.selectedWorkspaceId") ?? ""; }
    catch { return ""; }
  });
  const [needsYouTab, setNeedsYouTab] = useState<NeedsYouWorkspaceTab>("DECISIONS");
  const [needsYouTaskFilter, setNeedsYouTaskFilter] = useState<string | null>(null);
  const [needsYouOpenCount, setNeedsYouOpenCount] = useState(0);
  const [needsYouOpenHasMore, setNeedsYouOpenHasMore] = useState(false);
  const onNeedsYouRoute = page === "Needs You" || page === "Notifications";
  useEffect(() => {
    if (!selectedWorkspaceId || runtime?.operatorReady !== true) {
      setNeedsYouOpenCount(0);
      setNeedsYouOpenHasMore(false);
      return;
    }
    let active = true;
    void invoke<{ items?: unknown[]; nextCursor?: string | null }>("list_needs_you", {
      workspaceId: selectedWorkspaceId,
      status: "OPEN",
      cursor: null,
      limit: 100,
      kind: null,
      taskId: null,
    }).then((result) => {
      if (!active) return;
      const openItems = Array.isArray(result?.items) ? result.items : [];
      setNeedsYouOpenCount(openItems.length);
      setNeedsYouOpenHasMore(typeof result?.nextCursor === "string" && result.nextCursor.length > 0);
    }).catch(() => {
      if (!active) return;
      setNeedsYouOpenCount(0);
      setNeedsYouOpenHasMore(false);
    });
    return () => { active = false; };
  }, [selectedWorkspaceId, runtime?.operatorReady, onNeedsYouRoute]);
  const [conversationDrafts, setConversationDrafts] = useState<Record<string, string>>({});
  const [pendingConversationNavigationIntent, setPendingConversationNavigationIntent] = useState<ConversationNavigationIntent | null>(null);
  const [automationTemplateFlow, setAutomationTemplateFlow] = useState<AutomationTemplateFlow | null>(null);
  const artifactApi = useMemo(() => desktopArtifactApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const discoverApi = useMemo(() => selectedWorkspaceId ? desktopDiscoverApi(selectedWorkspaceId) : null, [selectedWorkspaceId]);
  const connectionsApi = useMemo(
    () => selectedWorkspaceId ? desktopConnectionsApi(selectedWorkspaceId) : null,
    [selectedWorkspaceId],
  );
  const automationApi = useMemo(() => desktopAutomationApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const routineApi = useMemo(() => desktopRoutineApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const coworkerApi = useMemo(() => desktopCoworkerApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const dashboardSources = useMemo<Record<"tasks" | "automations" | "coworkers" | "artifacts", WidgetSource>>(() => ({
    tasks: {
      load: async () => {
        const page = await invoke<TaskPageView>("list_tasks", { workspaceId: selectedWorkspaceId, status: null, cursor: null, limit: 50 });
        return summarizeByStatus(page.items, Object.fromEntries(TASK_STATUSES.map((status) => [status, taskStatusLabel(status)])), page.nextCursor !== null);
      },
    },
    automations: {
      load: async () => {
        const page = await automationApi.list(undefined);
        return summarizeByStatus(page.items, {}, page.next_cursor !== null && page.next_cursor !== undefined);
      },
    },
    coworkers: {
      load: async () => {
        const page = await coworkerApi.list(undefined);
        return summarizeTotal("Coworkers", page.items.length, page.next_cursor !== null);
      },
    },
    artifacts: { unavailable: "No Workspace-wide recent-artifacts projection is served yet; artifacts are only listed per Task." },
  }), [selectedWorkspaceId, automationApi, coworkerApi]);
  const delegationProfileApi = useMemo(() => desktopDelegationProfileCatalogApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const goalApi = useMemo(() => desktopGoalApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const recents = useRecents(selectedWorkspaceId, runtime?.operatorReady === true, goalApi, artifactApi);
  const notificationApi = useMemo(() => maybeDesktopNotificationApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const suggestionApi = useMemo(() => maybeDesktopSuggestionApi(selectedWorkspaceId), [selectedWorkspaceId]);
  const rootStatusRequestKeys = useRef(new Map<string, string>());
  const selectedWorkspaceIdRef = useRef(selectedWorkspaceId);
  selectedWorkspaceIdRef.current = selectedWorkspaceId;
  const workspaceSelectionEpoch = useRef(0);
  const selectWorkspace = useCallback((workspaceId: string) => {
    const previousWorkspaceId = selectedWorkspaceIdRef.current;
    if (previousWorkspaceId !== workspaceId) {
      workspaceSelectionEpoch.current += 1;
      setResourceMessage(null);
      setAutomationTemplateFlow(null);
      setSelectedConversationId(null);
      setWorkbenchHasActiveTab(false);
    }
    if (!previousWorkspaceId && workspaceId) {
      setConversationDrafts(current => {
        if (!Object.hasOwn(current, "")) return current;
        const { "": unscopedDraft, ...workspaceDrafts } = current;
        return { ...workspaceDrafts, [workspaceId]: unscopedDraft };
      });
    }
    selectedWorkspaceIdRef.current = workspaceId;
    setSelectedWorkspaceId(workspaceId);
  }, []);
  const applyConversationNavigationIntent = useCallback((intent: ConversationNavigationIntent) => {
    if (intent.kind === "OPEN_WORKSPACE") selectWorkspace(intent.workspaceId);
    if (intent.kind !== "OPEN_CONVERSATION") {
      setNewChatRequestId(current => current + 1);
      setComposerFocusRequestId(current => current + 1);
    }
    setSelectedConversationId(intent.kind === "OPEN_CONVERSATION" ? intent.conversationId : null);
  }, [selectWorkspace]);
  const requestConversationNavigation = useCallback((intent: ConversationNavigationIntent, blockedFocusTarget?: HTMLElement | null) => {
    const navigated = requestPageNavigation("Conversations", blockedFocusTarget);
    if (navigated) applyConversationNavigationIntent(intent);
    else setPendingConversationNavigationIntent(intent);
    return navigated;
  }, [applyConversationNavigationIntent, requestPageNavigation]);

  const { openRecentItem } = useRecentItemOpener({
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
  });
  useEffect(() => {
    rootStatusRequestKeys.current.clear();
  }, [selectedWorkspaceId]);

  const {
    refreshRuntime,
    requestRuntimeStop,
    previewRuntimeStop,
    refreshWorkspaces,
    refreshAgentInstallations,
    refreshAgentProfiles,
    refreshAgentBindings,
    refreshRuntimeBindings,
    enrollLocalRuntime,
    probeCodexProfile,
    probeOpenCodeProfile,
    createAgentBinding,
    enableAgentBinding,
    disableAgentBinding,
  } = useRuntimeAndAgentActions({
    runtime,
    setRuntime,
    setRuntimeError,
    runtimeLifecycle,
    setRuntimeLifecycle,
    setRuntimeLifecycleLoading,
    setRuntimeLifecycleError,
    runtimeRefreshGeneration,
    setRuntimeStop,
    setStopPreview,
    workspaces,
    workspacesRef,
    selectedWorkspaceId,
    selectedWorkspaceIdRef,
    workspaceListGeneration,
    setWorkspaceListState,
    setWorkspaceError,
    pendingWorkspacePolicyRequests,
    setWorkspacePolicyRequests,
    updateWorkspaceProjection,
    setAgentInstallations,
    setAgentInstallationError,
    agentProfiles,
    setAgentProfiles,
    setAgentProfileError,
    agentProfilesGeneration,
    setAgentBindings,
    setAgentBindingError,
    agentBindingsGeneration,
    pendingAgentBindingMutations,
    setAgentActionFeedback,
    updateAgentActionFeedback,
    runtimeBindings,
    setRuntimeBindings,
    setRuntimeBindingError,
    setRuntimeBindingsLoading,
    setRuntimeEnrollmentBusy,
    setRuntimeEnrollmentMessage,
    setRuntimeEnrollmentError,
  });

  useEffect(() => {
    const bootstrap = async () => {
      try {
        const initialStatus = await invoke<RuntimeStatus>("get_runtime_status");
        if (!initialStatus.processRunning && initialStatus.daemonAvailable) {
          try {
            await invoke<RuntimeStatus>("start_local_runtime");
          } catch {
            // Manual fallback if auto-start doesn't complete
          }
        }
      } catch {
        // Desktop runtime query failure handled by refreshRuntime
      }
      await refreshRuntime();
      await refreshWorkspaces();
    };
    void bootstrap();
  }, []);

  useEffect(() => {
    if ((page !== "Settings" && page !== "Coworkers") || runtime?.operatorReady !== true) {
      setAgentProfiles([]);
      setAgentBindings([]);
      setRuntimeBindings([]);
      setRuntimeBindingsLoading(false);
      return;
    }
    if (page === "Settings") void refreshAgentInstallations();
    if (!selectedWorkspaceId) {
      setAgentProfiles([]);
      setAgentBindings([]);
      setRuntimeBindings([]);
      setRuntimeBindingsLoading(false);
      setAgentProfileError(null);
      setAgentBindingError(null);
      setRuntimeBindingError(null);
      return;
    }
    void refreshAgentProfiles(selectedWorkspaceId);
    void refreshAgentBindings(selectedWorkspaceId);
    void refreshRuntimeBindings(selectedWorkspaceId);
  }, [page, runtime?.operatorReady, selectedWorkspaceId]);

  useEffect(() => {
    const executorBinding = runtimeBindings.some(binding => binding.workspaceId === selectedWorkspaceId
      && binding.runtimeId === runtime?.runtimeId && binding.status === "ACTIVE" && binding.roles.includes("EXECUTOR"));
    if (page !== "Settings" || runtime?.operatorReady !== true || !runtime?.runtimeId
      || !runtime.localIncarnationId || !selectedWorkspaceId || !executorBinding) {
      setRuntimeInventoryStreamStatus("UNAVAILABLE");
      return;
    }
    const controller = new RuntimeInventoryStreamController(
      selectedWorkspaceId,
      runtime.runtimeId,
      desktopRuntimeInventoryStreamDriver,
      () => {
        if (selectedWorkspaceIdRef.current === selectedWorkspaceId) void refreshAgentProfiles(selectedWorkspaceId);
      },
      setRuntimeInventoryStreamStatus,
    );
    controller.start();
    return () => { void controller.dispose(); };
  }, [page, runtime?.operatorReady, runtime?.runtimeId, runtime?.localIncarnationId, selectedWorkspaceId, runtimeBindings]);

  useEffect(() => {
    const generation = ++delegationProfileGeneration.current;
    setDelegationProfiles([]);
    setDelegationProfileError(null);
    setDelegationProfilesReady(false);
    if (page !== "Coworkers" || runtime?.operatorReady !== true || !selectedWorkspaceId) return;
    let active = true;
    void delegationProfileApi.listAll().then(profiles => {
      if (active && generation === delegationProfileGeneration.current && selectedWorkspaceIdRef.current === selectedWorkspaceId) {
        setDelegationProfiles(profiles);
        setDelegationProfileError(null);
        setDelegationProfilesReady(true);
      }
    }).catch(() => {
      if (active && generation === delegationProfileGeneration.current && selectedWorkspaceIdRef.current === selectedWorkspaceId) {
        setDelegationProfiles([]);
        setDelegationProfileError("Worker profiles are unavailable. Existing Coworker assignments are preserved.");
        setDelegationProfilesReady(false);
      }
    });
    return () => { active = false; };
  }, [page, runtime?.operatorReady, selectedWorkspaceId, delegationProfileApi]);

  useEffect(() => {
    if (workspaceListState === "READY" && workspaces.length > 0
      && !workspaces.some((workspace) => workspace.workspaceId === selectedWorkspaceId)
      && canRestoreInitialWorkspaceSelection(workspaceSelectionEpoch.current)) {
      selectWorkspace(workspaces[0].workspaceId);
    }
  }, [workspaces, selectedWorkspaceId, workspaceListState, selectWorkspace]);

  useEffect(() => {
    previewGeneration.current += 1;
    const generation = ++resourceListGeneration.current;
    setPreviewResourceId(null);
    setPreviewResourceRevisionId(null);
    setPreviewResourceName(null);
    setResourcePreview(null);
    setResourcePreviewHighlights(null);
    setPreviewError(null);
    setResourceNextCursor(null);
    if (!selectedWorkspaceId) { setResources([]); return; }
    setResources([]);
    setResourceMessage(null);
    setResourceListFailed(false);
    let active = true;
    void invoke<ResourcePageView>("list_resources", { workspaceId: selectedWorkspaceId, cursor: null }).then((page) => {
      if (active && generation === resourceListGeneration.current) {
        setResources(page.items);
        setResourceNextCursor(page.nextCursor);
      }
    }).catch(() => {
      // A failed read proves nothing about the Workspace, so the Library must not
      // claim that the Workspace has no files.
      if (active) {
        setResourceListFailed(true);
        setResourceMessage(null);
      }
    });
    return () => { active = false; };
  }, [selectedWorkspaceId, runtime?.operatorReady, resourceCatalogRefreshNonce]);

  useEffect(() => {
    if (resources.length === 0) return;
    setResourceNameCache((current) => {
      let changed = false;
      const next = { ...current };
      for (const resource of resources) {
        const key = resourceRefKey({ workspaceId: resource.workspaceId, resourceId: resource.resourceId, revisionId: resource.resourceRevisionId });
        if (next[key] !== resource.displayName) {
          next[key] = resource.displayName;
          changed = true;
        }
      }
      return changed ? next : current;
    });
  }, [resources]);

  useEffect(() => {
    const generation = ++instructionGeneration.current;
    setWorkspaceInstructions([]);
    const savedDraft = instructionDrafts.current.get(selectedWorkspaceId);
    setInstructionText(savedDraft ?? "");
    setInstructionMessage(null);
    setLatestInstructionsAfterConflict(null);
    if (!selectedWorkspaceId) return;
    const requestContext = { workspaceId: selectedWorkspaceId, generation };
    const isCurrent = () => canApplyWorkspaceInstructionResponse(
      requestContext,
      { workspaceId: selectedWorkspaceIdRef.current, generation: instructionGeneration.current },
    );
    let active = true;
    void invoke<WorkspaceInstructionView[]>("list_workspace_instructions", { workspaceId: selectedWorkspaceId })
      .then(async (revisions) => {
        if (!active || !isCurrent()) return;
        setWorkspaceInstructions(revisions);
        if (savedDraft !== undefined) return;
        const current = revisions.at(-1);
        const resourceId = current?.contentRef.resource_id;
        const revisionId = current?.contentRef.revision_id;
        if (!resourceId || !revisionId) return;
        const content = await invoke<string>("preview_resource_text", {
          workspaceId: selectedWorkspaceId,
          resourceId,
          revisionId,
        });
        if (active && isCurrent() && instructionDrafts.current.get(selectedWorkspaceId) === undefined) {
          setInstructionText(content);
        }
      })
      .catch((error) => {
        if (active && isCurrent()) {
          const detail = typeof error === "string" ? error : error instanceof Error ? error.message : "";
          setInstructionMessage(detail.includes("revision changed after selection")
            ? "The Resource linked to these instructions has changed. LiteCowork kept the pinned revision and did not show newer content."
            : "Workspace instructions could not be loaded. The local Runtime may still be starting.");
        }
      });
    return () => { active = false; };
  }, [selectedWorkspaceId, runtime?.operatorReady]);

  const changeWorkspaceInstructions = (text: string) => {
    if (selectedWorkspaceId) instructionDrafts.current.set(selectedWorkspaceId, text);
    setInstructionText(text);
  };

  const useLatestWorkspaceInstructions = () => {
    if (selectedWorkspaceId) instructionDrafts.current.delete(selectedWorkspaceId);
    setInstructionText(latestInstructionsAfterConflict ?? "");
    setLatestInstructionsAfterConflict(null);
  };

  useEffect(() => {
    if (!selectedWorkspaceId) return;
    try { localStorage.setItem("litecowork.selectedWorkspaceId", selectedWorkspaceId); }
    catch { /* Workspace selection remains available for this window. */ }
  }, [selectedWorkspaceId]);

  const startRuntime = async () => {
    setRuntimeBusy(true);
    setRuntimeError(null);
    try {
      const status = await invoke<RuntimeStatus>("start_local_runtime");
      runtimeRefreshGeneration.current += 1;
      setRuntime(status);
      setRuntimeError(status.detail);
      await refreshRuntime();
      await refreshWorkspaces();
    } catch (error) {
      setRuntimeError(typeof error === "string" ? error : "Runtime startup failed.");
      await refreshRuntime();
    } finally {
      setRuntimeBusy(false);
    }
  };

  const {
    createWorkspace,
    updateHomeCoworkerSelection,
    saveTask,
    toggleTaskInput,
    removeTaskInput,
    clearTaskInputs,
    updateWorkspacePolicy,
    archiveWorkspace,
    renameWorkspace,
    setWorkspaceDefaultAgent,
    saveWorkspaceInstructions,
  } = useWorkspaceMutations({
    runtime,
    workspaces,
    workspacesRef,
    selectedWorkspaceId,
    selectedWorkspaceIdRef,
    workspaceSelectionEpoch,
    workspaceName,
    setWorkspaceName,
    setWorkspaceError,
    setWorkspaceListState,
    setWorkspaceCreateBusy,
    workspaceCreateGuard,
    workspaceListGeneration,
    pendingWorkspaceRequestRef,
    setPendingWorkspaceRequest,
    updateWorkspaceProjection,
    selectWorkspace,
    refreshWorkspaces,
    draft,
    setDraft,
    coworkerApi,
    setHomeCoworkerSelections,
    taskInputSelections,
    setTaskInputSelections,
    setResourceNameCache,
    taskSavingRef,
    setTaskSaving,
    setTaskSaveError,
    pendingTaskSave,
    setPendingTaskSave,
    setOpenedTask,
    requestPageNavigation,
    workspacePolicyBusyRef,
    setWorkspacePolicyBusy,
    pendingWorkspacePolicyRequests,
    setWorkspacePolicyRequests,
    workspaceArchiveBusy,
    setWorkspaceArchiveBusy,
    pendingWorkspaceArchive,
    workspaceRenameBusy,
    setWorkspaceRenameBusy,
    setWorkspaceRenameError,
    pendingWorkspaceRename,
    workspaceDefaultAgentBusy,
    setWorkspaceDefaultAgentBusy,
    instructionText,
    instructionBusy,
    setInstructionBusy,
    setInstructionMessage,
    workspaceInstructions,
    setWorkspaceInstructions,
    setLatestInstructionsAfterConflict,
    instructionGeneration,
    pendingInstructions,
    instructionDrafts,
    setResources,
  });

  const openSearchPalette = useCallback(() => {
    if (document.activeElement instanceof HTMLElement) {
      searchPaletteReturnFocusRef.current = document.activeElement;
    }
    setSearchPaletteOpen(true);
  }, []);
  const closeSearchPalette = useCallback((restoreFocus = true) => {
    setSearchPaletteOpen(false);
    if (restoreFocus) {
      window.requestAnimationFrame(() => {
        const target = searchPaletteReturnFocusRef.current;
        if (target && target.isConnected) target.focus();
        else searchPaletteTriggerRef.current?.focus();
      });
    }
  }, []);
  const shortcutHandlers: Record<ShortcutId, () => void> = {
    "new-chat": () => {
      if (taskSaving) return;
      requestConversationNavigation({ kind: "NEW_CHAT" });
    },
    "open-library": () => {
      requestPageNavigation("Library");
    },
    "quick-search": () => {
      if (searchPaletteOpen) closeSearchPalette(true);
      else openSearchPalette();
    },
  };
  const shortcutHandlersRef = useRef(shortcutHandlers);
  shortcutHandlersRef.current = shortcutHandlers;
  const searchPaletteOpenRef = useRef(searchPaletteOpen);
  searchPaletteOpenRef.current = searchPaletteOpen;
  useEffect(() => {
    const onShortcut = (event: KeyboardEvent) => {
      const id = matchShortcut(event);
      if (!id) return;
      if (searchPaletteOpenRef.current && id !== "quick-search") return;
      event.preventDefault();
      shortcutHandlersRef.current[id]();
    };
    document.addEventListener("keydown", onShortcut);
    return () => document.removeEventListener("keydown", onShortcut);
  }, []);


  const {
    importFiles,
    pauseResourceImport,
    forgetResourceUploadResume,
    loadMoreResources,
    previewText,
    openArtifactSource,
  } = useResourceImporter({
    selectedWorkspaceId,
    selectedWorkspaceIdRef,
    workspaceSelectionEpoch,
    resources,
    setResources,
    resourceNameCache,
    resourceNextCursor,
    setResourceNextCursor,
    resourcePageBusy,
    setResourcePageBusy,
    resourceBusy,
    setResourceBusy,
    resourcePauseRequested,
    setResourcePausePending,
    setResourceMessage,
    resourceUploadResumeForget,
    setResourceUploadResumeForget,
    resourceListGeneration,
    previewGeneration,
    setPreviewResourceId,
    setPreviewResourceRevisionId,
    setPreviewResourceName,
    setResourcePreview,
    setResourcePreviewHighlights,
    setPreviewError,
  });

  const pendingTaskMatchesComposer = Boolean(pendingTaskSave)
    && pendingTaskSave?.workspaceId === selectedWorkspaceId
    && pendingTaskSave.objective === draft.trim()
    && pendingTaskSave.coworkerId === homeCoworkerSelections[selectedWorkspaceId]?.coworkerId
    && pendingTaskSave.expectedCoworkerVersion === homeCoworkerSelections[selectedWorkspaceId]?.expectedVersion
    && JSON.stringify(pendingTaskSave.inputRefs) === JSON.stringify((taskInputSelections[selectedWorkspaceId] ?? [])
      .map(({ workspaceId, resourceId, revisionId }) => ({ workspaceId, resourceId, revisionId })));
  const openPendingTaskWorkspace = () => {
    if (!pendingTaskSave) return;
    selectWorkspace(pendingTaskSave.workspaceId);
    setOpenedTask(null);
    requestPageNavigation("Work");
  };
  const clearPendingTaskAfterReview = () => {
    if (!pendingTaskSave) return;
    const accepted = window.confirm("If the earlier save committed, starting another Task can create a duplicate. Clear its retry identity only after checking Work in the original Workspace. Continue?");
    if (!accepted) return;
    setPendingTaskSave(null);
    setTaskSaveError("Original retry cleared after your review. The next save uses the current Coworker and lead settings.");
  };

  const mainAreaInert = libraryNavigationMainIsInert(navigationOpen, pendingLibraryNavigation !== null) || searchPaletteOpen;
  const routeContentInert = mainAreaInert || (workbenchNarrow && workbenchOpen);
  const workbenchLayoutKey = selectedWorkspaceId || "__no_workspace__";
  const hasCompanionContext = hasCompanionWorkbenchContext({
    page,
    selectedConversationId,
    selectedWorkspaceId,
    openedTask,
    hasActiveWorkbenchObject: workbenchHasActiveTab,
  });
  const workbenchDesktopVisible = getWorkbenchDesktopVisibility(
    workbenchLayoutByWorkspace[workbenchLayoutKey],
    hasCompanionContext,
  );
  const workbenchShown = workbenchNarrow ? workbenchOpen : workbenchDesktopVisible;
  const needsYouSurface = (
    <NeedsYouWorkspace
      key={selectedWorkspaceId}
      activeTab={page === "Notifications" ? "DELIVERY" : needsYouTab}
      onTabChange={tab => {
        setNeedsYouTab(tab);
        if (page === "Notifications" && tab === "DECISIONS") requestPageNavigation("Needs You");
      }}
      decisions={<TaskAttentionPage workspaceId={selectedWorkspaceId} operatorReady={runtime?.operatorReady === true} taskIdFilter={needsYouTaskFilter} onClearTaskFilter={() => setNeedsYouTaskFilter(null)} onOpenTask={(taskId) => { setOpenedTask({ workspaceId: selectedWorkspaceId, taskId }); requestPageNavigation("Work"); }} />}
      delivery={<NeedsYouDeliveryPanel
        api={notificationApi}
        workspaceId={selectedWorkspaceId}
        operatorReady={runtime?.operatorReady === true}
        onOpenSettings={() => requestPageNavigation("Settings")}
      />}
    />
  );

  return (
    <div className={`app-shell ${navigationOpen ? "navigation-open" : ""} ${sidebarCollapsed && !navigationOpen ? "sidebar-collapsed" : ""}`}>
      <a
        className="skip-link"
        href="#main-content"
        onClick={(event) => {
          event.preventDefault();
          document.getElementById("main-content")?.focus();
        }}
      >Skip to main content</a>
      {navigationOpen && <button className="sidebar-backdrop" type="button" tabIndex={-1} aria-label="Close main navigation" onClick={() => closeNavigation()} />}
      <AppSidebar
        navigationOpen={navigationOpen}
        sidebarCollapsed={sidebarCollapsed}
        navigationDrawerRef={navigationDrawerRef}
        searchPaletteTriggerRef={searchPaletteTriggerRef}
        navigationTriggerRef={navigationTriggerRef}
        inert={pendingLibraryNavigation !== null || searchPaletteOpen}
        page={page}
        workspaces={workspaces}
        selectedWorkspaceId={selectedWorkspaceId}
        taskSaving={taskSaving}
        runtime={runtime}
        recentSources={recents.sources}
        openingRecentKey={openingRecentKey}
        recentOpenMessage={recentOpenMessage}
        needsYouOpenCount={needsYouOpenCount}
        needsYouOpenHasMore={needsYouOpenHasMore}
        sidebarMoreOpen={sidebarMoreOpen}
        pinnedMoreGroups={localPreferences.pinnedMoreGroups}
        pinnedNavItems={pinnedNavItems}
        navigationNotice={navigationNotice}
        openSearchPalette={openSearchPalette}
        closeNavigation={closeNavigation}
        toggleSidebarCollapsed={() => setSidebarCollapsed(current => !current)}
        selectWorkspace={selectWorkspace}
        selectConversation={selectConversation}
        requestConversationNavigation={requestConversationNavigation}
        requestPageNavigation={requestPageNavigation}
        navigationGuardFocusTarget={navigationGuardFocusTarget}
        clearOpenedTask={() => setOpenedTask(null)}
        openRecentItem={openRecentItem}
        retryRecents={recents.retry}
        setSidebarMoreOpen={setSidebarMoreOpen}
        openAgentSettings={openAgentSettings}
        toggleNavigationHubPin={toggleNavigationHubPin}
        togglePinnedNavDestination={togglePinnedNavDestination}
      />

      <main id="main-content" tabIndex={-1} className="main-area" inert={mainAreaInert} aria-hidden={mainAreaInert || undefined}>
        {page !== "Conversations" && (
          <header className="topbar">
          <button
            ref={navigationTriggerRef}
            className="icon-button mobile-navigation-toggle"
            type="button"
            aria-label="Open main navigation"
            aria-controls="main-navigation"
            aria-expanded={navigationOpen}
            onClick={() => { setWorkbenchOpen(false); setNavigationOpen(true); }}
          >
            <span aria-hidden="true">☰</span>
            <span>Menu</span>
          </button>
          <div className="breadcrumbs"><span>LiteCowork</span><span className="crumb-separator">/</span><strong>{page === "Home" ? "New task" : page}</strong></div>
          <div className="topbar-actions">
            <button
              ref={workbenchTriggerRef}
              className="workbench-toggle"
              type="button"
              aria-label={workbenchShown ? "Hide side panel" : "Show side panel"}
              aria-controls="desktop-workbench"
              aria-expanded={workbenchShown}
              onClick={() => {
                if (workbenchNarrow) {
                  if (workbenchOpen) closeWorkbench();
                  else {
                    closeNavigation(false);
                    setWorkbenchOpen(true);
                  }
                } else {
                  setWorkbenchLayoutByWorkspace(current => ({ ...current, [workbenchLayoutKey]: !workbenchDesktopVisible }));
                }
              }}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="18" height="18" rx="2" /><path d="M15 3v18" /></svg>
              <span>Side panel</span>
            </button>
          </div>
        </header>
        )}

        <div
          className={`workspace-shell ${page === "Conversations" ? "is-conversation-page" : ""} ${workbenchShown ? "has-workbench" : ""}`}
          style={{ "--workbench-width": `${effectiveWorkbenchWidth}px` } as React.CSSProperties}
        >
          <div className="workspace-route-content" inert={routeContentInert} aria-hidden={routeContentInert || undefined}>
        <RouteErrorBoundary resetKey={page}>
        <Suspense fallback={<div className="page-loading" role="status">Loading…</div>}>
        {page === "Home" ? (
          <HomePage draft={draft} onDraftChange={(value) => { setDraft(value); setTaskSaveError(null); }} runtime={runtime} runtimeError={runtimeError} runtimeBusy={runtimeBusy} startRuntime={startRuntime} refreshRuntime={refreshRuntime} workspace={workspaces.find((workspace) => workspace.workspaceId === selectedWorkspaceId) ?? null} workspaceListState={workspaceListState} workspaceError={workspaceError} refreshWorkspaces={refreshWorkspaces} workspaceName={workspaceName} onWorkspaceNameChange={setWorkspaceName} workspaceCreateBusy={workspaceCreateBusy} pendingWorkspaceRequest={pendingWorkspaceRequest} createWorkspace={createWorkspace} workspacesCount={workspaces.length} coworkerApi={coworkerApi} coworkerSelection={homeCoworkerSelections[selectedWorkspaceId] ?? null} onCoworkerSelectionChange={updateHomeCoworkerSelection} taskInputs={taskInputSelections[selectedWorkspaceId] ?? []} onRemoveTaskInput={removeTaskInput} onOpenLibrary={() => requestPageNavigation("Library")} operatorReady={runtime?.operatorReady === true} taskSaving={taskSaving} taskSaveError={taskSaveError} hasPendingTaskSave={pendingTaskSave !== null} pendingTaskRetryMatches={pendingTaskMatchesComposer} onOpenPendingTask={openPendingTaskWorkspace} onClearPendingTaskAfterReview={clearPendingTaskAfterReview} onSaveTask={saveTask} onSettings={() => requestPageNavigation("Settings")} onOpenCoworkers={() => requestPageNavigation("Coworkers")} onWorkspaceUpdated={(updated) => updateWorkspaceProjection(current => current.map(item => item.workspaceId === updated.workspace_id && item.version <= updated.version ? { ...item, primaryCoworkerId: updated.primary_coworker_id, version: updated.version } : item))} onOpenWork={() => { setOpenedTask(null); requestPageNavigation("Work"); }} onOpenTask={(taskId) => { setOpenedTask({ workspaceId: selectedWorkspaceId, taskId }); requestPageNavigation("Work"); }} />
        ) : page === "Projects" ? (
          <WorkspaceProjectsPage
            workspaces={workspaces}
            selectedWorkspaceId={selectedWorkspaceId}
            listState={workspaceListState}
            error={workspaceError}
            runtimeReady={runtime?.operatorReady === true}
            busy={taskSaving}
            onRetry={() => void refreshWorkspaces()}
            onOpenSettings={() => requestPageNavigation("Settings")}
            onOpenWorkspace={(workspaceId) => {
              const navigated = requestConversationNavigation({ kind: "OPEN_WORKSPACE", workspaceId });
              if (navigationOpen) closeNavigation(navigated);
            }}
          />
        ) : page === "Conversations" ? (
          <ConversationsPage
            key={selectedWorkspaceId}
            workspaceId={selectedWorkspaceId}
            workspaceName={workspaces.find((workspace) => workspace.workspaceId === selectedWorkspaceId)?.name ?? "Workspace"}
            richPresentationEnabled={localPreferences.richPresentationEnabled}
            workspaceDefaultAgentBindingId={workspaces.find((workspace) => workspace.workspaceId === selectedWorkspaceId)?.defaultAgentBindingId ?? null}
            operatorReady={runtime?.operatorReady === true && Boolean(selectedWorkspaceId)}
            executionReady={isRuntimeExecutionReady({
              operatorReady: runtime?.operatorReady === true && Boolean(selectedWorkspaceId),
              runtimeId: runtime?.runtimeId,
              incarnationId: runtime?.localIncarnationId,
              lifecycleIdentity: runtimeLifecycle?.identity,
              lifecycleRuntimeId: runtimeLifecycle?.view.runtimeId,
              lifecycleIncarnationId: runtimeLifecycle?.view.incarnation.runtimeIncarnationId,
              availability: runtimeLifecycle?.view.availability,
              recoveryState: runtimeLifecycle?.view.incarnation.recoveryState,
            })}
            runtimeLifecycleLoading={runtimeLifecycleLoading}
            onRefreshRuntimeStatus={refreshRuntime}
            draft={conversationDrafts[selectedWorkspaceId] ?? ""}
            onDraftChange={value => setConversationDrafts(current => ({ ...current, [selectedWorkspaceId]: value }))}
            onOpenAgentSettings={() => requestPageNavigation("Settings")}
            selectedConversationId={selectedConversationId}
            newChatRequestId={newChatRequestId}
            onSelectConversation={selectConversation}
            onTaskCreated={(taskId) => {
              setOpenedTask({ workspaceId: selectedWorkspaceId, taskId });
              requestPageNavigation("Work");
            }}
            onOpenNavigation={() => { setWorkbenchOpen(false); setNavigationOpen(true); }}
            navigationTriggerRef={navigationTriggerRef}
            workbenchTriggerRef={workbenchTriggerRef}
            navigationOpen={navigationOpen}
            workbenchOpen={workbenchShown}
            onToggleWorkbench={() => {
              if (workbenchNarrow) {
                if (workbenchOpen) closeWorkbench();
                else {
                  closeNavigation(false);
                  setWorkbenchOpen(true);
                }
              } else {
                setWorkbenchLayoutByWorkspace(current => ({ ...current, [workbenchLayoutKey]: !workbenchDesktopVisible }));
              }
            }}
          />
        ) : page === "Recents" ? (
          <RecentsPage
            workspaceId={selectedWorkspaceId}
            runtimeReady={runtime?.operatorReady === true}
            sources={recents.sources}
            openingKey={openingRecentKey}
            openMessage={recentOpenMessage}
            onOpen={item => void openRecentItem(item)}
            onRetry={recents.retry}
            onLoadMore={recents.loadMore}
            onEnsureSaved={recents.ensureSavedArtifacts}
          />
        ) : page === "Work" ? (
          <WorkPage key={selectedWorkspaceId} selectedWorkspaceId={selectedWorkspaceId} workspaceName={workspaces.find((workspace) => workspace.workspaceId === selectedWorkspaceId)?.name ?? "Workspace"} resourceNameCache={resourceNameCache} artifactApi={artifactApi} coworkerApi={coworkerApi} operatorReady={runtime?.operatorReady === true} initialTaskId={openedTask?.workspaceId === selectedWorkspaceId ? openedTask.taskId : null} onOpenSourceConversation={(conversationId) => { selectConversation(conversationId); requestPageNavigation("Conversations"); }} onOpenNeedsYou={(taskId) => { setNeedsYouTaskFilter(taskId); setNeedsYouTab("DECISIONS"); requestPageNavigation("Needs You"); }} />
        ) : page === "Library" ? (
          <LibraryPage selectedWorkspaceId={selectedWorkspaceId} onSelectWorkspace={selectWorkspace} selectedWorkspaceIdRef={selectedWorkspaceIdRef} artifactApi={artifactApi} initialArtifactId={openedArtifact?.workspaceId === selectedWorkspaceId ? openedArtifact.artifactId : null} initialArtifactStatus={openedArtifact?.workspaceId === selectedWorkspaceId ? openedArtifact.libraryStatus : null} onDismissInitialArtifact={() => setOpenedArtifact(null)} onOpenArtifactSource={openArtifactSource} rootStatusRequestKeys={rootStatusRequestKeys} resourceIndexRequestKeys={resourceIndexRequestKeys} workspaceVersion={workspaces.find((workspace) => workspace.workspaceId === selectedWorkspaceId)?.version ?? null} operatorReady={runtime?.operatorReady === true} resources={resources} onRevisionCommitted={(updated) => {
            setResources((current) => current.map((item) => item.resourceId === updated.resourceId ? updated : item));
            onLibraryDraftCommitted();
          }} onDraftSaveFailure={onLibraryDraftSaveFailed} onRefreshResources={() => setResourceCatalogRefreshNonce((current) => current + 1)} selectedTaskInputs={taskInputSelections[selectedWorkspaceId] ?? []} onToggleTaskInput={toggleTaskInput} onClearTaskInputs={clearTaskInputs} onUseSelectedInTask={() => requestPageNavigation("Home")} nextCursor={resourceNextCursor} pageBusy={resourcePageBusy} onLoadMore={loadMoreResources} busy={resourceBusy} pausePending={resourcePausePending} onPauseImport={pauseResourceImport} message={resourceMessage} listFailed={resourceListFailed} uploadResumeForget={resourceUploadResumeForget} onForgetUploadResume={forgetResourceUploadResume} onFiles={importFiles} onPreview={previewText} onClosePreview={() => { previewGeneration.current += 1; setPreviewResourceId(null); setPreviewResourceRevisionId(null); setPreviewResourceName(null); setResourcePreview(null); setResourcePreviewHighlights(null); setPreviewError(null); }} previewResourceId={previewResourceId} previewResourceName={previewResourceName} preview={resourcePreview} previewHighlights={resourcePreviewHighlights} previewError={previewError} />
        ) : page === "Needs You" || page === "Notifications" ? (
          needsYouSurface
        ) : page === "Coworkers" && runtime?.operatorReady !== true && selectedWorkspaceId ? (
          <OperatorUnavailablePanel eyebrow="WORKSPACE" title="Coworkers" icon="◉" message="Start the local Runtime before loading or changing Coworker settings. No Coworker state is cached in this view." onOpenSettings={() => requestPageNavigation("Settings")} />
        ) : page === "Coworkers" ? (
          <CoworkerSettings
            api={coworkerApi}
            workspaceId={selectedWorkspaceId}
            workspaceVersion={workspaces.find((workspace) => workspace.workspaceId === selectedWorkspaceId)?.version ?? null}
            leadBindings={runtime?.operatorReady === true && agentBindingError === null ? agentBindings.filter(binding => binding.workspaceId === selectedWorkspaceId).map(binding => ({
              agent_binding_id: binding.agentBindingId,
              display_name: agentProfiles.find(profile => profile.agentProfileId === binding.agentProfileId)?.displayName ?? `Agent binding ${binding.agentBindingId}`,
              enabled: binding.enabled,
              lead_eligible: binding.leadEligible,
            } satisfies CoworkerLeadBindingOption)) : undefined}
            workerProfiles={runtime?.operatorReady === true && delegationProfilesReady && delegationProfileError === null
              ? delegationProfiles.filter(profile => profile.status !== "ARCHIVED").map(profile => ({
                  delegation_profile_id: profile.delegation_profile_id,
                  name: profile.name,
                  agent_binding_id: profile.agent_binding_id,
                  enabled: profile.status === "ENABLED",
                }))
              : undefined}
            workerProfilesError={delegationProfileError ?? (runtime?.operatorReady === true && !delegationProfilesReady ? "Loading worker profiles…" : null)}
            onWorkspaceUpdated={(updated: WorkspacePrimaryReceipt) => {
              updateWorkspaceProjection(current => current.map(workspace => workspace.workspaceId === updated.workspace_id
                ? { ...workspace, primaryCoworkerId: updated.primary_coworker_id, version: updated.version }
                : workspace));
            }}
          />
        ) : page === "Dashboard" && (!selectedWorkspaceId || runtime?.operatorReady !== true) ? (
          <OperatorUnavailablePanel eyebrow="WORKSPACE" title="Dashboard" icon="▦" message="Start the local Runtime and select a Workspace to read dashboard projections. No value is cached or invented in this view." onOpenSettings={() => requestPageNavigation("Settings")} />
        ) : page === "Dashboard" ? (
          <WorkspaceDashboard key={selectedWorkspaceId} workspaceId={selectedWorkspaceId} storage={window.localStorage} sources={dashboardSources} />
        ) : page === "Goals" ? (
          <GoalsPage key={selectedWorkspaceId} api={goalApi} workspaceId={selectedWorkspaceId} initialGoalId={openedGoalId} onOpenTask={(taskId) => {
            setOpenedTask({ workspaceId: selectedWorkspaceId, taskId });
            requestPageNavigation("Work");
          }} />
        ) : page === "Ideas" && !selectedWorkspaceId ? (
          <div className="page-content subpage-content"><div className="eyebrow">IDEAS</div><h1>Ideas</h1><section className="subpage-panel empty-panel"><div className="empty-icon" aria-hidden="true">✦</div><h2>Select a Workspace</h2><p>Create or select a Workspace in Settings to view saved Suggestions.</p><button className="text-button" type="button" onClick={() => requestPageNavigation("Settings")}>Open Workspace settings <span aria-hidden="true">→</span></button></section></div>
        ) : page === "Ideas" && runtime?.operatorReady !== true && selectedWorkspaceId ? (
          <OperatorUnavailablePanel eyebrow="IDEAS" title="Ideas" icon="✦" message="Start the local Runtime to load saved Suggestions. This view never starts work." onOpenSettings={() => requestPageNavigation("Settings")} />
        ) : page === "Ideas" && suggestionApi ? (
          <SuggestionsPage key={selectedWorkspaceId} api={suggestionApi} onTaskAccepted={(taskId) => {
            setOpenedTask({ workspaceId: selectedWorkspaceId, taskId });
            requestPageNavigation("Work");
          }} />
        ) : page === "Routines" && runtime?.operatorReady !== true && selectedWorkspaceId ? (
          <OperatorUnavailablePanel eyebrow="WORKSPACE RESPONSIBILITIES" title="Routines" icon="↻" message="Start the local Runtime to load or change Routine definitions. Run now can save a Task in READY state; planning and agent execution are not available yet." onOpenSettings={() => requestPageNavigation("Settings")} />
        ) : page === "Routines" ? (
          <RoutinesPage key={selectedWorkspaceId} api={routineApi} workspaceId={selectedWorkspaceId} resources={resources} resourcesNextCursor={resourceNextCursor} resourcesPageBusy={resourcePageBusy} onLoadMoreResources={loadMoreResources}
            automationTemplateFlow={automationTemplateFlow?.workspaceId === selectedWorkspaceId ? automationTemplateFlow : null}
            onAutomationTemplateRoutineSaved={(routineId, revision) => setAutomationTemplateFlow(current => current?.workspaceId === selectedWorkspaceId ? { ...current, routineId, routineRevision: revision } : current)}
            onContinueAutomationTemplate={() => requestPageNavigation("Automations")}
            onCancelAutomationTemplate={() => setAutomationTemplateFlow(null)}
            onOpenTask={(task) => {
            if (task.workspace_id !== selectedWorkspaceId || task.status !== "READY" || !task.task_id) return;
            setOpenedTask({ workspaceId: task.workspace_id, taskId: task.task_id });
            requestPageNavigation("Work");
          }} />
        ) : page === "Discover" && !selectedWorkspaceId ? (
          <div className="page-content subpage-content"><div className="eyebrow">CAPABILITIES</div><h1>Discover</h1><section className="subpage-panel empty-panel"><div className="empty-icon" aria-hidden="true">⌕</div><h2>Select a Workspace</h2><p>Choose a Workspace to view local skills and observed capability hosts.</p><button className="text-button" type="button" onClick={() => requestPageNavigation("Settings")}>Open Workspace settings <span aria-hidden="true">→</span></button></section></div>
        ) : page === "Discover" && runtime?.operatorReady !== true ? (
          <OperatorUnavailablePanel eyebrow="CAPABILITIES" title="Discover" icon="⌕" message="Start the local Runtime to read workspace-scoped capabilities. Discover never installs or authorizes a catalog entry." onOpenSettings={() => requestPageNavigation("Settings")} />
        ) : page === "Discover" && discoverApi ? (
          <DiscoverPage key={selectedWorkspaceId} api={discoverApi} connectionsApi={connectionsApi} onOpenNeedsYou={() => { requestPageNavigation("Needs You"); }} />
        ) : page === "Automations" && runtime?.operatorReady !== true && selectedWorkspaceId ? (
          <OperatorUnavailablePanel eyebrow="WORKSPACE RESPONSIBILITIES" title="Automations" icon="◷" message="Start the local Runtime before loading Automation definitions. No Automation state is cached in this view." onOpenSettings={() => requestPageNavigation("Settings")} />
        ) : page === "Automations" ? (
          <AutomationsPage key={selectedWorkspaceId} api={automationApi} workspaceId={selectedWorkspaceId} resources={resources} resourcesNextCursor={resourceNextCursor} resourcesPageBusy={resourcePageBusy} onLoadMoreResources={loadMoreResources}
            templateFlow={automationTemplateFlow?.workspaceId === selectedWorkspaceId ? automationTemplateFlow : null}
            onStartTemplate={(starterId: AutomationStarterId) => {
              setAutomationTemplateFlow({ workspaceId: selectedWorkspaceId, starterId, routineId: null, routineRevision: null });
              requestPageNavigation("Routines");
            }}
            onResumeTemplateRoutine={() => requestPageNavigation("Routines")}
            onCompleteTemplateFlow={() => setAutomationTemplateFlow(null)}
            onOpenTask={(taskId) => {
            setOpenedTask({ workspaceId: selectedWorkspaceId, taskId });
            requestPageNavigation("Work");
          }} />
        ) : page === "Settings" ? (
          <SettingsView stopPreview={stopPreview} onPreviewStop={previewRuntimeStop} runtimeStop={runtimeStop} onStopRuntime={requestRuntimeStop} localPreferences={localPreferences} onChangeLocalPreferences={changeLocalPreferences} categoryRequest={settingsCategoryRequest} onCategoryRequestConsumed={consumeSettingsCategoryRequest} runtime={runtime} runtimeLifecycle={runtimeLifecycle?.identity === `${runtime?.runtimeId}:${runtime?.localIncarnationId}` ? runtimeLifecycle.view : null} runtimeLifecycleLoading={runtimeLifecycleLoading} runtimeLifecycleError={runtimeLifecycleError} runtimeError={runtimeError} runtimeBusy={runtimeBusy} startRuntime={startRuntime} refreshRuntime={refreshRuntime} agents={agentInstallations} agentError={agentInstallationError} refreshAgents={refreshAgentInstallations} agentProfiles={agentProfiles} agentProfileError={agentProfileError} runtimeInventoryStreamStatus={runtimeInventoryStreamStatus} agentBindings={agentBindings} agentBindingError={agentBindingError} agentActionMessage={agentActionFeedbackForWorkspace(agentActionFeedback, selectedWorkspaceId).message} agentActionError={agentActionFeedbackForWorkspace(agentActionFeedback, selectedWorkspaceId).error} agentActionBusy={agentActionFeedbackForWorkspace(agentActionFeedback, selectedWorkspaceId).busy} onProbeCodex={probeCodexProfile} onProbeOpenCode={probeOpenCodeProfile} onRefreshAgentProfiles={() => refreshAgentProfiles(selectedWorkspaceId)} onRefreshAgentBindings={async () => { await refreshAgentBindings(selectedWorkspaceId); }} onCreateAgentBinding={createAgentBinding} onEnableAgentBinding={enableAgentBinding} onDisableAgentBinding={disableAgentBinding} runtimeBindings={runtimeBindings} runtimeBindingError={runtimeBindingError} runtimeBindingsLoading={runtimeBindingsLoading} runtimeEnrollmentBusy={runtimeEnrollmentBusy} runtimeEnrollmentMessage={runtimeEnrollmentMessage} runtimeEnrollmentError={runtimeEnrollmentError} onEnrollLocalRuntime={enrollLocalRuntime} onRefreshRuntimeBindings={() => refreshRuntimeBindings(selectedWorkspaceId)} workspaces={workspaces} workspaceListState={workspaceListState} workspaceError={workspaceError} refreshWorkspaces={refreshWorkspaces} workspaceName={workspaceName} setWorkspaceName={setWorkspaceName} createWorkspace={createWorkspace} workspaceCreateBusy={workspaceCreateBusy} workspaceCreatePending={pendingWorkspaceRequest !== null} selectedWorkspaceId={selectedWorkspaceId} onSelectWorkspace={selectWorkspace} onUpdatePolicy={updateWorkspacePolicy} policyBusy={workspacePolicyBusy} policyRetryPending={workspacePolicyRequests.some(request => request.workspaceId === selectedWorkspaceId && request.expectedVersion === workspaces.find(item => item.workspaceId === selectedWorkspaceId)?.version && request.replicationPolicy === "LOCAL_ONLY")} onArchiveWorkspace={archiveWorkspace} archiveBusy={workspaceArchiveBusy} onRenameWorkspace={renameWorkspace} renameBusy={workspaceRenameBusy} renameError={workspaceRenameError} onClearRenameError={() => setWorkspaceRenameError(null)} onOpenNotifications={() => requestPageNavigation("Notifications")} onSetDefaultAgentBinding={setWorkspaceDefaultAgent} defaultAgentBusy={workspaceDefaultAgentBusy} instructions={instructionText} onInstructionsChange={changeWorkspaceInstructions} instructionHistory={workspaceInstructions} instructionMessage={instructionMessage} instructionBusy={instructionBusy} onSaveInstructions={saveWorkspaceInstructions} latestInstructionsAfterConflict={latestInstructionsAfterConflict} onUseLatestInstructions={useLatestWorkspaceInstructions} />
        ) : (
          <PlaceholderPage page={page} onSettings={() => requestPageNavigation("Settings")} />
        )}
        </Suspense>
        </RouteErrorBoundary>
          </div>
          <AppWorkbenchColumn
            selectedWorkspaceId={selectedWorkspaceId}
            workbenchShown={workbenchShown}
            workbenchNarrow={workbenchNarrow}
            workbenchOpen={workbenchOpen}
            workbenchFullView={workbenchFullView}
            setWorkbenchFullView={setWorkbenchFullView}
            isDraggingWorkbench={isDraggingWorkbench}
            setIsDraggingWorkbench={setIsDraggingWorkbench}
            workbenchContainerWidth={workbenchContainerWidth}
            effectiveWorkbenchWidth={effectiveWorkbenchWidth}
            workbenchWidthBounds={workbenchWidthBounds}
            latestWorkbenchWidthRef={latestWorkbenchWidthRef}
            setWorkbenchWidth={setWorkbenchWidth}
            setHasPreferredWorkbenchWidth={setHasPreferredWorkbenchWidth}
            workbenchPanelRef={workbenchPanelRef}
            setWorkbenchHasActiveTab={setWorkbenchHasActiveTab}
            closeWorkbench={closeWorkbench}
            setWorkbenchLayoutByWorkspace={setWorkbenchLayoutByWorkspace}
            workbenchLayoutKey={workbenchLayoutKey}
            resources={resources}
            resourceNextCursor={resourceNextCursor}
            resourcePageBusy={resourcePageBusy}
            resourceBusy={resourceBusy}
            resourceListFailed={resourceListFailed}
            previewResourceId={previewResourceId}
            previewResourceRevisionId={previewResourceRevisionId}
            resourcePreview={resourcePreview}
            previewError={previewError}
            requestPageNavigation={requestPageNavigation}
            clearOpenedTask={() => setOpenedTask(null)}
            loadMoreResources={() => { void loadMoreResources(); }}
            refreshResources={() => setResourceCatalogRefreshNonce(current => current + 1)}
            previewResource={resource => { void previewText(resource.resourceId, resource.displayName, resource.resourceRevisionId); }}
            closePreview={() => {
              previewGeneration.current += 1;
              setPreviewResourceId(null);
              setPreviewResourceRevisionId(null);
              setPreviewResourceName(null);
              setResourcePreview(null);
              setResourcePreviewHighlights(null);
              setPreviewError(null);
            }}
          />
        </div>
      </main>
      <AppOverlays
        pendingLibraryNavigation={pendingLibraryNavigation}
        stayInLibrary={stayInLibrary}
        saveLibraryDraftBeforeNavigation={saveLibraryDraftBeforeNavigation}
        discardLibraryDraftAndNavigate={discardLibraryDraftAndNavigate}
        searchPaletteOpen={searchPaletteOpen}
        recentChats={recents.sources.chats.items}
        workspaces={workspaces}
        selectedWorkspaceId={selectedWorkspaceId}
        needsYouOpenCount={needsYouOpenCount}
        needsYouOpenHasMore={needsYouOpenHasMore}
        closeSearchPalette={closeSearchPalette}
        navigationOpen={navigationOpen}
        closeNavigation={closeNavigation}
        openRecentItem={openRecentItem}
        requestConversationNavigation={requestConversationNavigation}
        requestPageNavigation={requestPageNavigation}
      />
    </div>
  );
}


export default App;
