import type { Ref } from "react";
import {
  pendingConversationSendText,
  type ConversationSummary,
  type PendingConversationCreate,
  type PendingConversationSend,
} from "./conversation-view";
import { conversationTitle } from "./conversation-turn-state";

export interface ConversationHeaderAndBannersProps {
  workspaceId: string;
  workspaceName: string;
  selected: ConversationSummary | null;
  selectedId: string | null;
  items: ConversationSummary[];
  statusLabel: string | null;
  streamStatusLabel: string | null;
  error: string | null;
  createReceiptError: { message: string } | null;
  navigationOpen: boolean;
  navigationTriggerRef?: Ref<HTMLButtonElement>;
  onOpenNavigation?: () => void;
  workbenchOpen: boolean;
  workbenchTriggerRef?: Ref<HTMLButtonElement>;
  onToggleWorkbench?: () => void;
  operatorReady: boolean;
  busy: boolean;
  sendingTurn: boolean;
  createJournalStatus: "LOADING" | "READY" | "FAILED";
  onRetryCreateJournal: () => void;
  sendJournalStatus: "LOADING" | "READY" | "FAILED";
  onRetrySendJournal: () => void;
  pendingSendsInWorkspace: PendingConversationSend[];
  pendingCreateRequests: PendingConversationCreate[];
  onSelectConversation: (conversationId: string) => void;
  onRetryPendingSend: (request: PendingConversationSend) => void;
  onRetryPendingCreate: (request: PendingConversationCreate) => void;
}

export function ConversationHeaderAndBanners({
  workspaceId,
  workspaceName,
  selected,
  selectedId,
  items,
  statusLabel,
  streamStatusLabel,
  error,
  createReceiptError,
  navigationOpen,
  navigationTriggerRef,
  onOpenNavigation,
  workbenchOpen,
  workbenchTriggerRef,
  onToggleWorkbench,
  operatorReady,
  busy,
  sendingTurn,
  createJournalStatus,
  onRetryCreateJournal,
  sendJournalStatus,
  onRetrySendJournal,
  pendingSendsInWorkspace,
  pendingCreateRequests,
  onSelectConversation,
  onRetryPendingSend,
  onRetryPendingCreate,
}: ConversationHeaderAndBannersProps) {
  return (
    <>
      {/* Top Breadcrumbs & Window Actions Bar */}
      <header className="conversation-top-breadcrumbs">
        <button
          ref={navigationTriggerRef}
          className="icon-button mobile-navigation-toggle conversation-navigation-toggle"
          type="button"
          aria-label="Open main navigation"
          aria-controls="main-navigation"
          aria-haspopup="dialog"
          aria-expanded={navigationOpen}
          onClick={onOpenNavigation}
        >
          <span aria-hidden="true">☰</span>
          <span>Menu</span>
        </button>
        <span className="crumb-workspace">{workspaceName}</span>
        <span className="crumb-sep">/</span>
        <strong className="crumb-title">{conversationTitle(selected?.title)}</strong>
        {statusLabel && <span className="conversation-header-badge">{statusLabel}</span>}
        {streamStatusLabel && <span className="conversation-header-badge">{streamStatusLabel}</span>}
        {(error || createReceiptError) && <span className="conversation-header-badge is-error">{error || createReceiptError?.message}</span>}
        <div className="conversation-top-actions">
          <button className="conversation-action-icon-btn" type="button" title="More options are unavailable" aria-label="More options (unavailable)" disabled>
            <svg viewBox="0 0 24 24" width="16" height="16" fill="currentColor">
              <circle cx="12" cy="5" r="2" />
              <circle cx="12" cy="12" r="2" />
              <circle cx="12" cy="19" r="2" />
            </svg>
          </button>
          <button
            ref={workbenchTriggerRef}
            className="conversation-action-icon-btn"
            type="button"
            onClick={onToggleWorkbench}
            aria-label={workbenchOpen ? "Close side panel" : "Open side panel"}
            title={workbenchOpen ? "Close side pane" : "Open side pane"}
          >
            <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
              <rect x="3" y="3" width="18" height="18" rx="2" />
              <path d="M15 3v18" />
            </svg>
          </button>
        </div>
      </header>

      {createJournalStatus === "FAILED" && (
        <div className="conversation-create-journal-error" role="alert">
          <p>Pending Conversation requests could not be checked. New Chat is paused to avoid duplicating an uncertain create request.</p>
          <button
            className="quiet-button"
            type="button"
            disabled={!operatorReady}
            onClick={onRetryCreateJournal}
          >
            Retry checking pending Conversation requests
          </button>
        </div>
      )}

      {sendJournalStatus === "LOADING" && operatorReady && (
        <div className="conversation-create-journal-error" role="status">
          <p>Checking for a message that may need safe retry…</p>
        </div>
      )}
      {sendJournalStatus === "FAILED" && operatorReady && (
        <div className="conversation-create-journal-error" role="alert">
          <p>Pending sends could not be checked. Sending in an existing Conversation is paused until the saved request is confirmed.</p>
          <button className="quiet-button" type="button" onClick={onRetrySendJournal}>
            Check pending sends again
          </button>
        </div>
      )}
      {pendingSendsInWorkspace.map(request => {
        const text = pendingConversationSendText(request);
        const title = items.find(item => item.conversation_id === request.conversationId)?.title;
        return (
          <div className="conversation-create-journal-error" role="status" key={`${request.workspaceId}\u0000${request.conversationId}\u0000${request.requestId}`}>
            <p>
              <strong>Saved send needs resolution.</strong> The exact request is retained on this device; retry uses the same identity to confirm or replay it without creating a duplicate message
              {title ? ` in “${title}”` : " in this Conversation"}.
              {text && <> Preview: “{text.slice(0, 160)}{text.length > 160 ? "…" : ""}”</>}
              {request.attachmentLabels.length > 0 && <> Attachments: {request.attachmentLabels.join(", ")}.</>}
            </p>
            {text && <details>
              <summary>View saved message</summary>
              <p>{text}</p>
            </details>}
            {selectedId !== request.conversationId && (
              <button className="quiet-button" type="button" onClick={() => onSelectConversation(request.conversationId)}>
                Open Conversation
              </button>
            )}
            <button
              className="quiet-button"
              type="button"
              disabled={!operatorReady || sendingTurn}
              onClick={() => onRetryPendingSend(request)}
            >
              {sendingTurn && selectedId === request.conversationId ? "Checking saved send…" : "Retry saved send"}
            </button>
          </div>
        );
      })}

      {createJournalStatus === "READY" && pendingCreateRequests
        .filter(request => request.workspaceId === workspaceId)
        .map(request => {
          const firstText = request.firstTurn?.content.find(block => block.kind === "TEXT")?.text;
          return (
            <div className="conversation-create-journal-error" role="status" key={request.requestId}>
              <p>{request.firstTurn
                ? `A first message is saved for safe retry: “${firstText?.slice(0, 96) ?? request.title ?? "New conversation"}”.`
                : `A Conversation creation receipt is awaiting confirmation: “${request.title ?? "Untitled conversation"}”.`}</p>
              <button className="quiet-button" type="button" disabled={!operatorReady || busy}
                onClick={() => onRetryPendingCreate(request)}>
                Retry safely
              </button>
            </div>
          );
        })}
    </>
  );
}
