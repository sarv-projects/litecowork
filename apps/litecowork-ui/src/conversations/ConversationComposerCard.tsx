import type { Dispatch, RefObject, SetStateAction } from "react";
import type { ConversationSummary, PendingConversationSend } from "./conversation-view";
import type {
  ConversationAgentCatalogStatus,
  ConversationAgentMutationNotice,
} from "./ConversationMessageParts";
import { buildModelSelection, type ModelPickerView, type ModelSelection } from "./conversation-model-picker";
import { COMPOSER_PLACEHOLDER, defaultAgentOptionLabel } from "./conversation-turn-state";
import {
  addAttachment,
  attachmentChipLabel,
  removeAttachment,
  type AttachmentChip,
} from "./conversation-attachments";
import type {
  AgentDescriptorLoadState,
  EffortControlView,
  SelectedModelOptionsState,
} from "./useConversationAgentSurface";
import type { AttachmentPickerState } from "./useConversationAttachmentPicker";

export interface ConversationComposerCardProps {
  workspaceId: string;
  selected: ConversationSummary | null;
  selectedId: string | null;
  operatorReady: boolean;
  executionReady: boolean;
  runtimeLifecycleLoading: boolean;
  onRefreshRuntimeStatus: () => void;
  turnError: string | null;
  visibleAgentMutationNotice: ConversationAgentMutationNotice | null;
  agentMutationNotice: ConversationAgentMutationNotice | null;
  agentSwitchHint: string | null;
  onClearAgentSwitchHint: () => void;
  isTurnRunning: boolean;
  sendingTurn: boolean;
  stopPending: boolean;
  stopping: boolean;
  activeStatus: string | null | undefined;
  pendingSendForSelection: PendingConversationSend | null;
  sendJournalStatus: "LOADING" | "READY" | "FAILED";
  composerTextareaRef: RefObject<HTMLTextAreaElement | null>;
  composerDraft: string;
  onDraftInput: (value: string) => void;
  onSendTurn: () => void;
  onCancelTurn: () => void;
  attachmentPickerTriggerRef: RefObject<HTMLButtonElement | null>;
  attachmentPickerRef: RefObject<HTMLDivElement | null>;
  attachmentPickerEnabled: boolean;
  attachmentDraftKey: string | null;
  pickerOpen: boolean;
  pickerState: AttachmentPickerState;
  onOpenPicker: () => void;
  onClosePicker: (restoreFocus?: boolean) => void;
  onLoadMorePickerFiles: () => void;
  chips: AttachmentChip[];
  setAttachmentChips: Dispatch<SetStateAction<Record<string, AttachmentChip[]>>>;
  agentSelectRef: RefObject<HTMLSelectElement | null>;
  newChatAgentBindingId: string | null;
  agentCatalogStatus: ConversationAgentCatalogStatus;
  workspaceDefaultOptionLabel: string | null;
  agentChoices: Array<{ agentBindingId: string; label: string; selectable: boolean }>;
  onSelectAgentBinding: (bindingId: string | null) => void;
  modelPickerView: ModelPickerView | null;
  agentDescriptorLoad: AgentDescriptorLoadState;
  modelOptionScopeKey: string;
  activeModelChoice: { model: string | null; effort: string | null; modelSelection: ModelSelection | null };
  setSelectedModelOptions: Dispatch<SetStateAction<SelectedModelOptionsState>>;
  effortControl: EffortControlView | null;
  sendEligible: boolean;
  bindingEligibleForSend: boolean;
  agentSurfaceReady: boolean;
  agentSurfaceReason: string | null;
}

