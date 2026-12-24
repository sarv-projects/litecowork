import { useCallback, useEffect, useLayoutEffect, useRef, useState, type Ref } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { PresentationStreamState, TransientTurn } from "../presentation/presentation-stream";
import { appendConversationListPage, appendConversationPage, conversationDraftScope, ConversationCreateRequestCache, ConversationRequestEpochs, ConversationWorkspaceSelectionEpochs, mergeConversationStreamSnapshot, parseConversationListPage, parseConversationList, parseConversationSnapshot, parseConversationSendOutcome, parsePendingConversationSends, pendingConversationSendText, retainPendingConversationSend, restorePendingConversationAttachmentChips, type ConversationMessageView, type ConversationSnapshotView, type ConversationSummary, type PendingConversationCreate, type PendingConversationFirstTurn, type PendingConversationSend } from "./conversation-view";
import {
  messageText,
  semanticText,
  type ConversationAgentBindingPage,
  type ConversationAgentCatalogStatus,
  type ConversationAgentMutationNotice,
  type ConversationAgentProfilePage,
} from "./ConversationMessageParts";
import { ConversationStreamController, type ConversationStreamDriver, type StreamEnvelope } from "./conversation-stream";
import { buildConversationAgentChoices, type ConversationAgentBindingOption, type ConversationAgentProfileOption } from "./conversation-agent-selection";
import {
  isSendEligible,
  isTurnOccupyingComposer,
  retryTarget,
  stopTarget,
  turnStatusLabel,
} from "./conversation-turn-state";
import { attachmentRefusalNotice, toResourceRefs, type AttachmentChip } from "./conversation-attachments";
import { shouldAutoSelectFirstConversation } from "./conversation-selection";
import type { ConversationListDisplayStatus } from "../shell/RecentChatsSidebar";
import type { TaskPromotionSource } from "./task-promotion";
import { ConversationTaskPromotionDialog } from "./ConversationTaskPromotionDialog";
import {
  emptyNativePermissionState,
  endLiveNativePermissions,
  requireNativePermissionSnapshot,
  reduceNativePermissionFrame,
  type NativePermissionDecision,
  type NativePermissionScope,
  type NativePermissionState,
} from "../needs-you/native-permission";
import { useConversationAgentSurface } from "./useConversationAgentSurface";
import { useConversationAttachmentPicker } from "./useConversationAttachmentPicker";
import { useConversationNativePermissions } from "./useConversationNativePermissions";
import { useConversationTurnProjections } from "./useConversationTurnProjections";
import { useConversationScroll } from "./useConversationScroll";
import { ConversationHeaderAndBanners } from "./ConversationHeaderAndBanners";
import { ConversationStreamView } from "./ConversationStreamView";
import { ConversationComposerCard } from "./ConversationComposerCard";
import "./conversations-page.css";

// Keep ambiguous create receipts across keyed Workspace page remounts for this app session.
const pendingCreates = new ConversationCreateRequestCache();
const conversationWorkspaceSelections = new ConversationWorkspaceSelectionEpochs();


