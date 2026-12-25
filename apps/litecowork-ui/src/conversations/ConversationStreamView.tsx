import type { MutableRefObject, RefObject } from "react";
import type { TransientTurn } from "../presentation/presentation-stream";
import type {
  ConversationMessageView,
  ConversationSnapshotView,
  ConversationSummary,
  PendingConversationSend,
} from "./conversation-view";
import {
  CONVERSATION_STARTER_CARDS,
  ConversationMessageContent,
  ConversationProducerLabel,
  StarterCardIcon,
  messageText,
  timeLabel,
} from "./ConversationMessageParts";
import type {
  ConversationAgentBindingOption,
  ConversationAgentProfileOption,
} from "./conversation-agent-selection";
import { canRetryTurn, retryReasonLabel } from "./conversation-turn-state";
import { TurnActivityView } from "./TurnActivityView";
import type { ContextUsedView } from "./context-used";
import type { ActivityEntry } from "./turn-activity";
import { NativePermissionCard } from "../needs-you/NativePermissionCard";
import { findTaskPromotionSource, type TaskPromotionSource } from "./task-promotion";
import { MeasuredHeightCache, computeSemanticWindow } from "./semantic-windowing";
import { computeOpacityRevealPlan } from "../workbench/wave8-streaming-ui";
import type {
  NativePermissionDecision,
  NativePermissionScope,
  NativePermissionState,
} from "../needs-you/native-permission";

const SEMANTIC_WINDOW_THRESHOLD = 60;

export interface ConversationStreamViewProps {
  workspaceId: string;
  selected: ConversationSummary | null;
  currentSnapshot: ConversationSnapshotView | null;
  transientTurns: TransientTurn[];
  streamContainerRef: RefObject<HTMLDivElement | null>;
  streamBottomRef: RefObject<HTMLDivElement | null>;
  heightCacheRef: MutableRefObject<MeasuredHeightCache | null>;
  deferredScrollTop: number;
  streamViewportHeight: number;
  onStreamScroll: () => void;
  operatorReady: boolean;
  executionReady: boolean;
  busy: boolean;
  loadingMore: boolean;
  onLoadMoreMessages: () => void;
  automaticRichIds: Set<string>;
  richPresentationEpochs: Map<string, number>;
  richPresentationEnabled: boolean;
  agentBindings: ConversationAgentBindingOption[];
  agentProfiles: ConversationAgentProfileOption[];
  agentChoices: Array<{ agentBindingId: string; selectable: boolean }>;
  copiedMessageId: string | null;
  onCopyAssistantMessage: (message: ConversationMessageView) => void;
  isTurnRunning: boolean;
  pendingSendForSelection: PendingConversationSend | null;
  sendJournalStatus: "LOADING" | "READY" | "FAILED";
  onFocusAgentSwitcher: () => void;
  taskPromotionTriggers: MutableRefObject<Map<string, HTMLButtonElement>>;
  onOpenTaskPromotion: (source: TaskPromotionSource) => void;
  activityEntries: ActivityEntry[];
  activityTurnId: string | null;
  retrying: NonNullable<ConversationSnapshotView["retryable_turn"]> | null;
  retryPending: boolean;
  onRetryTurn: () => void;
  contextUsedError: boolean;
  contextUsedView: ContextUsedView | null;
  contextUsedRowsForTurn: Array<{ key: string; resourceLabel: string; revisionLabel: string; digestLabel: string }>;
  contextUsedReceipt: string | null;
  onToggleContextUsed: (open: boolean) => void;
  onRetryContextUsed: () => void;
  currentNativePermissionState: NativePermissionState;
  nativePermissionSnapshotError: boolean;
  nativePermissionActions: Record<string, NativePermissionDecision | undefined>;
  livePermissionScope: NativePermissionScope | null;
  livePermissionKey: string | null;
  onNativePermissionDecision: (promptToken: string, decision: NativePermissionDecision) => void;
  onRefreshNativePermissionSnapshot: (scope: NativePermissionScope, key: string) => void;
  onApplyStarterPrompt: (prompt: string) => void;
  showNewMessages: boolean;
  onScrollToBottom: (behavior?: ScrollBehavior) => void;
}

