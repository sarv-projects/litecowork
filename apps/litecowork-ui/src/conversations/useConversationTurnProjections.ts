import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { PresentationStreamState } from "../presentation/presentation-stream";
import { activityTurnForRead, type ConversationSnapshotView } from "./conversation-view";
import {
  contextUsedReceiptLabel,
  contextUsedRows,
  parseContextUsed,
  type ContextUsedView,
} from "./context-used";
import { mergeActivity, parseActivityPage, type ActivityEntry } from "./turn-activity";

const EMPTY_ACTIVITY_ENTRIES: ActivityEntry[] = [];

export function useConversationTurnProjections(params: {
  workspaceId: string;
  selectedId: string | null;
  currentSnapshot: ConversationSnapshotView | null;
  currentPresentationStream: PresentationStreamState | null;
}) {
  const { workspaceId, selectedId, currentSnapshot, currentPresentationStream } = params;

  // REPORTED activity (T25): reload the latest exact turn/retry tuple, including completed
  // turns, after restart. The activity projection is read-only and never supplies Stop/Retry authority.
  const activityTurn = currentSnapshot ? activityTurnForRead(currentSnapshot) : null;
  const activityTurnId = activityTurn?.turn_id ?? null;
  const activityRetry = activityTurn?.retry_ordinal ?? 0;
  const activityStatus = activityTurn?.status ?? null;
  const [storedActivity, setStoredActivity] = useState<{ key: string; entries: ActivityEntry[] } | null>(null);

  useEffect(() => {
    if (!workspaceId || !selectedId || !activityTurnId) return;
    const key = JSON.stringify([workspaceId, selectedId, activityTurnId, activityRetry]);
    let current = true;
    invoke<unknown>("list_conversation_turn_activity", {
      workspaceId, conversationId: selectedId, turnId: activityTurnId, retryOrdinal: activityRetry,
    }).then(page => {
      const entries = parseActivityPage(page, activityTurnId, activityRetry);
      if (current && entries) setStoredActivity({ key, entries });
    }).catch(() => { /* activity is an aid; the transcript and turn state stay authoritative */ });
    return () => { current = false; };
  }, [workspaceId, selectedId, activityTurnId, activityRetry, activityStatus]);

  const activityKey = activityTurnId && selectedId
    ? JSON.stringify([workspaceId, selectedId, activityTurnId, activityRetry])
    : null;
  const liveActivity = activityTurnId && selectedId
    ? currentPresentationStream?.activities[JSON.stringify([selectedId, activityTurnId, activityRetry])]?.entries ?? EMPTY_ACTIVITY_ENTRIES
    : EMPTY_ACTIVITY_ENTRIES;
  const activityEntries = useMemo(
    () => mergeActivity(storedActivity && storedActivity.key === activityKey ? storedActivity.entries : [], liveActivity),
    [activityKey, storedActivity?.entries, storedActivity?.key, liveActivity],
  );

  // Context Used (003-T12): lazy read-only projection for the latest turn,
  // loaded only when the disclosure opens. Committed receipts/attachments
  // only; a failed read shows a retry, never an invented empty list.
  const [contextUsedOpen, setContextUsedOpen] = useState(false);
  const [contextUsedReload, setContextUsedReload] = useState(0);
  const [storedContextUsed, setStoredContextUsed] = useState<{ key: string; view: ContextUsedView } | null>(null);
  const [contextUsedError, setContextUsedError] = useState(false);
  const contextUsedKey = activityTurnId && selectedId
    ? JSON.stringify([workspaceId, selectedId, activityTurnId])
    : null;

  useEffect(() => {
    if (!contextUsedOpen || !workspaceId || !selectedId || !activityTurnId || !contextUsedKey) return;
    if (storedContextUsed?.key === contextUsedKey && !contextUsedError) return;
    let current = true;
    invoke<unknown>("get_conversation_turn_context_used", {
      workspaceId, conversationId: selectedId, turnId: activityTurnId,
    }).then(value => {
      const view = parseContextUsed(value, selectedId, activityTurnId);
      if (!current) return;
      if (view) { setStoredContextUsed({ key: contextUsedKey, view }); setContextUsedError(false); }
      else setContextUsedError(true);
    }).catch(() => { if (current) setContextUsedError(true); });
    return () => { current = false; };
  }, [workspaceId, selectedId, activityTurnId, contextUsedKey, contextUsedOpen, contextUsedReload]); // eslint-disable-line react-hooks/exhaustive-deps

  const contextUsedView = storedContextUsed && storedContextUsed.key === contextUsedKey ? storedContextUsed.view : null;
  const contextUsedRowsForTurn = contextUsedView ? contextUsedRows(contextUsedView) : [];
  const contextUsedReceipt = contextUsedView ? contextUsedReceiptLabel(contextUsedView) : null;

  return {
    activityTurnId,
    activityEntries,
    setContextUsedOpen,
    setContextUsedError,
    setContextUsedReload,
    contextUsedError,
    contextUsedView,
    contextUsedRowsForTurn,
    contextUsedReceipt,
  };
}