export function ConversationComposerCard({
  workspaceId,
  selected,
  selectedId,
  operatorReady,
  executionReady,
  runtimeLifecycleLoading,
  onRefreshRuntimeStatus,
  turnError,
  visibleAgentMutationNotice,
  agentMutationNotice,
  agentSwitchHint,
  onClearAgentSwitchHint,
  isTurnRunning,
  sendingTurn,
  stopPending,
  stopping,
  activeStatus,
  pendingSendForSelection,
  sendJournalStatus,
  composerTextareaRef,
  composerDraft,
  onDraftInput,
  onSendTurn,
  onCancelTurn,
  attachmentPickerTriggerRef,
  attachmentPickerRef,
  attachmentPickerEnabled,
  attachmentDraftKey,
  pickerOpen,
  pickerState,
  onOpenPicker,
  onClosePicker,
  onLoadMorePickerFiles,
  chips,
  setAttachmentChips,
  agentSelectRef,
  newChatAgentBindingId,
  agentCatalogStatus,
  workspaceDefaultOptionLabel,
  agentChoices,
  onSelectAgentBinding,
  modelPickerView,
  agentDescriptorLoad,
  modelOptionScopeKey,
  activeModelChoice,
  setSelectedModelOptions,
  effortControl,
  sendEligible,
  bindingEligibleForSend,
  agentSurfaceReady,
  agentSurfaceReason,
}: ConversationComposerCardProps) {
  return (
    <div className="floating-composer-card">
      {turnError && <p className="composer-turn-error" role="alert">{turnError}</p>}
      {visibleAgentMutationNotice && <p className="composer-notice">{visibleAgentMutationNotice.message}</p>}
      {!visibleAgentMutationNotice && agentSwitchHint && <p className="composer-notice" role="status">{agentSwitchHint}</p>}
      {!executionReady && !pendingSendForSelection && !isTurnRunning && (
        <p className="composer-notice" role="status">
          {runtimeLifecycleLoading
            ? "Checking Runtime recovery status. Fresh sends and retries are paused."
            : "Fresh sends and retries are paused until the current Runtime is online and ready."}{" "}
          <button className="text-button" type="button" onClick={onRefreshRuntimeStatus}>Refresh Runtime status</button>
        </p>
      )}
      <textarea
        className="composer-textarea"
        aria-label="Message draft"
        ref={composerTextareaRef}
        placeholder={pendingSendForSelection ? "A saved send is awaiting confirmation above" : isTurnRunning ? "Assistant is responding..." : COMPOSER_PLACEHOLDER}
        value={composerDraft}
        disabled={isTurnRunning || pendingSendForSelection !== null || sendJournalStatus !== "READY"}
        onChange={event => onDraftInput(event.target.value)}
        onKeyDown={event => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            onSendTurn();
          }
        }}
        rows={1}
      />
      <div className="composer-footer-toolbar">
        <div className="composer-footer-left">
          <button
            ref={attachmentPickerTriggerRef}
            className="composer-pill-btn"
            type="button"
            title="Attach a text file from this Workspace"
            aria-label="Add context or file"
            aria-expanded={pickerOpen}
            disabled={!operatorReady || !workspaceId || !attachmentPickerEnabled || isTurnRunning || pendingSendForSelection !== null || sendJournalStatus !== "READY"}
            onClick={() => (pickerOpen ? onClosePicker(true) : onOpenPicker())}
          >
            +
          </button>
          {pickerOpen && (
            <div
              ref={attachmentPickerRef}
              className="composer-attachment-picker"
              role="dialog"
              aria-label="Attach a file from this Workspace"
              tabIndex={-1}
              onKeyDown={event => {
                if (event.key === "Escape") {
                  event.stopPropagation();
                  onClosePicker(true);
                }
              }}
            >
              {pickerState.status === "LOADING" && <p role="status">Loading files…</p>}
              {pickerState.status === "FAILED" && <p role="alert">Files could not be loaded. <button className="text-button" type="button" onClick={onOpenPicker}>Retry</button></p>}
              {pickerState.status === "READY" && pickerState.cursorStalled && <p role="alert">The file list did not advance. <button className="text-button" type="button" onClick={onOpenPicker}>Reopen the picker to refresh</button></p>}
              {pickerState.status === "READY" && pickerState.items.length === 0 && pickerState.nextCursor !== null && <p>No text files on this page. More files may be available below.</p>}
              {pickerState.status === "READY" && pickerState.items.length === 0 && pickerState.nextCursor === null && !pickerState.cursorStalled && <p>No text files in this Workspace yet.</p>}
              <ul>
                {pickerState.items.map(item => (
                  <li key={item.resourceId}>
                    <button type="button" onClick={() => {
                      if (!attachmentDraftKey || !workspaceId || !attachmentPickerEnabled || pendingSendForSelection) return;
                      setAttachmentChips(current => ({ ...current, [attachmentDraftKey]: addAttachment(current[attachmentDraftKey] ?? [], item, workspaceId) }));
                      onClosePicker(true);
                    }}>{item.displayName}</button>
                  </li>
                ))}
              </ul>
              {pickerState.status === "READY" && pickerState.moreFailed && <p role="alert">More files could not be loaded. Your selected files are still available. <button className="text-button" type="button" disabled={pickerState.loadingMore} onClick={onLoadMorePickerFiles}>Retry</button></p>}
              {pickerState.status === "READY" && pickerState.nextCursor !== null && !pickerState.moreFailed && <button className="text-button" type="button" disabled={pickerState.loadingMore} onClick={onLoadMorePickerFiles}>{pickerState.loadingMore ? "Loading more files…" : "Load more files"}</button>}
            </div>
          )}
          {chips.map(chip => (
            <span className="composer-attachment-chip" key={chip.resourceId}>
              {chip.displayName}
              <button type="button" aria-label={attachmentChipLabel(chip)} disabled={pendingSendForSelection !== null} onClick={() => attachmentDraftKey && setAttachmentChips(current => ({ ...current, [attachmentDraftKey]: removeAttachment(current[attachmentDraftKey] ?? [], chip.resourceId) }))}>×</button>
            </span>
          ))}
          <div className="model-selector-pill" title="Active Model">
            <div className="agent-select-wrapper">
              <select
                ref={agentSelectRef}
                aria-label="Active native agent"
                value={selected?.active_agent_binding_id ?? newChatAgentBindingId ?? ""}
                disabled={!operatorReady || agentCatalogStatus === "LOADING" || agentMutationNotice?.status === "SAVING" || pendingSendForSelection !== null}
                onChange={event => {
                  onClearAgentSwitchHint();
                  onSelectAgentBinding(event.target.value || null);
                }}
              >
                <option value="">{defaultAgentOptionLabel(workspaceDefaultOptionLabel)}</option>
                {agentChoices.map(choice => (
                  <option key={choice.agentBindingId} value={choice.agentBindingId} disabled={!choice.selectable}>
                    {choice.label}
                  </option>
                ))}
              </select>
            </div>
            <span className="pill-chevron" aria-hidden="true">⌄</span>
          </div>
          {modelPickerView?.state === "READY" && (
            <div className="model-selector-pill model-option-pill" title="Model">
              <div className="agent-select-wrapper">
                <select
                  aria-label="Model"
                  value={modelPickerView.items.find(item => item.selected)?.providerModelId ?? ""}
                  disabled={!operatorReady || isTurnRunning || pendingSendForSelection !== null}
                  onChange={event => {
                    const nextModel = event.target.value;
                    const descriptor = agentDescriptorLoad.descriptor;
                    if (!descriptor) return;
                    if (!nextModel) {
                      setSelectedModelOptions({
                        scopeKey: modelOptionScopeKey,
                        model: null,
                        effort: activeModelChoice.effort,
                        modelSelection: null,
                      });
                      return;
                    }
                    const selection = buildModelSelection(modelPickerView, descriptor, nextModel);
                    if (!selection) return;
                    setSelectedModelOptions({
                      scopeKey: modelOptionScopeKey,
                      model: selection.providerModelId,
                      effort: activeModelChoice.effort,
                      modelSelection: selection,
                    });
                  }}
                >
                  <option value="">
                    {(() => {
                      const defaultItem = modelPickerView.items.find(item => item.isDefault);
                      return defaultItem ? `Default (${defaultItem.label})` : "Default model";
                    })()}
                  </option>
                  {modelPickerView.items.map(item => (
                    <option key={item.providerModelId} value={item.providerModelId}>
                      {item.label}{item.isDefault ? " (default)" : ""}
                    </option>
                  ))}
                </select>
              </div>
              <span className="pill-chevron" aria-hidden="true">⌄</span>
            </div>
          )}
          {effortControl && (
            <div className="model-selector-pill effort-option-pill" title="Reasoning effort">
              <div className="agent-select-wrapper">
                <select
                  aria-label="Reasoning effort"
                  value={effortControl.selected ?? ""}
                  disabled={!operatorReady || isTurnRunning || pendingSendForSelection !== null}
                  onChange={event => {
                    const nextEffort = event.target.value || null;
                    if (nextEffort && !effortControl.values.includes(nextEffort)) return;
                    setSelectedModelOptions(current => ({
                      scopeKey: modelOptionScopeKey,
                      model: current.scopeKey === modelOptionScopeKey ? current.model : null,
                      effort: nextEffort,
                      modelSelection: current.scopeKey === modelOptionScopeKey ? current.modelSelection : null,
                    }));
                  }}
                >
                  <option value="">Default effort</option>
                  {effortControl.values.map(value => (
                    <option key={value} value={value}>{value}</option>
                  ))}
                </select>
              </div>
              <span className="pill-chevron" aria-hidden="true">⌄</span>
            </div>
          )}
        </div>

        <div className="composer-footer-right">
          <button className="composer-icon-btn" type="button" title="Voice input is unavailable" aria-label="Voice input (unavailable)" disabled>
            <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8">
              <path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z" />
              <path d="M19 10v2a7 7 0 0 1-14 0v-2" />
              <line x1="12" y1="19" x2="12" y2="23" />
              <line x1="8" y1="23" x2="16" y2="23" />
            </svg>
          </button>
          {isTurnRunning ? (
            <button
              className="composer-submit-btn is-running"
              type="button"
              disabled={!stopping || stopPending || !operatorReady}
              onClick={onCancelTurn}
              title={activeStatus === "CANCEL_REQUESTED" ? "Stopping" : stopping ? "Stop responding" : "Preparing"}
              aria-label={activeStatus === "CANCEL_REQUESTED" ? "Stopping the response" : stopping ? "Stop responding" : "Preparing the response"}
            >
              ■
            </button>
          ) : (
            <button
              className="composer-submit-btn"
              type="button"
              disabled={!sendEligible || (selectedId !== null && (sendJournalStatus !== "READY" || pendingSendForSelection !== null))}
              title={
                !composerDraft.trim()
                  ? "Enter a message"
                  : selectedId && sendJournalStatus !== "READY"
                    ? "Checking pending send recovery"
                    : !operatorReady
                    ? "Operator is not ready"
                    : !executionReady
                      ? "Runtime must be online and ready before starting new work"
                    : !bindingEligibleForSend
                      ? "Select an available agent to send"
                      : !agentSurfaceReady
                        ? (agentSurfaceReason ?? "Agent controls are not ready")
                      : sendingTurn
                        ? "Sending…"
                        : "Send message"
              }
              onClick={onSendTurn}
            >
              ✦
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