export function ConversationStreamView({
  workspaceId,
  selected,
  currentSnapshot,
  transientTurns,
  streamContainerRef,
  streamBottomRef,
  heightCacheRef,
  deferredScrollTop,
  streamViewportHeight,
  onStreamScroll,
  operatorReady,
  executionReady,
  busy,
  loadingMore,
  onLoadMoreMessages,
  automaticRichIds,
  richPresentationEpochs,
  richPresentationEnabled,
  agentBindings,
  agentProfiles,
  agentChoices,
  copiedMessageId,
  onCopyAssistantMessage,
  isTurnRunning,
  pendingSendForSelection,
  sendJournalStatus,
  onFocusAgentSwitcher,
  taskPromotionTriggers,
  onOpenTaskPromotion,
  activityEntries,
  activityTurnId,
  retrying,
  retryPending,
  onRetryTurn,
  contextUsedError,
  contextUsedView,
  contextUsedRowsForTurn,
  contextUsedReceipt,
  onToggleContextUsed,
  onRetryContextUsed,
  currentNativePermissionState,
  nativePermissionSnapshotError,
  nativePermissionActions,
  livePermissionScope,
  livePermissionKey,
  onNativePermissionDecision,
  onRefreshNativePermissionSnapshot,
  onApplyStarterPrompt,
  showNewMessages,
  onScrollToBottom,
}: ConversationStreamViewProps) {
  return (
    <div className="conversation-stream-container" ref={streamContainerRef} onScroll={onStreamScroll}>
      <div className="conversation-messages-flow">
        {(currentSnapshot?.messages && currentSnapshot.messages.length > 0) || transientTurns.length > 0 ? (
          <>
            {currentSnapshot?.next_cursor && (
              <button
                type="button"
                className="conversation-load-more"
                onClick={onLoadMoreMessages}
                disabled={!operatorReady || busy || loadingMore}
              >
                {loadingMore ? "Loading messages..." : "Load earlier messages"}
              </button>
            )}

            {(() => {
              const allMessages = currentSnapshot?.messages ?? [];
              const useWindowing = allMessages.length > SEMANTIC_WINDOW_THRESHOLD;
              const windowSlice = useWindowing
                ? computeSemanticWindow(
                  allMessages.map(m => ({ id: m.message_id })),
                  heightCacheRef.current!,
                  deferredScrollTop,
                  streamViewportHeight,
                )
                : null;
              const visibleMessages = windowSlice
                ? allMessages.slice(windowSlice.startIndex, windowSlice.endIndex)
                : allMessages;
              return (
                <>
                  {windowSlice && windowSlice.topSpacerPx > 0 && (
                    <div className="conversation-window-spacer" style={{ height: `${windowSlice.topSpacerPx}px` }} aria-hidden="true" />
                  )}
                  {visibleMessages.map(message => {
                    const source = selected?.conversation_id
                      ? findTaskPromotionSource(workspaceId, selected.conversation_id, currentSnapshot?.messages ?? [], message.message_id)
                      : null;
                    return <article className={"message-row " + message.role.toLowerCase()} key={message.message_id}>
                      {message.role === "USER" ? (
                        <div className="message-user-wrap">
                          <div className="message-user-bubble">{messageText(message)}</div><time className="message-time">{timeLabel(message.created_at)}</time>
                        </div>
                      ) : (
                        <div className="message-assistant-wrap">
                          <ConversationProducerLabel message={message} bindings={agentBindings} profiles={agentProfiles} />
                          <div className="message-assistant-body">
                            <ConversationMessageContent
                              workspaceId={workspaceId}
                              conversationId={selected?.conversation_id ?? ""}
                              message={message}
                              autoLoadRich={automaticRichIds.has(message.message_id)}
                              presentationEpoch={richPresentationEpochs.get(message.message_id) ?? 0}
                              richPresentationEnabled={richPresentationEnabled}
                            />
                            <div className="conversation-message-actions" role="toolbar" aria-label="Reply actions">
                              <button
                                type="button"
                                className={`conversation-message-action-btn${copiedMessageId === message.message_id ? " is-copied" : ""}`}
                                aria-label={copiedMessageId === message.message_id ? "Copied reply" : "Copy reply"}
                                title="Copy reply text"
                                onClick={() => onCopyAssistantMessage(message)}
                              >
                                {copiedMessageId === message.message_id ? "Copied" : "Copy"}
                              </button>
                              {(agentBindings.length >= 2 || agentChoices.filter(choice => choice.selectable).length >= 2) && (
                                <button
                                  type="button"
                                  className="conversation-message-action-btn"
                                  disabled={!operatorReady || isTurnRunning || pendingSendForSelection !== null}
                                  title="Continue with another native agent"
                                  onClick={onFocusAgentSwitcher}
                                >
                                  Switch agent
                                </button>
                              )}
                              {source && <button
                                ref={element => {
                                  if (element) taskPromotionTriggers.current.set(message.message_id, element);
                                  else taskPromotionTriggers.current.delete(message.message_id);
                                }}
                                type="button"
                                className="conversation-task-promotion-trigger"
                                disabled={!operatorReady}
                                title={!operatorReady ? "Start the local Runtime to create a Task" : "Create a Task from this completed reply"}
                                onClick={() => onOpenTaskPromotion(source)}
                              >Continue as Task</button>}
                            </div>
                          </div>
                        </div>
                      )}
                    </article>;
                  })}
                  {windowSlice && windowSlice.bottomSpacerPx > 0 && (
                    <div className="conversation-window-spacer" style={{ height: `${windowSlice.bottomSpacerPx}px` }} aria-hidden="true" />
                  )}
                </>
              );
            })()}

            {activityEntries.length > 0 && !retrying && (
              <article className="message-row agent turn-activity-row">
                <div className="message-assistant-wrap"><div className="message-assistant-body"><TurnActivityView entries={activityEntries} /></div></div>
              </article>
            )}

            {activityTurnId && !retrying && (
              <article className="message-row agent context-used-row">
                <div className="message-assistant-wrap"><div className="message-assistant-body">
                  <details
                    className="context-used-disclosure"
                    onToggle={event => onToggleContextUsed(event.currentTarget.open)}
                  >
                    <summary>Context used</summary>
                    {contextUsedError ? (
                      <p role="alert">Context used could not be loaded. <button type="button" className="quiet-button" disabled={!operatorReady}
                        onClick={onRetryContextUsed}>Try again</button></p>
                    ) : !contextUsedView ? (
                      <p role="status">Loading committed context…</p>
                    ) : contextUsedRowsForTurn.length === 0 && !contextUsedReceipt ? (
                      <p role="status">No grounded context was admitted for this turn.</p>
                    ) : (
                      <>
                        {contextUsedReceipt && <p className="context-used-receipt">{contextUsedReceipt}</p>}
                        <ul className="context-used-list">
                          {contextUsedRowsForTurn.map(row => (
                            <li key={row.key}>
                              <span>{row.resourceLabel}</span>{" @ "}
                              <span>{row.revisionLabel}</span>{" · "}
                              <span title={row.digestLabel}>{row.digestLabel}</span>
                            </li>
                          ))}
                        </ul>
                      </>
                    )}
                  </details>
                </div></div>
              </article>
            )}

            {Object.values(currentNativePermissionState.prompts).sort((a, b) => a.sequence - b.sequence).map(prompt => (
              <article className="message-row agent native-permission-row" key={`native-permission-${prompt.promptToken}`}>
                <div className="message-assistant-wrap"><div className="message-assistant-body">
                  <NativePermissionCard
                    prompt={prompt}
                    disabled={!operatorReady || nativePermissionSnapshotError || currentNativePermissionState.needsRefresh || prompt.state !== "PENDING"}
                    refreshDisabled={!operatorReady}
                    sendingDecision={nativePermissionActions[prompt.promptToken] ?? null}
                    onDecision={decision => onNativePermissionDecision(prompt.promptToken, decision)}
                    onRefresh={() => {
                      if (!livePermissionScope || !livePermissionKey) return;
                      onRefreshNativePermissionSnapshot(livePermissionScope, livePermissionKey);
                    }}
                  />
                </div></div>
              </article>
            ))}
            {nativePermissionSnapshotError && <div className="native-permission-notice native-permission-refresh-error" role="alert">
              <span>The live agent request could not be checked. Decisions stay disabled until its current state is confirmed.</span>
              {livePermissionScope && livePermissionKey && <button type="button" className="quiet-button" disabled={!operatorReady}
                onClick={() => onRefreshNativePermissionSnapshot(livePermissionScope, livePermissionKey)}>Check live status</button>}
            </div>}

            {transientTurns.map(turn => {
              const isStreaming = turn.state === "STREAMING" || turn.state === "RECONNECTING";
              const revealPlan = computeOpacityRevealPlan(
                [{
                  blockId: `${turn.turnId}-${turn.retryOrdinal}`,
                  tag: "p",
                  text: turn.text,
                  enqueuedAtMs: 0,
                  revealedUnits: turn.text.length,
                  completed: !isStreaming,
                }],
                isStreaming ? 0 : 250,
                !isStreaming,
              );
              return (
              <article
                className="message-row agent transient"
                data-reveal-mode={revealPlan[0]?.mode ?? "static"}
                key={`${turn.conversationId}\0${turn.turnId}\0${turn.retryOrdinal}`}
              >
                <div className="message-assistant-wrap">
                  <div className="message-assistant-body">
                    {turn.text}
                    {isStreaming
                      ? <span className="assistant-streaming-cursor" />
                      : null}
                    {turn.state === "INCOMPLETE" && turn.recoveryState === "STOP_UNCONFIRMED" && (
                      <p role="status">
                        <strong>Stop was not confirmed.</strong> The agent has not confirmed it
                        stopped, so this turn has not been cancelled. LiteCowork keeps it in a
                        stop-unconfirmed state instead of showing a completed or cancelled result.
                      </p>
                    )}
                    {turn.state === "INCOMPLETE" && turn.recoveryState !== "STOP_UNCONFIRMED" && (
                      <p role="status">This response is incomplete. The committed history above is the
                        record; transient text that was not settled is not shown as an answer.</p>
                    )}
                  </div>
                </div>
              </article>
              );
            })}

            {retrying && (
              <article className="message-row agent turn-failed" role="group" aria-label={`Turn failed. ${retryReasonLabel(retrying.reason_code)}`}>
                <div className="message-assistant-wrap">
                  <div className="message-assistant-body turn-failed-card">
                    <p><strong>This turn failed.</strong> {retryReasonLabel(retrying.reason_code)} Your message was kept.</p>
                    {!executionReady && <p role="status">Retry is paused until the current Runtime is online and ready.</p>}
                    <TurnActivityView entries={activityEntries} />
                    <button
                      className="quiet-button"
                      type="button"
                      disabled={!canRetryTurn(retrying, retryPending || !operatorReady, executionReady)}
                      aria-label={`Retry turn. ${retryReasonLabel(retrying.reason_code)}`}
                      onClick={onRetryTurn}
                    >
                      {retryPending ? "Retrying…" : "Retry"}
                    </button>
                  </div>
                </div>
              </article>
            )}
          </>
        ) : (
          <div className="message-assistant-wrap conversation-welcome-wrap">
            <div className="message-assistant-body conversation-empty-state">
              <h2 className="conversation-welcome-title">What shall we do today?</h2>
              <p className="conversation-welcome-subtitle">
                Ask a question, research a topic, or kick off multi-step work with your connected
                agents and workspace files.
              </p>
            </div>
            <div className="conversation-starter-grid" role="group" aria-label="Conversation starters">
              {CONVERSATION_STARTER_CARDS.map(card => (
                <button
                  key={card.id}
                  type="button"
                  className="conversation-starter-card"
                  disabled={isTurnRunning || pendingSendForSelection !== null || sendJournalStatus !== "READY"}
                  onClick={() => onApplyStarterPrompt(card.prompt)}
                >
                  <span className="conversation-starter-icon" aria-hidden="true">
                    <StarterCardIcon kind={card.icon} />
                  </span>
                  <span className="conversation-starter-copy">
                    <strong className="conversation-starter-title">{card.title}</strong>
                    <span className="conversation-starter-desc">{card.description}</span>
                  </span>
                </button>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* Scroll to bottom button, shown only when there is conversation history or active streaming */}
      {((currentSnapshot?.messages && currentSnapshot.messages.length > 0) || transientTurns.length > 0) && (
        <div className="scroll-to-bottom-wrap">
          {showNewMessages && (
            <span className="new-messages-indicator" role="status">New messages</span>
          )}
          <button
            className="scroll-to-bottom-btn"
            type="button"
            onClick={() => onScrollToBottom("smooth")}
            title={showNewMessages ? "New messages: scroll to bottom" : "Scroll to bottom"}
            aria-label={showNewMessages ? "New messages, scroll to bottom" : "Scroll to bottom"}
          >
            ↓
          </button>
        </div>
      )}
      <div ref={streamBottomRef} />
    </div>
  );
}
