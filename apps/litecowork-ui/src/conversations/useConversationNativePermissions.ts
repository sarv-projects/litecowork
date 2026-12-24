import { useCallback, useEffect, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  applyNativePermissionReceipt,
  emptyNativePermissionState,
  markNativePermissionOutcomeUnknown,
  parseConversationPermissionSnapshot,
  reconcileConversationPermissionSnapshot,
  type NativePermissionDecision,
  type NativePermissionScope,
  type NativePermissionState,
} from "../needs-you/native-permission";

export function useConversationNativePermissions(params: {
  operatorReady: boolean;
  livePermissionScope: NativePermissionScope | null;
  livePermissionKey: string | null;
  nativePermissionScopeRef: MutableRefObject<NativePermissionScope | null>;
  nativePermissionRecord: { key: string; state: NativePermissionState } | null;
  setNativePermissionRecord: Dispatch<SetStateAction<{ key: string; state: NativePermissionState } | null>>;
  setNativePermissionSnapshotError: Dispatch<SetStateAction<boolean>>;
  nativePermissionActions: Record<string, NativePermissionDecision>;
  setNativePermissionActions: Dispatch<SetStateAction<Record<string, NativePermissionDecision>>>;
  permissionActionLock: MutableRefObject<Set<string>>;
  lastPermissionAutoRefreshKey: MutableRefObject<string | null>;
}) {
  const {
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
  } = params;

  const currentNativePermissionState = livePermissionKey && nativePermissionRecord?.key === livePermissionKey
    ? nativePermissionRecord.state
    : emptyNativePermissionState;

  const refreshNativePermissionSnapshot = useCallback(async (scope: NativePermissionScope, key: string) => {
    if (!operatorReady) throw new Error("Local Runtime is unavailable");
    const value = await invoke<unknown>("list_conversation_turn_permissions", {
      workspaceId: scope.workspaceId,
      conversationId: scope.conversationId,
      turnId: scope.turnId,
    });
    const parsed = parseConversationPermissionSnapshot(value, scope);
    if (!parsed) throw new Error("Live permission snapshot did not match the active attempt");
    const currentScope = nativePermissionScopeRef.current;
    const currentKey = currentScope ? JSON.stringify([currentScope.workspaceId, currentScope.conversationId, currentScope.turnId, currentScope.retryOrdinal]) : null;
    if (currentKey === key) {
      setNativePermissionRecord(current => {
        const base = current?.key === key ? current.state : emptyNativePermissionState;
        return { key, state: reconcileConversationPermissionSnapshot(base, parsed) };
      });
      setNativePermissionSnapshotError(false);
    }
    return parsed;
  }, [operatorReady, nativePermissionScopeRef, setNativePermissionRecord, setNativePermissionSnapshotError]);

  useEffect(() => {
    if (!livePermissionScope || !livePermissionKey || !operatorReady) return;
    const scope = livePermissionScope;
    const key = livePermissionKey;
    let active = true;
    lastPermissionAutoRefreshKey.current = null;
    setNativePermissionSnapshotError(false);
    setNativePermissionActions({});
    setNativePermissionRecord(current => current?.key === key ? current : { key, state: emptyNativePermissionState });
    void refreshNativePermissionSnapshot(scope, key).catch(() => {
      if (active) setNativePermissionSnapshotError(true);
    });
    return () => { active = false; };
  }, [livePermissionKey, operatorReady, refreshNativePermissionSnapshot]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (!livePermissionScope || !livePermissionKey || !currentNativePermissionState.needsRefresh
      || lastPermissionAutoRefreshKey.current === livePermissionKey) return;
    lastPermissionAutoRefreshKey.current = livePermissionKey;
    void refreshNativePermissionSnapshot(livePermissionScope, livePermissionKey).catch(() => setNativePermissionSnapshotError(true));
  }, [currentNativePermissionState, livePermissionKey, livePermissionScope, refreshNativePermissionSnapshot]); // eslint-disable-line react-hooks/exhaustive-deps

  const sendNativePermissionDecision = useCallback(async (promptToken: string, decision: NativePermissionDecision) => {
    const scope = nativePermissionScopeRef.current;
    const stateKey = scope ? JSON.stringify([scope.workspaceId, scope.conversationId, scope.turnId, scope.retryOrdinal]) : null;
    const prompt = stateKey && nativePermissionRecord?.key === stateKey
      ? nativePermissionRecord.state.prompts[promptToken]
      : null;
    if (!scope || !stateKey || !operatorReady || prompt?.state !== "PENDING"
      || nativePermissionActions[promptToken] || permissionActionLock.current.has(promptToken)) return;
    permissionActionLock.current.add(promptToken);
    setNativePermissionActions(current => ({ ...current, [promptToken]: decision }));
    try {
      const receipt = await invoke<unknown>("reply_conversation_permission", {
        workspaceId: scope.workspaceId,
        conversationId: scope.conversationId,
        turnId: scope.turnId,
        promptToken,
        decision,
        idempotencyKey: crypto.randomUUID(),
      });
      setNativePermissionRecord(current => current?.key === stateKey
        ? { key: stateKey, state: applyNativePermissionReceipt(current.state, receipt) }
        : current);
    } catch {
      try {
        const snapshot = await refreshNativePermissionSnapshot(scope, stateKey);
        if (!snapshot.items.some(item => item.promptToken === promptToken)) {
          setNativePermissionRecord(current => current?.key === stateKey
            ? { key: stateKey, state: markNativePermissionOutcomeUnknown(current.state, promptToken, decision) }
            : current);
        }
      } catch {
        setNativePermissionRecord(current => current?.key === stateKey
          ? { key: stateKey, state: markNativePermissionOutcomeUnknown(current.state, promptToken, decision) }
          : current);
        setNativePermissionSnapshotError(true);
      }
    } finally {
      permissionActionLock.current.delete(promptToken);
      setNativePermissionActions(current => {
        const next = { ...current };
        delete next[promptToken];
        return next;
      });
    }
  }, [nativePermissionActions, nativePermissionRecord, operatorReady, refreshNativePermissionSnapshot, nativePermissionScopeRef, permissionActionLock, setNativePermissionActions, setNativePermissionRecord, setNativePermissionSnapshotError]);

  return {
    currentNativePermissionState,
    refreshNativePermissionSnapshot,
    sendNativePermissionDecision,
  };
}