export function ConversationsPage({
  workspaceId,
  workspaceName,
  richPresentationEnabled = true,
  operatorReady,
  executionReady,
  runtimeLifecycleLoading,
  onRefreshRuntimeStatus,
  draft,
  onDraftChange,
  onOpenAgentSettings: _onOpenAgentSettings,
  workspaceDefaultAgentBindingId = null,
  selectedConversationId: externalSelectedId = null,
  newChatRequestId,
  onSelectConversation,
  onTaskCreated,
  onConversationsLoaded,
  onConversationListStatusChange,
  onRegisterLoadMoreConversations,
  onRegisterRefreshConversationList,
  onConversationListPaginationChange,
  onToggleWorkbench,
  workbenchTriggerRef,
  onOpenNavigation,
  navigationTriggerRef,
  navigationOpen = false,
  workbenchOpen = false,
}: {
  workspaceId: string;
  workspaceName: string;
  richPresentationEnabled?: boolean;
  operatorReady: boolean;
  executionReady: boolean;
  runtimeLifecycleLoading: boolean;
  onRefreshRuntimeStatus: () => Promise<void>;
  draft: string;
  onDraftChange: (value: string) => void;
  onOpenAgentSettings: () => void;
  workspaceDefaultAgentBindingId?: string | null;
  selectedConversationId?: string | null;
  newChatRequestId: number;
  onSelectConversation?: (id: string | null) => void;
  onTaskCreated?: (taskId: string) => void;
  onConversationsLoaded?: (items: ConversationSummary[]) => void;
  onConversationListStatusChange?: (workspaceId: string, status: ConversationListDisplayStatus) => void;
  onRegisterLoadMoreConversations?: (handler: (() => void) | null) => void;
  onRegisterRefreshConversationList?: (handler: (() => void) | null) => void;
  onConversationListPaginationChange?: (workspaceId: string, hasMore: boolean, loading: boolean) => void;
  onToggleWorkbench?: () => void;
  workbenchTriggerRef?: Ref<HTMLButtonElement>;
  onOpenNavigation?: () => void;
  navigationTriggerRef?: Ref<HTMLButtonElement>;
  navigationOpen?: boolean;
  workbenchOpen?: boolean;
}) {
  const turnPresentationPreference = richPresentationEnabled ? "RICH" : "SIMPLE";
  const [items, setItems] = useState<ConversationSummary[]>([]);
  const [listCursor, setListCursor] = useState<string | null>(null);
  const [loadingMoreConversations, setLoadingMoreConversations] = useState(false);
  
  const [selectedId, setSelectedId] = useState<string | null>(externalSelectedId);
  const selectedConversationId = useRef<string | null>(selectedId);
  const lastNewChatRequestId = useRef(0);
  const suppressAutoSelectFirstConversation = useRef(false);
  const [newChatAgentBindingId, setNewChatAgentBindingId] = useState<string | null>(null);
  const newChatWorkspace = useRef(workspaceId);
  const [conversationDrafts, setConversationDrafts] = useState<Record<string, string>>({});
  const [agentBindings, setAgentBindings] = useState<ConversationAgentBindingOption[]>([]);
  const [agentProfiles, setAgentProfiles] = useState<ConversationAgentProfileOption[]>([]);
  const [agentCatalogStatus, setAgentCatalogStatus] = useState<ConversationAgentCatalogStatus>("LOADING");
  const [_agentCatalogError, setAgentCatalogError] = useState<string | null>(null);
  const [agentCatalogAttempt, _setAgentCatalogAttempt] = useState(0);
  const [agentMutationNotice, setAgentMutationNotice] = useState<ConversationAgentMutationNotice | null>(null);
  const agentMutationLock = useRef(false);
  const [copiedMessageId, setCopiedMessageId] = useState<string | null>(null);
  const copyFeedbackTimerRef = useRef<number | null>(null);
  const [agentSwitchHint, setAgentSwitchHint] = useState<string | null>(null);
  const agentSwitchHintTimerRef = useRef<number | null>(null);
  const agentSelectRef = useRef<HTMLSelectElement | null>(null);
  const [snapshot, setSnapshot] = useState<ConversationSnapshotView | null>(null);
  const [taskPromotionSource, setTaskPromotionSource] = useState<TaskPromotionSource | null>(null);
  const [richPresentationEpochs, setRichPresentationEpochs] = useState<Map<string, number>>(() => new Map());
  const [busy, setBusy] = useState(false);
  const [, setListStatus] = useState<ConversationListDisplayStatus>("LOADING");
  const listStatusRef = useRef<ConversationListDisplayStatus>("LOADING");
  const [createJournalStatus, setCreateJournalStatus] = useState<"LOADING" | "READY" | "FAILED">("LOADING");
  const [createJournalAttempt, setCreateJournalAttempt] = useState(0);
  const [pendingCreateRequests, setPendingCreateRequests] = useState<PendingConversationCreate[]>([]);
  const [pendingConversationSends, setPendingConversationSends] = useState<PendingConversationSend[]>([]);
  const [sendJournalStatus, setSendJournalStatus] = useState<"LOADING" | "READY" | "FAILED">("LOADING");
  const [sendJournalAttempt, setSendJournalAttempt] = useState(0);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [createReceiptError, setCreateReceiptError] = useState<{ workspaceId: string; requestId: string; message: string } | null>(null);
  const [snapshotLoadedKey, setSnapshotLoadedKey] = useState<string | null>(null);
  const [presentationStream, setPresentationStream] = useState<PresentationStreamState | null>(null);
  const [presentationStreamKey, setPresentationStreamKey] = useState<string | null>(null);
  const [streamStatus, setStreamStatus] = useState<"CONNECTING" | "LIVE" | "RECONNECTING" | null>(null);
  const [nativePermissionRecord, setNativePermissionRecord] = useState<{ key: string; state: NativePermissionState } | null>(null);
  const [nativePermissionActions, setNativePermissionActions] = useState<Record<string, NativePermissionDecision>>({});
  const [nativePermissionSnapshotError, setNativePermissionSnapshotError] = useState(false);
  const nativePermissionScopeRef = useRef<NativePermissionScope | null>(null);
  const lastPermissionAutoRefreshKey = useRef<string | null>(null);
  const permissionActionLock = useRef(new Set<string>());
  const taskPromotionTriggers = useRef(new Map<string, HTMLButtonElement>());
  const requests = useRef(new ConversationRequestEpochs());
  const activeListEpoch = useRef<number | null>(null);
  const activeSnapshotEpoch = useRef<number | null>(null);
  const previousOperatorReady = useRef(operatorReady);
  const preserveOnReconnect = useRef(false);
  const snapshotLoadedKeyRef = useRef(snapshotLoadedKey);
  snapshotLoadedKeyRef.current = snapshotLoadedKey;
  const externalSelectedIdRef = useRef(externalSelectedId);
  externalSelectedIdRef.current = externalSelectedId;
  const mounted = useRef(false);
  const activeWorkspace = useRef(workspaceId);
  const latestDraft = useRef(draft);
  latestDraft.current = draft;
  activeWorkspace.current = workspaceId;
  selectedConversationId.current = selectedId;

  useLayoutEffect(() => {
    if (lastNewChatRequestId.current === newChatRequestId) return;
    lastNewChatRequestId.current = newChatRequestId;
    suppressAutoSelectFirstConversation.current = true;
    setSelectedId(null);
    setSnapshot(null);
    setSnapshotLoadedKey(null);
  }, [newChatRequestId]);

  const reportListStatus = useCallback((status: ConversationListDisplayStatus) => {
    listStatusRef.current = status;
    setListStatus(status);
    onConversationListStatusChange?.(workspaceId, status);
  }, [onConversationListStatusChange, workspaceId]);

  const streamBottomRef = useRef<HTMLDivElement>(null);
  const streamContainerRef = useRef<HTMLDivElement>(null);

  const openTaskPromotion = useCallback((source: TaskPromotionSource) => {
    setTaskPromotionSource(source);
  }, []);

  const closeTaskPromotion = useCallback(() => {
    const messageId = taskPromotionSource?.agentMessageId;
    setTaskPromotionSource(null);
    if (messageId) requestAnimationFrame(() => taskPromotionTriggers.current.get(messageId)?.focus());
  }, [taskPromotionSource]);

  useEffect(() => () => {
    if (copyFeedbackTimerRef.current !== null) window.clearTimeout(copyFeedbackTimerRef.current);
    if (agentSwitchHintTimerRef.current !== null) window.clearTimeout(agentSwitchHintTimerRef.current);
  }, []);

  useEffect(() => {
    setAgentSwitchHint(null);
    if (agentSwitchHintTimerRef.current !== null) {
      window.clearTimeout(agentSwitchHintTimerRef.current);
      agentSwitchHintTimerRef.current = null;
    }
  }, [selectedId, workspaceId]);

  const copyAssistantMessage = useCallback(async (message: ConversationMessageView) => {
    const text = semanticText(message) || messageText(message);
    if (!text.trim()) return;
    let copied = false;
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        copied = true;
      }
    } catch {
      copied = false;
    }
    if (!copied && typeof document !== "undefined") {
      try {
        const helper = document.createElement("textarea");
        helper.value = text;
        helper.setAttribute("readonly", "");
        helper.style.position = "fixed";
        helper.style.opacity = "0";
        document.body.appendChild(helper);
        helper.select();
        copied = document.execCommand("copy");
        document.body.removeChild(helper);
      } catch {
        copied = false;
      }
    }
    if (!copied) return;
    setCopiedMessageId(message.message_id);
    if (copyFeedbackTimerRef.current !== null) window.clearTimeout(copyFeedbackTimerRef.current);
    copyFeedbackTimerRef.current = window.setTimeout(() => {
      setCopiedMessageId(current => current === message.message_id ? null : current);
      copyFeedbackTimerRef.current = null;
    }, 1800);
  }, []);

  const focusAgentSwitcher = useCallback(() => {
    const select = agentSelectRef.current;
    select?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
    select?.focus();
    setAgentSwitchHint("Choose another native agent below to hand off the next turn.");
    if (agentSwitchHintTimerRef.current !== null) window.clearTimeout(agentSwitchHintTimerRef.current);
    agentSwitchHintTimerRef.current = window.setTimeout(() => {
      setAgentSwitchHint(null);
      agentSwitchHintTimerRef.current = null;
    }, 5000);
  }, []);

  const reloadPendingConversationSends = useCallback(async (requestWorkspaceId: string) => {
    const value = await invoke<unknown>("list_pending_conversation_sends", {});
    const parsed = parsePendingConversationSends(value);
    if (activeWorkspace.current === requestWorkspaceId) {
      setPendingConversationSends(parsed);
      setSendJournalStatus("READY");
    }
    return parsed;
  }, []);

  const acknowledgePendingConversationSend = async (request: PendingConversationSend): Promise<boolean> => {
    try {
      await invoke<void>("acknowledge_conversation_send", {
        workspaceId: request.workspaceId,
        conversationId: request.conversationId,
        requestId: request.requestId,
      });
    } catch {
      try {
        const remaining = await reloadPendingConversationSends(request.workspaceId);
        return !remaining.some(send =>
          send.workspaceId === request.workspaceId
          && send.conversationId === request.conversationId
          && send.requestId === request.requestId);
      } catch {
        if (activeWorkspace.current === request.workspaceId) {
          setPendingConversationSends(current => retainPendingConversationSend(current, request));
          setSendJournalStatus("FAILED");
        }
        return false;
      }
    }
    setPendingConversationSends(current => current.filter(send =>
      send.workspaceId !== request.workspaceId
      || send.conversationId !== request.conversationId
      || send.requestId !== request.requestId));
    return true;
  };

  useEffect(() => {
    if (externalSelectedId !== undefined && externalSelectedId !== null && externalSelectedId !== selectedId) {
      suppressAutoSelectFirstConversation.current = false;
      setSelectedId(externalSelectedId);
    } else if (externalSelectedId !== undefined && externalSelectedId !== null) {
      suppressAutoSelectFirstConversation.current = false;
    }
  }, [externalSelectedId, selectedId]);

  useEffect(() => {
    onSelectConversation?.(selectedId);
  }, [selectedId, onSelectConversation]);
  useEffect(() => {
    if (!workspaceId || !operatorReady) {
      setAgentCatalogStatus("OFFLINE");
      return;
    }
    let current = true;
    const requestWorkspaceId = workspaceId;
    setAgentCatalogStatus("LOADING");
    setAgentCatalogError(null);
    void Promise.all([
      invoke<ConversationAgentBindingPage>("list_agent_bindings", { workspaceId: requestWorkspaceId }),
      invoke<ConversationAgentProfilePage>("list_agent_profiles", { workspaceId: requestWorkspaceId }),
    ]).then(([bindingPage, profilePage]) => {
      if (!current || activeWorkspace.current !== requestWorkspaceId) return;
      if (!bindingPage || !Array.isArray(bindingPage.items)
        || !profilePage || !Array.isArray(profilePage.items)) {
        throw new Error("The local Runtime returned an invalid agent catalog.");
      }
      setAgentBindings(bindingPage.items);
      setAgentProfiles(profilePage.items);
      setAgentCatalogStatus("READY");
    }).catch(cause => {
      if (!current || activeWorkspace.current !== requestWorkspaceId) return;
      setAgentCatalogStatus("FAILED");
      setAgentCatalogError(cause instanceof Error ? cause.message : String(cause));
    });
    return () => { current = false; };
  }, [agentCatalogAttempt, operatorReady, workspaceId]);
  const selectionKey = workspaceId && selectedId ? conversationDraftScope(workspaceId, selectedId) : null;
  const composerDraftKey = selectionKey;
  const composerDraft = composerDraftKey ? conversationDrafts[composerDraftKey] ?? "" : draft;
  const attachmentDraftKey = workspaceId
    ? conversationDraftScope(workspaceId, selectedId ?? "__new_chat_draft__")
    : null;

  useEffect(() => {
    if (newChatWorkspace.current === workspaceId) return;
    newChatWorkspace.current = workspaceId;
    setNewChatAgentBindingId(null);
  }, [workspaceId]);

  useLayoutEffect(() => {
    conversationWorkspaceSelections.select(workspaceId);
  }, [workspaceId]);

  useEffect(() => {
    if (!operatorReady || !workspaceId) {
      setPendingCreateRequests([]);
      setPendingConversationSends([]);
      setCreateJournalStatus("READY");
      setSendJournalStatus("READY");
      return;
    }
    let current = true;
    const requestWorkspaceId = workspaceId;
    setCreateJournalStatus("LOADING");
    void invoke<unknown>("list_pending_conversation_creates", {})
      .then(value => {
        if (!current || activeWorkspace.current !== requestWorkspaceId) return;
        setPendingCreateRequests(pendingCreates.replace(value));
        setCreateJournalStatus("READY");
      })
      .catch(cause => {
        if (!current || activeWorkspace.current !== requestWorkspaceId) return;
        setCreateJournalStatus("FAILED");
        setError(cause instanceof Error ? cause.message : String(cause));
      });
    setSendJournalStatus("LOADING");
    void reloadPendingConversationSends(requestWorkspaceId)
      .catch(cause => {
        if (!current || activeWorkspace.current !== requestWorkspaceId) return;
        setSendJournalStatus("FAILED");
        setError(cause instanceof Error ? cause.message : String(cause));
      });
    return () => { current = false; };
  }, [createJournalAttempt, operatorReady, reloadPendingConversationSends, sendJournalAttempt, workspaceId]);

  const refresh = useCallback(async (preserveCurrent = false) => {
    const current = requests.current.beginList();
    activeListEpoch.current = current;
    setLoadingMoreConversations(false);
    if (!operatorReady || !workspaceId) {
      setBusy(false);
      if (!workspaceId) {
        setItems([]);
        setListCursor(null);
        setLoadingMoreConversations(false);
        setSnapshot(null);
        setSnapshotLoadedKey(null);
        setSelectedId(null);
        reportListStatus("READY");
      } else {
        reportListStatus("UNAVAILABLE");
      }
      return;
    }
    if (!preserveCurrent) {
      setListCursor(null);
      setSnapshot(null);
      setSnapshotLoadedKey(null);
    }
    reportListStatus("LOADING");
    setBusy(true); setError(null);
    try {
      const response = await invoke<unknown>("list_conversations", { workspaceId, cursor: null });
      if (activeWorkspace.current !== workspaceId || !requests.current.isCurrentList(current)) return;
      const page = parseConversationListPage(response, workspaceId);
      setItems(page.items);
      onConversationsLoaded?.(page.items);
      setListCursor(page.next_cursor);
      setLoadingMoreConversations(false);
      const currentExternalSelectedId = externalSelectedIdRef.current;
      if (currentExternalSelectedId !== null && currentExternalSelectedId !== undefined) {
        if (!page.items.some(item => item.conversation_id === currentExternalSelectedId)) setSelectedId(null);
      }
      if (shouldAutoSelectFirstConversation(currentExternalSelectedId, suppressAutoSelectFirstConversation.current)) {
        setSelectedId(page.items[0]?.conversation_id ?? null);
      }
      reportListStatus("READY");
    } catch (cause) {
      if (activeWorkspace.current === workspaceId && requests.current.isCurrentList(current)) {
        reportListStatus("FAILED");
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally { if (activeWorkspace.current === workspaceId && requests.current.isCurrentList(current)) setBusy(false); }
  }, [operatorReady, reportListStatus, workspaceId]);

  const loadMoreConversations = useCallback(async () => {
    const cursor = listCursor;
    const current = activeListEpoch.current;
    if (!cursor || !operatorReady || loadingMoreConversations || current === null
      || !requests.current.isCurrentList(current)) return;

    const requestWorkspaceId = workspaceId;
    setLoadingMoreConversations(true);
    try {
      const value = await invoke<unknown>("list_conversations", { workspaceId: requestWorkspaceId, cursor });
      if (activeWorkspace.current !== requestWorkspaceId || !requests.current.isCurrentList(current)) return;
      const page = parseConversationListPage(value, requestWorkspaceId);
      if (page.next_cursor === cursor) {
        throw new Error("Conversation list did not advance its pagination cursor.");
      }
      const merged = appendConversationListPage({ items, next_cursor: cursor }, page);
      setItems(merged.items);
      onConversationsLoaded?.(merged.items);
      setListCursor(page.next_cursor);
    } catch (cause) {
      if (activeWorkspace.current === requestWorkspaceId && requests.current.isCurrentList(current)) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (activeWorkspace.current === requestWorkspaceId && requests.current.isCurrentList(current)) {
        setLoadingMoreConversations(false);
      }
    }
  }, [items, listCursor, loadingMoreConversations, onConversationsLoaded, operatorReady, workspaceId]);

  useEffect(() => {
    onRegisterLoadMoreConversations?.(loadMoreConversations);
    return () => onRegisterLoadMoreConversations?.(null);
  }, [loadMoreConversations, onRegisterLoadMoreConversations]);

  useEffect(() => {
    onRegisterRefreshConversationList?.(() => { void refresh(); });
    return () => {
      onRegisterRefreshConversationList?.(null);
      if (listStatusRef.current === "LOADING") {
        listStatusRef.current = "IDLE";
        onConversationListStatusChange?.(workspaceId, "IDLE");
      }
    };
  }, [onConversationListStatusChange, onRegisterRefreshConversationList, refresh, workspaceId]);

  useEffect(() => {
    onConversationListPaginationChange?.(workspaceId, listCursor !== null, loadingMoreConversations);
  }, [listCursor, loadingMoreConversations, onConversationListPaginationChange, workspaceId]);

  useEffect(() => {
    const reconnecting = !previousOperatorReady.current && operatorReady;
    previousOperatorReady.current = operatorReady;
    preserveOnReconnect.current = reconnecting;
    void refresh(reconnecting);
    return () => { requests.current.invalidateList(); };
  }, [operatorReady, refresh]);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  
  useEffect(() => {
    const current = requests.current.beginSnapshot();
    activeSnapshotEpoch.current = current;
    setLoadingMore(false);
    if (!operatorReady) {
      setBusy(false);
      if (snapshotLoadedKeyRef.current !== selectionKey) {
        setSnapshot(null);
        setSnapshotLoadedKey(null);
      }
      return () => { requests.current.invalidateSnapshot(); };
    }
    if (!preserveOnReconnect.current || snapshotLoadedKeyRef.current !== selectionKey) {
      setSnapshot(null);
      setSnapshotLoadedKey(null);
    }
    preserveOnReconnect.current = false;
    if (!workspaceId || !selectedId) return () => { requests.current.invalidateSnapshot(); };
    setBusy(true); setError(null);
    void invoke<unknown>("get_conversation_presentation", { workspaceId, conversationId: selectedId })
      .then(value => {
        if (activeWorkspace.current !== workspaceId || !requests.current.isCurrentSnapshot(current)) return;
        setSnapshot(parseConversationSnapshot(value, workspaceId, selectedId));
        setSnapshotLoadedKey(`${workspaceId}\u0000${selectedId}`);
      })
      .catch(cause => { if (activeWorkspace.current === workspaceId && requests.current.isCurrentSnapshot(current)) setError(cause instanceof Error ? cause.message : String(cause)); })
      .finally(() => { if (activeWorkspace.current === workspaceId && requests.current.isCurrentSnapshot(current)) setBusy(false); });
    return () => {
      requests.current.invalidateSnapshot();
      if (activeSnapshotEpoch.current === current) activeSnapshotEpoch.current = null;
    };
  }, [operatorReady, selectedId, workspaceId]);

  useEffect(() => {
    if (!operatorReady || !selectionKey || snapshotLoadedKey !== selectionKey) {
      setPresentationStream(null);
      setPresentationStreamKey(null);
      setStreamStatus(null);
      return;
    }
    setPresentationStream(null);
    setPresentationStreamKey(selectionKey);
    const driver: ConversationStreamDriver = {
      listen: async callback => listen<unknown>("conversation-presentation-stream", event => callback(event.payload as StreamEnvelope)),
      start: input => invoke<void>("subscribe_conversation_stream", input),
      acknowledge: (sessionId, frameId) => invoke<void>("acknowledge_conversation_stream_frame", { sessionId, frameId }),
      stop: sessionId => invoke<void>("unsubscribe_conversation_stream", { sessionId }),
      newSessionId: () => crypto.randomUUID(),
    };
    const controller = new ConversationStreamController(workspaceId, selectedId!, driver, (state, frame) => {
      setPresentationStream(state);
      setPresentationStreamKey(selectionKey);
      const live = state.conversationSnapshot;
      if (frame && typeof frame === "object" && !Array.isArray(frame)) {
        const projectionFrame = frame as Record<string, unknown>;
        if (projectionFrame.type === "projection" && projectionFrame.projection_type === "conversation_presentation") {
          const invalidatedMessageIds = live?.messages
            .filter(message => message.rich_presentation !== null && message.rich_presentation.availability !== "AVAILABLE")
            .map(message => message.message_id) ?? [];
          if (invalidatedMessageIds.length > 0) {
            setRichPresentationEpochs(current => {
              const next = new Map(current);
              for (const messageId of invalidatedMessageIds) next.set(messageId, (next.get(messageId) ?? 0) + 1);
              return next;
            });
          }
        }
      }
      if (live && activeWorkspace.current === workspaceId) {
        setSnapshot(current => mergeConversationStreamSnapshot(current, live, workspaceId, selectedId!));
      }
    }, setStreamStatus, undefined, frame => {
      const scope = nativePermissionScopeRef.current;
      if (!scope || !frame || typeof frame !== "object" || Array.isArray(frame)) return;
      const value = frame as Record<string, unknown>;
      const key = JSON.stringify([scope.workspaceId, scope.conversationId, scope.turnId, scope.retryOrdinal]);
      if (value.type === "turn.permission") {
        setNativePermissionRecord(current => {
          const base = current?.key === key ? current.state : emptyNativePermissionState;
          const next = reduceNativePermissionFrame(base, frame, scope);
          return next === base ? current : { key, state: next };
        });
      } else if (value.type === "turn.settled"
        && value.workspace_id === scope.workspaceId
        && value.conversation_id === scope.conversationId
        && value.turn_id === scope.turnId
        && value.retry_ordinal === scope.retryOrdinal) {
        setNativePermissionRecord(current => {
          if (current?.key !== key) return current;
          const next = endLiveNativePermissions(current.state);
          return next === current.state ? current : { key, state: next };
        });
      }
    }, () => {
      const scope = nativePermissionScopeRef.current;
      if (!scope) return;
      const key = JSON.stringify([scope.workspaceId, scope.conversationId, scope.turnId, scope.retryOrdinal]);
      // A resumed stream may have missed the final permission-state frame. Keep
      // the old card visible, but make it non-actionable until the exact attempt
      // snapshot replaces it.
      lastPermissionAutoRefreshKey.current = null;
      setNativePermissionRecord(current => {
        const base = current?.key === key ? current.state : emptyNativePermissionState;
        return { key, state: requireNativePermissionSnapshot(base) };
      });
    });
    controller.start();
    setStreamStatus(controller.status);
    return () => { void controller.dispose(); };
  }, [operatorReady, selectionKey, selectedId, snapshotLoadedKey, workspaceId]);

  const loadMoreMessages = async () => {
    if (!snapshot?.next_cursor || !selectedId || loadingMore) return;
    const current = activeSnapshotEpoch.current;
    if (current === null || !requests.current.isCurrentSnapshot(current)) return;
    const requestWorkspaceId = workspaceId;
    const cursor = snapshot.next_cursor;
    setLoadingMore(true);
    try {
      const value = await invoke<unknown>("get_conversation_presentation", { workspaceId: requestWorkspaceId, conversationId: selectedId, cursor });
      if (activeWorkspace.current !== requestWorkspaceId || !requests.current.isCurrentSnapshot(current)) return;
      const page = parseConversationSnapshot(value, requestWorkspaceId, selectedId);
      if (page.next_cursor === cursor) throw new Error("Conversation history did not advance its pagination cursor.");
      setSnapshot(existing => existing?.workspace_id === requestWorkspaceId && existing.conversation_id === selectedId ? appendConversationPage(existing, page) : existing);
    } catch (cause) {
      if (activeWorkspace.current === requestWorkspaceId && requests.current.isCurrentSnapshot(current)) setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (activeWorkspace.current === requestWorkspaceId && requests.current.isCurrentSnapshot(current)) setLoadingMore(false);
    }
  };

  const submitCreate = async (request: PendingConversationCreate) => {
    if (!operatorReady || busy || createJournalStatus !== "READY") return;
    const requestSelection = conversationWorkspaceSelections.capture(request.workspaceId);
    if (!requestSelection) return;
    const isCurrentCreateRequest = () => mounted.current
      && activeWorkspace.current === request.workspaceId
      && conversationWorkspaceSelections.isCurrent(requestSelection);
    const clearCreateReceiptError = () => setCreateReceiptError(current => current?.workspaceId === request.workspaceId && current.requestId === request.requestId ? null : current);
    clearCreateReceiptError();
    setBusy(true); setError(null);
    try {
      const response = request.firstTurn
        ? await invoke<unknown>("create_conversation_with_first_turn", {
          workspaceId: request.workspaceId,
          title: request.title,
          requestId: request.requestId,
          firstTurn: request.firstTurn,
        })
        : await invoke<unknown>("create_conversation", {
          workspaceId: request.workspaceId, title: request.title, requestId: request.requestId,
        });
      if (!isCurrentCreateRequest()) return;
      let conversationValue = response;
      let admittedConversationId: string | null = null;
      if (request.firstTurn) {
        if (typeof response !== "object" || response === null || Array.isArray(response)) {
          throw new Error("Local Runtime returned an invalid first-turn receipt.");
        }
        const admission = response as Record<string, unknown>;
        const receipt = admission.turn;
        if (typeof receipt !== "object" || receipt === null || Array.isArray(receipt)) {
          throw new Error("Local Runtime returned an invalid first-turn receipt.");
        }
        const turnReceipt = receipt as Record<string, unknown>;
        conversationValue = admission.conversation;
        admittedConversationId = typeof turnReceipt.conversation_id === "string" ? turnReceipt.conversation_id : null;
        if (typeof turnReceipt.turn_id !== "string"
          || typeof turnReceipt.user_message_id !== "string"
          || typeof turnReceipt.correlation_id !== "string"
          || typeof turnReceipt.conversation_id !== "string"
          || turnReceipt.status !== "OPEN") {
          throw new Error("Local Runtime returned an invalid first-turn receipt.");
        }
      }
      // The first-turn response is composite; validate its Conversation with the same
      // strict parser used by the persisted Conversation list.
      const created = parseConversationList({ items: [conversationValue], next_cursor: null }, request.workspaceId)[0];
      if (!created) throw new Error("Local Runtime returned an invalid Conversation.");
      if (request.firstTurn && (created.version !== 2
        || admittedConversationId !== created.conversation_id
        || !created.active_agent_binding_id
        || created.active_agent_binding_id !== request.firstTurn.agentBindingId)) {
        throw new Error("Local Runtime returned an unexpected first-turn Conversation.");
      }
      let cleanupError: string | null = null;
      try {
        await invoke<void>("acknowledge_conversation_create", {
          workspaceId: request.workspaceId,
          requestId: request.requestId,
        });
        clearCreateReceiptError();
        pendingCreates.completeExact(request.workspaceId, request.requestId);
        if (mounted.current) {
          setPendingCreateRequests(current => current.filter(item =>
            item.workspaceId !== request.workspaceId || item.requestId !== request.requestId));
        }
      } catch (cause) {
        cleanupError = cause instanceof Error ? cause.message : String(cause);
        pendingCreates.remember(request);
        if (isCurrentCreateRequest()) {
          setCreateReceiptError({
            workspaceId: request.workspaceId,
            requestId: request.requestId,
            message: `Conversation created, but its retry receipt could not be cleared: ${cleanupError}. Retrying this pending request is safe.`,
          });
          setPendingCreateRequests(current => current.some(item =>
            item.workspaceId === request.workspaceId && item.requestId === request.requestId)
            ? current
            : [...current, request]);
        }
      }
      if (!isCurrentCreateRequest()) return;
      if (request.firstTurn) {
        const sentText = request.firstTurn.content.find(block => block.kind === "TEXT")?.text;
        if (sentText && latestDraft.current.trim() === sentText) onDraftChange("");
        const firstDraftKey = conversationDraftScope(request.workspaceId, "__new_chat_draft__");
        setAttachmentChips(current => {
          if (!(firstDraftKey in current)) return current;
          const next = { ...current };
          delete next[firstDraftKey];
          return next;
        });
      }
      setItems(current => {
        const nextList = [created, ...current.filter(item => item.conversation_id !== created.conversation_id)];
        onConversationsLoaded?.(nextList);
        return nextList;
      });
      setSelectedId(created.conversation_id);
      if (request.firstTurn) {
        setSnapshot(null);
        setSnapshotLoadedKey(null);
      } else {
        setSnapshot({ workspace_id: request.workspaceId, conversation_id: created.conversation_id, messages: [], next_cursor: null, active_turn: null });
        setSnapshotLoadedKey(`${request.workspaceId}\u0000${created.conversation_id}`);
      }
    } catch (cause) {
      if (!isCurrentCreateRequest()) return;
      const createError = cause instanceof Error ? cause.message : String(cause);
      setError(createError);
      try {
        const journal = await invoke<unknown>("list_pending_conversation_creates", {});
        if (!isCurrentCreateRequest()) return;
        setPendingCreateRequests(pendingCreates.replace(journal));
        setCreateJournalStatus("READY");
      } catch (journalCause) {
        if (!isCurrentCreateRequest()) return;
        pendingCreates.remember(request);
        setPendingCreateRequests(current => current.some(item =>
          item.workspaceId === request.workspaceId && item.requestId === request.requestId)
          ? current
          : [...current, request]);
        setCreateJournalStatus("FAILED");
        const journalError = journalCause instanceof Error ? journalCause.message : String(journalCause);
        setError(`${createError} Pending retry state could not be refreshed: ${journalError}`);
      }
    } finally {
      if (isCurrentCreateRequest()) setBusy(false);
    }
  };

  const selected = items.find(item => item.conversation_id === selectedId) ?? null;
  const agentChoices = buildConversationAgentChoices(
    workspaceId,
    agentBindings,
    agentProfiles,
    selected?.active_agent_binding_id ?? newChatAgentBindingId ?? workspaceDefaultAgentBindingId,
  );
  const workspaceDefaultChoice = workspaceDefaultAgentBindingId
    ? agentChoices.find(choice => choice.agentBindingId === workspaceDefaultAgentBindingId && choice.selectable)
    : undefined;
  const workspaceDefaultOptionLabel = workspaceDefaultAgentBindingId === null
    ? "Workspace default (not configured)"
    : workspaceDefaultChoice
      ? `Workspace default · ${workspaceDefaultChoice.label}`
      : "Workspace default (binding details unavailable)";
  const visibleAgentMutationNotice = selected && agentMutationNotice?.conversationId === selected.conversation_id
    ? agentMutationNotice
    : null;
  const saveConversationAgentBinding = async (agentBindingId: string | null) => {
    const conversationId = selected?.conversation_id;
    if (!conversationId || !operatorReady || agentMutationLock.current) return;
    agentMutationLock.current = true;
    const requestWorkspaceId = workspaceId;
    const requestConversationId = conversationId;
    setAgentMutationNotice({
      conversationId,
      status: "SAVING",
      message: "Saving this Conversation’s agent selection…",
    });
    const parseRecord = (value: unknown): ConversationSummary => {
      const record = parseConversationList({ items: [value], next_cursor: null }, requestWorkspaceId)[0];
      if (!record || record.conversation_id !== requestConversationId) {
        throw new Error("The local Runtime returned a different Conversation.");
      }
      return record;
    };
    const applyRecord = (record: ConversationSummary) => {
      setItems(current => current.map(item => item.conversation_id === requestConversationId ? record : item));
    };
    const setNoticeIfSelected = (notice: ConversationAgentMutationNotice) => {
      if (activeWorkspace.current === requestWorkspaceId
        && selectedConversationId.current === requestConversationId) {
        setAgentMutationNotice(notice);
      }
    };
    try {
      const currentRecord = parseRecord(await invoke<unknown>("get_conversation", {
        workspaceId: requestWorkspaceId,
        conversationId: requestConversationId,
      }));
      if (currentRecord.active_agent_binding_id === agentBindingId) {
        applyRecord(currentRecord);
        setNoticeIfSelected({
          conversationId,
          status: "SAVED",
          message: "This Conversation already uses that agent selection.",
        });
        return;
      }
      const savedRecord = parseRecord(await invoke<unknown>("set_conversation_agent_binding", {
        workspaceId: requestWorkspaceId,
        conversationId: requestConversationId,
        expectedVersion: currentRecord.version,
        agentBindingId,
        requestId: crypto.randomUUID(),
      }));
      if (savedRecord.active_agent_binding_id !== agentBindingId
        || savedRecord.version !== currentRecord.version + 1) {
        throw new Error("The agent selection response did not match the requested change.");
      }
      applyRecord(savedRecord);
      setNoticeIfSelected({
        conversationId,
        status: "SAVED",
        message: "Saved for future turns. Any running session keeps its existing agent.",
      });
    } catch (cause) {
      let latest: ConversationSummary | null = null;
      try {
        latest = parseRecord(await invoke<unknown>("get_conversation", {
          workspaceId: requestWorkspaceId,
          conversationId: requestConversationId,
        }));
        applyRecord(latest);
      } catch {
        // Preserve the last committed UI state when readback is also unavailable.
      }
      if (latest?.active_agent_binding_id === agentBindingId) {
        setNoticeIfSelected({
          conversationId,
          status: "SAVED",
          message: "The selection was saved; the response was confirmed by reloading this Conversation.",
        });
      } else {
        const detail = cause instanceof Error && cause.message.trim()
          ? cause.message
          : "The change could not be confirmed.";
        setNoticeIfSelected({
          conversationId,
          status: "FAILED",
          message: latest
            ? "A newer Conversation version was loaded. Review the current selection and try again."
            : `Agent selection was not confirmed. ${detail}`,
        });
      }
    } finally {
      agentMutationLock.current = false;
    }
  };
  const currentSnapshot = snapshotLoadedKey === selectionKey && snapshot?.workspace_id === workspaceId && snapshot?.conversation_id === selectedId ? snapshot : null;
  const currentPresentationStream = presentationStreamKey === selectionKey
    && presentationStream?.workspaceId === workspaceId
    ? presentationStream
    : null;
  // Live native permission state exists only for the currently running attempt.
  // A retryable FAILED turn is historical and must never recreate an actionable
  // native prompt or trigger a live-session lookup.
  const permissionTurn = currentSnapshot?.active_turn?.status === "RUNNING"
    ? currentSnapshot.active_turn
    : null;
  const livePermissionScope: NativePermissionScope | null = permissionTurn && workspaceId && selectedId
    ? { workspaceId, conversationId: selectedId, turnId: permissionTurn.turn_id, retryOrdinal: permissionTurn.retry_ordinal }
    : null;
  const livePermissionKey = livePermissionScope
    ? JSON.stringify([livePermissionScope.workspaceId, livePermissionScope.conversationId, livePermissionScope.turnId, livePermissionScope.retryOrdinal])
    : null;
  nativePermissionScopeRef.current = livePermissionScope;
  const {
    currentNativePermissionState,
    refreshNativePermissionSnapshot,
    sendNativePermissionDecision,
  } = useConversationNativePermissions({
    operatorReady,
    livePermissionScope,
    livePermissionKey,
    nativePermissionScopeRef,
    nativePermissionRecord,
    setNativePermissionRecord,
    setNativePermissionSnapshotError,
    nativePermissionActions,
    setNativePermissionActions,
    permissionActionLock,
    lastPermissionAutoRefreshKey,
  });
  const transientTurns = Object.values(currentPresentationStream?.turns ?? {})
    .filter((turn): turn is TransientTurn => turn.conversationId === selectedId)
    .sort((a, b) => a.turnId.localeCompare(b.turnId) || a.retryOrdinal - b.retryOrdinal);
  const automaticRichIds = new Set(richPresentationEnabled ? (currentSnapshot?.messages ?? []).filter(message => message.role === "AGENT" && message.rich_presentation?.availability === "AVAILABLE").slice(-6).map(message => message.message_id) : []);
  const activeStatus = currentSnapshot?.active_turn?.status;
  const [sendingTurn, setSendingTurn] = useState(false);
  const [turnError, setTurnError] = useState<string | null>(null);
  const [retryPending, setRetryPending] = useState(false);
  const [stopPending, setStopPending] = useState(false);

  const {
    activityTurnId,
    activityEntries,
    setContextUsedOpen,
    setContextUsedError,
    setContextUsedReload,
    contextUsedError,
    contextUsedView,
    contextUsedRowsForTurn,
    contextUsedReceipt,
  } = useConversationTurnProjections({
    workspaceId,
    selectedId,
    currentSnapshot,
    currentPresentationStream,
  });

  const transientStreaming = transientTurns.some(t => t.state === "STREAMING" || t.state === "RECONNECTING");
  // Every nonterminal status, a visible streamed turn and an in-flight submit (including the gap
  // after the 202 and before OPEN is projected) occupy the composer (001-T18, AC-024).
  const isTurnRunning = isTurnOccupyingComposer({ activeTurn: currentSnapshot?.active_turn ?? null, transientStreaming, submitting: sendingTurn });
  const stopping = stopTarget(currentSnapshot?.active_turn);
  const retrying = retryTarget(currentSnapshot?.active_turn, currentSnapshot?.retryable_turn, sendingTurn || retryPending);

  // A-24 disabled-until-dispatch-eligible UI gate (docs/V1-UI-SCREEN-CONTRACT.md "Conversation screen" steps 1/3):
  // Send requires a selectable AgentBinding, not merely a non-empty draft. Selection checks
  // Workspace, enabled/lead-eligible state and a known Conversation dispatch branch. Send also
  // requires a fresh READY AgentControlDescriptor surface for that binding (001-T09 / AC-016
  // progress); packaged OS/build/auth QUALIFIED evidence remains a separate release gate.
  // When no Conversation is selected yet, the composer creates one via `create()`; eligibility is
  // re-checked against the resulting Conversation's binding, so a draft with no dispatch-eligible binding
  // cannot submit a turn.
  const selectedAgentBindingId = selected?.active_agent_binding_id
    ?? newChatAgentBindingId
    ?? workspaceDefaultAgentBindingId;
  const selectedBindingEligible = selectedAgentBindingId !== null
    && agentChoices.some(choice => choice.agentBindingId === selectedAgentBindingId && choice.selectable);
  // For an unstarted Conversation (no selectedId) a dispatch-eligible binding still must exist to submit; the
  // workspace default (when selectable) or any selectable choice makes Send eligible after creation.
  const bindingEligibleForSend = selectedBindingEligible;
  const selectedBinding = selectedAgentBindingId
    ? agentBindings.find(binding => binding.agentBindingId === selectedAgentBindingId) ?? null
    : null;
  // Composer attachments (T14): chips are kept per selected Conversation and survive a refused send.
  const [attachmentChips, setAttachmentChips] = useState<Record<string, AttachmentChip[]>>({});
  const chips = attachmentDraftKey ? attachmentChips[attachmentDraftKey] ?? [] : [];
  const {
    agentDescriptorLoad,
    setSelectedModelOptions,
    modelOptionScopeKey,
    activeModelChoice,
    agentSurface,
    modelPickerView,
    effortControl,
  } = useConversationAgentSurface({
    workspaceId,
    selectedId,
    selectedAgentBindingId,
    selectedBinding,
    selectedBindingEligible,
    operatorReady,
    composerDraft,
    chips,
  });
  const agentSurfaceReady = agentSurface.status === "READY";
  const attachmentPickerEnabled = agentSurface.resourcesSupported;
  const sendEligible = isSendEligible({
    activeTurn: currentSnapshot?.active_turn ?? null,
    transientStreaming,
    submitting: sendingTurn,
    draft: composerDraft,
    hasWorkspace: Boolean(workspaceId),
    operatorReady,
    executionReady,
    bindingEligible: bindingEligibleForSend,
    agentSurfaceReady,
  });
  const pendingSendsInWorkspace = pendingConversationSends.filter(send => send.workspaceId === workspaceId);
  const pendingSendForSelection = selectedId
    ? pendingSendsInWorkspace.find(send => send.conversationId === selectedId) ?? null
    : null;
  const {
    pickerOpen,
    pickerState,
    attachmentPickerTriggerRef,
    attachmentPickerRef,
    openPicker,
    closePicker,
    loadMorePickerFiles,
  } = useConversationAttachmentPicker({
    workspaceId,
    selectedId,
    attachmentPickerEnabled,
  });

  const retryPendingConversationSend = async (request: PendingConversationSend) => {
    if (!operatorReady || sendingTurn || request.workspaceId !== workspaceId) return;
    const selectedAtRetryStart = selectedId;
    setSendingTurn(true);
    setTurnError(null);
    try {
      const rawOutcome = await invoke<unknown>("submit_conversation_turn", {
        workspaceId: request.workspaceId,
        conversationId: request.conversationId,
        requestId: request.requestId,
        content: request.content,
        resourceRefs: request.resourceRefs,
        agentBindingId: request.agentBindingId,
        presentationPreference: request.presentationPreference,
        attachmentLabels: request.attachmentLabels,
      });
      if (activeWorkspace.current !== request.workspaceId) return;
      const draftKey = conversationDraftScope(request.workspaceId, request.conversationId);
      const savedText = pendingConversationSendText(request);
      const outcome = parseConversationSendOutcome(rawOutcome, request.conversationId, request.presentationPreference);
      if (outcome.kind === "REFUSED") {
        if (!await acknowledgePendingConversationSend(request)) {
          setTurnError(`${attachmentRefusalNotice(outcome.message) ?? outcome.message} The saved request could not be cleared locally yet; retrying it is safe.`);
          return;
        }
        setConversationDrafts(current => {
          const currentText = current[draftKey] ?? "";
          if (currentText.trim() && currentText.trim() !== savedText.trim()) return current;
          return { ...current, [draftKey]: savedText };
        });
        const restoredChips = restorePendingConversationAttachmentChips(request, pickerState.items);
        setAttachmentChips(current => (current[draftKey]?.length ?? 0) > 0
          ? current
          : { ...current, [draftKey]: restoredChips });
        setTurnError(attachmentRefusalNotice(outcome.message) ?? outcome.message);
        if (selectedConversationId.current === selectedAtRetryStart) setSelectedId(request.conversationId);
        return;
      }
      if (!await acknowledgePendingConversationSend(request)) {
        setTurnError("The message was admitted, but its local recovery record could not be cleared. Retry the saved send to confirm it safely.");
        if (selectedConversationId.current === request.conversationId) await refreshSnapshot();
        return;
      }
      setConversationDrafts(current => {
        if ((current[draftKey] ?? "").trim() !== savedText.trim()) return current;
        return { ...current, [draftKey]: "" };
      });
      setAttachmentChips(current => {
        const currentChips = current[draftKey] ?? [];
        const currentRefs = toResourceRefs(currentChips, request.workspaceId);
        if (JSON.stringify(currentRefs) !== JSON.stringify(request.resourceRefs)) return current;
        return { ...current, [draftKey]: [] };
      });
      if (selectedConversationId.current === request.conversationId) await refreshSnapshot();
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : String(cause);
      setTurnError(attachmentRefusalNotice(message) ?? message);
      try {
        const remaining = await reloadPendingConversationSends(request.workspaceId);
        const exactRequestStillPending = remaining.some(send =>
          send.workspaceId === request.workspaceId
          && send.conversationId === request.conversationId
          && send.requestId === request.requestId);
        if (!exactRequestStillPending) {
          // An untyped command error cannot establish refusal. Keep the exact
          // request visible in memory and offer same-key replay; never infer
          // pre-commit from a missing local journal row.
          setPendingConversationSends(current => retainPendingConversationSend(current, request));
        }
      } catch {
        // Keep the exact request visible; the journal check can be retried explicitly.
        if (activeWorkspace.current === request.workspaceId) {
          setPendingConversationSends(current => retainPendingConversationSend(current, request));
          setSendJournalStatus("FAILED");
        }
      }
    } finally {
      if (activeWorkspace.current === request.workspaceId) setSendingTurn(false);
    }
  };

  const sendTurn = async () => {
    if (selectedId && pendingSendForSelection) {
      await retryPendingConversationSend(pendingSendForSelection);
      return;
    }
    const text = composerDraft.trim();
    if (!text || !workspaceId || !operatorReady || !executionReady || sendingTurn || isTurnRunning) return;
    if (!bindingEligibleForSend || !agentSurfaceReady || (selectedId && sendJournalStatus !== "READY")) return;
    if (chips.length > 0 && !attachmentPickerEnabled) {
      setTurnError("Attachments are unavailable for the selected agent surface.");
      return;
    }
    if (!selectedId) {
      if (busy || createJournalStatus !== "READY" || !attachmentDraftKey) return;
      try {
        // Pin the exact binding shown by the selector. If this is the Workspace
        // default, retries cannot drift after the default changes while ambiguous.
        const selectedAgent = selectedAgentBindingId;
        if (!selectedAgent) return;
        const firstTurn: PendingConversationFirstTurn = {
          content: [{ kind: "TEXT", text }],
          resourceRefs: toResourceRefs(chips, workspaceId).map(reference => ({
            workspaceId: reference.workspace_id,
            resourceId: reference.resource_id,
            revisionId: reference.revision_id,
          })),
          agentBindingId: selectedAgent,
          presentationPreference: turnPresentationPreference,
        };
        const normalizedTitle = Array.from(text).slice(0, 36).join("");
        const request = pendingCreates.get(workspaceId, normalizedTitle, () => crypto.randomUUID(), firstTurn);
        setSendingTurn(true);
        void submitCreate(request).finally(() => setSendingTurn(false));
      } catch (cause) {
        setTurnError(cause instanceof Error ? cause.message : String(cause));
      }
      return;
    }

    setSendingTurn(true);
    setTurnError(null);
    const draftKey = composerDraftKey;
    const reqId = typeof crypto !== "undefined" && crypto.randomUUID ? crypto.randomUUID() : `turn-req-${Date.now()}`;
    const references = toResourceRefs(chips, workspaceId);
    const savedRequest: PendingConversationSend = {
      workspaceId,
      conversationId: selectedId,
      requestId: reqId,
      content: [{ kind: "TEXT", text }],
      resourceRefs: references,
      agentBindingId: selectedAgentBindingId,
      presentationPreference: turnPresentationPreference,
      attachmentLabels: chips.map(chip => chip.displayName),
    };
    try {
      const rawOutcome = await invoke<unknown>("submit_conversation_turn", {
        workspaceId,
        conversationId: selectedId,
        requestId: reqId,
        content: savedRequest.content,
        resourceRefs: savedRequest.resourceRefs,
        agentBindingId: savedRequest.agentBindingId,
        presentationPreference: savedRequest.presentationPreference,
        attachmentLabels: savedRequest.attachmentLabels,
      });
      if (activeWorkspace.current !== workspaceId) return;
      const outcome = parseConversationSendOutcome(rawOutcome, selectedId, savedRequest.presentationPreference);
      if (outcome.kind === "REFUSED") {
        if (!await acknowledgePendingConversationSend(savedRequest)) {
          setTurnError(`${attachmentRefusalNotice(outcome.message) ?? outcome.message} The saved request could not be cleared locally yet; retrying it is safe.`);
          return;
        }
        setTurnError(attachmentRefusalNotice(outcome.message) ?? outcome.message);
        return;
      }
      if (!await acknowledgePendingConversationSend(savedRequest)) {
        setTurnError("The message was admitted, but its local recovery record could not be cleared. Retry the saved send to confirm it safely.");
        await refreshSnapshot();
        return;
      }
      if (draftKey) {
        setConversationDrafts(current => (current[draftKey] ?? "").trim() === text
          ? { ...current, [draftKey]: "" }
          : current);
        setAttachmentChips(current => JSON.stringify(toResourceRefs(current[draftKey] ?? [], workspaceId)) === JSON.stringify(references)
          ? { ...current, [draftKey]: [] }
          : current);
      }
      await refreshSnapshot();
    } catch (cause) {
      const msg = cause instanceof Error ? cause.message : String(cause);
      setTurnError(attachmentRefusalNotice(msg) ?? msg);
      try {
        await reloadPendingConversationSends(workspaceId);
      } catch {
        if (activeWorkspace.current === workspaceId) {
          setPendingConversationSends(current => retainPendingConversationSend(current, savedRequest));
          setSendJournalStatus("FAILED");
        }
      }
    } finally {
      if (activeWorkspace.current === workspaceId) setSendingTurn(false);
    }
  };

  const refreshSnapshot = async () => {
    if (!workspaceId || !selectedId) return;
    try {
      const value = await invoke<unknown>("get_conversation_presentation", { workspaceId, conversationId: selectedId });
      const fresh = parseConversationSnapshot(value, workspaceId, selectedId);
      setSnapshot(current => current && current.conversation_id === selectedId ? mergeConversationStreamSnapshot(current, fresh, workspaceId, selectedId) : current);
    } catch {
      // The live stream will deliver the next snapshot; nothing else to do here.
    }
  };
  const cancelTurn = async () => {
    if (!selectedId || !workspaceId || !operatorReady || !stopping || stopPending) return;
    const reqId = typeof crypto !== "undefined" && crypto.randomUUID ? crypto.randomUUID() : `cancel-req-${Date.now()}`;
    setStopPending(true);
    setTurnError(null);
    try {
      await invoke<unknown>("cancel_conversation_turn", {
        workspaceId,
        conversationId: selectedId,
        turnId: stopping.turnId,
        expectedVersion: stopping.expectedVersion,
        requestId: reqId,
      });
    } catch {
      // A stale version or a racing settlement: reload the projected turn and let the owner decide again.
      setTurnError("The turn changed before Stop was applied. The conversation was refreshed; try Stop again if it is still running.");
      await refreshSnapshot();
    } finally {
      setStopPending(false);
    }
  };
  const retryTurn = async () => {
    if (!selectedId || !workspaceId || !operatorReady || !executionReady || !retrying || retryPending) return;
    const reqId = typeof crypto !== "undefined" && crypto.randomUUID ? crypto.randomUUID() : `retry-req-${Date.now()}`;
    setRetryPending(true);
    setTurnError(null);
    try {
      await invoke<unknown>("retry_conversation_turn", {
        workspaceId,
        conversationId: selectedId,
        turnId: retrying.turn_id,
        expectedVersion: retrying.version,
        requestId: reqId,
      });
    } catch {
      setTurnError("The turn changed before Retry was applied. The conversation was refreshed; try Retry again if it is still failed.");
      await refreshSnapshot();
    } finally {
      setRetryPending(false);
    }
  };
  const statusLabel = turnStatusLabel(activeStatus);
  const streamStatusLabel = currentPresentationStream?.resyncRequired ? "Refreshing saved conversation updates…"
    : streamStatus === "LIVE" ? "Saved history updates live"
    : streamStatus === "RECONNECTING" ? "Reconnecting saved-history updates…"
      : streamStatus === "CONNECTING" ? "Connecting saved-history updates…"
        : null;
  // Stick-to-bottom autoscroll (001-T26, AC-030): follow new content only while the reader is
  // already at the bottom and not selecting text; otherwise keep the position and show an indicator.
  const [showNewMessages, setShowNewMessages] = useState(false);
  const composerTextareaRef = useRef<HTMLTextAreaElement>(null);
  const {
    heightCacheRef,
    deferredScrollTop,
    streamViewportHeight,
    onStreamScroll,
    scrollToBottom,
  } = useConversationScroll({
    selectionKey,
    currentSnapshot,
    transientTurns,
    isTurnRunning,
    streamContainerRef,
    composerTextareaRef,
    setShowNewMessages,
  });

    
  const applyStarterPrompt = (prompt: string) => {
    if (isTurnRunning || pendingSendForSelection !== null || sendJournalStatus !== "READY") return;
    if (composerDraftKey) {
      setConversationDrafts(current => ({ ...current, [composerDraftKey]: prompt }));
    } else {
      onDraftChange(prompt);
    }
    requestAnimationFrame(() => {
      const textarea = composerTextareaRef.current;
      if (!textarea) return;
      textarea.focus();
      textarea.setSelectionRange(prompt.length, prompt.length);
    });
  };

  return (
    <div className="conversations-page-modern">
      <ConversationHeaderAndBanners
        workspaceId={workspaceId}
        workspaceName={workspaceName}
        selected={selected}
        selectedId={selectedId}
        items={items}
        statusLabel={statusLabel}
        streamStatusLabel={streamStatusLabel}
        error={error}
        createReceiptError={createReceiptError}
        navigationOpen={navigationOpen}
        navigationTriggerRef={navigationTriggerRef}
        onOpenNavigation={onOpenNavigation}
        workbenchOpen={workbenchOpen}
        workbenchTriggerRef={workbenchTriggerRef}
        onToggleWorkbench={onToggleWorkbench}
        operatorReady={operatorReady}
        busy={busy}
        sendingTurn={sendingTurn}
        createJournalStatus={createJournalStatus}
        onRetryCreateJournal={() => {
          setCreateJournalStatus("LOADING");
          setCreateJournalAttempt(current => current + 1);
        }}
        sendJournalStatus={sendJournalStatus}
        onRetrySendJournal={() => {
          setSendJournalStatus("LOADING");
          setSendJournalAttempt(current => current + 1);
        }}
        pendingSendsInWorkspace={pendingSendsInWorkspace}
        pendingCreateRequests={pendingCreateRequests}
        onSelectConversation={setSelectedId}
        onRetryPendingSend={request => void retryPendingConversationSend(request)}
        onRetryPendingCreate={request => void submitCreate(request)}
      />

      <ConversationStreamView
        workspaceId={workspaceId}
        selected={selected}
        currentSnapshot={currentSnapshot}
        transientTurns={transientTurns}
        streamContainerRef={streamContainerRef}
        streamBottomRef={streamBottomRef}
        heightCacheRef={heightCacheRef}
        deferredScrollTop={deferredScrollTop}
        streamViewportHeight={streamViewportHeight}
        onStreamScroll={onStreamScroll}
        operatorReady={operatorReady}
        executionReady={executionReady}
        busy={busy}
        loadingMore={loadingMore}
        onLoadMoreMessages={() => void loadMoreMessages()}
        automaticRichIds={automaticRichIds}
        richPresentationEpochs={richPresentationEpochs}
        richPresentationEnabled={richPresentationEnabled}
        agentBindings={agentBindings}
        agentProfiles={agentProfiles}
        agentChoices={agentChoices}
        copiedMessageId={copiedMessageId}
        onCopyAssistantMessage={message => void copyAssistantMessage(message)}
        isTurnRunning={isTurnRunning}
        pendingSendForSelection={pendingSendForSelection}
        sendJournalStatus={sendJournalStatus}
        onFocusAgentSwitcher={focusAgentSwitcher}
        taskPromotionTriggers={taskPromotionTriggers}
        onOpenTaskPromotion={openTaskPromotion}
        activityEntries={activityEntries}
        activityTurnId={activityTurnId}
        retrying={retrying}
        retryPending={retryPending}
        onRetryTurn={() => void retryTurn()}
        contextUsedError={contextUsedError}
        contextUsedView={contextUsedView}
        contextUsedRowsForTurn={contextUsedRowsForTurn}
        contextUsedReceipt={contextUsedReceipt}
        onToggleContextUsed={setContextUsedOpen}
        onRetryContextUsed={() => { setContextUsedError(false); setContextUsedReload(value => value + 1); }}
        currentNativePermissionState={currentNativePermissionState}
        nativePermissionSnapshotError={nativePermissionSnapshotError}
        nativePermissionActions={nativePermissionActions}
        livePermissionScope={livePermissionScope}
        livePermissionKey={livePermissionKey}
        onNativePermissionDecision={(promptToken, decision) => void sendNativePermissionDecision(promptToken, decision)}
        onRefreshNativePermissionSnapshot={(scope, key) => {
          void refreshNativePermissionSnapshot(scope, key).catch(() => setNativePermissionSnapshotError(true));
        }}
        onApplyStarterPrompt={applyStarterPrompt}
        showNewMessages={showNewMessages}
        onScrollToBottom={scrollToBottom}
      />

      <ConversationComposerCard
        workspaceId={workspaceId}
        selected={selected}
        selectedId={selectedId}
        operatorReady={operatorReady}
        executionReady={executionReady}
        runtimeLifecycleLoading={runtimeLifecycleLoading}
        onRefreshRuntimeStatus={() => void onRefreshRuntimeStatus()}
        turnError={turnError}
        visibleAgentMutationNotice={visibleAgentMutationNotice}
        agentMutationNotice={agentMutationNotice}
        agentSwitchHint={agentSwitchHint}
        onClearAgentSwitchHint={() => setAgentSwitchHint(null)}
        isTurnRunning={isTurnRunning}
        sendingTurn={sendingTurn}
        stopPending={stopPending}
        stopping={Boolean(stopping)}
        activeStatus={activeStatus}
        pendingSendForSelection={pendingSendForSelection}
        sendJournalStatus={sendJournalStatus}
        composerTextareaRef={composerTextareaRef}
        composerDraft={composerDraft}
        onDraftInput={value => {
          if (composerDraftKey) {
            setConversationDrafts(current => ({ ...current, [composerDraftKey]: value }));
            return;
          }
          onDraftChange(value);
        }}
        onSendTurn={() => void sendTurn()}
        onCancelTurn={() => void cancelTurn()}
        attachmentPickerTriggerRef={attachmentPickerTriggerRef}
        attachmentPickerRef={attachmentPickerRef}
        attachmentPickerEnabled={attachmentPickerEnabled}
        attachmentDraftKey={attachmentDraftKey}
        pickerOpen={pickerOpen}
        pickerState={pickerState}
        onOpenPicker={openPicker}
        onClosePicker={closePicker}
        onLoadMorePickerFiles={() => void loadMorePickerFiles()}
        chips={chips}
        setAttachmentChips={setAttachmentChips}
        agentSelectRef={agentSelectRef}
        newChatAgentBindingId={newChatAgentBindingId}
        agentCatalogStatus={agentCatalogStatus}
        workspaceDefaultOptionLabel={workspaceDefaultOptionLabel}
        agentChoices={agentChoices}
        onSelectAgentBinding={bindingId => {
          if (selected) void saveConversationAgentBinding(bindingId);
          else setNewChatAgentBindingId(bindingId);
        }}
        modelPickerView={modelPickerView}
        agentDescriptorLoad={agentDescriptorLoad}
        modelOptionScopeKey={modelOptionScopeKey}
        activeModelChoice={activeModelChoice}
        setSelectedModelOptions={setSelectedModelOptions}
        effortControl={effortControl}
        sendEligible={sendEligible}
        bindingEligibleForSend={bindingEligibleForSend}
        agentSurfaceReady={agentSurfaceReady}
        agentSurfaceReason={agentSurface.reason}
      />
      {taskPromotionSource && <ConversationTaskPromotionDialog
        workspaceId={workspaceId}
        workspaceName={workspaceName}
        operatorReady={operatorReady}
        source={taskPromotionSource}
        preferredLeadId={(currentSnapshot?.messages ?? []).find(message => message.message_id === taskPromotionSource.agentMessageId)?.agent_binding_id ?? null}
        bindings={agentBindings}
        profiles={agentProfiles}
        onClose={closeTaskPromotion}
        onSaved={taskId => {
          setTaskPromotionSource(null);
          onTaskCreated?.(taskId);
        }}
      />}
    </div>
  );
};
